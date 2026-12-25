//! The graph in the real window, with the real Repo service and git behind it: what its rows
//! show, how the user moves among them, and that they stay put when the history changes.

use std::path::{Path, PathBuf};

use cairn_repo::{JobKind, LocalWrite, Oid};
use cairn_write::{Git, Invocation, JobClass};
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, px};
use gpui_component::WindowExt as _;

use super::scroll::ROW;
use crate::actions::{FindCommit, GoToHead, ShowWorkingTree};
use crate::selection::Selected;
use crate::testing::{App, git, hermetic, open, repo_with_commit};

struct Fixture {
    repo: PathBuf,
    dir: tempfile::TempDir,
}

/// `commits` commits on `main` in a line, a minute apart, with the subjects `commit 1` and so on.
/// Every tenth is by Grace Hopper.
fn long_history(commits: usize) -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("long");
    let path = repo.to_str().unwrap();
    git(dir.path(), &["init", "--quiet", "-b", "main", path]);
    let mut stream = String::new();
    for n in 1..=commits {
        let time = 1_700_000_000 + n * 60;
        let author = if n % 10 == 0 {
            "Grace Hopper"
        } else {
            "Ada Byron"
        };
        let subject = format!("commit {n}");
        stream.push_str(&format!(
            "commit refs/heads/main\nauthor {author} <a@cairn.invalid> {time} +0000\n\
             committer {author} <a@cairn.invalid> {time} +0000\ndata {}\n{subject}\n\
             M 100644 inline file.txt\ndata 2\n{}\n\n",
            subject.len(),
            n % 10,
        ));
    }
    let import = Invocation::new(JobClass::LocalWrite, &repo)
        .args(["fast-import", "--quiet"])
        .stdin(stream);
    let out = Git::shared().unwrap().run(&import).unwrap();
    assert!(out.status.success(), "{}", out.stderr_text());
    git(&repo, &["reset", "--quiet", "--hard"]);
    Fixture { repo, dir }
}

/// A commit's id.
fn id(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

fn drawn(subject: &str) -> String {
    format!("graph-subject:{subject}")
}

/// Opens `repo` and waits until the graph shows the commit with this subject.
fn open_graph<'a>(cx: &'a mut TestAppContext, repo: &Path, subject: &str) -> App<'a> {
    let mut app = open(cx, Some(repo));
    until_drawn(&mut app, &drawn(subject));
    app
}

fn until_drawn(app: &mut App, selector: &str) {
    app.until(&format!("{selector} is drawn"), |app| {
        app.draw();
        app.shown(selector)
    });
}

fn top(app: &mut App, selector: &str) -> f32 {
    let bounds = app
        .bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn't drawn"));
    f32::from(bounds.origin.y)
}

fn selected(app: &mut App) -> Selected {
    app.workspace.read_with(app.cx, |workspace, cx| {
        workspace.selection.read(cx).selected().clone()
    })
}

/// Scrolls the graph down by this many rows.
fn scroll(app: &mut App, rows: usize) {
    let by = rows as f64 * f64::from(ROW);
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.graph.update(cx, |graph, cx| {
            graph.scroll.by(by);
            cx.notify();
        });
    });
    app.draw();
}

fn press(app: &mut App, keys: &str) {
    app.cx.simulate_keystrokes(keys);
    app.draw();
}

#[gpui::test]
fn the_keyboard_moves_the_selection_and_keeps_it_in_view(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    // Nothing was clicked: the graph has the keyboard from the start. Seen red:
    // `Workspace::settle_focus` leaving it where it is.
    press(&mut app, "down down");
    assert_eq!(selected(&mut app), Selected::Commit(id(&f.repo, "main~1")));

    press(&mut app, "down down up");
    assert_eq!(selected(&mut app), Selected::Commit(id(&f.repo, "main~2")));
    press(&mut app, "end");
    assert_eq!(
        selected(&mut app),
        Selected::Commit(id(&f.repo, "main~299"))
    );
    assert!(app.shown("graph-row:300"), "the first commit is in view");
    press(&mut app, "up up");
    assert_eq!(
        selected(&mut app),
        Selected::Commit(id(&f.repo, "main~297"))
    );
    press(&mut app, "home");
    assert_eq!(selected(&mut app), Selected::WorkingTree);
    assert!(app.shown("graph-row:0"));
    press(&mut app, "pagedown pageup");
    assert_eq!(selected(&mut app), Selected::WorkingTree);
}

