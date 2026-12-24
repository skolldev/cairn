//! A file's blame in the real window, with the real Repo service and git behind it.

use std::path::{Path, PathBuf};

use cairn_repo::{BlameRequest, DiffSource, Oid, RepoPath};
use gpui::TestAppContext;

use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit};

fn commit(repo: &Path, lines: &[String], message: &str) {
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    git(repo, &["commit", "--quiet", "-am", message]);
}

/// A file of 200 lines, whose line 120 "make it better" changed, after "start with ten more" put
/// ten lines above everything.
fn changed(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "changed");
    let mut lines: Vec<String> = (1..=190).map(|line| format!("line {line}\n")).collect();
    commit(&repo, &lines, "write it");
    lines[109] = "a better line\n".to_owned();
    let more = (1..=10).map(|line| format!("more {line}\n"));
    // The two in one commit, so that the line was elsewhere before it.
    lines = more.chain(lines).collect();
    commit(&repo, &lines, "make it better");
    repo
}

fn id(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

impl App<'_> {
    fn waits_for(&mut self, selector: &str) {
        self.until(&format!("{selector} is drawn"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    fn strokes(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        self.draw();
    }

    fn blame(&mut self, at: Option<Oid>, line: Option<usize>) {
        self.waits_for("graph-row:1");
        let request = BlameRequest {
            path: RepoPath::new("file.txt"),
            at,
            ignore_whitespace: false,
        };
        self.workspace.update(self.cx, |workspace, cx| {
            workspace.selection.update(cx, |selection, cx| {
                selection.open_blame(request, line, cx);
            });
        });
    }

    /// The text of the line the keyboard is on, and how far below the top of the view it is.
    fn current_line(&mut self) -> (String, f64) {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let blame = workspace.blame.read(cx);
            let text = blame.text.read(cx);
            let line = text.cursor_line().expect("a line");
            let lines = &blame.blame().expect("a blame").lines;
            let shown = String::from_utf8_lossy(&lines[line]).into_owned();
            (shown, text.top_of(line))
        })
    }

    fn whose(&mut self) -> Selected {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.selection.read(cx).selected().clone()
        })
    }
}

#[gpui::test]
fn blaming_before_a_change_keeps_the_line_in_place_and_comes_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.blame(Some(id(&repo, "HEAD")), Some(119));
    app.waits_for("blame:119:make it better");
    let (line, y) = app.current_line();
    assert_eq!(line, "a better line");

    app.strokes("b");
    app.waits_for(&format!("blame:at:{}", id(&repo, "HEAD~1").short(7)));
    app.waits_for("blame:0:write it");
    // Ten lines further up in the file, and in the same place on screen. Seen red: without
    // `Landing::find`, it is "line 120".
    assert_eq!(app.current_line(), ("line 110".to_owned(), y));

    app.strokes("j j");
    app.click("blame:crumb:0");
    app.waits_for("blame:119:make it better");
    assert_eq!(app.current_line(), (line, y));

    // Forward is the older version again, where it was left.
    app.strokes("alt-left");
    app.waits_for("blame:0:write it");
    assert_eq!(app.current_line().0, "line 112");
    app.strokes("escape");
    assert!(app.shown("graph"));
}

#[gpui::test]
fn a_click_shows_the_commit_and_leaves_the_file_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let text = std::fs::read_to_string(repo.join("file.txt")).unwrap();
    std::fs::write(repo.join("file.txt"), format!("mine\n{text}")).unwrap();
    let mut app = open(cx, Some(&repo));
    app.blame(None, None);
    app.waits_for("blame:0:uncommitted");
    app.waits_for("blame:1:make it better");

    // Nothing to show for a line that isn't committed.
    app.click("blame:0:uncommitted");
    assert_eq!(app.whose(), Selected::WorkingTree);
    app.click("blame:1:make it better");
    assert_eq!(app.whose(), Selected::Commit(id(&repo, "HEAD")));
    app.waits_for("details:author:Cairn Test");
    assert!(app.shown("blame"));

    // On to the other lines of the same commit, and to its details from there by key.
    app.strokes("n");
    assert_eq!(app.current_line().0, "a better line");
    app.strokes("j enter");
    assert_eq!(app.whose(), Selected::Commit(id(&repo, "HEAD~1")));
}

#[gpui::test]
fn a_saved_file_is_blamed_again_where_the_user_is(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.blame(None, Some(119));
    app.waits_for("blame:119:make it better");
    let before = app.current_line();
    let text = std::fs::read_to_string(repo.join("file.txt")).unwrap();
    std::fs::write(repo.join("file.txt"), text + "mine\n").unwrap();
    app.until("the new line is there", |app| {
        app.draw();
        app.workspace.read_with(app.cx, |workspace, cx| {
            let blame = workspace.blame.read(cx);
            blame.blame().is_some_and(|blame| blame.lines.len() == 201)
        })
    });
    assert_eq!(app.current_line(), before);
}

#[gpui::test]
fn the_blame_of_an_open_diff_starts_at_its_line_and_copies_text(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.waits_for("graph-row:1");
    let source = DiffSource::Commit(id(&repo, "HEAD"));
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.selection.update(cx, |selection, cx| {
            selection.open_file(source, RepoPath::new("file.txt"), None, cx);
        });
    });
    app.waits_for("diff-counts:+11-1");
    app.click("diff-next");
    // Seen red, here and below: the button sending its action to what has the focus.
    app.click_unfocused("diff-blame");
    app.waits_for("blame:119:make it better");
    app.strokes("j");
    // The removed line comes first in the diff, where the better one is in the file.
    let (line, _) = app.current_line();
    app.strokes("secondary-c");
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(format!("{line}\n")));
    assert_eq!(line, "line 111");
    app.click_unfocused("blame-history");
    app.waits_for("history");
}

#[gpui::test]
fn the_history_button_of_a_diff_works_whatever_has_the_focus(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.waits_for("graph-row:1");
    let source = DiffSource::Commit(id(&repo, "HEAD"));
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.selection.update(cx, |selection, cx| {
            selection.open_file(source, RepoPath::new("file.txt"), None, cx);
        });
    });
    app.waits_for("diff-counts:+11-1");
    // Seen red: the button sending its action to what has the focus.
    app.click_unfocused("diff-history");
    app.waits_for("history");
}

#[gpui::test]
fn a_file_without_lines_says_why(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "odd");
    std::fs::write(repo.join("file.txt"), b"\0\x01\x02").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "binary"]);
    let mut app = open(cx, Some(&repo));
    app.blame(None, None);
    app.waits_for("blame:state:Binary file");
    app.strokes("escape");
    app.blame(Some(Oid::from_hex("0".repeat(39) + "1")), None);
    app.waits_for("blame:state:This file couldn't be blamed");
}
