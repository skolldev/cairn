//! The open diff, through the real window with the real Repo service and git behind it.

use std::path::{Path, PathBuf};

use cairn_repo::{JobState, RepoPath};
use gpui::{Modifiers, MouseButton, TestAppContext, point, px, size};

use super::*;
use crate::testing::{App, Release, block_until, git, hook, open, repo_with_commit, slash};

/// Forty numbered lines.
fn numbered() -> Vec<String> {
    (1..=40).map(|line| format!("line {line}\n")).collect()
}

/// A repository whose `file.txt` has forty lines, and changes in the working tree at lines 5, 6
/// and 30: two hunks.
fn changed(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "changed");
    let mut lines = numbered();
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    git(&repo, &["commit", "--quiet", "-am", "forty"]);
    lines[4] = "five\n".to_owned();
    lines[5] = "six\n".to_owned();
    lines[29] = "thirty\n".to_owned();
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    repo
}

impl App<'_> {
    fn open_diff(&mut self, source: DiffSource, path: &str) {
        let path = RepoPath::new(path);
        self.until("the repository is open", |app| {
            app.workspace.read_with(app.cx, |workspace, cx| {
                workspace.repo.read(cx).refs().is_some()
            })
        });
        self.workspace.update(self.cx, |workspace, cx| {
            workspace.selection.update(cx, |selection, cx| {
                selection.open_file(source, path, None, cx)
            });
        });
        self.until_diff("the diff is there", |view| {
            view.is_current() && view.shown.is_some()
        });
    }

    /// How many untracked files are listed, once the lists have been read.
    fn untracked(&mut self) -> Option<usize> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let changes = workspace.repo.read(cx).changes();
            changes.map(|changes| changes.untracked)
        })
    }

    fn view<R>(&mut self, read: impl FnOnce(&DiffView) -> R) -> R {
        self.workspace
            .read_with(self.cx, |workspace, cx| read(workspace.diff.read(cx)))
    }

    /// Waits for the diff to be so, and draws it.
    fn until_diff(&mut self, what: &str, mut done: impl FnMut(&DiffView) -> bool) {
        self.until(what, |app| app.view(&mut done));
        self.draw();
    }

    fn press_keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    /// The middle of a row's line number.
    fn gutter(&mut self, row: usize) -> Point<Pixels> {
        self.view(|view| {
            let bounds = view.scroll.viewport();
            let y = view.geometry.top(row) - view.scroll.y() + 8.;
            point(bounds.left() + px(12.), bounds.top() + px(y as f32))
        })
    }

    fn click_at(&mut self, at: Point<Pixels>, modifiers: Modifiers) {
        self.cx.simulate_click(at, modifiers);
        self.draw();
    }

    /// The row of the line that shows `text`, the added one if there are two.
    fn row(&mut self, text: &str) -> usize {
        self.view(|view| {
            let document = view.document().expect("rows");
            let has = |row: &document::Row| {
                row.lines()
                    .any(|at| text::body(&document.line(at).content) == text.as_bytes())
            };
            document
                .rows
                .iter()
                .rposition(has)
                .unwrap_or_else(|| panic!("no line {text}"))
        })
    }

    /// Changed lines on screen, with git's marks.
    fn changes(&mut self) -> Vec<String> {
        self.view(|view| {
            let Some(document) = view.document() else {
                return Vec::new();
            };
            let lines = document.changed_lines(0..document.rows.len(), None);
            let mark = |at| {
                let line = document.line(at);
                let mark = if line.kind == cairn_repo::LineKind::Added {
                    '+'
                } else {
                    '-'
                };
                format!(
                    "{mark}{}",
                    String::from_utf8_lossy(text::body(&line.content))
                )
            };
            lines.into_iter().map(mark).collect()
        })
    }

    fn picked(&mut self) -> usize {
        self.view(|view| view.picked.as_ref().map_or(0, |picked| picked.lines.len()))
    }
}

