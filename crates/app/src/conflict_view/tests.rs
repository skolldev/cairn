//! Conflicts resolved in the real window, from the keyboard and with the mouse, against the files
//! and the index git has afterwards.

use std::path::{Path, PathBuf};

use cairn_repo::merge::{Resolution, Source};
use cairn_repo::{JobKind, JobState, LocalWrite};
use cairn_write::{Git, Invocation, JobClass};
use gpui::{Modifiers, Point, TestAppContext, point, px, size};

use super::{Body, ConflictView, Ready};
use crate::testing::{App, git, hermetic, open, repo_with_commit};

/// Instead of a content: the file is deleted.
const GONE: &str = "\0";

fn write(repo: &Path, files: &[(&str, &str)]) {
    for (name, content) in files {
        match *content {
            GONE => std::fs::remove_file(repo.join(name)).unwrap(),
            content => std::fs::write(repo.join(name), content).unwrap(),
        }
    }
    git(repo, &["add", "-A"]);
}

/// A merge of `topic` into `main` that stopped, after each has changed these files so.
fn merging(
    dir: &Path,
    base: &[(&str, &str)],
    main: &[(&str, &str)],
    topic: &[(&str, &str)],
) -> PathBuf {
    hermetic();
    let repo = repo_with_commit(dir, "copy");
    for (key, value) in [
        ("user.name", "Cairn Test"),
        ("user.email", "test@cairn.invalid"),
        ("core.autocrlf", "false"),
    ] {
        git(&repo, &["config", key, value]);
    }
    write(&repo, base);
    git(
        &repo,
        &["commit", "--quiet", "--allow-empty", "-m", "Start"],
    );
    git(&repo, &["switch", "--quiet", "-c", "topic"]);
    write(&repo, topic);
    git(&repo, &["commit", "--quiet", "-m", "On topic"]);
    git(&repo, &["switch", "--quiet", "main"]);
    write(&repo, main);
    git(&repo, &["commit", "--quiet", "-m", "On main"]);
    let merge = Invocation::new(JobClass::LocalWrite, &repo).args(["merge", "topic"]);
    let stopped = Git::shared().unwrap().run(&merge).unwrap();
    assert!(!stopped.status.success(), "it didn't conflict");
    repo
}

/// `a.txt` with two conflicts and `b.txt` with one.
fn two_files(dir: &Path) -> PathBuf {
    merging(
        dir,
        &[("a.txt", "1\n2\n3\n4\n5\n6\n"), ("b.txt", "x\n")],
        &[("a.txt", "one\n2\n3\n4\n5\nsix\n"), ("b.txt", "left\n")],
        &[
            ("a.txt", "uno\n2\n3\n4\n5\nseis\nsiete\n"),
            ("b.txt", "right\n"),
        ],
    )
}

const RESOLVE: &str = "secondary-enter";

fn on_disk(repo: &Path, name: &str) -> String {
    std::fs::read_to_string(repo.join(name)).unwrap()
}

