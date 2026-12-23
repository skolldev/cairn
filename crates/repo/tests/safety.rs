//! What must never happen to a user's work, whatever they press and whatever the repository holds.

mod common;

use std::time::Duration;

use cairn_repo::{Intent, JobState, LocalWrite, Oid, ResetMode, Snapshot, SwitchTarget};
use common::Harness;
use common::writing::Sandbox;

/// `tracked` is a directory now, with a file git has never seen in it, and a change to `edited`
/// keeps git from switching to `other`.
fn directory_in_a_files_place() -> Sandbox {
    let s = Sandbox::new(&[("tracked", "1\n"), ("edited", "1\n")]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    s.put("edited", "other\n");
    s.git(&["commit", "--quiet", "-am", "other"]);
    s.git(&["switch", "--quiet", "main"]);
    s.put("edited", "mine\n");
    std::fs::remove_file(s.repo.join("tracked")).unwrap();
    s.put("tracked/precious", "never added\n");
    s
}

/// `git stash push` removes the directory without a word, and stashes no copy.
#[test]
fn a_stash_and_switch_never_deletes_untracked_files_it_was_not_told_to_stash() {
    let mut s = directory_in_a_files_place();
    let to = SwitchTarget::Branch("other".to_owned());
    let job = s.send(Intent::StashAndSwitch {
        to: to.clone(),
        untracked: false,
    });
    // Seen red: without the check, the stash went ahead and `precious` was gone for good.
    assert_eq!(s.read("tracked/precious"), "never added\n");
    let JobState::Done(Err(error)) = &job.state else {
        panic!("it should have failed: {job:?}");
    };
    assert!(error.contains("tracked/"), "{error}");
    assert_eq!(s.git(&["stash", "list"]), "");

    // Told to, it stashes them.
    s.send(Intent::StashAndSwitch {
        to,
        untracked: true,
    });
    let kept = s.git(&["show", "stash@{0}^3:tracked/precious"]);
    assert_eq!(kept, "never added\n");
}

/// git replaces both without a word, and `git status` never called them changes.
#[test]
fn a_hard_reset_gives_back_the_untracked_files_it_replaces() {
    let mut s = Sandbox::new(&[("a", "1\n"), ("dir", "1\n")]);
    let first = s.git(&["rev-parse", "HEAD"]).trim().to_owned();
    s.put("notes", "committed\n");
    s.put(".gitignore", "secrets\n");
    s.put("secrets", "committed\n");
    s.git(&["add", "-A", "-f"]);
    s.git(&["commit", "--quiet", "-m", "notes"]);
    let notes = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    s.git(&["reset", "--quiet", "--hard", &first]);
    s.put(".git/info/exclude", "secrets\n");
    s.put("notes", "never committed\n");
    s.put("secrets", "ignored\n");
    std::fs::remove_file(s.repo.join("dir")).unwrap();
    s.put("dir/precious", "in a file's place\n");

    let job = s.done(LocalWrite::Reset {
        to: notes,
        mode: ResetMode::Hard,
    });
    assert_eq!(s.read("notes"), "committed\n");
    assert_eq!(s.read("dir"), "1\n");
    // Seen red: without the copy, git replaced all three and nothing named them again.
    let Some(Intent::Write(LocalWrite::RestoreDiscarded(copy))) = job.restore_discarded() else {
        panic!("nothing was offered back: {}", job.output);
    };
    let kept = |name: &str| s.git(&["show", &format!("{copy}:{name}")]);
    assert_eq!(kept("notes"), "never committed\n");
    assert_eq!(kept("secrets"), "ignored\n");
    assert_eq!(kept("dir/precious"), "in a file's place\n");

    // The directory is in the way of nothing that can come back in place.
    std::fs::remove_file(s.repo.join("dir")).unwrap();
    s.done(LocalWrite::RestoreDiscarded(copy.clone()));
    assert_eq!(s.read("notes"), "never committed\n");
    assert_eq!(s.read("dir/precious"), "in a file's place\n");
}

#[test]
fn a_hard_reset_with_nothing_untracked_in_its_way_offers_nothing_back() {
    let mut s = Sandbox::new(&[("a", "1\n"), ("gone", "1\n")]);
    s.put("a", "2\n");
    s.put("new", "stays\n");
    std::fs::remove_file(s.repo.join("gone")).unwrap();
    let to = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    let job = s.done(LocalWrite::Reset {
        to,
        mode: ResetMode::Hard,
    });
    assert!(job.restore_discarded().is_none(), "{}", job.output);
    assert_eq!((s.read("a"), s.read("gone")), ("1\n".into(), "1\n".into()));
    assert_eq!(s.read("new"), "stays\n");
}

/// Two repositories often have files of the same names. A list of the first one's, taken for the
/// second one's, would have the user stage and discard there what they saw here.
#[test]
fn nothing_read_from_the_repository_before_an_open_comes_after_it() {
    let one = Sandbox::new(&[("a", "1\n")]);
    let two = Sandbox::new(&[("a", "1\n")]);
    one.put("a", "2\n");
    let harness = Harness::start();
    // Long enough for every read of `one` to have been published, and nothing drains them.
    harness.service.send(Intent::Open(one.repo.clone()));
    std::thread::sleep(Duration::from_secs(1));
    harness.service.send(Intent::Open(two.repo.clone()));
    let seen = harness.drain_until(|s| matches!(s, Snapshot::Graph(g) if g.workdir == two.repo));
    let mut seen = [seen, harness.service.drain()].concat();
    seen.retain(|s| match s {
        Snapshot::Refs(s) => s.workdir != two.repo,
        Snapshot::Staged(s) | Snapshot::Unstaged(s) => s.workdir != two.repo,
        Snapshot::Untracked(s) => s.workdir != two.repo,
        Snapshot::State(s) => s.workdir != two.repo,
        Snapshot::Graph(s) => s.workdir != two.repo,
        Snapshot::Counts(s) => s.workdir != two.repo,
        _ => true,
    });
    // Seen red: without `Outbox::opened`, all six Slots answered for `one`.
    assert!(seen.is_empty(), "{seen:?}");
}