#[gpui::test]
fn a_row_shows_a_placeholder_until_its_commit_was_read(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    app.click(&drawn("commit 299"));
    // The frame that first shows these rows also asks for them, so it has to do without.
    press(&mut app, "end");
    assert!(app.shown("graph-placeholder:300"));
    until_drawn(&mut app, &drawn("commit 1"));
    assert!(!app.shown("graph-placeholder:300"));
    // What was read stays: going back needs no placeholder.
    press(&mut app, "home");
    assert!(app.shown(&drawn("commit 300")));
}

#[gpui::test]
fn new_commits_above_leave_the_rows_on_screen_where_they_are(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    scroll(&mut app, 100);
    until_drawn(&mut app, &drawn("commit 190"));
    let before = top(&mut app, &drawn("commit 190"));

    for n in 1..=3 {
        let subject = format!("new {n}");
        git(
            &f.repo,
            &["commit", "--quiet", "--allow-empty", "-m", &subject],
        );
    }
    let rows = |app: &mut App| {
        app.workspace.read_with(app.cx, |workspace, cx| {
            let graph = workspace.graph.read(cx);
            graph.graph.as_ref().map_or(0, |graph| graph.layout.len())
        })
    };
    app.until("the new commits are in the graph", |app| rows(app) == 304);
    app.draw();
    // Seen red: `held_top` holding the scroll position, not the commit.
    assert_eq!(top(&mut app, &drawn("commit 190")), before);
}

#[gpui::test]
fn a_new_commit_comes_into_view_at_the_top(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    app.click(&drawn("commit 298"));
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "newest"],
    );
    until_drawn(&mut app, &drawn("newest"));
    // Seen red: `held_top` holding the selected commit at the top too.
    assert!(app.shown("graph-row:0"), "still at the top");
    assert_eq!(selected(&mut app), Selected::Commit(id(&f.repo, "main~3")));
}

#[gpui::test]
fn the_rows_make_room_for_a_commit_made_here_and_jump_for_any_other(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    git(&f.repo, &["config", "user.name", "Cairn Test"]);
    git(&f.repo, &["config", "user.email", "test@cairn.invalid"]);
    let places = |app: &mut App| {
        let [new, old] = ["graph-row:1", "graph-row:2"].map(|row| top(app, row));
        old - new
    };
    // The control: the same change to the graph, made in a terminal.
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "outside"],
    );
    until_drawn(&mut app, &drawn("outside"));
    assert_eq!(places(&mut app), ROW, "it is in its place at once");

    std::fs::write(f.repo.join("file.txt"), "a stone\n").unwrap();
    git(&f.repo, &["add", "file.txt"]);
    app.send(cairn_repo::Intent::Write(LocalWrite::Commit(
        cairn_repo::CommitRequest {
            message: "Place a stone".to_owned(),
            ..Default::default()
        },
    )));
    // Whichever frame comes first: the text is there before the commit has been read.
    app.until("the new commit has its row", |app| {
        app.draw();
        app.workspace.read_with(app.cx, |workspace, cx| {
            let graph = workspace.graph.read(cx);
            graph.graph.as_ref().map_or(0, |graph| graph.layout.len()) == 303
        })
    });
    assert!(!app.shown("graph-placeholder:1"));
    // Seen red: `with_fall` left out of the grid.
    assert!(places(&mut app) < ROW, "the rows below are on their way");
    app.cx.executor().advance_clock(crate::motion::PLACE);
    app.draw();
    assert_eq!(places(&mut app), ROW);
    assert!(app.shown(&drawn("Place a stone")));
}