impl App<'_> {
    fn conflict<R>(&mut self, read: impl FnOnce(&ConflictView) -> R) -> R {
        self.workspace
            .read_with(self.cx, |workspace, cx| read(workspace.conflict.read(cx)))
    }

    /// Clicks a file in the list of conflicts, and waits for its text.
    fn open_conflict(&mut self, path: &str) {
        let row = format!("conflicts:{path}");
        self.until("the conflict is listed", |app| {
            app.draw();
            app.shown(&row)
        });
        self.click(&row);
        self.until_ready(path);
    }

    fn until_ready(&mut self, path: &str) {
        self.until("the file's conflicts are shown", |app| {
            app.draw();
            app.conflict(|view| {
                let open = view.open.as_ref();
                open.is_some_and(|open| {
                    open.path.to_string() == path
                        && match &open.body {
                            // git's own merge comes last.
                            Body::Text(ready) => ready.draft.fresh.is_some(),
                            Body::Special(_) => true,
                            _ => false,
                        }
                })
            })
        });
    }

    fn ready<R>(&mut self, read: impl FnOnce(&Ready) -> R) -> R {
        self.conflict(|view| read(view.draft().expect("a text conflict is open")))
    }

    fn hit_keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    fn result(&mut self) -> String {
        let editor = self.ready(|ready| ready.draft.editor.clone());
        editor.read_with(self.cx, |editor, _| editor.text().to_string())
    }

    fn left(&mut self) -> usize {
        self.ready(|ready| ready.draft.open())
    }

    /// The middle of a line of one side.
    fn line_at(&mut self, source: Source, line: usize) -> Point<gpui::Pixels> {
        self.conflict(|view| {
            let ready = view.draft().unwrap();
            let slot = usize::from(source == Source::Theirs);
            let is = |slot: usize| {
                move |row: &super::sides::Row| {
                    row.line(slot)
                        .is_some_and(|pick| pick.source == source && pick.line == line)
                }
            };
            let row = ready.sides.rows.iter().position(is(slot)).unwrap();
            let bounds = view.scroll.viewport();
            let y = view.placed.top(row) - view.scroll.y() + 5.;
            let x = view.placed.side * slot as f32 + px(60.);
            point(bounds.left() + x, bounds.top() + px(y as f32))
        })
    }

    fn click_line(&mut self, source: Source, line: usize) {
        let at = self.line_at(source, line);
        self.cx.simulate_click(at, Modifiers::default());
        self.draw();
    }

    fn until_written(&mut self) {
        self.until("the write is done", |app| {
            app.draw();
            app.conflict(|view| {
                view.draft()
                    .is_none_or(|ready| ready.saving.is_empty() && !ready.draft.is_changed())
            })
        });
    }

    fn failures(&mut self) -> Vec<String> {
        let jobs = self.jobs_seen().into_iter();
        jobs.filter_map(|(_, state)| match state {
            JobState::Done(Err(error)) => Some(error),
            _ => None,
        })
        .collect()
    }
}

/// Every file of a merge from the first to the commit, without the mouse once the list has the
/// focus.
#[gpui::test]
fn a_merge_is_resolved_and_committed_from_the_keyboard(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    assert!(app.shown("conflict-count:0/2"));

    app.hit_keys("enter");
    app.hit_keys("1 n 3");
    assert!(app.shown("conflict-count:2/2"));
    let expected = "one\n2\n3\n4\n5\nsix\nseis\nsiete\n";
    assert_eq!(app.result(), expected);
    // Seen red: the keys bound to the view alone, where the window's Commit takes this one.
    app.hit_keys(RESOLVE);
    app.until_ready("b.txt");
    assert_eq!(on_disk(&repo, "a.txt"), expected);
    assert_eq!(git(&repo, &["show", ":a.txt"]), expected);
    assert_eq!(
        git(&repo, &["status", "--porcelain"]),
        "M  a.txt\nUU b.txt\n"
    );
    assert!(app.shown("conflict-undo"));

    app.hit_keys("2");
    app.hit_keys(RESOLVE);
    app.until("everything is resolved", |app| {
        app.draw();
        app.shown("conflicts-continue")
    });
    app.click("conflicts-continue");
    app.until("the merge is committed", |app| {
        app.draw();
        !app.shown("in-progress")
    });
    assert_eq!(app.failures(), [""; 0]);
    assert_eq!(git(&repo, &["show", "HEAD:b.txt"]), "right\n");
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "Merge branch 'topic'\n"
    );
    app.until("the graph is back", |app| {
        app.draw();
        !app.shown("conflict")
    });
}

#[gpui::test]
fn single_lines_are_taken_by_clicking_and_dragging(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = merging(
        dir.path(),
        &[("a.txt", "top\nold\nend\n")],
        &[("a.txt", "top\na1\na2\na3\nend\n")],
        &[("a.txt", "top\nb1\nb2\nend\n")],
    );
    let mut app = open(cx, Some(&repo));
    app.cx.simulate_resize(size(px(1500.), px(900.)));
    app.open_conflict("a.txt");

    app.click_line(Source::Theirs, 2);
    app.click_line(Source::Ours, 3);
    app.click_line(Source::Ours, 1);
    // The side picked from first comes first, each in its own order.
    assert_eq!(app.result(), "top\nb2\na1\na3\nend\n");
    app.click_line(Source::Theirs, 2);
    assert_eq!(app.result(), "top\na1\na3\nend\n");
    app.click_line(Source::Ours, 1);
    assert_eq!(app.left(), 0);
    // Without its last line the conflict isn't settled at all.
    app.click_line(Source::Ours, 3);
    assert_eq!(app.left(), 1);
    assert!(app.result().contains("<<<<<<< HEAD\n"));

    let (from, to) = (app.line_at(Source::Ours, 1), app.line_at(Source::Ours, 3));
    let none = Modifiers::default();
    app.cx
        .simulate_mouse_down(from, gpui::MouseButton::Left, none);
    app.cx
        .simulate_mouse_move(to, gpui::MouseButton::Left, none);
    app.cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    app.draw();
    assert_eq!(app.result(), "top\na1\na2\na3\nend\n");
    // A line both sides have is none to take.
    app.click_line(Source::Ours, 0);
    assert_eq!(app.result(), "top\na1\na2\na3\nend\n");
}

