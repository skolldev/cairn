//! Threads and drafts in the diff of a pull request, in the real window with real git behind it and
//! a forge in memory.

use std::path::Path;

use cairn_forge::fake::{FakeForge, FakeWeb, details, person, pull};
use cairn_forge::{
    Anchor, Change, Comment, Details, ForgeService, LineSide, Lines, Located, Repository, Thread,
};
use cairn_repo::{Oid, RepoPath};
use gpui::{
    Bounds, Modifiers, MouseButton, MouseDownEvent, Pixels, ScrollDelta, ScrollEvent,
    TestAppContext, point, px,
};

use crate::pulls::{Clones, start_with};
use crate::settings::{DiffLayout, Settings};
use crate::testing::{App, git, open, repo_with_commit};

const URL: &str = "https://github.com/acme/harbor.git";
const NUMBER: u64 = 7;
const KEEP: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};

fn oid(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

fn anchor(side: LineSide, first: u32, last: u32) -> Anchor {
    Anchor {
        path: "file.txt".into(),
        lines: Some(Lines { side, first, last }),
    }
}

fn thread(id: &str, anchor: Anchor, body: &str) -> Thread {
    let comment = Comment {
        id: format!("{id}-first"),
        author: person("mira"),
        body: body.into(),
        when: 0,
        edited: false,
        mine: false,
    };
    Thread {
        id: id.into(),
        anchor,
        commit: None,
        outdated: false,
        resolved: false,
        comments: vec![comment],
    }
}

/// A window with a pull request open at `file.txt`. It has 200 lines, of which 100 and 101 changed
/// and one came after 120. `change` puts the threads on it.
fn review<'a>(
    cx: &'a mut TestAppContext,
    dir: &Path,
    change: impl FnOnce(&mut Details),
) -> (App<'a>, FakeForge) {
    let repo = repo_with_commit(dir, "harbor");
    let mut lines: Vec<String> = (1..=200).map(|line| format!("line {line}\n")).collect();
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    git(&repo, &["commit", "--quiet", "-am", "two hundred"]);
    git(&repo, &["switch", "--quiet", "-c", "topic"]);
    lines[99] = "hundred\n".into();
    lines[100] = "and one\n".into();
    lines[119] += "one more\n";
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    std::fs::write(repo.join("other.bin"), b"\0\x01\x02").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "topic"]);
    git(&repo, &["update-ref", "refs/pull/7/head", "topic"]);
    git(&repo, &["remote", "add", "origin", URL]);
    // The forge is the repository itself.
    let from = crate::testing::slash(&repo);
    let own = format!("url.{from}.insteadOf");
    git(&repo, &["config", &own, URL]);
    git(&repo, &["config", "uploadpack.allowAnySHA1InWant", "true"]);

    let Some(Located::On(repository)) = Repository::locate(URL) else {
        panic!("{URL} is on a forge");
    };
    let mut open_pull = pull(&repository, NUMBER, "Topic", "mira");
    open_pull.source.oid = oid(&repo, "topic");
    open_pull.target.oid = oid(&repo, "main");
    let id = open_pull.id.clone();
    let mut full = details(open_pull);
    change(&mut full);
    let forge = FakeForge::new(&repository, vec![full]);
    let web = FakeWeb::default();
    web.add(&repository, forge.clone());

    cx.update(|cx| {
        start_with(
            move |wake| ForgeService::start(wake, Clones(None), web.clone()),
            cx,
        );
    });
    let mut app = open(cx, Some(&repo));
    app.until("the repository is open", |app| {
        app.workspace
            .read_with(app.cx, |own, cx| own.repo.read(cx).refs().is_some())
    });
    let pulls = app
        .workspace
        .read_with(app.cx, |own, cx| own.review.read(cx).pulls.clone());
    pulls.update(app.cx, |pulls, cx| {
        pulls.set_folders(vec![repo.clone()], cx);
        pulls.look(cx);
    });
    app.until("the pull request is listed", |app| {
        pulls.read_with(app.cx, |pulls, _| pulls.all().count() == 1)
    });
    app.operate(|operations, _, cx| operations.show_pull(id, cx));
    app.open_in_review("file.txt");
    app.wait_for("hunk:0");
    (app, forge)
}