#[gpui::test]
fn dragging_over_line_numbers_stages_just_those_lines(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    assert_eq!(
        app.changes(),
        ["-line 5", "-line 6", "+five", "+six", "-line 30", "+thirty"]
    );

    // From the first added line to the second, letting go on the second.
    let (five, six) = (app.row("five"), app.row("six"));
    let (from, to) = (app.gutter(five), app.gutter(six));
    app.cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    app.cx
        .simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    app.cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    app.draw();
    assert_eq!(app.picked(), 2);
    app.click("stage-lines");
    app.until_diff("the staged lines are gone", |view| {
        view.document().is_some_and(|document| document.added == 1)
    });
    assert_eq!(app.changes(), ["-line 5", "-line 6", "-line 30", "+thirty"]);
    let staged = git(&repo, &["diff", "--cached", "--unified=0"]);
    assert!(
        staged.contains("\n+five\n") && staged.contains("\n+six\n"),
        "{staged}"
    );
    assert!(
        !staged.contains("\n-line"),
        "only the added lines were chosen: {staged}"
    );
    assert_eq!(app.picked(), 0);
}

#[gpui::test]
fn s_stages_the_hunk_and_goes_on_to_the_next_until_nothing_is_left(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = long(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    // By the second hunk's own button, with the current line still in the first.
    app.click("stage-hunk:1");
    app.until_diff("the second hunk is staged", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 2)
    });
    // Seen red with what was applied ignored in `show`: the current line stayed in the first.
    let third = app.row("line 850");
    assert_eq!(app.view(|view| view.cursor), Some(third));
    app.press_keys("s");
    app.until_diff("the third hunk is staged", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 1)
    });
    // None after it, so back to the one that is left.
    app.press_keys("s");
    // The panel closes a file with nothing left to stage, once it has read that.
    app.until_diff("nothing is left", |view| view.open.is_none());
    assert_eq!(git(&repo, &["diff"]), "");
}

#[gpui::test]
fn lines_come_back_out_of_the_index(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    git(&repo, &["add", "file.txt"]);
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Staged, "file.txt");
    let row = app.row("thirty");
    let (removed, added) = (app.gutter(row - 1), app.gutter(row));
    app.click_at(removed, Modifiers::default());
    app.click_at(added, Modifiers::shift());
    // Seen red with Shift ignored.
    assert_eq!(app.picked(), 2, "Shift reaches from the first press");
    app.press_keys("u");
    app.until_diff("the lines are unstaged", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 1)
    });
    let unstaged = git(&repo, &["diff", "--unified=0"]);
    assert!(unstaged.contains("-line 30\n+thirty\n"), "{unstaged}");
    assert!(!unstaged.contains("+five"), "{unstaged}");
}

#[gpui::test]
fn discarding_asks_first_and_then_changes_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    app.press_keys("backspace");
    // The control for what follows: a yes to the question does it.
    assert!(app.view(|view| view.applying.is_none()));
    let read = || std::fs::read_to_string(repo.join("file.txt")).unwrap();
    assert!(read().contains("five\nsix\n"));
    app.draw();
    app.click("dialog:submit");
    app.until_diff("the hunk is gone", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 1)
    });
    assert!(read().contains("line 5\nline 6\n"));
    assert!(read().contains("thirty\n"), "the other hunk stays");
}

#[gpui::test]
fn lines_of_a_file_that_changed_meanwhile_are_not_staged_and_the_new_diff_shows(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    let content = std::fs::read_to_string(repo.join("file.txt")).unwrap();
    // The window hasn't heard of this when the key is pressed.
    std::fs::write(repo.join("file.txt"), content.replace("six", "sechs")).unwrap();
    app.press_keys("s");
    app.until("git was not asked", |app| {
        let jobs = app.jobs_seen();
        jobs.iter().any(|(_, state)| {
            matches!(state, JobState::Done(Err(error)) if error.contains("has changed since"))
        })
    });
    app.until_diff("the new diff shows", |view| {
        view.document().is_some_and(|document| {
            let mut lines = document.rows.iter().flat_map(|row| row.lines());
            lines.any(|at| document.line(at).content == b"sechs\n")
        })
    });
    assert_eq!(git(&repo, &["diff", "--cached"]), "");
    // And from this one it works.
    app.press_keys("s");
    app.until_diff("the hunk is staged", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 1)
    });
    assert!(git(&repo, &["diff", "--cached"]).contains("+sechs"));
}

