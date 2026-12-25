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
    stops_at_a_conflict(&repo, command);
    repo
}

/// git `command` with `other`, which fails, and that is the point.
fn stops_at_a_conflict(repo: &Path, command: &str) {
    // Without a name git refuses a merge before it begins, where it can't guess one.
    let stopped = Invocation::new(JobClass::LocalWrite, repo).args([
        "-c",
        "user.name=Cairn Test",
        "-c",
        "user.email=test@cairn.invalid",
        command,
        "other",
    ]);
    let stopped = Git::shared().unwrap().run(&stopped).unwrap();
    let said = String::from_utf8_lossy(&stopped.stdout);
    assert!(said.contains("CONFLICT"), "it didn't conflict: {said}");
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

/// Without its lists the window can't tell that there is nothing to lose.
#[gpui::test]
fn abort_asks_when_the_changes_could_not_be_read(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = conflicted(dir.path(), "merge");
    // The other file can't be compared, and so neither can any.
    std::fs::write(repo.join("broken.txt"), "one\n").unwrap();
    git(&repo, &["add", "broken.txt"]);
    git(&repo, &["config", "filter.broken.clean", "exit 1"]);
    git(&repo, &["config", "filter.broken.required", "true"]);
    std::fs::write(
        repo.join(".git/info/attributes"),
        "broken.txt filter=broken\n",
    )
    .unwrap();
    std::fs::write(repo.join("broken.txt"), "two\n").unwrap();
    let mut app = open(cx, Some(&repo));
    app.until("the strip and git's error show", |app| {
        app.draw();
        app.shown("in-progress") && app.shown("unread:unstaged")
    });

    app.click("in-progress:abort");
    // Seen red: changes that weren't read were taken for none, and the merge was gone.
    let asked = app.cx.update(gpui_component::WindowExt::has_active_dialog);
    assert!(asked, "aborted without asking");
    assert!(!app.asked_for(&LocalWrite::Abort));
}

#[gpui::test]
fn a_double_click_skips_one_step_of_a_rebase(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = conflicted(dir.path(), "rebase");
    let mut app = open(cx, Some(&repo));
    app.stopped_with_a_conflict();

    app.double_click("in-progress:skip");
    app.strip_goes();
    let skips = app.jobs_seen().into_iter();
    let skips = skips.filter(|(kind, _)| *kind == JobKind::Write(LocalWrite::Skip));
    // Seen red: both clicks skipped, and the second one the step after.
    assert_eq!(skips.count(), 1);
}

#[gpui::test]
fn the_strip_comes_up_only_for_what_begins_while_the_window_looks_on(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = conflicted(dir.path(), "merge");
    let mut app = open(cx, Some(&repo));
    app.stopped_with_a_conflict();
    let began = |app: &mut App| {
        app.workspace.read_with(app.cx, |workspace, cx| {
            workspace.jobs.read(cx).stopped_midway_at().is_some()
        })
    };
    // Seen red: the first reading of the repository taken for news.
    assert!(!began(&mut app));

    git(&repo, &["merge", "--abort"]);
    app.strip_goes();
    stops_at_a_conflict(&repo, "merge");
    app.stopped_with_a_conflict();
    assert!(began(&mut app));
}
