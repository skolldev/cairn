//! The Untracked list where files, directories and repositories take each other's place, held
//! against `git status`.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cairn_repo::{Intent, Snapshot};
use common::writing::{Sandbox, put};
use common::{
    Harness, assert_filesystem_events_available, git, git_output, git_status, path, unstaged,
    untracked,
};

/// How long nothing may move before a test here counts as stuck. Longer than any wait of the
/// harness, which gives up by itself and says more.
const STUCK: Duration = Duration::from_secs(120);

/// The Unstaged and Untracked lists an Open of `repo` answers with. `step` hears what comes next.
fn lists(repo: &Path, step: impl Fn(&str)) -> (Vec<String>, Result<Vec<String>, String>) {
    step("reading the lists");
    let harness = Harness::start();
    harness.service.send(Intent::Open(repo.to_path_buf()));
    let mut seen = Vec::new();
    while unstaged(&seen).is_empty() || untracked(&seen).is_empty() {
        seen.extend(
            harness.drain_until(|s| matches!(s, Snapshot::Unstaged(_) | Snapshot::Untracked(_))),
        );
    }
    step("closing the service");
    drop(harness);
    let list = |paths: &Vec<cairn_repo::RepoPath>| paths.iter().map(path).collect();
    (
        common::changes(unstaged(&seen)[0]),
        untracked(&seen)[0]
            .result
            .as_ref()
            .map(list)
            .map_err(Clone::clone),
    )
}

/// A repository inside another: with a commit, as only then `git add` could take it for one.
fn nested(at: &Path) {
    std::fs::create_dir_all(at).unwrap();
    git(at, &["init", "--quiet"]);
    put(at, "inside", "x\n");
    git(at, &["add", "inside"]);
    git(at, &["commit", "--quiet", "-m", "inside"]);
}

