//! The repository's worktrees: listed as they come, go and switch, and made and removed.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{Intent, JobState, LocalWrite, Oid, RefName, RepoState, Worktree, WorktreeHead};
use common::sandbox::{Sandbox, Session};
use common::{assert_filesystem_events_available, git};

fn add(path: &Path, head: WorktreeHead) -> LocalWrite {
    LocalWrite::AddWorktree {
        path: path.to_owned(),
        head,
    }
}

fn remove(path: &Path, force: bool) -> LocalWrite {
    LocalWrite::RemoveWorktree {
        path: path.to_owned(),
        force,
    }
}

/// The directory names, each with its branch.
fn shown(state: &RepoState) -> Vec<(String, Option<&str>)> {
    let name = |path: &PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
    let each = state.worktrees.iter();
    each.map(|w| (name(&w.path), w.branch.as_ref().map(RefName::short)))
        .collect()
}

fn named<'s>(state: &'s RepoState, name: &str) -> &'s Worktree {
    let mut all = state.worktrees.iter();
    all.find(|w| w.path.file_name().unwrap() == name).unwrap()
}

#[test]
fn worktrees_are_made_listed_and_removed() {
    let sandbox = Sandbox::diverged();
    let mut session = Session::open(&sandbox.repo);
    let state = session.state_where("a state", |_| true);
    assert_eq!(state.worktrees, [], "the only one");

    let dir = sandbox.dir.path();
    let (existing, new, detached) = (dir.join("ex isting"), dir.join("new"), dir.join("detached"));
    let one = sandbox.id("main~1");
    session.succeeds(add(&existing, WorktreeHead::Branch("topic".to_owned())));
    session.succeeds(add(
        &new,
        WorktreeHead::New {
            name: "feature/x".to_owned(),
            at: Some("topic".to_owned()),
        },
    ));
    session.succeeds(add(&detached, WorktreeHead::Detached(one.clone())));
    // While git makes one, its HEAD names no commit yet.
    let state = session.state_where("all four", |s| {
        s.worktrees.len() == 4 && s.worktrees.iter().all(|w| w.head.is_some())
    });
    let mut all = shown(&state);
    all[1..].sort();
    let expected = [
        ("repo", Some("main")),
        ("detached", None),
        ("ex isting", Some("topic")),
        ("new", Some("feature/x")),
    ];
    assert_eq!(
        all,
        expected.map(|(name, branch)| (name.to_owned(), branch))
    );
    let main = &state.worktrees[0];
    assert!(main.is_main && main.is_current && !main.is_bare);
    let head = |name: &str| named(&state, name).head.clone();
    assert_eq!(head("detached"), Some(one));
    assert_eq!(head("new"), Some(sandbox.id("topic")));

    // git refuses to switch to a branch checked out elsewhere, which is told beforehand.
    let elsewhere = |branch: &str| {
        let branch = RefName::new(format!("refs/heads/{branch}"));
        state.checked_out_elsewhere(&branch).is_some()
    };
    assert_eq!((elsewhere("topic"), elsewhere("main")), (true, false));
    let job = session.send(Intent::Switch("topic".to_owned()));
    assert!(matches!(job.state, JobState::Done(Err(_))), "{job:?}");
    let error = session.fails(add(
        &dir.join("more"),
        WorktreeHead::Branch("topic".to_owned()),
    ));
    assert!(error.contains("already"), "{error}");
    let error = session.fails(add(&new, WorktreeHead::Detached(sandbox.id("main"))));
    assert!(error.contains("already exists"), "{error}");

    // One with something in it to lose is removed only by force.
    std::fs::write(existing.join("notes.txt"), "keep\n").unwrap();
    let job = session.write(remove(&existing, false));
    assert_eq!(job.dirty_worktree(), Some(existing.as_path()), "{job:?}");
    assert!(existing.join("notes.txt").exists());
    let job = session.write(remove(&dir.join("nowhere"), false));
    assert!(matches!(job.state, JobState::Done(Err(_))) && job.dirty_worktree().is_none());
    session.succeeds(remove(&existing, true));
    session.succeeds(remove(&new, false));
    assert!(!existing.exists() && !new.exists());
    let state = session.state_where("the other two", |s| s.worktrees.len() == 2);
    assert_eq!(shown(&state)[1].0, "detached");
    assert_eq!(
        sandbox.git(&["branch", "--list", "topic"]).trim_start(),
        "topic"
    );
    let error = session.fails(remove(&sandbox.repo, true));
    assert!(error.contains("the worktree that is open"), "{error}");
}