impl App<'_> {
    fn open_in_review(&mut self, path: &str) {
        self.until("the files are compared", |app| {
            app.workspace.read_with(app.cx, |own, cx| {
                let review = own.review.read(cx);
                review.compared().is_some() && review.details(cx).is_some()
            })
        });
        let path = RepoPath::new(path);
        self.workspace.update(self.cx, |own, cx| {
            own.review
                .update(cx, |review, cx| review.show_file(&path, cx));
        });
        self.draw();
    }

    fn shown_diff(&mut self) -> gpui::Entity<crate::diff_view::DiffView> {
        self.workspace.read_with(self.cx, |own, _| own.diff.clone())
    }

    /// Where the number of a line is on screen, on a side.
    fn number_if_shown(&mut self, side: LineSide, line: u32) -> Option<Bounds<Pixels>> {
        let diff = self.shown_diff();
        diff.read_with(self.cx, |diff, _| diff.number_on_screen(side, line))
    }

    fn number_at(&mut self, side: LineSide, line: u32) -> Bounds<Pixels> {
        let found = self.number_if_shown(side, line);
        found.unwrap_or_else(|| panic!("line {line} isn't on screen"))
    }

    fn focus_code(&mut self) {
        let line = self.number_at(LineSide::New, 99);
        let text = point(line.right() + px(60.), line.center().y);
        self.cx.simulate_click(text, Modifiers::default());
        self.draw();
    }

    fn drag_numbers(&mut self, from: Bounds<Pixels>, to: Bounds<Pixels>) {
        let (left, none) = (MouseButton::Left, Modifiers::default());
        self.cx.simulate_mouse_down(from.center(), left, none);
        self.cx.simulate_mouse_move(to.center(), left, none);
        self.cx.simulate_mouse_up(to.center(), left, none);
        self.draw();
        // The field gets the keyboard once it has been drawn.
        self.draw();
    }

    fn draft_words(&mut self) -> Vec<(Anchor, String)> {
        self.workspace.read_with(self.cx, |own, cx| {
            let drafts = own.review.read(cx).drafts().iter();
            drafts
                .map(|draft| (draft.anchor.clone(), draft.body.clone()))
                .collect()
        })
    }

    fn lay_out_as(&mut self, layout: DiffLayout) {
        self.cx.update(|_, cx| {
            Settings::update(cx, |settings| settings.diff_layout = layout);
        });
        self.draw();
        self.draw();
    }
}

#[gpui::test]
fn a_thread_is_below_its_line_and_the_code_goes_on_below_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = review(cx, dir.path(), |full| {
        full.threads = vec![
            thread("new", anchor(LineSide::New, 100, 101), "Both of them?"),
            thread("old", anchor(LineSide::Old, 100, 100), "I miss it."),
        ];
    });
    app.wait_for("note:thread:new");
    let card = app.bounds("note:thread:new").unwrap();
    let gone = app.bounds("note:thread:old").unwrap();
    let (last, next) = (
        app.number_at(LineSide::New, 101),
        app.number_at(LineSide::New, 102),
    );
    assert!(card.top() >= last.bottom() && card.bottom() <= next.top());
    assert!(gone.top() >= app.number_at(LineSide::Old, 100).bottom());
    assert!(gone.bottom() <= app.number_at(LineSide::Old, 101).top());

    // Side by side, each is under its own side.
    app.lay_out_as(DiffLayout::SideBySide);
    let card = app.bounds("note:thread:new").unwrap();
    let gone = app.bounds("note:thread:old").unwrap();
    let (last, next) = (
        app.number_at(LineSide::New, 101),
        app.number_at(LineSide::New, 102),
    );
    assert!(card.top() >= last.bottom() && card.bottom() <= next.top());
    assert!(gone.bottom() <= app.number_at(LineSide::Old, 101).top());
    // Seen red with the side of a card ignored.
    assert!(gone.right() <= card.left(), "{gone:?} beside {card:?}");
}