#[gpui::test]
fn a_hunk_git_could_not_stage_can_be_staged_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    // As if another git were at work.
    let lock = repo.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    app.press_keys("s");
    app.until("git refused", |app| {
        let jobs = app.jobs_seen();
        jobs.iter()
            .any(|(_, state)| matches!(state, JobState::Done(Err(_))))
    });
    std::fs::remove_file(&lock).unwrap();
    // Seen red with a failed Job not heard of: the diff waited for it for ever.
    app.press_keys("s");
    app.until_diff("the hunk is staged", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 1)
    });
}

#[gpui::test]
fn a_line_of_an_untracked_file_is_staged_and_the_rest_is_left_unstaged(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "new");
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a new file.txt"), "one\r\ntwo\r\nthree").unwrap();
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Untracked, "a new file.txt");
    let row = app.row("two");
    let at = app.gutter(row);
    app.click_at(at, Modifiers::default());
    app.press_keys("enter");
    // Seen red with the request left as it was: an untracked file is all new, always.
    app.until_diff("the rest is left", |view| {
        view.document().is_some_and(|document| document.added == 2)
    });
    assert_eq!(app.changes(), ["+one", "+three"]);
    assert_eq!(git(&repo, &["show", ":a new file.txt"]), "two\r\n");
    app.press_keys("enter");
    app.until_diff("another line or two are staged", |view| {
        view.document().is_none_or(|document| document.added < 2)
    });
}

#[gpui::test]
fn an_untracked_file_stays_open_while_its_lines_are_staged(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "slow");
    std::fs::write(repo.join("new.txt"), "one\ntwo\nthree\n").unwrap();
    // Once the line is in the index, git waits before the Job can end, and so does the read of the
    // Unstaged list, which hashes the file. The untracked files are read meanwhile.
    let (staged, release) = (dir.path().join("staged"), dir.path().join("release"));
    let release = Release(release);
    let wait = block_until(&release.0, dir.path());
    let hooked = format!("touch '{}'\n{wait}", slash(&staged));
    hook(&repo, "post-index-change", &hooked);
    let filter = dir.path().join("filter.sh");
    let index = slash(&repo.join(".git/index"));
    let slow = format!("if grep -q new.txt '{index}'; then\n{wait}fi\ncat\n");
    std::fs::write(&filter, slow).unwrap();
    let command = format!("sh '{}'", slash(&filter));
    git(&repo, &["config", "filter.slow.clean", &command]);
    std::fs::write(repo.join(".git/info/attributes"), "new.txt filter=slow\n").unwrap();

    let mut app = open(cx, Some(&repo));
    app.until("the file is listed", |app| app.untracked() == Some(1));
    app.open_diff(DiffSource::Untracked, "new.txt");
    let row = app.row("two");
    let at = app.gutter(row);
    app.click_at(at, Modifiers::default());
    // The window does nothing else until the untracked files have been read, so it hears of the
    // Job and of them at once. Nothing says when that read has ended, and too short a wait only
    // proves less.
    app.cx.update(|window, cx| {
        window.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while !staged.exists() {
        assert!(Instant::now() < deadline, "the line was never staged");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_secs(1));
    app.until("it isn't untracked any more", |app| {
        app.untracked() == Some(0)
    });
    assert!(app.view(|view| view.open.is_some()), "it was closed");

    release.release();
    app.until_diff("the rest is left", |view| {
        view.document().is_some_and(|document| document.added == 2)
    });
    assert_eq!(app.changes(), ["+one", "+three"]);
}

#[gpui::test]
fn an_answer_to_another_question_is_ignored(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    std::fs::write(repo.join("other.txt"), "other\n").unwrap();
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Untracked, "other.txt");
    let answer = app.view(|view| DiffAnswer {
        request: view.shown.as_ref().unwrap().request.clone(),
        diff: view.shown.as_ref().unwrap().diff.clone(),
        picture: None,
    });
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let changes = app.changes();
    // As if the other file's diff had taken longer than this one's.
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.diff.update(cx, |view, cx| {
            let mut current = answer.clone();
            view.answered(&Ok(answer), cx);
            // Seen red with every answer taken.
            assert!(view.is_current(), "still the file that is open");
            // The control: the same content is taken when it answers what is open.
            current.request = view.open.clone().unwrap();
            view.answered(&Ok(current), cx);
        });
    });
    assert_ne!(app.changes(), changes);
    assert_eq!(app.changes(), ["+other"]);
}

