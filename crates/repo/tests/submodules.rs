//! Submodules: what is checked out in each, updating them as a Network Job, and Git LFS.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Once;

use cairn_repo::{Checkout, Intent, JobKind, JobState, Lfs, LocalWrite, Oid, Snapshot, Submodule};
use common::sandbox::{Sandbox, Session, paths};
use common::{assert_filesystem_events_available, git, git_output};

/// git refuses to clone a submodule from a path unless told otherwise, and only the user's own
/// config reaches the git that clones.
fn allow_paths(at: &Path) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        git(at, &["config", "--global", "protocol.file.allow", "always"]);
        git(at, &["config", "--global", "user.name", "Cairn Test"]);
        git(
            at,
            &["config", "--global", "user.email", "test@cairn.invalid"],
        );
    });
}

/// A repository `outer` with the submodules `lib` and `deep/er x`, each a clone of `inner`, which
/// has a submodule `leaf` of its own; and a clone of `outer` that has checked out none of them.
struct Nested {
    outer: Sandbox,
    clone: PathBuf,
    inner: Sandbox,
    _leaf: Sandbox,
}

fn nested() -> Nested {
    let leaf = Sandbox::new();
    allow_paths(&leaf.repo);
    let inner = Sandbox::new();
    let url = |sandbox: &Sandbox| common::slash(&sandbox.repo);
    inner.git(&["submodule", "--quiet", "add", &url(&leaf), "leaf"]);
    inner.git(&["commit", "--quiet", "-m", "leaf"]);
    let outer = Sandbox::new();
    outer.git(&["submodule", "--quiet", "add", &url(&inner), "lib"]);
    outer.git(&[
        "submodule",
        "--quiet",
        "add",
        "--name",
        "other",
        &url(&inner),
        "deep/er x",
    ]);
    outer.git(&["commit", "--quiet", "-m", "submodules"]);
    let clone = outer.dir.path().join("clone");
    git(
        &outer.repo,
        &["clone", "--quiet", ".", clone.to_str().unwrap()],
    );
    Nested {
        outer,
        clone,
        inner,
        _leaf: leaf,
    }
}

/// Waits until the newest list of submodules is one `done` accepts.
fn shows(session: &mut Session, what: &str, done: impl Fn(&[Submodule]) -> bool) -> Vec<Submodule> {
    session.until(what, |seen| {
        let newest = seen.all.iter().rev().find_map(|s| match s {
            Snapshot::Submodules(list) => list.result.as_ref().ok(),
            _ => None,
        })?;
        done(newest).then(|| newest.clone())
    })
}

fn update(paths: Vec<cairn_repo::RepoPath>, recursive: bool) -> (Intent, JobKind) {
    (
        Intent::UpdateSubmodules {
            paths: paths.clone(),
            recursive,
        },
        JobKind::UpdateSubmodules { paths, recursive },
    )
}

#[test]
fn submodules_are_checked_out_one_by_one_or_all_with_theirs() {
    let Nested { clone, inner, .. } = &nested();
    let mut session = Session::open(clone);
    session.harness.service.send(Intent::ShowSubmodules(true));
    let recorded = inner.id("HEAD");
    let listed = shows(&mut session, "both", |list| list.len() == 2);
    let expected = |name: &str, path: &str| Submodule {
        name: name.to_owned(),
        path: cairn_repo::RepoPath::new(path),
        url: Some(common::slash(&inner.repo)),
        recorded: Some(recorded.clone()),
        checkout: None,
    };
    assert_eq!(
        listed,
        [expected("other", "deep/er x"), expected("lib", "lib")]
    );

    let (intent, kind) = update(paths(&["deep/er x"]), false);
    let job = session.send(intent);
    assert_eq!(
        (&job.kind, &job.state),
        (&kind, &JobState::Done(Ok(()))),
        "{job:?}"
    );
    assert!(!job.kind.is_local_write());
    let clean = Checkout {
        at: Some(recorded),
        changed: false,
        untracked: false,
    };
    // A read while git still writes its files has some of them missing.
    let listed = shows(&mut session, "one", |list| {
        list[0].checkout.as_ref() == Some(&clean)
    });
    assert!(!listed[0].has_moved() && listed[1].checkout.is_none());
    assert!(clone.join("deep/er x/file.txt").exists());
    assert!(!clone.join("deep/er x/leaf/file.txt").exists());

    let job = session.send(update(Vec::new(), true).0);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    shows(&mut session, "all", |list| {
        list.iter().all(|s| s.checkout.as_ref() == Some(&clean))
    });
    assert!(clone.join("lib/leaf/file.txt").exists());
}