#[test]
fn a_locked_worktree_stays_and_one_that_is_gone_is_pruned() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    let new = |name: &str| WorktreeHead::New {
        name: name.to_owned(),
        at: None,
    };
    let dir = sandbox.dir.path();
    let (kept, gone) = (dir.join("kept"), dir.join("gone"));
    session.succeeds(add(&kept, new("kept")));
    session.succeeds(add(&gone, new("gone")));
    session.succeeds(LocalWrite::LockWorktree {
        path: kept.clone(),
        reason: "on a stick, \"mostly\"".to_owned(),
    });
    // The reason too: git makes the file before it writes to it.
    session.state_where("the lock", |s| {
        s.worktrees.len() == 3
            && named(s, "kept").locked.as_deref() == Some("on a stick, \"mostly\"")
    });
    let error = session.fails(remove(&kept, false));
    assert!(error.contains("locked"), "{error}");

    std::fs::remove_dir_all(&kept).unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    session
        .harness
        .service
        .send(Intent::Open(sandbox.repo.clone()));
    let state = session.state_where("the one that is gone", |s| {
        named(s, "gone").prunable.is_some()
    });
    assert_eq!(named(&state, "kept").prunable, None);
    session.succeeds(LocalWrite::PruneWorktrees);
    let state = session.state_where("two", |s| s.worktrees.len() == 2);
    assert_eq!(named(&state, "kept").path.file_name(), kept.file_name());
    session.succeeds(LocalWrite::UnlockWorktree(kept));
    session.succeeds(LocalWrite::PruneWorktrees);
    session.state_where("only this one", |s| s.worktrees.is_empty());
}

// What the terminal does in one worktree shows in the window that has another open.
#[test]
fn what_the_terminal_does_in_another_worktree_shows() {
    let sandbox = Sandbox::diverged();
    assert_filesystem_events_available(&sandbox.repo);
    // Made beforehand, so that a switch writes only the HEAD of its own worktree.
    for branch in ["other", "moved"] {
        sandbox.git(&["branch", branch]);
    }
    let mut session = Session::open(&sandbox.repo);
    let linked = sandbox.dir.path().join("linked");
    let path = linked.to_str().unwrap();
    sandbox.git(&["worktree", "add", "--quiet", path, "topic"]);
    let on = |branch: &'static str| {
        move |s: &RepoState| {
            let branch = RefName::new(format!("refs/heads/{branch}"));
            s.checked_out_elsewhere(&branch).is_some()
        }
    };
    session.state_where("the worktree", on("topic"));
    git(&linked, &["switch", "--quiet", "other"]);
    session.state_where("its switch", on("other"));
    sandbox.git(&["worktree", "lock", path]);
    session.state_where("the lock", |s| {
        named(s, "linked").locked.as_deref() == Some("")
    });
    sandbox.git(&["worktree", "unlock", path]);
    session.state_where("no lock", |s| named(s, "linked").locked.is_none());

    // And the other way round, the main one from the linked one.
    let mut inside = Session::open(&linked);
    let state = inside.state_where("the main one", on("main"));
    assert!(!state.worktrees[0].is_current && state.worktrees[1].is_current);
    sandbox.git(&["switch", "--quiet", "moved"]);
    inside.state_where("the main one's switch", on("moved"));
    drop(inside);

    sandbox.git(&["worktree", "remove", path]);
    session.state_where("its end", |s| s.worktrees.is_empty());
}

// The pinned gix is built without SHA-256, so git itself answers there.
#[test]
fn worktrees_of_a_bare_repository_are_listed_with_it() {
    for format in ["sha1", "sha256"] {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("bare.git");
        let path = |path: &Path| path.to_str().unwrap().to_owned();
        let format = format!("--object-format={format}");
        git(
            dir.path(),
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                &format,
                &path(&bare),
            ],
        );
        let tree = git(&bare, &["hash-object", "-w", "-t", "tree", "--stdin"]);
        let first = git(&bare, &["commit-tree", tree.trim(), "-m", "first"]);
        git(&bare, &["update-ref", "refs/heads/main", first.trim()]);
        let linked = dir.path().join("linked");
        git(
            &bare,
            &["worktree", "add", "--quiet", &path(&linked), "main"],
        );
        let state = Session::open(&linked).state_where("both", |s| s.worktrees.len() == 2);
        assert!(state.worktrees[0].is_bare && state.worktrees[0].head.is_none());
        assert_eq!(state.worktrees[1].head, Some(Oid::from_hex(first.trim())));
        assert!(state.worktrees[1].is_current);
    }
}
