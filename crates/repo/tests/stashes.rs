//! Stashing, through Intents, with git's own `status` and stash list as the oracle.

mod common;

use cairn_repo::{LocalWrite, Oid, RepoPath, StashRef};
use common::writing::{Sandbox, paths};

fn push(untracked: bool, paths: Vec<RepoPath>) -> LocalWrite {
    LocalWrite::StashPush {
        message: None,
        untracked,
        paths,
    }
}

fn stash(s: &Sandbox, index: usize) -> StashRef {
    let target = s.git(&["rev-parse", &format!("stash@{{{index}}}")]);
    StashRef {
        index,
        target: Oid::from_hex(target.trim()),
    }
}

fn apply(stash: StashRef) -> LocalWrite {
    LocalWrite::StashApply { stash, pop: false }
}

fn pop(stash: StashRef) -> LocalWrite {
    LocalWrite::StashApply { stash, pop: true }
}

fn count(s: &Sandbox) -> usize {
    s.git(&["stash", "list"]).lines().count()
}

/// A staged change, an unstaged one and an untracked file.
fn dirty() -> Sandbox {
    let s = Sandbox::new(&[("staged", "1\n"), ("unstaged", "1\n")]);
    s.put("staged", "2\n");
    s.git(&["add", "staged"]);
    s.put("unstaged", "2\n");
    s.put("new", "x\n");
    s
}

#[test]
fn a_stash_popped_comes_back_with_what_was_staged_staged() {
    let mut s = dirty();
    let before = s.status();
    let job = s.done(LocalWrite::StashPush {
        message: Some("-m \"odd\"".to_owned()),
        untracked: true,
        paths: Vec::new(),
    });
    assert!(job.output.contains("Saved working directory"), "{job:?}");
    let status = s.status();
    assert_eq!((status.staged.len(), status.unstaged.len()), (0, 0));
    assert_eq!(status.untracked, [""; 0]);
    assert_eq!(
        s.git(&["stash", "list", "--format=%gs"]),
        "On main: -m \"odd\"\n"
    );

    s.done(apply(stash(&s, 0)));
    // Seen red: without `--index` the staged change comes back unstaged.
    assert_eq!(s.status(), before);
    assert_eq!(count(&s), 1, "applying keeps it");
    s.git(&["reset", "--hard", "--quiet"]);
    s.git(&["clean", "-fdq"]);
    s.done(pop(stash(&s, 0)));
    assert_eq!(s.status(), before);
    assert_eq!(count(&s), 0);
}

#[test]
fn only_the_named_files_are_stashed() {
    let mut s = Sandbox::new(&[("[ab]", "1\n"), ("a", "1\n")]);
    s.put("[ab]", "2\n");
    s.put("a", "2\n");
    s.put("new one", "x\n");
    s.put("new two", "x\n");
    s.done(push(true, paths(["[ab]", "new one"])));
    let status = s.status();
    assert_eq!(status.unstaged, ["M a"]);
    assert_eq!(status.untracked, ["new two"]);
    s.done(pop(stash(&s, 0)));
    assert_eq!(s.read("[ab]"), "2\n");
    assert_eq!(s.read("new one"), "x\n");

    let error = s.fails(push(false, paths(["new one"])));
    assert!(error.contains("Did you forget to 'git add'?"), "{error}");
}

#[test]
fn stashing_nothing_shows_what_git_says_about_it() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    let job = s.done(push(true, Vec::new()));
    assert_eq!(job.output, "No local changes to save\n");
    assert_eq!(count(&s), 0);
}

#[test]
fn a_stash_whose_index_no_longer_fits_comes_back_unstaged() {
    let mut s = Sandbox::new(&[("file", "1\n2\n3\n4\n5\n6\n7\n8\n9\n"), ("other", "1\n")]);
    s.put("file", "one\n2\n3\n4\n5\n6\n7\n8\n9\n");
    s.git(&["add", "file"]);
    // Staged one way and changed on, so that its two sides differ.
    s.put("file", "one\n2\n3\n4\n5\n6\n7\n8\nnine\n");
    s.done(push(false, Vec::new()));
    // The same change at the top, committed: the staged part no longer applies. The other
    // file keeps git from seeing that the whole index is as it was stashed.
    s.put("file", "one\n2\n3\n4\n5\n6\n7\n8\n9\n");
    s.put("other", "2\n");
    s.git(&["commit", "--quiet", "-am", "the same"]);
    // Seen red: without the second try, git's `conflicts in index. Try without --index.`
    s.done(pop(stash(&s, 0)));
    assert_eq!(s.read("file"), "one\n2\n3\n4\n5\n6\n7\n8\nnine\n");
    let status = s.status();
    assert_eq!(status.unstaged, ["M file"]);
    assert_eq!(status.staged, [""; 0]);
    assert_eq!(count(&s), 0);
}

#[test]
fn a_conflict_on_pop_fails_the_job_and_keeps_the_stash() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "stashed\n");
    s.done(push(false, Vec::new()));
    s.put("file", "committed\n");
    s.git(&["commit", "--quiet", "-am", "in the way"]);
    let error = s.fails(pop(stash(&s, 0)));
    assert!(error.contains("CONFLICT (content)"), "{error}");
    assert!(error.contains("The stash entry is kept"), "{error}");
    assert_eq!(count(&s), 1);
    assert_eq!(s.status().unstaged, ["U file"]);
}

#[test]
fn a_stash_that_would_overwrite_local_changes_changes_nothing() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "stashed\n");
    s.done(push(false, Vec::new()));
    s.put("file", "local\n");
    let error = s.fails(pop(stash(&s, 0)));
    assert!(error.contains("would be overwritten by merge"), "{error}");
    assert_eq!(s.read("file"), "local\n");
    assert_eq!(count(&s), 1);
}

#[test]
fn a_stash_whose_place_was_taken_is_left_alone() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    for content in ["first\n", "second\n"] {
        s.put("file", content);
        s.done(push(false, Vec::new()));
    }
    let (second, first) = (stash(&s, 0), stash(&s, 1));
    // As `git stash drop` in a terminal: the first is at 0 now, and nothing is at 1.
    s.git(&["stash", "drop", "--quiet"]);
    for stale in [second, first.clone()] {
        for write in [
            LocalWrite::StashDrop(stale.clone()),
            apply(stale.clone()),
            pop(stale),
        ] {
            let error = s.fails(write);
            assert!(error.contains("Nothing was done."), "{error}");
        }
    }
    assert_eq!(s.read("file"), "1\n");
    assert_eq!(count(&s), 1);
    s.done(LocalWrite::StashDrop(StashRef { index: 0, ..first }));
    assert_eq!(count(&s), 0);
}

#[test]
fn stashing_never_deletes_untracked_files_it_was_told_to_leave() {
    let mut s = Sandbox::new(&[("was file", "1\n"), ("other", "1\n")]);
    std::fs::remove_file(s.repo.join("was file")).unwrap();
    s.put("was file/precious", "x\n");
    s.put("other", "2\n");
    // Seen red: git's own stash deletes `was file/precious` and stashes no copy.
    let error = s.fails(push(false, Vec::new()));
    assert!(error.contains("  was file/\n"), "{error}");
    assert_eq!(s.read("was file/precious"), "x\n");
    assert_eq!(count(&s), 0);

    s.done(push(false, paths(["other"])));
    assert_eq!(s.read("was file/precious"), "x\n");
    s.done(push(true, Vec::new()));
    assert_eq!(s.read("was file"), "1\n");
    s.git(&["cat-file", "-e", "stash@{0}^3:was file/precious"]);
}