// git as the oracle for the letters, on every step.
#[test]
fn what_changes_in_a_submodule_is_followed() {
    let Nested { outer, .. } = &nested();
    assert_filesystem_events_available(&outer.repo);
    let mut session = Session::open(&outer.repo);
    session.harness.service.send(Intent::ShowSubmodules(true));
    let lib = outer.repo.join("lib");
    let recorded = outer.git(&["rev-parse", ":lib"]);
    let mut is = |what: &str, moved: bool, changed: bool, untracked: bool| {
        let head = git(&lib, &["rev-parse", "HEAD"]).trim().to_owned();
        let status = outer.git(&[
            "status",
            "--porcelain=v2",
            "--ignore-submodules=none",
            "lib",
        ]);
        let letter = |on: bool, letter: char| if on { letter } else { '.' };
        let field = [
            letter(moved, 'C'),
            letter(changed, 'M'),
            letter(untracked, 'U'),
        ];
        let field: String = std::iter::once('S').chain(field).collect();
        assert_eq!(status.is_empty(), field == "S...", "{what}: {status}");
        assert!(
            status.is_empty() || status.contains(&field),
            "{what}: {status}"
        );
        let listed = shows(&mut session, what, |list| {
            let lib = list.iter().find(|s| s.name == "lib").unwrap();
            let checkout = lib.checkout.as_ref().unwrap();
            checkout.at.as_ref() == Some(&Oid::from_hex(&*head))
                && (checkout.changed, checkout.untracked) == (changed, untracked)
        });
        let lib = listed.iter().find(|s| s.name == "lib").unwrap();
        assert_eq!(lib.has_moved(), moved, "{what}");
        assert_eq!(lib.recorded, Some(Oid::from_hex(&*recorded)));
    };
    is("nothing yet", false, false, false);
    std::fs::write(lib.join("new"), "x\n").unwrap();
    is("an untracked file", false, false, true);
    std::fs::write(lib.join("file.txt"), "changed\n").unwrap();
    is("a changed one too", false, true, true);
    git(&lib, &["add", "--all"]);
    git(&lib, &["commit", "--quiet", "-m", "in the submodule"]);
    is("a commit", true, false, false);
    // No file changes here, only the submodule's own HEAD: seen red without `modules/` in
    // `classify_path`.
    git(&lib, &["commit", "--quiet", "--allow-empty", "-m", "empty"]);
    is("another", true, false, false);
    git(&lib, &["switch", "--quiet", "--detach", "HEAD~2"]);
    is("back at the one recorded", false, false, false);

    // Taken out of the repository, it is no submodule any more.
    outer.git(&["rm", "--quiet", "-f", "lib"]);
    shows(&mut session, "only the other", |list| list.len() == 1);
}

#[test]
fn a_moved_url_is_synced_and_an_update_that_fails_says_so() {
    let Nested { clone, .. } = &nested();
    let mut session = Session::open(clone);
    session.harness.service.send(Intent::ShowSubmodules(true));
    let job = session.send(update(paths(&["lib"]), false).0);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");

    let gone = "https://ada:s3cret@127.0.0.1:1/r.git";
    for name in ["lib", "other"] {
        let key = format!("submodule.{name}.url");
        git(clone, &["config", "--file=.gitmodules", &key, gone]);
    }
    session.succeeds(LocalWrite::SyncSubmodules { recursive: true });
    assert_eq!(
        git(&clone.join("lib"), &["remote", "get-url", "origin"]).trim(),
        gone
    );
    let listed = shows(&mut session, "the new URL", |list| {
        list[1]
            .url
            .as_deref()
            .is_some_and(|url| url.contains("127.0.0.1"))
    });
    assert_eq!(listed[1].url.as_deref(), Some("https://127.0.0.1:1/r.git"));

    let job = session.send(update(paths(&["deep/er x"]), false).0);
    let JobState::Done(Err(error)) = &job.state else {
        panic!("{job:?}");
    };
    assert!(error.contains("deep/er x"), "{error}");
    // git names the URL it couldn't clone, sign-in and all.
    for snapshot in &session.seen.all {
        assert!(!format!("{snapshot:?}").contains("s3cret"), "{snapshot:?}");
    }
}

#[test]
fn lfs_is_told_of_where_it_is_used_and_whether_it_works() {
    let sandbox = Sandbox::new();
    assert_filesystem_events_available(&sandbox.repo);
    let mut session = Session::open(&sandbox.repo);
    assert_eq!(session.state_where("a state", |_| true).lfs, None);
    let installed = git_output(&sandbox.repo, &["lfs", "version"])
        .status
        .success();
    let attributes = "# *.zip filter=lfs\n*.bin filter=lfs diff=lfs merge=lfs -text\n";
    sandbox.commit(".gitattributes", "# *.zip filter=lfs\n", "a comment");
    sandbox.commit(".gitattributes", attributes, "use LFS");
    let expected = if installed {
        Lfs::NotSetUp
    } else {
        Lfs::Missing
    };
    session.state_where("LFS", |s| s.lfs == Some(expected));

    // An alias answers where there is no such program.
    sandbox.git(&["config", "alias.lfs", "!true"]);
    session.state_where("installed", |s| s.lfs == Some(Lfs::NotSetUp));
    sandbox.git(&["config", "filter.lfs.process", "git-lfs filter-process"]);
    session.state_where("set up", |s| s.lfs == Some(Lfs::Ready));
}