/// The result is an editor: what is typed in it is the resolution, and undo goes back through
/// typing and choices alike.
#[gpui::test]
fn the_result_can_be_edited_and_every_step_undone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    let start = app.result();
    app.hit_keys("enter 1 enter");
    app.cx.simulate_input("mine ");
    app.draw();
    assert_eq!(app.result().lines().next(), Some("mine one"));
    assert_eq!(app.left(), 1);
    let first = app.ready(|ready| ready.draft.states[0].resolution.clone());
    assert_eq!(first, Resolution::Text(b"mine one\n".to_vec()));
    // A key that means something over the sides is only a letter here.
    app.cx.simulate_input("n1 ");
    app.draw();
    assert_eq!(app.result().lines().next(), Some("mine n1 one"));

    app.hit_keys("escape");
    let mut steps = 0;
    while app.result() != start {
        app.hit_keys("u");
        steps += 1;
        assert!(steps < 20, "undo never got back: {}", app.result());
    }
    assert_eq!(app.left(), 2);
    while app.left() == 2 {
        app.hit_keys("secondary-shift-z");
        steps -= 1;
        assert!(steps > 0, "redo never came back");
    }

    // Seen red: the caret's conflict taken for the current one while the sides have the focus.
    // What the text is decides, so a side typed by hand is that side taken.
    app.hit_keys("n 2");
    let taken = app.ready(|ready| ready.draft.states[1].resolution.clone());
    assert_eq!(
        taken,
        app.ready(|ready| ready.draft.merge.take(1, &[Source::Theirs]))
    );
}

#[gpui::test]
fn markers_that_are_left_are_asked_about(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    app.hit_keys("enter 1");
    app.hit_keys(RESOLVE);
    let asked = |app: &mut App| app.cx.update(gpui_component::WindowExt::has_active_dialog);
    // Seen red: `mark_resolved` without counting what is open.
    assert!(asked(&mut app));
    assert_eq!(git(&repo, &["ls-files", "-u", "a.txt"]).lines().count(), 3);
    app.hit_keys("escape");
    assert!(!asked(&mut app));
    let resolved = |(kind, _): &(JobKind, JobState)| {
        matches!(kind, JobKind::Write(LocalWrite::ResolveConflict(_)))
    };
    assert!(!app.jobs_seen().iter().any(resolved));
}

/// Going to another file saves what is resolved and keeps it to go on with, undo included.
#[gpui::test]
fn a_file_left_halfway_is_as_it_was(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    app.hit_keys("enter 2");
    let half = app.result();
    app.open_conflict("b.txt");
    app.until("it is on disk", |_| on_disk(&repo, "a.txt") == half);
    assert_eq!(git(&repo, &["ls-files", "-u", "a.txt"]).lines().count(), 3);

    app.open_conflict("a.txt");
    // Seen red below: the draft dropped on leaving, whose undo is gone then.
    assert_eq!((app.result(), app.left()), (half, 1));
    app.hit_keys("enter u");
    assert_eq!(app.left(), 2);
    assert_eq!(app.failures(), [""; 0]);
}

#[gpui::test]
fn closing_the_window_saves_what_is_resolved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    app.hit_keys("enter 2");
    let half = app.result();
    assert_ne!(on_disk(&repo, "a.txt"), half);
    app.cx.simulate_close();
    // Seen red: a Quit without `save_first`.
    app.until("it has quit", |app| app.exited.get());
    assert_eq!(on_disk(&repo, "a.txt"), half);
}

#[gpui::test]
fn a_file_resolved_by_mistake_is_put_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let (text, index) = (on_disk(&repo, "a.txt"), git(&repo, &["ls-files", "-s"]));
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    app.hit_keys("enter 1 n 1");
    app.hit_keys(RESOLVE);
    app.until_ready("b.txt");
    app.click("undo-resolve");
    app.until_ready("a.txt");
    assert_eq!(on_disk(&repo, "a.txt"), text);
    assert_eq!(git(&repo, &["ls-files", "-s"]), index);
    assert_eq!((app.left(), app.result()), (2, text));
    assert!(!app.shown("conflict-undo"));
}

