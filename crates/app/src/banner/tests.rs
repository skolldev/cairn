//! The in-progress strip in the real window, over a repository where a real merge or rebase
//! stopped at a conflict.

use std::path::{Path, PathBuf};

use cairn_repo::{JobKind, JobState, LocalWrite};
use cairn_write::{Git, Invocation, JobClass};
use gpui::TestAppContext;

use crate::testing::{App, git, hermetic, open, repo_with_commit};

/// A repository where git `command` with `other` stopped at a conflict in `file.txt`, on `main`.
fn conflicted(dir: &Path, command: &str) -> PathBuf {
    let repo = repo_with_commit(dir, "copy");
    git(&repo, &["switch", "--quiet", "-c", "other"]);
    std::fs::write(repo.join("file.txt"), "theirs\n").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "theirs"]);
    git(&repo, &["switch", "--quiet", "main"]);
    std::fs::write(repo.join("file.txt"), "ours\n").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "ours"]);
    // It fails, which is the point.
    let stopped = Invocation::new(JobClass::LocalWrite, &repo).args([
        "-c",
        "user.name=Cairn Test",
        "-c",
        "user.email=test@cairn.invalid",
        command,
        "other",
    ]);
    let stopped = Git::shared().unwrap().run(&stopped).unwrap();
    assert!(!stopped.status.success(), "it didn't conflict");
    repo
}

impl App<'_> {
    fn asked_for(&mut self, wanted: &LocalWrite) -> bool {
        self.jobs_seen()
            .iter()
            .any(|(kind, _)| matches!(kind, JobKind::Write(write) if write == wanted))
    }

    fn stopped_with_a_conflict(&mut self) {
        self.until("the strip shows and the conflict is counted", |app| {
            app.draw();
            let counted = app.workspace.read_with(app.cx, |workspace, cx| {
                workspace.repo.read(cx).conflicts() == 1
            });
            counted && app.shown("in-progress")
        });
    }

    fn strip_goes(&mut self) {
        self.until("nothing is in progress any more", |app| {
            app.draw();
            !app.shown("in-progress")
        });
    }
}

#[gpui::test]
fn a_conflict_blocks_continue_and_abort_asks_before_it_throws_work_away(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = conflicted(dir.path(), "merge");
    let mut app = open(cx, Some(&repo));
    app.stopped_with_a_conflict();
    assert!(
        !app.shown("in-progress:skip"),
        "a merge has no step to skip"
    );
    app.click("in-progress:continue");

    app.click("in-progress:abort");
    // Seen red: `abort` without its question.
    let asked = app.cx.update(gpui_component::WindowExt::has_active_dialog);
    assert!(asked, "aborted without asking");
    assert!(!app.asked_for(&LocalWrite::Abort));

    // As the dialog's button does. The marker too: Local write Jobs run in order, so a Continue
    // the click sent would come first.
    app.workspace.read_with(app.cx, |workspace, _| {
        workspace.operations.write(LocalWrite::Abort);
    });
    app.strip_goes();
    // Seen red: a Continue that ignores the conflicts.
    assert!(!app.asked_for(&LocalWrite::Continue { message: None }));
    assert_eq!(
        std::fs::read_to_string(repo.join("file.txt"))
            .unwrap()
            .trim_end(),
        "ours"
    );
}

#[gpui::test]
fn a_resolved_rebase_goes_on_to_its_end(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = conflicted(dir.path(), "rebase");
    // The Job commits as the user, whom the test's own git only names on its command line.
    git(&repo, &["config", "user.name", "Cairn Test"]);
    git(&repo, &["config", "user.email", "test@cairn.invalid"]);
    let mut app = open(cx, Some(&repo));
    app.stopped_with_a_conflict();
    assert!(app.shown("in-progress:skip"));

    std::fs::write(repo.join("file.txt"), "both\n").unwrap();
    git(&repo, &["add", "file.txt"]);
    app.until("the conflict is gone", |app| {
        app.draw();
        app.workspace
            .read_with(app.cx, |w, cx| w.repo.read(cx).conflicts() == 0)
    });
    app.click("in-progress:continue");
    app.strip_goes();
    app.until("the Continue is done", |app| {
        app.jobs_seen()
            .iter()
            .any(|(_, state)| *state == JobState::Done(Ok(())))
    });
    assert_eq!(
        git(&repo, &["log", "--format=%s", "-2"]),
        "ours\ntheirs\n",
        "rebased onto the other side"
    );
}