#[gpui::test]
fn a_commit_selected_elsewhere_scrolls_into_view(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    let parent = id(&f.repo, "main~250");
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.selection.update(cx, |selection, cx| {
            selection.select(Selected::Commit(parent.clone()), cx);
        });
    });
    // Seen red: no `reveal_selected` where the view observes the selection.
    until_drawn(&mut app, &drawn("commit 50"));
    // The user scrolls away, and asks for the same commit again.
    scroll(&mut app, 0);
    app.workspace.update(app.cx, |workspace, cx| {
        workspace
            .graph
            .update(cx, |graph, _| graph.scroll.set_top(0.));
        workspace
            .selection
            .update(cx, |selection, cx| selection.reveal(parent, cx));
    });
    app.draw();
    assert!(app.shown(&drawn("commit 50")));

    app.cx.dispatch_action(GoToHead);
    app.draw();
    assert_eq!(selected(&mut app), Selected::Commit(id(&f.repo, "main")));
    assert!(app.shown("graph-row:1"));
    app.cx.dispatch_action(ShowWorkingTree);
    assert_eq!(selected(&mut app), Selected::WorkingTree);
}

#[gpui::test]
fn a_search_goes_from_hit_to_hit_and_back_to_where_it_began(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    app.click(&drawn("commit 299"));
    scroll(&mut app, 3);
    let before = top(&mut app, &drawn("commit 290"));

    app.cx.dispatch_action(FindCommit);
    app.draw();
    app.cx.simulate_input("GRACE");
    let first = Selected::Commit(id(&f.repo, "main"));
    app.until("the first hit is selected", |app| selected(app) == first);
    until_drawn(&mut app, "graph-search:1 of 30");
    press(&mut app, "enter");
    assert_eq!(selected(&mut app), Selected::Commit(id(&f.repo, "main~10")));
    press(&mut app, "shift-enter shift-enter");
    // Round to the last one, `commit 10`.
    assert_eq!(
        selected(&mut app),
        Selected::Commit(id(&f.repo, "main~290"))
    );
    assert!(app.shown("graph-row:291"));
    // A commit made meanwhile is searched too.
    let start = id(&f.repo, "main~1");
    let message = "grace period";
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", message],
    );
    until_drawn(&mut app, "graph-search:31 of 31");

    press(&mut app, "escape");
    assert!(!app.shown("graph-search"));
    // Seen red: `close_search` not selecting the row it began at.
    assert_eq!(selected(&mut app), Selected::Commit(start));
    assert_eq!(top(&mut app, &drawn("commit 290")), before);
}

#[gpui::test]
fn the_start_of_an_id_finds_its_commit_at_once(cx: &mut TestAppContext) {
    let f = long_history(300);
    let mut app = open_graph(cx, &f.repo, "commit 300");
    let wanted = id(&f.repo, "main~200");
    app.cx.dispatch_action(FindCommit);
    app.draw();
    app.cx.simulate_input(wanted.short(10));
    // No clock has moved, so nothing was searched yet.
    assert_eq!(selected(&mut app), Selected::Commit(wanted));
    // A click on the graph is a decision to stay, which Escape then respects.
    until_drawn(&mut app, &drawn("commit 101"));
    app.click(&drawn("commit 101"));
    press(&mut app, "escape");
    // Seen red: `search_moved_on` doing nothing.
    assert_eq!(
        selected(&mut app),
        Selected::Commit(id(&f.repo, "main~199"))
    );
}

#[gpui::test]
fn badges_name_the_refs_and_a_count_those_that_do_not_fit(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let bare = dir.path().join("origin.git");
    git(
        dir.path(),
        &["init", "--quiet", "--bare", bare.to_str().unwrap()],
    );
    git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&repo, &["push", "--quiet", "origin", "main"]);
    for n in 0..40 {
        git(&repo, &["tag", &format!("a-tag-with-a-long-name-{n:02}")]);
    }
    let mut app = open_graph(cx, &repo, "base");
    assert!(app.shown("graph-badge:main"));
    // Seen red: `belongs` always false.
    assert!(
        !app.shown("graph-badge:origin/main"),
        "it is in main's badge"
    );
    assert!(app.shown("graph-badge:a-tag-with-a-long-name-00"));
    assert!(app.shown("graph-badges:1"), "the tags that don't fit");
    assert!(!app.shown("graph-badge:a-tag-with-a-long-name-39"));
}

#[gpui::test]
fn the_working_tree_row_counts_what_changed(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let mut app = open_graph(cx, &repo, "base");
    until_drawn(&mut app, "graph-clean");
    std::fs::write(repo.join("staged.txt"), "x\n").unwrap();
    git(&repo, &["add", "staged.txt"]);
    std::fs::write(repo.join("file.txt"), "two\n").unwrap();
    std::fs::write(repo.join("new.txt"), "x\n").unwrap();
    for count in ["1 staged", "1 unstaged", "1 untracked"] {
        until_drawn(&mut app, &format!("graph-changes:{count}"));
    }
}