#[gpui::test]
fn a_selection_goes_past_a_card_and_wrapped_lines_keep_it_below_them(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = review(cx, dir.path(), |full| {
        full.threads = vec![thread("t", anchor(LineSide::New, 101, 101), "Sure?")];
    });
    app.cx.update(|_, cx| {
        Settings::update(cx, |settings| {
            settings.wrap_lines = true;
            settings.ignore_whitespace = true;
        });
    });
    app.until("git has left the whitespace out", |app| {
        let diff = app.shown_diff();
        let summary = diff.read_with(app.cx, |diff, _| diff.summary());
        let (_, shown) = summary.split_once("shows").unwrap();
        shown.contains("ignore_whitespace: true")
    });
    app.draw();
    let (from, to) = (
        app.number_at(LineSide::New, 101),
        app.number_at(LineSide::New, 102),
    );
    let card = app.bounds("note:thread:t").unwrap();
    assert!(card.top() >= from.bottom() && card.bottom() <= to.top());
    let (left, none) = (MouseButton::Left, Modifiers::default());
    let (from, to) = (
        point(from.right() + px(1.), from.center().y),
        point(to.right() + px(500.), to.center().y),
    );
    // Three presses take whole lines.
    app.cx.simulate_event(MouseDownEvent {
        position: from,
        button: left,
        modifiers: none,
        click_count: 3,
        first_mouse: false,
    });
    app.cx.simulate_mouse_move(card.center(), left, none);
    app.cx.simulate_mouse_move(to, left, none);
    app.cx.simulate_mouse_up(to, left, none);
    app.draw();
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    app.press(copy);
    let copied = app.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("and one\nline 102\n"));
}

#[gpui::test]
fn a_thread_on_a_line_far_from_any_change_has_it_shown(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = review(cx, dir.path(), |full| {
        full.threads = vec![
            thread("far", anchor(LineSide::Old, 60, 60), "And this?"),
            thread("none", anchor(LineSide::New, 900, 900), "Where am I?"),
        ];
    });
    app.wait_for("note:thread:far");
    let card = app.bounds("note:thread:far").unwrap();
    assert!(card.top() >= app.number_at(LineSide::New, 60).bottom());
    assert!(card.bottom() <= app.number_at(LineSide::New, 61).top());
    // What is on no line at all can be found above them.
    app.click("notes-elsewhere");
    assert!(app.shown("note:thread:none"));
}

#[gpui::test]
fn dragging_over_the_numbers_comments_on_those_lines_as_a_draft(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, forge) = review(cx, dir.path(), |_| {});
    let (from, to) = (
        app.number_at(LineSide::New, 100),
        app.number_at(LineSide::New, 102),
    );
    app.drag_numbers(from, to);
    // Letters that are keys of the diff are only text here.
    app.write_text("not vcn");
    app.press(KEEP);
    let lines = anchor(LineSide::New, 100, 102);
    assert_eq!(app.draft_words(), [(lines.clone(), "not vcn".to_owned())]);
    assert!(app.shown("note:draft:0") && !app.shown("note-composer"));
    assert!(forge.changes().is_empty(), "no forge knows of it");

    // Enter on it changes it, and Escape keeps what was written.
    app.press("t");
    app.press("enter");
    app.write_text(" either");
    app.press("escape");
    assert_eq!(app.draft_words(), [(lines, "not vcn either".to_owned())]);
    app.click("note-remove-draft:0");
    assert_eq!(app.draft_words(), []);
    app.click("note-put-back");
    assert_eq!(app.draft_words().len(), 1);
}

#[gpui::test]
fn a_suggestion_begins_as_the_lines_there_are_and_shows_as_a_change(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, _) = review(cx, dir.path(), |_| {});
    let (from, to) = (
        app.number_at(LineSide::New, 100),
        app.number_at(LineSide::New, 101),
    );
    app.drag_numbers(from, to);
    app.write_text("Rather:");
    // The first of the buttons.
    app.press("tab");
    app.press("enter");
    app.draw();
    app.write_text("!");
    app.press(KEEP);
    let body = "Rather:\n\n```suggestion\nhundred\nand one!\n```";
    assert_eq!(app.draft_words()[0].1, body);
    assert!(app.shown("note-suggestion"));
}

