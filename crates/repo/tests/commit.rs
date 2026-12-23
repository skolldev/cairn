//! Committing, through Intents, with the commit git made as the oracle.

mod common;

use cairn_repo::{CommitRequest, JobState, LocalWrite, Snapshot};
use common::writing::{Sandbox, paths};
use common::{git_output, job_of, slash, wait_for_release};

fn commit(message: &str) -> LocalWrite {
    LocalWrite::Commit(request(message))
}

fn request(message: &str) -> CommitRequest {
    CommitRequest {
        message: message.to_owned(),
        ..CommitRequest::default()
    }
}

/// One committed file, with another change to it staged.
fn with_a_staged_change() -> Sandbox {
    let s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "2\n");
    s.git(&["add", "-A"]);
    s
}

fn head_message(s: &Sandbox) -> String {
    s.git(&["log", "-1", "--format=%B"]).trim_end().to_owned()
}

#[test]
fn a_message_arrives_as_typed_with_its_lines_that_start_with_a_hash() {
    let mut s = with_a_staged_change();
    // Seen red: with this in the user's config and no `--cleanup`, both `#` lines are gone.
    s.git(&["config", "commit.cleanup", "strip"]);
    // Would label the UTF-8 message as something else.
    s.git(&["config", "i18n.commitEncoding", "ISO-8859-1"]);
    let message = "#123 Fix \"it\" -- g\u{fc}nstig \u{1f980} $HOME %PATH%\n\n\
                   # Not a comment\n  indented\n\n#124 too";
    s.done(commit(&format!("\n{message}\n\n\n")));
    assert_eq!(head_message(&s), message);
    assert_eq!(s.git(&["log", "-1", "--format=%e"]).trim(), "");
    assert_eq!(s.git(&["show", "HEAD:file"]), "2\n");

    // The refs and the status follow.
    let head = s.git(&["rev-parse", "HEAD"]);
    let status = s.status();
    assert_eq!((status.staged.len(), status.unstaged.len()), (0, 0));
    let shown = |s: &Snapshot| {
        matches!(s, Snapshot::Refs(r) if r.result.as_ref().is_ok_and(|refs| {
            refs.local.iter().any(|b| b.target.as_str() == head.trim())
        }))
    };
    if !s.seen.iter().any(shown) {
        s.harness.drain_until(shown);
    }
}

