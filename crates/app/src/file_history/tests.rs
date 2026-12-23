//! A file's history in the real window, with the real Repo service and git behind it.

use std::path::{Path, PathBuf};

use cairn_repo::{DiffSource, FileHistoryRequest, Oid, RepoPath};
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};

use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit};

fn commit(repo: &Path, message: &str) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "--quiet", "-m", message]);
}

/// `new name.txt`, which was `file.txt` until the third of four commits, and has another line
/// since each of the others.
fn renamed(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "renamed");
    std::fs::write(repo.join("file.txt"), "one\ntwo\n").unwrap();
    commit(&repo, "add two");
    git(&repo, &["mv", "file.txt", "new name.txt"]);
    commit(&repo, "move it");
    std::fs::write(repo.join("new name.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(repo.join("other.txt"), "other\n").unwrap();
    commit(&repo, "add three");
    repo
}

fn id(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

fn history_of(app: &mut App, path: &str, from: Option<Oid>) {
    let path = RepoPath::new(path);
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.selection.update(cx, |selection, cx| {
            selection.open_history(FileHistoryRequest { path, from }, cx);
        });
    });
}

impl App<'_> {
    fn sees(&mut self, selector: &str) {
        self.until(&format!("{selector} is drawn"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    fn type_keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        self.draw();
    }

    fn right_click(&mut self, selector: &str) {
        let position = self.bounds(selector).expect(selector).center();
        let (button, modifiers) = (MouseButton::Right, Modifiers::default());
        self.cx.simulate_event(MouseDownEvent {
            position,
            modifiers,
            button,
            click_count: 1,
            first_mouse: false,
        });
        self.cx.simulate_event(MouseUpEvent {
            position,
            modifiers,
            button,
            click_count: 1,
        });
        self.cx.run_until_parked();
        self.draw();
    }

    /// The path and source of the diff that is open.
    fn version(&mut self) -> Option<(String, DiffSource)> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let file = workspace.selection.read(cx).file()?;
            Some((file.path.to_string(), file.source.clone()))
        })
    }

    fn selected(&mut self) -> Selected {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.selection.read(cx).selected().clone()
        })
    }
}

#[gpui::test]
fn the_arrow_keys_walk_a_file_back_through_its_rename(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = renamed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.sees("graph-subject:add three");
    // From a commit's file, as its menu and its keys do.
    app.click("graph-subject:add three");
    app.sees("commit-files:new name.txt");
    app.click("commit-files:new name.txt");
    app.sees("diff-counts:+1-0");
    app.type_keys("secondary-alt-h");

    app.sees("history:count:4 commits");
    app.sees("history:counts:+1-0");
    assert!(app.shown("history:renamed:file.txt"));
    let at = |rev| DiffSource::Commit(id(&repo, rev));
    assert_eq!(app.version(), Some(("new name.txt".into(), at("HEAD"))));

    // Seen red: with the path asked for instead of the version's own, the last two have no diff.
    app.type_keys("down down");
    assert_eq!(app.version(), Some(("file.txt".into(), at("HEAD~2"))));
    app.sees("diff-counts:+1-0");
    assert_eq!(app.selected(), Selected::Commit(id(&repo, "HEAD~2")));
    app.sees("details:author:Cairn Test");
    app.type_keys("end");
    assert_eq!(app.version(), Some(("file.txt".into(), at("HEAD~3"))));

    // Out of it, back to the diff it was opened from, and then to the graph.
    app.type_keys("escape");
    assert_eq!(app.version(), Some(("new name.txt".into(), at("HEAD"))));
    assert!(!app.shown("history"));
    assert_eq!(app.selected(), Selected::Commit(id(&repo, "HEAD")));
    app.type_keys("escape");
    assert!(app.shown("graph"));
}

#[gpui::test]
fn a_version_is_restored_after_a_yes_and_what_it_replaced_comes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = renamed(dir.path());
    let file = repo.join("new name.txt");
    std::fs::write(&file, "mine\n").unwrap();
    let mut app = open(cx, Some(&repo));
    app.sees("graph-changes:1 unstaged");
    history_of(&mut app, "new name.txt", None);
    app.sees("history:row:1");

    app.right_click("history:row:1");
    // Show in graph, Blame, and then it.
    app.type_keys("down down down enter");
    app.sees("dialog:note:Its changes that aren't committed will be overwritten.");
    // Enter is on the safe button.
    app.type_keys("enter");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");
    app.click("dialog:cancel");
    app.until("the dialog is gone", |app| {
        app.draw();
        !app.shown("dialog:submit")
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");

    app.right_click("history:row:1");
    app.type_keys("down down down enter");
    app.sees("dialog:submit");
    app.click("dialog:submit");
    app.until("it is restored", |_| {
        std::fs::read_to_string(&file).is_ok_and(|text| text == "one\ntwo\n")
    });
    app.sees("undo:undo");
    app.click("undo:undo");
    app.until("it is back", |_| {
        std::fs::read_to_string(&file).is_ok_and(|text| text == "mine\n")
    });
}

#[gpui::test]
fn a_history_up_to_a_commit_can_go_on_to_head(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = renamed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.sees("graph-subject:add three");
    history_of(&mut app, "new name.txt", Some(id(&repo, "HEAD~1")));
    app.sees("history:count:3 commits");
    app.type_keys("down");
    let kept = app.version();

    // Seen red: with `chosen` always false for a history just opened, it jumps to the newest.
    app.click("history:from-head");
    app.sees("history:count:4 commits");
    assert_eq!(app.version(), kept);
}

#[gpui::test]
fn a_file_no_commit_has_says_so(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = renamed(dir.path());
    std::fs::write(repo.join("added.txt"), "").unwrap();
    git(&repo, &["add", "added.txt"]);
    let mut app = open(cx, Some(&repo));
    app.sees("graph-changes:1 staged");
    history_of(&mut app, "added.txt", None);
    app.sees("history:empty");
    app.type_keys("down escape");
    assert!(app.shown("graph"));
}