/// Another program's change to the file is never written over unasked, and neither is the user's
/// own work in the window.
#[gpui::test]
fn a_change_on_disk_is_the_users_to_settle(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let mut app = open(cx, Some(&repo));
    let folder = dir.path().join("cairn/drafts");
    app.cx.update(|_, cx| crate::drafts::keep_in(folder, cx));
    app.open_conflict("a.txt");
    // Nothing done here yet, so the view follows the file.
    let first = on_disk(&repo, "a.txt").replace("2\n", "two\n");
    std::fs::write(repo.join("a.txt"), &first).unwrap();
    app.until("the view follows", |app| app.result() == first);

    app.hit_keys("enter 1");
    let own = app.result();
    let second = first.replace("3\n", "three\n");
    std::fs::write(repo.join("a.txt"), &second).unwrap();
    app.until("the view asks", |app| {
        app.draw();
        app.shown("conflict-outside")
    });
    // Seen red: the file from disk taken though the draft had changes.
    assert_eq!(app.result(), own);
    app.hit_keys("secondary-s");
    assert_eq!(on_disk(&repo, "a.txt"), second, "nothing is saved over it");
    // Quitting now, with the question open, must not lose it either. Seen red: without the copy.
    let copy = app
        .cx
        .update(|_, cx| crate::drafts::resolution(&repo, Path::new("a.txt"), cx).unwrap());
    crate::app_data::flush();
    assert_eq!(std::fs::read_to_string(copy).unwrap(), own);
    app.click("outside-keep");
    app.hit_keys("secondary-s");
    app.until_written();
    assert_eq!(on_disk(&repo, "a.txt"), own);

    app.hit_keys("u");
    std::fs::write(repo.join("a.txt"), &second).unwrap();
    app.until("the view asks again", |app| {
        app.draw();
        app.shown("conflict-outside")
    });
    app.click("outside-load");
    app.until("the file from disk is shown", |app| app.result() == second);
    assert_eq!(app.failures(), [""; 0]);
}

#[gpui::test]
fn a_file_one_side_deleted_is_kept_or_deleted_with_one_key(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = merging(
        dir.path(),
        &[("a.txt", "1\n2\n"), ("b.txt", "1\n2\n")],
        &[("a.txt", "1\ntwo\n"), ("b.txt", "1\ntwo\n")],
        &[("a.txt", GONE), ("b.txt", GONE)],
    );
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    app.until("the change is shown", |app| {
        app.draw();
        app.shown("conflict-change")
    });
    app.hit_keys("enter 1");
    app.until_ready("b.txt");
    assert_eq!(on_disk(&repo, "a.txt"), "1\ntwo\n");
    app.hit_keys("2");
    app.until("everything is resolved", |app| {
        app.draw();
        app.shown("conflicts-continue")
    });
    assert!(!repo.join("b.txt").exists());
    assert_eq!(git(&repo, &["status", "--porcelain"]), "D  b.txt\n");
    assert_eq!(app.failures(), [""; 0]);
}

#[gpui::test]
fn starting_over_brings_back_gits_own_merge(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = two_files(dir.path());
    let start = on_disk(&repo, "a.txt");
    // Half resolved in an editor before Cairn saw it, with a change of the user's own.
    let edited = start
        .replace("<<<<<<< HEAD\none\n=======\nuno\n>>>>>>> topic\n", "both\n")
        .replace("3\n", "three\n");
    std::fs::write(repo.join("a.txt"), &edited).unwrap();
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    assert_eq!((app.left(), app.result()), (1, edited.clone()));
    app.hit_keys("enter 1");
    assert_eq!(app.left(), 0);
    let conflict = app
        .workspace
        .read_with(app.cx, |workspace, _| workspace.conflict.clone());
    // As the dialog's button does.
    conflict.update_in(app.cx, |view, window, cx| view.start_over(window, cx));
    app.until("git's merge is back", |app| app.result() == start);
    assert_eq!(app.left(), 2);
    app.draw();
    app.hit_keys("secondary-s");
    app.until_written();
    assert_eq!(on_disk(&repo, "a.txt"), start);
}