type Shape = (&'static str, fn(&Path));

const SHAPES: &[Shape] = &[
    ("a file that became a directory", |r| {
        std::fs::remove_file(r.join("a")).unwrap();
        put(r, "a/new", "x\n");
        put(r, "a/deep/er", "x\n");
    }),
    ("a file in a directory that became one", |r| {
        std::fs::remove_file(r.join("dir/one")).unwrap();
        put(r, "dir/one/new", "x\n");
        put(r, "dir/other", "x\n");
    }),
    ("the only file of a directory that became one", |r| {
        std::fs::remove_file(r.join("only/one")).unwrap();
        put(r, "only/one/new", "x\n");
    }),
    ("a file that became an empty directory", |r| {
        std::fs::remove_file(r.join("a")).unwrap();
        std::fs::create_dir(r.join("a")).unwrap();
    }),
    ("a file that became a directory of ignored files", |r| {
        std::fs::remove_file(r.join("a")).unwrap();
        put(r, "a/x.ignored", "x\n");
    }),
    ("a file that became a repository", |r| {
        std::fs::remove_file(r.join("a")).unwrap();
        nested(&r.join("a"));
    }),
    ("a staged file that became a directory", |r| {
        put(r, "staged", "x\n");
        git(r, &["add", "staged"]);
        std::fs::remove_file(r.join("staged")).unwrap();
        put(r, "staged/new", "x\n");
    }),
    ("a file unstaged and turned into a directory", |r| {
        git(r, &["rm", "--quiet", "--cached", "a"]);
        std::fs::remove_file(r.join("a")).unwrap();
        put(r, "a/new", "x\n");
    }),
    ("a directory that became a file", |r| {
        std::fs::remove_dir_all(r.join("dir")).unwrap();
        put(r, "dir", "x\n");
    }),
    ("a directory that became a repository", |r| {
        std::fs::remove_dir_all(r.join("dir")).unwrap();
        nested(&r.join("dir"));
    }),
    ("a tracked directory that is a repository too", |r| {
        git(&r.join("dir"), &["init", "--quiet"]);
        put(r, "dir/new", "x\n");
    }),
    ("a conflicted file that became a directory", |r| {
        git(r, &["switch", "--quiet", "-c", "topic"]);
        put(r, "a", "topic\n");
        git(r, &["commit", "--quiet", "-am", "topic"]);
        git(r, &["switch", "--quiet", "main"]);
        put(r, "a", "main\n");
        git(r, &["commit", "--quiet", "-am", "main"]);
        assert!(!git_output(r, &["merge", "topic"]).status.success());
        std::fs::remove_file(r.join("a")).unwrap();
        put(r, "a/new", "x\n");
    }),
    ("repositories", |r| {
        nested(&r.join("with a commit"));
        std::fs::create_dir(r.join("without")).unwrap();
        git(&r.join("without"), &["init", "--quiet"]);
        std::fs::create_dir(r.join("without but a file")).unwrap();
        git(&r.join("without but a file"), &["init", "--quiet"]);
        put(r, "without but a file/new", "x\n");
        nested(&r.join("new/deeper"));
        put(r, "new/file", "x\n");
        nested(&r.join("new2/deeper"));
        nested(&r.join("dir/deeper"));
        git(r, &["init", "--quiet", "--bare", "bare.git"]);
    }),
    ("things that only look like repositories", |r| {
        std::fs::create_dir_all(r.join("empty git dir/.git")).unwrap();
        put(r, "empty git dir/new", "x\n");
        put(r, "broken link/.git", "gitdir: /nowhere\n");
        put(r, "broken link/new", "x\n");
        put(r, "only a broken link/.git", "gitdir: /nowhere\n");
        std::fs::create_dir_all(r.join("only an empty git dir/.git")).unwrap();
    }),
    ("a repository with ignored files", |r| {
        nested(&r.join("x.ignored"));
        nested(&r.join("repo"));
        put(r, "repo/y.ignored", "x\n");
    }),
    ("a file renamed only in case", |r| {
        std::fs::rename(r.join("a"), r.join("tmp")).unwrap();
        std::fs::rename(r.join("tmp"), r.join("A")).unwrap();
    }),
    ("a file renamed only in case, staged", |r| {
        git(r, &["mv", "a", "A"]);
    }),
    ("a directory renamed only in case", |r| {
        std::fs::rename(r.join("dir"), r.join("tmp")).unwrap();
        std::fs::rename(r.join("tmp"), r.join("DIR")).unwrap();
        put(r, "DIR/new", "x\n");
    }),
    ("a file that became a directory of another case", |r| {
        std::fs::remove_file(r.join("a")).unwrap();
        put(r, "A/new", "x\n");
    }),
    ("empty and ignored directories", |r| {
        std::fs::create_dir_all(r.join("empty/deeper")).unwrap();
        put(r, "ignored only/x.ignored", "x\n");
        put(r, "mixed/x.ignored", "x\n");
        put(r, "mixed/x", "x\n");
        put(r, "out/of/it", "x\n");
    }),
    ("an untracked directory that ignores some of itself", |r| {
        put(r, "new/file", "x\n");
        put(r, "new/.gitignore", "c\n");
        put(r, "new/er/c", "x\n");
        put(r, "dir/new/.gitignore", "c\n/d/\n");
        put(r, "dir/new/er/c", "x\n");
        put(r, "dir/new/d/e", "x\n");
        put(r, "itself/.gitignore", "*\n");
        put(r, "itself/file", "x\n");
    }),
    ("a tracked file in an ignored directory", |r| {
        put(r, "out/tracked", "x\n");
        git(r, &["add", "-f", "out/tracked"]);
        put(r, "out/new", "x\n");
    }),
    ("a file added without its content", |r| {
        put(r, "intended", "x\n");
        git(r, &["add", "-N", "intended"]);
        std::fs::remove_file(r.join("intended")).unwrap();
        put(r, "intended/new", "x\n");
    }),
    #[cfg(unix)]
    ("symlinks", |r| {
        let link = |to: &str, at: &str| std::os::unix::fs::symlink(to, r.join(at)).unwrap();
        std::fs::remove_file(r.join("a")).unwrap();
        link("dir", "a");
        std::fs::remove_dir_all(r.join("only")).unwrap();
        link("dir", "only");
        link("nowhere", "new");
        link("dir", "newdir");
    }),
    ("a submodule", |r| {
        let from = r.parent().unwrap().join("from");
        nested(&from);
        let allow = "protocol.file.allow=always";
        let from = from.to_str().unwrap();
        git(
            r,
            &["-c", allow, "submodule", "--quiet", "add", from, "sub"],
        );
        put(r, "sub/new", "x\n");
        put(r, "sub2", "x\n");
    }),
    ("submodules that say what to ignore", |r| {
        let from = r.parent().unwrap().join("from");
        nested(&from);
        let allow = "protocol.file.allow=always";
        let from = from.to_str().unwrap();
        for name in ["quiet", "loud", "odd name", "changed"] {
            git(r, &["-c", allow, "submodule", "--quiet", "add", from, name]);
            put(r, &format!("{name}/new"), "x\n");
        }
        git(
            r,
            &[
                "config",
                "-f",
                ".gitmodules",
                "submodule.quiet.ignore",
                "all",
            ],
        );
        git(r, &["config", "submodule.changed.ignore", "untracked"]);
        put(r, "changed/inside", "y\n");
    }),
    ("submodules ignored by config", |r| {
        let from = r.parent().unwrap().join("from");
        nested(&from);
        let allow = "protocol.file.allow=always";
        let from = from.to_str().unwrap();
        git(
            r,
            &["-c", allow, "submodule", "--quiet", "add", from, "sub"],
        );
        put(r, "sub/inside", "y\n");
        git(r, &["config", "diff.ignoreSubmodules", "dirty"]);
    }),
];

fn prepare(shape: fn(&Path)) -> Sandbox {
    Sandbox::with(|r| {
        for name in ["a", "dir/one", "dir/two", "only/one"] {
            put(r, name, "x\n");
        }
        put(r, ".gitignore", "*.ignored\n/out/\n");
        git(r, &["add", "-A"]);
        git(r, &["commit", "--quiet", "-m", "first"]);
        shape(r);
    })
}

/// What Cairn lists otherwise than git, for each way to show untracked files. `step` hears what
/// comes next.
fn differences(name: &str, shape: fn(&Path), step: impl Fn(String)) -> Vec<String> {
    step(format!("{name}: making it"));
    let sandbox = prepare(shape);
    let mut wrong = Vec::new();
    for show in ["normal", "all", "no"] {
        let step = |what: &str| step(format!("{name}, {show}: {what}"));
        step("asking git");
        git(
            &sandbox.repo,
            &["config", "status.showUntrackedFiles", show],
        );
        let expected = git_status(&sandbox.repo);
        let (unstaged, untracked) = lists(&sandbox.repo, step);
        if unstaged != expected.unstaged {
            let git = expected.unstaged;
            wrong.push(format!(
                "{name}, {show}: unstaged {unstaged:?}, git {git:?}"
            ));
        }
        if untracked.as_ref() != Ok(&expected.untracked) {
            let git = expected.untracked;
            wrong.push(format!("{name}, {show}: {untracked:?}, git {git:?}"));
        }
    }
    wrong
}

// A hang fails here and says where it is, rather than running into CI's limit without a word.
//
// Seen red: with `JobQueue`'s drop leaving `closing` unset, every worker is reported at "closing the
// service".
#[test]
fn every_shape_is_listed_as_git_status_lists_it() {
    let next = Arc::new(Mutex::new(SHAPES.iter()));
    let (steps, stepped) = mpsc::channel();
    // Not scoped threads, which would be waited for however stuck they are.
    let workers: Vec<_> = (0..4)
        .map(|worker| {
            let (next, steps) = (next.clone(), steps.clone());
            std::thread::spawn(move || {
                let step = |at: Option<String>| steps.send((worker, at)).unwrap_or_default();
                let mut wrong = Vec::new();
                loop {
                    let shape = next.lock().unwrap().next();
                    let Some((name, shape)) = shape else { break };
                    wrong.extend(differences(name, *shape, |at| step(Some(at))));
                }
                step(None);
                wrong
            })
        })
        .collect();
    drop(steps);
    let mut at = BTreeMap::new();
    loop {
        match stepped.recv_timeout(STUCK) {
            Ok((worker, Some(step))) => drop(at.insert(worker, step)),
            Ok((worker, None)) => drop(at.remove(&worker)),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                panic!("nothing has moved for {STUCK:?}. The workers are at: {at:#?}")
            }
        }
    }
    let wrong: Vec<String> = workers
        .into_iter()
        .flat_map(|worker| worker.join().expect("a shape's own failure is above"))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// A moved directory is one event that names only the tracked path.
//
// Seen red: with `replaced` answering false in `read_within`, `a/new` is never listed after the
// directory moves into place, and stays listed after it moves away.
#[test]
fn a_directory_moved_onto_a_tracked_file_and_away_again_is_followed() {
    for show in ["normal", "all"] {
        let mut sandbox = Sandbox::new(&[("a", "a\n"), ("dir/one", "one\n")]);
        assert_filesystem_events_available(&sandbox.repo);
        sandbox.git(&["config", "status.showUntrackedFiles", show]);
        let outside = sandbox.dir.path().join("outside");
        put(&outside, "new", "x\n");
        sandbox.status();

        for tracked in ["a", "dir/one"] {
            let at = sandbox.repo.join(tracked);
            std::fs::remove_file(&at).unwrap();
            sandbox.status();
            std::fs::rename(&outside, &at).unwrap();
            let status = sandbox.status();
            assert_eq!(status.untracked.is_empty(), show == "normal", "{status:?}");
            std::fs::rename(&at, &outside).unwrap();
            let status = sandbox.status();
            assert_eq!(status.untracked, [""; 0], "{status:?}");
            put(&sandbox.repo, tracked, "changed\n");
            sandbox.status();
        }
    }
}

/// On Windows a file being replaced can't be opened for a moment, and git reads nothing without its
/// config.
#[cfg(windows)]
#[test]
fn lists_that_met_the_config_being_replaced_are_read_again() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let mut sandbox = Sandbox::new(&[("a", "a\n")]);
    assert_filesystem_events_available(&sandbox.repo);
    sandbox.status();
    let alone = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(sandbox.repo.join(".git/config"))
        .unwrap();
    sandbox.put("a", "changed\n");
    let failed = |s: &Snapshot| matches!(s, Snapshot::Unstaged(list) if list.result.is_err());
    sandbox.seen.extend(sandbox.harness.drain_until(failed));
    drop(alone);
    // The change comes while `status` waits. Seen red: with `status` taking the failed read for the
    // last word.
    let repo = sandbox.repo.clone();
    let change = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        git(&repo, &["config", "cairn.test", "true"]);
    });
    assert_eq!(sandbox.status().unstaged, ["M a"]);
    change.join().unwrap();
}
