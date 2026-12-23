//! Clone and Init Intents: Jobs that need no open repository, and what they leave on disk.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{Intent, JobKind, JobSnapshot, JobState, Snapshot};
use common::network::{GitServer, Midway, Team, run, tip};
use common::{
    Harness, Release, Seen, current_branch, git, is_ended, job_of, slash, small_fixture,
    wait_for_file,
};

fn clone(url: &str, into: &Path) -> (Intent, JobKind) {
    let (url, into) = (url.to_owned(), into.to_owned());
    (
        Intent::Clone {
            url: url.clone(),
            into: into.clone(),
        },
        JobKind::Clone { url, into },
    )
}

fn cloned(url: &str, into: &Path) -> std::sync::Arc<JobSnapshot> {
    let (intent, kind) = clone(url, into);
    run(&Harness::start(), intent, &kind)
}

/// Everything under `directory`, by name.
fn entries(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A server that holds a clone of `big.git` back halfway through the pack, and the directory it
/// and the clones live in.
struct Half {
    dir: tempfile::TempDir,
    server: GitServer,
    release: PathBuf,
}

fn half(midway: impl FnOnce(PathBuf) -> Midway) -> Half {
    let dir = tempfile::tempdir().unwrap();
    git(
        dir.path(),
        &[
            "clone",
            "-q",
            "--bare",
            small_fixture().to_str().unwrap(),
            "big.git",
        ],
    );
    let release = dir.path().join("release");
    let server = GitServer::start_but(dir.path(), "", midway(release.clone()));
    Half {
        dir,
        server,
        release,
    }
}

impl Half {
    /// `big.git`'s URL with its credentials in it, and what a Snapshot shows of it.
    fn urls(&self) -> (String, String) {
        let shown = self.server.url("big.git");
        (shown.replace("://", "://octo:@"), shown)
    }
}

#[test]
fn a_clone_streams_progress_and_needs_no_open_repository() {
    let team = Team::new();
    let into = team.dir.path().join("new folder/über/repo");
    let url = slash(&team.remote);
    let (intent, kind) = clone(&url, &into);
    let harness = Harness::start();
    harness.service.send(intent);
    let seen = harness.drain_until(|s| job_of(s).is_some_and(|j| is_ended(j)));

    let job = seen.iter().rev().find_map(job_of).unwrap();
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_eq!((&job.kind, &job.workdir), (&kind, &into));
    // Comes only with --progress, because stderr isn't a terminal.
    assert!(job.output.contains("Receiving objects") || job.output.contains("done."));
    assert_eq!(
        tip(&into, "refs/heads/main"),
        team.on_remote("refs/heads/main")
    );
    // It opened nothing.
    assert!(
        seen.iter().all(|s| matches!(s, Snapshot::Job(_))),
        "{seen:?}"
    );
}

#[test]
fn a_clone_that_fails_leaves_nothing_it_made_and_everything_else() {
    let team = Team::new();
    let dir = team.dir.path();
    let before = entries(dir);

    // Neither the directory nor the two above it. Seen red when Cairn leaves those it made.
    let job = cloned(&slash(&dir.join("nowhere.git")), &dir.join("a/b/repo"));
    let JobState::Done(Err(error)) = &job.state else {
        panic!("{job:?}");
    };
    assert!(error.contains("fatal: "), "{error}");
    assert_eq!(entries(dir), before);

    // One that was there stays.
    std::fs::create_dir(dir.join("mine")).unwrap();
    cloned(&slash(&dir.join("nowhere.git")), &dir.join("mine/repo"));
    assert_eq!(entries(&dir.join("mine")), Vec::<String>::new());

    // Nor does Cairn touch one with something in it, which git refuses.
    std::fs::write(dir.join("mine/notes.txt"), "keep").unwrap();
    let job = cloned(&slash(&team.remote), &dir.join("mine"));
    let JobState::Done(Err(error)) = &job.state else {
        panic!("{job:?}");
    };
    assert!(
        error.contains("already exists and is not an empty directory"),
        "{error}"
    );
    assert_eq!(entries(&dir.join("mine")), ["notes.txt"]);
}

#[test]
fn a_clone_cut_off_halfway_leaves_nothing() {
    let half = half(|_| Midway::HangUp);
    let into = half.dir.path().join("clones/repo");
    let (url, shown) = half.urls();
    let (intent, _) = clone(&url, &into);
    let (_, kind) = clone(&shown, &into);

    let job = run(&Harness::start(), intent, &kind);

    assert!(matches!(job.state, JobState::Done(Err(_))), "{job:?}");
    // It got as far as the pack.
    assert!(job.output.contains("Receiving objects"), "{}", job.output);
    assert_eq!(entries(half.dir.path()), ["big.git"]);
}

#[test]
fn a_stopped_clone_leaves_nothing_and_an_empty_directory_empty() {
    let half = half(Midway::Wait);
    let harness = Harness::start();
    let _release = Release(&half.release);
    let empty = half.dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let (url, shown) = half.urls();

    for into in [half.dir.path().join("clones/repo"), empty.clone()] {
        let (intent, _) = clone(&url, &into);
        let (_, kind) = clone(&shown, &into);
        harness.service.send(intent);
        let mut seen = Seen::default();
        seen.until(&harness, |s| {
            s.job(&kind)
                .is_some_and(|j| j.output.contains("Receiving objects"))
        });
        // The control: there is something to remove.
        wait_for_file(&into.join(".git/objects/pack"));

        harness
            .service
            .send(Intent::Stop(seen.job(&kind).unwrap().id));
        seen.until(&harness, |s| s.job(&kind).is_some_and(|j| is_ended(j)));

        let job = seen.job(&kind).unwrap();
        assert_eq!(job.state, JobState::Stopped, "{job:?}");
        // Seen red without the removal, on Windows, where git is killed outright.
        assert_eq!(entries(half.dir.path()), ["big.git", "empty"], "{into:?}");
        assert_eq!(entries(&empty), Vec::<String>::new());
    }
}

#[test]
fn a_quit_stops_a_clone_and_waits_for_it_to_be_removed() {
    let half = half(Midway::Wait);
    let harness = Harness::start();
    let _release = Release(&half.release);
    let into = half.dir.path().join("repo");
    let (url, shown) = half.urls();
    let (intent, _) = clone(&url, &into);
    let (_, kind) = clone(&shown, &into);
    harness.service.send(intent);
    let mut seen = Seen::default();
    seen.until(&harness, |s| {
        s.job(&kind)
            .is_some_and(|j| j.output.contains("Receiving objects"))
    });

    harness.service.send(Intent::Quit);
    // Seen red without the guard: no Job starts any more, and this one's Snapshot would come before the Quit.
    let (late, late_kind) = clone(&shown, &half.dir.path().join("late"));
    harness.service.send(late);
    seen.until(&harness, |s| {
        s.all.iter().any(|s| matches!(s, Snapshot::Quit))
    });

    assert_eq!(seen.job(&kind).unwrap().state, JobState::Stopped);
    assert!(seen.job(&late_kind).is_none());
    assert_eq!(entries(half.dir.path()), ["big.git"]);
}

#[test]
fn init_makes_a_repository_on_the_users_default_branch() {
    let dir = tempfile::tempdir().unwrap();
    git(
        dir.path(),
        &["config", "--global", "init.defaultBranch", "trunk"],
    );
    let path = dir.path().join("new folder/-repo");
    let harness = Harness::start();
    let init = || {
        let kind = JobKind::Init { path: path.clone() };
        run(&harness, Intent::Init(path.clone()), &kind)
    };

    let job = init();
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_eq!(job.workdir, path);
    assert_eq!(current_branch(&path), "refs/heads/trunk");

    // Again, it changes nothing.
    git(&path, &["symbolic-ref", "HEAD", "refs/heads/mine"]);
    let job = init();
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_eq!(current_branch(&path), "refs/heads/mine");

    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let kind = JobKind::Init {
        path: file.join("repo"),
    };
    let job = run(&harness, Intent::Init(file.join("repo")), &kind);
    assert!(
        matches!(&job.state, JobState::Done(Err(error)) if error.contains("fatal: ")),
        "{job:?}"
    );
}