#[gpui::test]
fn a_file_with_no_difference_left_says_so_in_place_of_the_old_lines(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.diff.update(cx, |view, cx| {
            let request = view.open.clone().unwrap();
            view.answered(
                &Ok(DiffAnswer {
                    request,
                    diff: None,
                    picture: None,
                }),
                cx,
            );
        });
    });
    app.draw();
    assert!(app.shown("diff-state:Nothing left to stage"));
}

#[gpui::test]
fn colours_that_arrive_later_leave_the_chosen_lines_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.row("six");
    let at = app.gutter(row);
    app.click_at(at, Modifiers::default());
    assert_eq!(app.picked(), 1);
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.diff.update(cx, |view, cx| {
            let shown = view.shown.as_ref().unwrap();
            let mut diff = (**shown.diff.as_ref().unwrap()).clone();
            if let DiffBody::Text(text) = &mut diff.body {
                text.highlights = Some(Arc::default());
            }
            let request = shown.request.clone();
            let diff = Some(Arc::new(diff));
            let answer = DiffAnswer {
                request,
                diff,
                picture: None,
            };
            view.answered(&Ok(answer), cx);
        });
    });
    // Seen red with `same_lines` never true.
    assert_eq!(app.picked(), 1);
    assert_eq!(app.view(|view| view.cursor), Some(row));
}

#[gpui::test]
fn a_hidden_change_of_whitespace_cannot_be_staged_by_line(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    app.press_keys("w");
    app.until_diff("whitespace is ignored", |view| {
        view.shown
            .as_ref()
            .is_some_and(|shown| shown.request.ignore_whitespace)
    });
    app.press_keys("s");
    // Seen red with `staging` not asking whether whitespace is ignored.
    assert!(app.view(|view| view.applying.is_none()));
    assert!(app.jobs_seen().is_empty());
    // And back: the same key stages again.
    app.press_keys("w");
    app.until_diff("whitespace shows", |view| {
        view.shown
            .as_ref()
            .is_some_and(|shown| !shown.request.ignore_whitespace)
    });
    app.press_keys("s");
    app.until("the hunk is staged", |app| {
        app.jobs_seen()
            .iter()
            .any(|(_, state)| *state == JobState::Done(Ok(())))
    });
}

#[gpui::test]
fn side_by_side_stages_a_changed_line_with_the_one_it_replaces(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    app.click("diff-split");
    assert!(app.view(|view| view.geometry.split));
    let row = app.row("thirty");
    let at = app.gutter(row);
    app.click_at(at, Modifiers::default());
    // Seen red with a press taking the lines of one side.
    assert_eq!(app.picked(), 2);
    app.click_at(at, Modifiers::alt());
    assert_eq!(app.picked(), 1, "Alt takes one side only");
    app.click("diff-split");
    assert!(!app.view(|view| view.geometry.split));
}

/// A repository whose `file.txt` has 900 lines, of which three far apart are changed.
fn long(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "long");
    let mut lines: Vec<String> = (0..900).map(|line| format!("line {line}\n")).collect();
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    git(&repo, &["commit", "--quiet", "-am", "long"]);
    for line in [100, 500, 850] {
        lines[line] = format!("new {line}\n");
    }
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    repo
}