#[gpui::test]
fn a_repository_without_commits_says_so(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "--quiet", "-b", "main", "."]);
    let mut app = open(cx, Some(dir.path()));
    until_drawn(&mut app, "graph-empty");
    assert!(app.shown("graph-row:0"), "the working tree has its row");
}

#[gpui::test]
fn a_double_click_goes_to_the_branch_or_asks_to_leave_them_all(cx: &mut TestAppContext) {
    let f = long_history(5);
    git(&f.repo, &["branch", "topic", "main~2"]);
    let mut app = open_graph(cx, &f.repo, "commit 5");
    until_drawn(&mut app, "graph-badge:topic");
    app.double_click(&drawn("commit 3"));
    let head = |repo: &Path| git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    app.until("HEAD is on topic", |_| head(&f.repo).trim() == "topic");

    app.until("the graph shows it", |app| {
        app.draw();
        app.workspace.read_with(app.cx, |workspace, cx| {
            let graph = workspace.graph.read(cx);
            graph.graph.as_ref().and_then(|graph| graph.head) == Some(3)
        })
    });
    app.double_click(&drawn("commit 2"));
    let asked = app.cx.update(|window, cx| window.has_active_dialog(cx));
    assert!(asked, "leaving every branch is asked about first");
    assert_eq!(head(&f.repo).trim(), "topic");
    // A dialog focuses its button as it is first drawn.
    app.draw();
    app.draw();
    app.click("dialog:submit");
    let wanted = JobKind::Write(LocalWrite::SwitchDetached(id(&f.repo, "main~3")));
    app.until("git is asked to detach HEAD", |app| {
        app.jobs_seen().iter().any(|(kind, _)| *kind == wanted)
    });
    app.until("HEAD is detached", |_| head(&f.repo).trim() == "HEAD");
    assert_eq!(id(&f.repo, "HEAD"), id(&f.repo, "main~3"));
    drop(f.dir);
}

#[gpui::test]
fn the_current_branch_can_be_shown_alone_and_stays_current(cx: &mut TestAppContext) {
    let f = long_history(5);
    // The upstream of main is a commit ahead of it.
    let bare = f.dir.path().join("origin.git");
    let bare = bare.to_str().unwrap();
    git(&f.repo, &["init", "--quiet", "--bare", bare]);
    git(&f.repo, &["remote", "add", "origin", bare]);
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "theirs"],
    );
    git(&f.repo, &["push", "--quiet", "-u", "origin", "main"]);
    git(&f.repo, &["reset", "--quiet", "--hard", "HEAD~1"]);
    git(&f.repo, &["switch", "--quiet", "-c", "topic", "main~2"]);
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "on topic"],
    );
    let mut app = open_graph(cx, &f.repo, "on topic");
    assert!(app.shown(&drawn("commit 5")));
    app.click("graph-only-current");
    app.until("main's commits are gone", |app| {
        app.draw();
        app.shown(&drawn("commit 3")) && !app.shown(&drawn("commit 5"))
    });
    assert!(app.shown(&drawn("on topic")));
    git(&f.repo, &["switch", "--quiet", "main"]);
    // Seen red: `follow_current_branch` doing nothing.
    until_drawn(&mut app, &drawn("theirs"));
    assert!(app.shown(&drawn("commit 5")));
    assert!(!app.shown(&drawn("on topic")));
    app.click("graph-all");
    until_drawn(&mut app, &drawn("on topic"));
}

#[gpui::test]
fn a_right_click_selects_the_row_it_is_on(cx: &mut TestAppContext) {
    let f = long_history(5);
    let mut app = open_graph(cx, &f.repo, "commit 5");
    let position = app.bounds(&drawn("commit 2")).unwrap().center();
    app.cx.simulate_event(MouseDownEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Right,
        click_count: 1,
        first_mouse: false,
    });
    app.cx.simulate_event(MouseUpEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Right,
        click_count: 1,
    });
    assert_eq!(selected(&mut app), Selected::Commit(id(&f.repo, "main~3")));
    assert!(position.x > px(0.));
}
