//! The in-progress strip in the real window, over a repository with a real conflict. What git is
//! in the middle of is put in the model by hand: the Repo service doesn't read it yet.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_repo::{InProgress, JobKind, LocalWrite, RepoState, SlotSnapshot};
use cairn_write::{Git, Invocation, JobClass};
use gpui::TestAppContext;

use crate::testing::{App, git, hermetic, open, repo_with_commit};

/// A repository whose merge of `other` into `main` stopped at a conflict in `file.txt`.
fn conflicted(dir: &Path) -> PathBuf {
    let repo = repo_with_commit(dir, "copy");
    git(&repo, &["switch", "--quiet", "-c", "other"]);
    std::fs::write(repo.join("file.txt"), "theirs\n").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "theirs"]);
    git(&repo, &["switch", "--quiet", "main"]);
    std::fs::write(repo.join("file.txt"), "ours\n").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "ours"]);
    // It fails, which is the point.
    let merge = Invocation::new(JobClass::LocalWrite, &repo).args([
        "-c",
        "user.name=Cairn Test",
        "-c",
        "user.email=test@cairn.invalid",
        "merge",
        "other",
    ]);
    let merged = Git::shared().unwrap().run(&merge).unwrap();
    assert!(!merged.status.success(), "the merge didn't conflict");
    repo
}

impl App<'_> {
    fn in_the_middle_of(&mut self, operation: InProgress) {
        self.workspace.update(self.cx, |workspace, cx| {
            workspace.repo.update(cx, |repo, cx| {
                let state = SlotSnapshot {
                    generation: repo.generation().expect("refs were read"),
                    workdir: repo.workdir().unwrap().to_owned(),
                    result: Ok(RepoState {
                        in_progress: Some(operation),
                        ..RepoState::default()
                    }),
                    span: tracing::Span::none(),
                };
                repo.set_state(Arc::new(state), cx);
            });
        });
        self.draw();
    }

    fn asked_for(&mut self, wanted: &LocalWrite) -> bool {
        self.jobs_seen()
            .iter()
            .any(|(kind, _)| matches!(kind, JobKind::Write(write) if write == wanted))
    }
}

#[gpui::test]
fn a_conflict_blocks_continue_and_abort_asks_before_it_throws_work_away(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = conflicted(dir.path());
    let mut app = open(cx, Some(&repo));
    app.until("the conflict is counted and the state read", |app| {
        app.workspace.read_with(app.cx, |workspace, cx| {
            let repo = workspace.repo.read(cx);
            repo.conflicts() == 1 && repo.state().is_some() && repo.refs().is_some()
        })
    });
    assert!(!app.shown("in-progress"));

    app.in_the_middle_of(InProgress::Merge);
    assert!(app.shown("in-progress"));
    assert!(
        !app.shown("in-progress:skip"),
        "a merge has no step to skip"
    );
    app.click("in-progress:continue");

    app.click("in-progress:abort");
    // Seen red: `abort` without its question.
    let asked = app
        .cx
        .update(|window, cx| gpui_component::WindowExt::has_active_dialog(window, cx));
    assert!(asked, "aborted without asking");
    assert!(!app.asked_for(&LocalWrite::Abort));

    // The marker: Local write Jobs run in order, so a Continue the click sent would come first.
    app.workspace.read_with(app.cx, |workspace, _| {
        workspace.operations.write(LocalWrite::Abort);
    });
    app.until("the Abort is seen", |app| app.asked_for(&LocalWrite::Abort));
    // Seen red: a Continue that ignores the conflicts.
    assert!(!app.asked_for(&LocalWrite::Continue { message: None }));
}