#[gpui::test]
fn the_keyboard_goes_from_change_to_change_and_scrolls_with_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = long(dir.path());
    let mut app = open(cx, Some(&repo));
    app.cx.simulate_resize(size(px(1200.), px(300.)));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());

    let in_view = |app: &mut App| {
        app.view(|view| {
            let top = view.geometry.top(view.cursor.unwrap()) - view.scroll.y();
            top >= 0. && top < view.scroll.height()
        })
    };
    app.press_keys("n");
    assert!(app.shown("diff-change:1/3"));
    app.press_keys("n n");
    assert!(app.shown("diff-change:3/3"));
    assert!(in_view(&mut app));
    let scrolled = app.view(|view| view.scroll.y());
    assert!(scrolled > 0., "the last change was below the window");
    app.press_keys("n");
    assert!(app.shown("diff-change:3/3"), "there is none after the last");
    app.press_keys("p p");
    assert!(app.shown("diff-change:1/3"));
    assert!(in_view(&mut app));

    // The whole file, with the same change still in view.
    app.press_keys("= = = = =");
    app.until_diff("the whole file shows", |view| {
        view.document()
            .is_some_and(|document| document.rows.len() > 900)
    });
    assert!(in_view(&mut app));
    app.press_keys("end");
    let last = app.view(|view| view.document().unwrap().rows.len() - 1);
    assert_eq!(app.view(|view| view.cursor), Some(last));
    assert!(in_view(&mut app));
}

#[gpui::test]
fn showing_what_is_hidden_between_hunks_leaves_the_other_gaps_closed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let gaps = |view: &DiffView| {
        let parts = &view.document().unwrap().parts;
        parts
            .iter()
            .map(|part| part.above.as_ref().map(|gap| gap.len()))
            .collect::<Vec<_>>()
    };
    assert_eq!(app.view(gaps), [Some(1), Some(17)]);
    app.click("show-all:1");
    app.until_diff("the two hunks meet", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 1)
    });
    // Seen red with every line git prints shown.
    assert_eq!(app.view(gaps), [Some(1)], "line 1 is still hidden");
    // A hunk is what is under one heading, and the patch for it is still exact.
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    app.press_keys("enter");
    app.until_diff("everything is staged", |view| view.open.is_none());
    assert_eq!(git(&repo, &["diff"]), "");
}

#[gpui::test]
fn the_current_line_comes_along_when_the_wheel_scrolls_it_away(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = long(dir.path());
    let mut app = open(cx, Some(&repo));
    app.cx.simulate_resize(size(px(1200.), px(320.)));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    app.cx.simulate_event(gpui::ScrollEvent {
        position: row,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-450.))),
        ..Default::default()
    });
    app.draw();
    // What is now in view is the last hunk, and that is the one a key acts on.
    app.press_keys("s");
    app.until_diff("a hunk is staged", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 2)
    });
    let staged = git(&repo, &["diff", "--cached"]);
    assert!(staged.contains("+new 850"), "{staged}");
}

#[gpui::test]
fn copying_takes_the_text_without_the_marks(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "tabs");
    std::fs::write(repo.join("file.txt"), "one\n\ttwo three\nfour\n").unwrap();
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.row("\ttwo three");
    let gutter = app.gutter(row);
    let copied = |app: &mut App| {
        app.press_keys(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        app.cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    };
    // Lines chosen by their numbers.
    app.click_at(gutter, Modifiers::default());
    let next = gutter + point(px(0.), px(20.));
    app.click_at(next, Modifiers::shift());
    assert_eq!(copied(&mut app), "\ttwo three\nfour\n");
    // Text, from the middle of one line into the next.
    let left = app.view(|view| {
        let char = view.metrics.as_ref().unwrap().char;
        (view.scroll.viewport().left() + view.geometry.gutter, char)
    });
    let at = |column: f32, row: Point<Pixels>| point(left.0 + left.1 * (column + 0.1), row.y);
    let (from, to) = (at(8., gutter), at(2., next));
    app.cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    app.cx
        .simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    app.cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    app.draw();
    // Seen red with the drawn offsets used on the line itself, whose tab is one byte.
    assert_eq!(copied(&mut app), "three\nfo");
}

#[gpui::test]
fn escape_gives_up_the_chosen_lines_before_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = changed(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.row("six");
    let at = app.gutter(row);
    app.click_at(at, Modifiers::default());
    app.press_keys("escape");
    assert_eq!(app.picked(), 0);
    // Seen red with Escape always closing.
    assert!(app.shown("diff"));
    app.press_keys("escape");
    assert!(!app.shown("diff"));
}

