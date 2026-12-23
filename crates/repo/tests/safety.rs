//! What must never happen to a user's work, whatever they press and whatever the repository holds.

mod common;

use cairn_repo::{Intent, JobState, SwitchTarget};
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
