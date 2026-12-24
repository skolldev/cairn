//! Going back and forward through what the real window showed.

use std::path::Path;
use std::time::Duration;

use cairn_repo::{DiffSource, FileHistoryRequest, Oid, RepoPath};
use gpui::{Modifiers, MouseButton, MouseDownEvent, NavigationDirection, TestAppContext};

use super::Selected;
use crate::testing::{App, git, open, repo_with_commit};

fn id(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

impl App<'_> {
    fn awaits(&mut self, selector: &str) {
        self.until(&format!("{selector} is drawn"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    fn keyed(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        self.draw();
    }

    /// What is selected, and what is open: its diff, its history, both or neither.
    fn place(&mut self) -> (Selected, Option<DiffSource>, bool) {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let selection = workspace.selection.read(cx);
            (
                selection.selected().clone(),
                selection.file().map(|file| file.source.clone()),
                selection.history().is_some(),
            )
        })
    }

    fn stay(&mut self) {
        self.cx.executor().advance_clock(Duration::from_secs(1));
    }
}

#[gpui::test]
fn back_and_forward_go_through_graph_diff_and_history(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "places");
    for n in 1..=4 {
        std::fs::write(repo.join("file.txt"), format!("{n}\n")).unwrap();
        git(&repo, &["commit", "--quiet", "-am", &format!("commit {n}")]);
    }
    let mut app = open(cx, Some(&repo));
    app.awaits("graph-subject:commit 4");
    let start = app.place();
    app.stay();
    app.click("graph-subject:commit 4");
    app.awaits("commit-files:file.txt");
    app.stay();
    // Held down, the key passes through commits no one stopped at.
    app.keyed("down down down");
    let graph = app.place();
    assert_eq!(graph.0, Selected::Commit(id(&repo, "HEAD~3")));
    // Until then the files are the last commit's, and a click on one opens nothing.
    app.awaits(&format!("details:id:{}", id(&repo, "HEAD~3")));
    app.click("commit-files:file.txt");
    let diff = app.place();
    app.keyed("secondary-alt-h");
    app.awaits("history:count:2 commits");
    let history = app.place();
    assert!(history.2);

    app.keyed("alt-left");
    assert_eq!(app.place(), diff);
    app.awaits("diff");
    app.keyed("alt-left");
    assert_eq!(app.place(), graph);
    app.keyed("alt-left");
    // Seen red: with every step kept, this is only one commit back.
    assert_eq!(app.place().0, Selected::Commit(id(&repo, "HEAD")));
    app.keyed("alt-left alt-left");
    assert_eq!(app.place(), start);

    let press = |app: &mut App, direction| {
        let position = app.bounds("graph").unwrap().center();
        app.cx.simulate_event(MouseDownEvent {
            position,
            modifiers: Modifiers::default(),
            button: MouseButton::Navigate(direction),
            click_count: 1,
            first_mouse: false,
        });
        app.cx.run_until_parked();
        app.draw();
    };
    press(&mut app, NavigationDirection::Forward);
    press(&mut app, NavigationDirection::Forward);
    assert_eq!(app.place(), graph);
    press(&mut app, NavigationDirection::Back);
    assert_eq!(app.place().0, Selected::Commit(id(&repo, "HEAD")));

    // From here on it is another way, and there is no forward.
    app.stay();
    app.keyed("down alt-right");
    assert_eq!(app.place().0, Selected::Commit(id(&repo, "HEAD~1")));
}

#[gpui::test]
fn the_keyboard_is_never_left_in_a_page_that_is_gone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "places");
    std::fs::write(repo.join("file.txt"), "two\n").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "second"]);
    let mut app = open(cx, Some(&repo));
    app.awaits("graph-subject:second");
    app.click("graph-subject:second");
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.selection.update(cx, |selection, cx| {
            let path = RepoPath::new("file.txt");
            selection.open_history(FileHistoryRequest { path, from: None }, cx);
        });
    });
    app.awaits("history:row:1");
    app.keyed("escape");
    app.keyed("down");
    assert_eq!(
        app.place(),
        (Selected::Commit(id(&repo, "HEAD~1")), None, false)
    );
}