#[gpui::test]
fn a_change_from_outside_keeps_the_place_in_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = long(dir.path());
    let mut app = open(cx, Some(&repo));
    app.cx.simulate_resize(size(px(1200.), px(300.)));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let row = app.gutter(1);
    app.click_at(row, Modifiers::default());
    app.press_keys("n n");
    let place = |app: &mut App| {
        let row = app.row("new 500");
        app.view(|view| (view.geometry.top(row) - view.scroll.y(), view.scroll.y()))
    };
    let (before, scrolled) = place(&mut app);
    // The first change goes, and with it everything below moves up in the diff.
    let content = std::fs::read_to_string(repo.join("file.txt")).unwrap();
    std::fs::write(
        repo.join("file.txt"),
        content.replace("new 100", "line 100"),
    )
    .unwrap();
    app.until_diff("the first hunk is gone", |view| {
        view.document()
            .is_some_and(|document| document.parts.len() == 2)
    });
    let (after, now) = place(&mut app);
    // Seen red with the new diff shown from its top.
    assert_eq!(after, before);
    assert!(now < scrolled, "the control: it had to scroll for that");
}

/// A white PNG of this many pixels.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(width, height, image::Rgba([255; 4]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[gpui::test]
fn a_changed_picture_shows_both_sides_and_is_staged_whole_from_the_keyboard(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "pictures");
    std::fs::write(repo.join("logo.png"), png(20, 10)).unwrap();
    std::fs::write(repo.join("broken.png"), b"no picture\0").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "pictures"]);
    std::fs::write(repo.join("logo.png"), png(30, 40)).unwrap();
    std::fs::write(repo.join("broken.png"), b"none either\0").unwrap();
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "logo.png");
    app.until("both sides are shown", |app| {
        app.draw();
        app.shown("diff-picture:Before:20x10") && app.shown("diff-picture:After:30x40")
    });

    app.workspace.update_in(app.cx, |workspace, window, cx| {
        let focus = workspace.diff.focus_handle(cx);
        window.focus(&focus, cx);
    });
    app.press_keys("s");
    app.until("it is staged", |_| {
        git(&repo, &["diff", "--cached", "--name-only"]).trim() == "logo.png"
    });

    // What can't be decoded is a binary file like any other.
    app.open_diff(DiffSource::Unstaged, "broken.png");
    app.until("it says so", |app| {
        app.draw();
        app.shown("diff-state:Binary file")
    });
    assert!(!app.shown("diff-pictures"));
}

#[gpui::test]
fn a_diff_too_large_to_show_can_be_shown_anyway(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "long");
    let long: String = (0..100_001).map(|n| format!("{n}\n")).collect();
    std::fs::write(repo.join("long.txt"), long).unwrap();
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Untracked, "long.txt");
    app.draw();
    app.click("show-anyway");
    app.until_diff("its lines are there", |view| {
        view.document()
            .is_some_and(|document| document.rows.len() > 100_000)
    });
    // The next file asks for no more than usual.
    app.open_diff(DiffSource::Unstaged, "file.txt");
    assert!(!app.view(|view| view.open.as_ref().unwrap().unlimited));
}

/// `file.txt` with a change every ten lines, and a hundred new lines before the last of them.
fn many_changes(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "many");
    let mut lines: Vec<String> = (1..=300).map(|line| format!("line {line}\n")).collect();
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    git(&repo, &["commit", "--quiet", "-am", "many"]);
    for at in (4..200).step_by(10) {
        lines[at] = format!("changed {at}\n");
    }
    lines[290] = "last\n".to_owned();
    let new = (0..100).map(|line| format!("new {line}\n"));
    lines.splice(250..250, new);
    std::fs::write(repo.join("file.txt"), lines.concat()).unwrap();
    repo
}

/// Lets this much time pass, and draws the frame that was asked for.
fn later(app: &mut App, ms: u64) {
    let clock = app.cx.executor();
    clock.advance_clock(Duration::from_millis(ms));
    app.cx.update(|window, cx| window.simulate_next_frame(cx));
    app.draw();
}