/// Each step of a rebase has conflicts of its own, in the same file too.
#[gpui::test]
fn the_next_step_of_a_rebase_starts_afresh(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = merging(
        dir.path(),
        &[("a.txt", "1\n2\n3\n4\n5\n6\n")],
        &[("a.txt", "one\n2\n3\n4\n5\nsix\n")],
        &[("a.txt", "uno\n2\n3\n4\n5\n6\n")],
    );
    git(&repo, &["merge", "--abort"]);
    git(&repo, &["switch", "--quiet", "topic"]);
    write(&repo, &[("a.txt", "uno\n2\n3\n4\n5\nseis\n")]);
    git(&repo, &["commit", "--quiet", "-m", "Second on topic"]);
    let rebase = Invocation::new(JobClass::LocalWrite, &repo).args(["rebase", "main"]);
    let stopped = Git::shared().unwrap().run(&rebase).unwrap();
    assert!(!stopped.status.success(), "it didn't conflict");

    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    let continues = |app: &mut App| {
        app.until("the step is resolved", |app| {
            app.draw();
            app.shown("conflicts-continue")
        });
        // Seen red: the button sending its action to what has the focus.
        app.click_unfocused("conflicts-continue");
    };
    app.hit_keys("enter 2");
    app.hit_keys(RESOLVE);
    continues(&mut app);

    app.open_conflict("a.txt");
    app.until("the second step's conflict is shown", |app| {
        app.result().contains("seis")
    });
    assert!(!app.shown("conflict-undo"));
    assert_eq!(app.left(), 1);
    app.draw();
    app.hit_keys("enter 2");
    assert_eq!(app.result(), "uno\n2\n3\n4\n5\nseis\n");
    app.hit_keys(RESOLVE);
    continues(&mut app);
    app.until("the rebase is over", |app| {
        app.draw();
        !app.shown("in-progress")
    });
    let log = git(&repo, &["log", "--format=%s", "-3"]);
    assert_eq!(log, "Second on topic\nOn topic\nOn main\n");
}

/// Lets this much time pass, and draws a frame.
fn later(app: &mut App, ms: u64) {
    let clock = app.cx.executor();
    clock.advance_clock(std::time::Duration::from_millis(ms));
    app.draw();
}

/// How far the sides are scrolled, and the result.
fn scrolled(app: &mut App) -> (f64, f64) {
    let editor = app.ready(|ready| ready.draft.editor.clone());
    let result = editor.read_with(app.cx, |editor, _| -editor.scroll_y_f64());
    (app.conflict(|view| view.scroll.y()), result)
}

#[gpui::test]
fn the_next_conflict_is_glided_to_by_both_parts(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let side = |word: &str| {
        let lines = (0..120).map(|line| match line {
            20 | 30 | 80 => format!("{word} {line}\n"),
            line => format!("{line}\n"),
        });
        lines.collect::<String>()
    };
    let (base, main, topic) = (side("base"), side("main"), side("topic"));
    let repo = merging(
        dir.path(),
        &[("a.txt", &base)],
        &[("a.txt", &main)],
        &[("a.txt", &topic)],
    );
    let mut app = open(cx, Some(&repo));
    app.open_conflict("a.txt");
    // A file opens where it is to be read, and nothing is on its way there.
    let start = scrolled(&mut app);
    assert!(start.0 > 0. && start.1 > 0.);
    later(&mut app, 60);
    // Seen red: `show` gliding to the first conflict.
    assert_eq!(scrolled(&mut app), start);

    app.hit_keys("enter n");
    // Seen red: the result there at once.
    assert_eq!(scrolled(&mut app), start);
    later(&mut app, 30);
    let midway = scrolled(&mut app);
    later(&mut app, 300);
    let end = scrolled(&mut app);
    assert!(
        start.0 < midway.0 && midway.0 < end.0,
        "the sides: {start:?}, {midway:?}, then {end:?}"
    );
    assert!(
        start.1 < midway.1 && midway.1 < end.1,
        "the result: {start:?}, {midway:?}, then {end:?}"
    );
    later(&mut app, 300);
    assert_eq!(scrolled(&mut app), end);

    // The last one is further than a screen away.
    app.hit_keys("n");
    let there = scrolled(&mut app);
    assert!(there.0 > end.0 && there.1 > end.1);
    later(&mut app, 60);
    assert_eq!(scrolled(&mut app), there);
}