#[gpui::test]
fn c_comments_on_the_line_and_escape_keeps_the_words(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, forge) = review(cx, dir.path(), |_| {});
    app.focus_code();
    app.press("j");
    app.press("c");
    app.write_text("Why");
    app.press("escape");
    assert!(!app.shown("note-composer") && app.shown("note:new:Old:100"));
    // A review doesn't leave it behind without a word.
    app.press("r");
    app.wait_for("finish:unfinished");
    app.click("finish:go-on");
    assert!(!app.shown("finish"));
    app.press("c");
    app.write_text(" not?");
    app.click("note-second");
    app.until("the forge has it", |_| forge.changes().len() == 1);
    let head = app.workspace.read_with(app.cx, |own, cx| {
        let review = own.review.read(cx);
        review.compared().unwrap().comparison.to.clone()
    });
    let (_, sent) = forge.changes().remove(0);
    let draft = cairn_forge::Draft {
        anchor: anchor(LineSide::Old, 100, 100),
        body: "Why not?".into(),
    };
    assert_eq!(sent, Change::CommentOn { draft, head });
    app.wait_for("note:thread:thread-own-1");
    assert!(!app.shown("note:new:Old:100"), "it isn't there twice");
}

#[gpui::test]
fn a_reply_shows_at_once_and_comes_back_if_the_forge_refuses_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, forge) = review(cx, dir.path(), |full| {
        full.threads = vec![thread("t", anchor(LineSide::New, 100, 100), "Sure?")];
    });
    app.wait_for("note:thread:t");
    app.focus_code();
    app.press("t");
    app.press("enter");
    app.write_text("Quite");
    forge.refuse_next(cairn_forge::Problem::Refused("Locked.".into()));
    // Another one is begun before the forge has answered.
    forge.slow(std::time::Duration::from_secs(60));
    app.press(KEEP);
    assert!(!app.shown("note-field"));
    app.press("enter");
    app.write_text("Or not");
    app.press("escape");
    forge.slow(std::time::Duration::ZERO);
    app.wait_for("note-not-sent");
    app.press("enter");
    app.wait_for("note-problem");
    app.press(KEEP);
    app.until("the forge has it", |_| !forge.changes().is_empty());
    // Seen red: the refused words in place of those written after them.
    let reply = Change::Reply {
        thread: "t".into(),
        body: "Quite\n\nOr not".into(),
    };
    assert_eq!(forge.changes(), [(NUMBER, reply)]);

    app.press("x");
    // Folded before the forge has said a word.
    let folded = app.bounds("note:thread:t").unwrap();
    assert!(folded.size.height < px(40.), "{folded:?}");
    let resolve = Change::Resolve {
        thread: "t".into(),
        resolved: true,
    };
    app.until("it is resolved", |_| {
        forge.changes().last() == Some(&(NUMBER, resolve.clone()))
    });
}

#[gpui::test]
fn a_thread_is_resolved_with_a_reply_only_once_that_is_there(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (mut app, forge) = review(cx, dir.path(), |full| {
        full.threads = vec![thread("t", anchor(LineSide::New, 100, 100), "Sure?")];
    });
    app.wait_for("note:thread:t");
    app.focus_code();
    app.press("t");
    app.press("enter");
    app.write_text("Quite");
    forge.refuse_next(cairn_forge::Problem::Refused("Locked.".into()));
    app.click("note-second");
    // Seen red: both sent at once.
    app.wait_for("note-not-sent");
    assert_eq!(forge.changes(), []);
    app.press("enter");
    app.wait_for("note-problem");
    app.click("note-second");
    app.until("the forge has both", |_| forge.changes().len() == 2);
    let reply = Change::Reply {
        thread: "t".into(),
        body: "Quite".into(),
    };
    let resolve = Change::Resolve {
        thread: "t".into(),
        resolved: true,
    };
    assert_eq!(forge.changes(), [(NUMBER, reply), (NUMBER, resolve)]);
}