fn scrolled(app: &mut App) -> f64 {
    app.view(|view| view.scroll.y())
}

fn wheel(app: &mut App, by: f32) {
    let position = app.view(|view| view.scroll.viewport().center());
    app.cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-by))),
        ..Default::default()
    });
    app.draw();
}

/// Scrolls until the next change is just out of view, and goes there with the key. Gives its row.
fn glide_to_the_next(app: &mut App) -> usize {
    later(app, 300);
    let down = app.view(|view| {
        let row = view.cursor.expect("a current line");
        let from_top = view.geometry.top(row) - view.scroll.y();
        view.scroll.height() - 60. - from_top
    });
    wheel(app, -down as f32);
    let next = app.view(|view| {
        let changes = &view.document().expect("rows").changes;
        let after = |change: &&document::Change| Some(change.rows.start) > view.cursor;
        changes.iter().find(after).expect("one more").rows.start
    });
    app.press_keys("n");
    assert!(is_gliding(app));
    next
}

/// Whether the next frame will be scrolled further than this one, by no doing of the user.
fn is_gliding(app: &mut App) -> bool {
    app.view(|view| view.scroll.is_gliding())
}

#[gpui::test]
fn the_next_change_is_glided_to_unless_it_is_far_or_the_key_is_held(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = many_changes(dir.path());
    let mut app = open(cx, Some(&repo));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let diff = app.workspace.read_with(app.cx, |w, _| w.diff.clone());
    let focus = diff.read_with(app.cx, |diff, _| diff.focus.clone());
    app.cx.update(|window, cx| window.focus(&focus, cx));
    app.draw();
    assert_eq!(scrolled(&mut app), 0.);
    app.press_keys("n n n n n n n");
    later(&mut app, 300);

    let from_top = |app: &mut App, row| app.view(|v| v.geometry.top(row) - v.scroll.y());
    let next = glide_to_the_next(&mut app);
    let start = scrolled(&mut app);
    later(&mut app, 40);
    let midway = scrolled(&mut app);
    later(&mut app, 200);
    let end = scrolled(&mut app);
    assert!(
        start < midway && midway < end,
        "{start}, {midway}, then {end}"
    );
    // Seen red: the current line going along with what is in view on the way there.
    assert_eq!(app.view(|view| view.cursor), Some(next));
    assert!(!is_gliding(&mut app), "it goes on when it is there");
    let place = from_top(&mut app, next);

    // While the key is held each press after the first is there at once. Seen red: `again` left out
    // of `glide_to`.
    glide_to_the_next(&mut app);
    for _ in 0..4 {
        later(&mut app, 30);
        app.press_keys("n");
        assert!(!is_gliding(&mut app), "a held key lags behind");
    }

    // The wheel scrolls on from there, however early it is turned. Seen red: `by` counting from
    // where the view is just then.
    let next = glide_to_the_next(&mut app);
    later(&mut app, 20);
    wheel(&mut app, 3.);
    assert!(!is_gliding(&mut app));
    assert_eq!(from_top(&mut app, next), place - 3.);

    // Past the hundred new lines nothing on screen would be in view on both ends.
    app.press_keys("end");
    app.press_keys("p");
    later(&mut app, 300);
    let before = scrolled(&mut app);
    app.press_keys("p");
    // Seen red: any distance glided over.
    assert!(!is_gliding(&mut app));
    let by = before - scrolled(&mut app);
    assert!(by >= app.view(|view| view.scroll.height()), "only {by}");
}

#[gpui::test]
fn less_motion_goes_to_the_next_change_at_once(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = many_changes(dir.path());
    let mut app = open(cx, Some(&repo));
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.open_diff(DiffSource::Unstaged, "file.txt");
    let diff = app.workspace.read_with(app.cx, |w, _| w.diff.clone());
    let focus = diff.read_with(app.cx, |diff, _| diff.focus.clone());
    app.cx.update(|window, cx| window.focus(&focus, cx));
    app.draw();
    while scrolled(&mut app) == 0. {
        later(&mut app, 300);
        app.press_keys("n");
        // Seen red: `still` left out of `glide_to`.
        assert!(!is_gliding(&mut app));
    }
}