#[test]
fn the_first_commit_and_one_on_a_detached_head_work() {
    let mut s = Sandbox::unborn();
    s.put("file", "1\n");
    s.done(LocalWrite::StageAll);
    s.done(commit("first"));
    assert_eq!(s.git(&["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    s.git(&["switch", "--quiet", "--detach"]);
    s.put("file", "2\n");
    s.done(LocalWrite::Stage(paths(["file"])));
    s.done(commit("second"));
    assert_eq!(s.git(&["rev-list", "--count", "HEAD"]).trim(), "2");
    assert_eq!(s.git(&["rev-list", "--count", "main"]).trim(), "1");
}

#[test]
fn amending_replaces_the_commit_and_signing_off_adds_the_line_once() {
    let mut s = with_a_staged_change();
    let sign_off = |amend| {
        LocalWrite::Commit(CommitRequest {
            amend,
            sign_off: true,
            ..request("Subject\n\nBody")
        })
    };
    s.done(sign_off(false));
    let parent = s.git(&["rev-parse", "HEAD^"]);
    s.put("file", "3\n");
    s.done(LocalWrite::StageAll);
    s.done(sign_off(true));
    assert_eq!(s.git(&["rev-parse", "HEAD^"]), parent);
    assert_eq!(s.git(&["show", "HEAD:file"]), "3\n");
    assert_eq!(
        head_message(&s),
        "Subject\n\nBody\n\nSigned-off-by: Cairn Test <test@cairn.invalid>"
    );
}

#[test]
fn nothing_staged_and_an_empty_message_fail_in_gits_words() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "2\n");
    let error = s.fails(commit("message"));
    assert!(error.contains("no changes added to commit"), "{error}");
    s.done(LocalWrite::StageAll);
    for empty in ["", " \n\t\n"] {
        assert_eq!(
            s.fails(commit(empty)),
            "Aborting commit due to empty commit message.\n"
        );
    }
    assert_eq!(s.git(&["rev-list", "--count", "HEAD"]).trim(), "1");
    assert_eq!(s.status().staged, ["M file"]);
}

#[test]
fn hooks_run_as_in_a_terminal_and_their_output_shows_while_they_do() {
    let s = with_a_staged_change();
    let release = s.dir.path().join("release");
    s.hook(
        "pre-commit",
        &format!("echo checking\n{}", wait_for_release(&release)),
    );
    s.hook("prepare-commit-msg", "echo \"prepared as $2\" >> \"$1\"");
    s.harness
        .service
        .send(cairn_repo::Intent::Write(commit("typed")));
    {
        let _release = common::Release(&release);
        s.harness.drain_until_releasing(&release, |s| {
            job_of(s).is_some_and(|j| {
                j.state == JobState::Running && j.progress.as_deref() == Some("checking")
            })
        });
    }
    let job = common::wait_for_done(&s.harness);
    assert_eq!(job.state, JobState::Done(Ok(())));
    assert_eq!(head_message(&s), "typed\nprepared as message");
}

#[test]
fn a_refusing_hook_keeps_the_commit_from_being_made_unless_hooks_are_skipped() {
    let mut s = with_a_staged_change();
    s.hook("commit-msg", "echo \"bad subject: $(cat \"$1\")\"\nexit 1");
    assert_eq!(s.fails(commit("nope")), "bad subject: nope\n");
    assert_eq!(head_message(&s), "first");
    s.done(LocalWrite::Commit(CommitRequest {
        no_verify: true,
        ..request("nope")
    }));
    assert_eq!(head_message(&s), "nope");
}

#[test]
fn a_file_a_hook_changes_and_stages_shows_as_git_has_it() {
    let mut s = with_a_staged_change();
    s.hook(
        "pre-commit",
        "echo formatted > file\ngit add file\necho made > new",
    );
    s.done(commit("second"));
    assert_eq!(s.git(&["show", "HEAD:file"]), "formatted\n");
    assert_eq!(s.status().untracked, ["new"]);
}

#[test]
fn committing_ends_a_merge_once_its_conflicts_are_staged() {
    let mut s = Sandbox::new(&[("file", "base\n")]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    s.put("file", "theirs\n");
    s.git(&["commit", "--quiet", "-am", "theirs"]);
    s.git(&["switch", "--quiet", "main"]);
    s.put("file", "ours\n");
    s.git(&["commit", "--quiet", "-am", "ours"]);
    assert!(!git_output(&s.repo, &["merge", "other"]).status.success());

    let error = s.fails(commit("too soon"));
    assert!(error.contains("you have unmerged files"), "{error}");
    s.put("file", "both\n");
    s.done(LocalWrite::Stage(paths(["file"])));
    s.done(commit("Merge other"));
    assert_eq!(
        s.git(&["rev-parse", "HEAD^2"]),
        s.git(&["rev-parse", "other"])
    );
    assert!(!s.exists(".git/MERGE_HEAD"));
}

/// A signing program stands in for `gpg`, which has no answer to a Prompt either: it finds an
/// empty stdin and nothing to ask on.
#[test]
fn commits_are_signed_as_configured_and_a_signer_with_no_answer_fails_the_commit() {
    let mut s = with_a_staged_change();
    let signer = s.dir.path().join("signer.sh");
    std::fs::write(
        &signer,
        "#!/bin/sh\ncat > /dev/null\nread -r answer || { echo 'no passphrase given' >&2; exit 2; }\n",
    )
    .unwrap();
    common::make_executable(&signer);
    s.git(&["config", "commit.gpgSign", "true"]);
    s.git(&["config", "gpg.program", &slash(&signer)]);
    let error = s.fails(commit("signed"));
    assert!(error.contains("gpg failed to sign the data"), "{error}");
    assert_eq!(head_message(&s), "first");

    std::fs::write(
        &signer,
        "#!/bin/sh\ncat > /dev/null\necho '[GNUPG:] SIG_CREATED ' >&2\n\
         echo '-----BEGIN PGP SIGNATURE-----'\necho made-up\necho '-----END PGP SIGNATURE-----'\n",
    )
    .unwrap();
    s.done(commit("signed"));
    assert!(s.git(&["cat-file", "commit", "HEAD"]).contains("made-up"));
}
