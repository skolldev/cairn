//! The selected commit in the real window, read by the real Repo service.

use std::path::PathBuf;
use std::time::Duration;

use cairn_repo::{DiffSource, Oid};
use gpui::{ScrollDelta, ScrollEvent, TestAppContext, point, px};

use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit};

/// `base`, and then a commit that adds, changes, renames and deletes a file.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "repo");
    std::fs::write(repo.join("gone.txt"), "gone\n").unwrap();
    std::fs::write(repo.join("old.txt"), "1\n2\n3\n4\n5\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "more"]);
    git(&repo, &["rm", "--quiet", "gone.txt"]);
    git(&repo, &["mv", "old.txt", "new.txt"]);
    std::fs::write(repo.join("file.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(repo.join("added.txt"), "added\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &[
            "commit",
            "--quiet",
            "--author=Grace Hopper <grace@example.com>",
            "-m",
            "Do four things",
            "-m",
            "All of them at once.",
        ],
    );
    git(&repo, &["tag", "v1"]);
    (dir, repo)
}

fn id(repo: &std::path::Path, rev: &str) -> String {
    git(repo, &["rev-parse", rev]).trim().to_owned()
}

impl App<'_> {
    fn select_commit(&mut self, id: &str) {
        let id = Oid::from_hex(id);
        self.workspace.update(self.cx, |workspace, cx| {
            workspace.selection.update(cx, |selection, cx| {
                selection.select(Selected::Commit(id), cx);
            });
        });
    }

    fn until_drawn(&mut self, selector: &str) {
        self.until(&format!("{selector} is drawn"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    fn shown_file(&mut self) -> Option<(String, DiffSource)> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let file = workspace.selection.read(cx).file()?;
            Some((file.path.to_string(), file.source.clone()))
        })
    }
}

#[gpui::test]
fn a_commit_shows_who_made_it_what_changed_and_where_it_is(cx: &mut TestAppContext) {
    let (_dir, repo) = fixture();
    let head = id(&repo, "HEAD");
    let mut app = open(cx, Some(&repo));
    app.until_drawn("sidebar:refs/heads/main");

    app.select_commit(&head);
    app.until_drawn(&format!("details:id:{head}"));
    for selector in [
        "details:author:Grace Hopper",
        // The committer is another person.
        "details:committed",
        "details:body",
        "details:ref:main",
        "details:ref:v1",
        "details:totals:4:+3:-1",
        "status:A:added.txt",
        "status:M:file.txt",
        "status:D:gone.txt",
        "status:R:new.txt",
    ] {
        assert!(app.shown(selector), "{selector} isn't shown");
    }
}

#[gpui::test]
fn the_arrows_open_each_files_diff(cx: &mut TestAppContext) {
    let (_dir, repo) = fixture();
    let head = id(&repo, "HEAD");
    let mut app = open(cx, Some(&repo));
    app.select_commit(&head);
    app.until_drawn("status:A:added.txt");

    app.click("status:A:added.txt");
    let source = DiffSource::Commit(Oid::from_hex(&head));
    assert_eq!(app.shown_file(), Some(("added.txt".into(), source.clone())));
    app.cx.simulate_keystrokes("down down down");
    app.cx.run_until_parked();
    assert_eq!(app.shown_file(), Some(("new.txt".into(), source)));
}

#[gpui::test]
fn a_parent_is_a_link_to_it(cx: &mut TestAppContext) {
    let (_dir, repo) = fixture();
    let (head, parent, root) = (id(&repo, "HEAD"), id(&repo, "HEAD~"), id(&repo, "HEAD~2"));
    let mut app = open(cx, Some(&repo));
    app.select_commit(&head);
    app.until_drawn(&format!("details:parent:{parent}"));

    app.click(&format!("details:parent:{parent}"));
    app.until_drawn(&format!("details:id:{parent}"));
    app.click(&format!("details:parent:{root}"));
    app.until_drawn(&format!("details:id:{root}"));
    assert!(app.shown("details:totals:1:+1:-0"));
}

#[gpui::test]
fn the_copy_button_says_for_a_moment_that_it_has(cx: &mut TestAppContext) {
    let (_dir, repo) = fixture();
    let (head, parent) = (id(&repo, "HEAD"), id(&repo, "HEAD~"));
    let mut app = open(cx, Some(&repo));
    app.until_drawn("sidebar:refs/heads/main");
    app.select_commit(&head);
    app.until_drawn(&format!("details:id:{head}"));

    app.click("details:copy-id");
    let copied = app.cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(copied, head);
    assert!(app.shown("details:copy-id:done"));
    app.cx.executor().advance_clock(Duration::from_millis(1200));
    app.draw();
    // Seen red: without the timer.
    assert!(!app.shown("details:copy-id:done"));

    app.click("details:copy-id");
    app.click(&format!("details:parent:{parent}"));
    app.until_drawn(&format!("details:id:{parent}"));
    // Seen red: one button, and so one check, for whatever commit is shown.
    assert!(!app.shown("details:copy-id:done"));
}

#[gpui::test]
fn a_commit_that_cannot_be_read_says_so(cx: &mut TestAppContext) {
    let (_dir, repo) = fixture();
    let mut app = open(cx, Some(&repo));
    app.until_drawn("sidebar:refs/heads/main");
    app.select_commit("1234567890123456789012345678901234567890");
    app.until_drawn("details:error");

    app.select_commit(&id(&repo, "HEAD"));
    app.until_drawn("details:totals:4:+3:-1");
    assert!(!app.shown("details:error"));
}

#[gpui::test]
fn a_message_as_long_as_a_log_is_shown_in_part_until_asked_for(cx: &mut TestAppContext) {
    let (_dir, repo) = fixture();
    let log = "warning: a line of a build's log, which a tool wrote here\n".repeat(5_000);
    let file = repo.join("message");
    std::fs::write(&file, format!("Subject\n\n{log}")).unwrap();
    let from = format!("--file={}", file.display());
    git(&repo, &["commit", "--quiet", "--allow-empty", &from]);
    let mut app = open(cx, Some(&repo));
    app.until_drawn("sidebar:refs/heads/main");
    app.select_commit(&id(&repo, "HEAD"));
    // Seen red: all of it was laid out, again for every frame.
    app.until_drawn("details:show-all");
    // They follow the text.
    let position = app.bounds("details").unwrap().center() - point(px(0.), px(100.));
    app.cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-100_000.))),
        ..ScrollEvent::default()
    });
    app.draw();
    app.click("details:copy-message");
    let copied = app.cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(copied, format!("Subject\n\n{}", log.trim_end()));

    let height = |app: &mut App| app.bounds("details:body").unwrap().size.height;
    let start = height(&mut app);
    app.click("details:show-all");
    assert!(height(&mut app) > start * 2.);
    assert!(!app.shown("details:show-all"));
    // The next commit starts short again.
    app.select_commit(&id(&repo, "HEAD~"));
    app.until_drawn("details:totals:4:+3:-1");
    app.select_commit(&id(&repo, "HEAD"));
    app.until_drawn("details:show-all");
}