#[gpui::test]
fn going_to_a_thread_scrolls_there_and_other_files_say_they_take_none(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let place = anchor(LineSide::New, 121, 121);
    let (mut app, forge) = review(cx, dir.path(), |full| {
        full.threads = vec![
            thread("long", anchor(LineSide::New, 20, 20), "Why?"),
            // Many lines between the two.
            thread("range", anchor(LineSide::New, 30, 90), "All of these?"),
            thread("t", place.clone(), "One more?"),
        ];
    });
    app.open_in_review("other.bin");
    app.wait_for("diff-no-comments");
    app.workspace.update(app.cx, |own, cx| {
        own.review.update(cx, |review, cx| review.go_to(place, cx));
    });
    app.wait_for("note:thread:t");
    // The lines git had left out come a moment later, and the thread keeps its place in view.
    app.until("the lines of the range are there", |app| {
        app.draw();
        app.number_if_shown(LineSide::New, 90).is_some()
    });
    let (card, line) = (
        app.bounds("note:thread:t").unwrap(),
        app.number_at(LineSide::New, 121),
    );
    let view = app.bounds("diff").unwrap();
    assert!(card.top() >= line.bottom() && line.top() > view.top());
    assert!(card.bottom() <= view.bottom(), "{card:?} in {view:?}");

    // A thread out of view gets much longer. Nothing moves then, nor on the way back up to it.
    assert!(!app.shown("note:thread:long"));
    let long = "A paragraph.\n\n".repeat(60);
    forge.meanwhile(NUMBER, |full| {
        full.threads[0].comments[0].body.clone_from(&long)
    });
    let known = |app: &mut App, ask: bool| {
        app.workspace.update(app.cx, |own, cx| {
            own.review.update(cx, |review, cx| {
                let id = review.id().unwrap().clone();
                if ask {
                    review
                        .pulls
                        .update(cx, |pulls, cx| pulls.ask_details(&id, cx));
                }
                review.details(cx).unwrap().threads[0].comments[0].body == long
            })
        })
    };
    known(&mut app, true);
    app.until("it is longer", |app| known(app, false));
    app.draw();
    assert_eq!(app.number_at(LineSide::New, 121), line);
    let mut last = px(0.);
    for step in 0..400 {
        // The heading of a hunk keeps the wheel to itself, so the pointer goes round it.
        let aside = px((step % 2) as f32 * 40.);
        app.cx.simulate_event(ScrollEvent {
            position: view.center() + point(px(0.), aside),
            delta: ScrollDelta::Pixels(point(px(0.), px(20.))),
            ..Default::default()
        });
        app.draw();
        let Some(line) = app.number_if_shown(LineSide::New, 28) else {
            continue;
        };
        let now = line.top();
        if app.shown("note:thread:long") {
            // Seen red with the row above the card held: the lines went by what it was off by.
            assert!(
                now - last == px(20.) || now == last,
                "from {last:?} to {now:?}"
            );
            return;
        }
        last = now;
    }
    panic!("it never came into view");
}

#[gpui::test]
fn a_field_scrolled_out_of_view_keeps_the_keyboard(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let place = anchor(LineSide::New, 20, 180);
    let (mut app, _) = review(cx, dir.path(), |full| {
        full.threads = vec![thread("far", place.clone(), "All of it.")];
    });
    app.workspace.update(app.cx, |own, cx| {
        own.review.update(cx, |review, cx| review.go_to(place, cx));
    });
    app.wait_for("note:thread:far");
    let line = app.number_at(LineSide::New, 180);
    app.drag_numbers(line, line);
    app.write_text("One");
    let view = app.bounds("diff").unwrap();
    app.cx.simulate_event(ScrollEvent {
        position: view.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(20_000.))),
        ..Default::default()
    });
    app.draw();
    assert!(app.number_if_shown(LineSide::New, 180).is_none());
    // Seen red with only the cards on screen drawn: the letters were keys of the diff.
    app.write_text(" two");
    app.draw();
    assert!(
        app.number_if_shown(LineSide::New, 180).is_some(),
        "typing shows it"
    );
    app.press(KEEP);
    assert_eq!(app.draft_words()[0].1, "One two");
}
