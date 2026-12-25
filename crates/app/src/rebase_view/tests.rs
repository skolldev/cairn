//! Interactive rebase in the real window with real git behind it: keys and clicks in, the plan on
//! screen and the repository on disk out.

use std::path::{Path, PathBuf};

use cairn_repo::{DiffSource, JobKind, JobState, LocalWrite, Oid, RebaseFrom, RepoPath};
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext};

use super::Quick;
use crate::selection::Selected;
use crate::testing::{App, git, hermetic, open, repo_with_commit};

/// The keys that start the rebase, and that leave a message.
const START: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};

struct Fixture {
    repo: PathBuf,
    dir: tempfile::TempDir,
}

/// `base`, and then `one` to `five`, each with a file of its own, on `main`.
fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    for (key, value) in [
        ("user.name", "Cairn Test"),
        ("user.email", "test@cairn.invalid"),
    ] {
        git(&repo, &["config", key, value]);
    }
    let f = Fixture { repo, dir };
    for name in ["one", "two", "three", "four", "five"] {
        f.commit(&format!("{name}.txt"), name, name);
    }
    f
}

impl Fixture {
    fn commit(&self, file: &str, text: &str, message: &str) {
        std::fs::write(self.repo.join(file), format!("{text}\n")).unwrap();
        git(&self.repo, &["add", "."]);
        git(&self.repo, &["commit", "--quiet", "-m", message]);
    }

    fn id(&self, name: &str) -> Oid {
        id(&self.repo, name)
    }

    /// The window, once the history and the files have been read.
    fn open<'a>(&self, cx: &'a mut TestAppContext) -> App<'a> {
        let mut app = open(cx, Some(&self.repo));
        app.until("the repository is read", |app| {
            app.draw();
            let repo = app.workspace.read_with(app.cx, |w, _| w.repo.clone());
            repo.read_with(app.cx, |repo, _| {
                repo.uncommitted().is_some()
                    && repo.state().is_some()
                    && repo.history().is_some_and(|history| history.complete)
            })
        });
        app
    }

    /// Opens the plan of what comes after `base`.
    fn plan<'a>(&self, cx: &'a mut TestAppContext, first: &str) -> App<'a> {
        let mut app = self.open(cx);
        app.plan(RebaseFrom::Commit(self.id(first)));
        app
    }

    fn subjects(&self) -> Vec<String> {
        let log = git(&self.repo, &["log", "--format=%s"]);
        log.lines().map(str::to_owned).collect()
    }
}

fn id(repo: &Path, name: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", name]).trim())
}

impl App<'_> {
    fn plan(&mut self, from: RebaseFrom) {
        self.operate(|operations, window, cx| operations.plan_rebase(from, window, cx));
        self.until("the plan is open", |app| {
            app.draw();
            app.shown("rebase:list")
        });
    }

    fn quick(&mut self, commit: Oid, how: Quick) {
        self.operate(|operations, window, cx| operations.change_commit(commit, how, window, cx));
    }

    /// Waits for a marker, a Local write behind any that was sent so far, and checks that none of
    /// them was a rebase.
    fn never_rebased(&mut self) {
        let marker = LocalWrite::CreateTag {
            name: "marker".to_owned(),
            at: None,
            message: None,
        };
        self.operate(|operations, _, _| operations.write(marker.clone()));
        self.until("the marker is written", |app| {
            let marker = (JobKind::Write(marker.clone()), JobState::Done(Ok(())));
            app.jobs_seen().contains(&marker)
        });
        let rebases = |kind: &JobKind| matches!(kind, JobKind::Write(LocalWrite::RebasePlan(_)));
        assert!(!self.jobs_seen().iter().any(|(kind, _)| rebases(kind)));
    }

    fn what_is_selected(&mut self) -> Selected {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.selection.read(cx).selected().clone()
        })
    }

    /// The dialog's question is on screen, with its field focused.
    fn until_asked(&mut self) {
        self.until("a dialog is open", |app| {
            app.draw();
            app.shown("dialog:submit")
        });
        self.draw();
    }

    /// Waits until the last Job has ended, and says how.
    fn until_ended(&mut self) -> (JobKind, JobState) {
        self.until("the Job has ended", |app| {
            app.draw();
            let jobs = app.jobs_seen();
            jobs.last()
                .is_some_and(|(_, state)| !matches!(state, JobState::Queued | JobState::Running))
        });
        self.jobs_seen().pop().unwrap()
    }

    /// Whether the outcome shows these commits, from the newest on.
    fn makes(&mut self, commits: &[(&str, &str)]) {
        assert!(
            self.shown(&format!("rebase:result:{}", commits.len())),
            "not {} commits",
            commits.len()
        );
        for (line, (kind, subject)) in commits.iter().enumerate() {
            let selector = format!("rebase:made:{line}:{kind}:{subject}");
            assert!(self.shown(&selector), "{selector} isn't shown");
        }
    }

    fn drag(&mut self, from: &str, to: &str, below_middle: bool, drop: bool) {
        let from = self.bounds(from).unwrap().center();
        let to = self.bounds(to).unwrap();
        let mut at = to.center();
        at.y += if below_middle {
            to.size.height / 4.
        } else {
            -to.size.height / 4.
        };
        let modifiers = Modifiers::default();
        self.cx.simulate_event(MouseDownEvent {
            position: from,
            modifiers,
            button: MouseButton::Left,
            click_count: 1,
            first_mouse: false,
        });
        for position in [from + gpui::point(gpui::px(0.), gpui::px(6.)), at, at] {
            self.cx.simulate_event(MouseMoveEvent {
                position,
                modifiers,
                pressed_button: Some(MouseButton::Left),
            });
            self.draw();
        }
        if drop {
            self.cx.simulate_event(MouseUpEvent {
                position: at,
                modifiers,
                button: MouseButton::Left,
                click_count: 1,
            });
            self.draw();
        }
    }
}

fn row(f: &Fixture, name: &str) -> String {
    format!("rebase:row:{}", f.id(name).short(7))
}

fn action(f: &Fixture, name: &str, action: &str) -> String {
    format!("rebase:action:{}:{action}", f.id(name).short(7))
}

#[gpui::test]
fn a_plan_is_made_with_the_keyboard_and_becomes_what_it_showed(cx: &mut TestAppContext) {
    let f = fixture();
    let before = f.id("HEAD");
    let mut app = f.plan(cx, "HEAD~4");
    // It opens at the commit it starts from, the lowest.
    assert!(app.shown("rebase:start:Start rebase"));
    app.press(START);

    // `two` into `one`, with both messages, `three` away, and `four` above `five`.
    app.press("up s up d up alt-up");
    app.makes(&[("new", "four"), ("new", "five"), ("new", "one")]);
    // Undo closes a message that is being written, with what was typed.
    app.press("enter");
    app.write_text("x");
    app.makes(&[("new", "fourx"), ("new", "five"), ("new", "one")]);
    app.click("rebase:undo");
    assert!(!app.shown("rebase:message-field"));
    app.makes(&[("new", "four"), ("new", "five"), ("new", "one")]);
    app.press("p");
    assert!(app.shown(&action(&f, "HEAD~3", "Squash")));
    assert!(app.shown(&action(&f, "HEAD~2", "Drop")));

    // Letters in a message are letters. Seen red: the list's context around the field.
    app.press("end enter end");
    app.write_text(" pdfsre");
    app.press(START);
    app.never_rebased();
    app.makes(&[("new", "four"), ("new", "five"), ("new", "one pdfsre")]);
    assert!(app.shown("rebase:start:Start rebase: rewrites 3 commits, melds 1, drops 1"));

    app.press(START);
    let (_, state) = app.until_ended();
    assert_eq!(state, JobState::Done(Ok(())));
    assert_eq!(f.subjects(), ["four", "five", "one pdfsre", "base"]);
    let message = git(&f.repo, &["log", "-1", "--format=%B", "HEAD~2"]);
    assert_eq!(message.trim_end(), "one pdfsre\n\ntwo");
    app.until("the plan is closed", |app| {
        app.draw();
        !app.shown("rebase")
    });

    app.wait_for("offer:Undo rebase");
    app.click("offer:Undo rebase");
    app.until("it is undone", |_| f.id("HEAD") == before);
}

#[gpui::test]
fn commits_below_the_first_change_keep_their_ids_and_the_button_counts_the_rest(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let before: Vec<String> = git(&f.repo, &["rev-list", "HEAD"])
        .lines()
        .map(str::to_owned)
        .collect();
    let mut app = f.plan(cx, "HEAD~4");
    // Space goes through the actions: Reword leaves the message, and with it the commit, alone.
    app.press("up up space");
    assert!(app.shown(&action(&f, "HEAD~2", "Reword")));
    assert!(app.shown("rebase:start:Start rebase"));
    app.press("p alt-up");
    app.makes(&[
        ("new", "five"),
        ("new", "three"),
        ("new", "four"),
        ("same", "two"),
        ("same", "one"),
    ]);
    assert!(app.shown("rebase:start:Start rebase: rewrites 3 commits"));
    app.click("rebase:start:Start rebase: rewrites 3 commits");
    app.until_ended();
    let after = git(&f.repo, &["rev-list", "HEAD"]);
    let new = after
        .lines()
        .filter(|id| !before.contains(&(*id).to_owned()));
    assert_eq!(new.count(), 3);
}

#[gpui::test]
fn changes_to_the_plan_can_be_taken_back_and_cancel_asks_only_when_there_are_any(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let before = f.id("HEAD");
    let mut app = f.plan(cx, "HEAD~4");
    app.press("shift-up shift-up f");
    // The first commit has nothing below it, so it can't start, and says which is in the way.
    assert!(app.shown("rebase:problem:0"));
    assert!(app.shown("rebase:impossible"));
    app.press(START);
    app.never_rebased();
    let undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    app.press(undo);
    assert!(app.shown(&action(&f, "HEAD~2", "Pick")));
    app.click("rebase:redo");
    assert!(app.shown(&action(&f, "HEAD~2", "Fixup")));

    app.press("escape");
    app.until_asked();
    // Seen red: a `Verdict` that isn't `danger`, which Enter takes.
    app.press("enter");
    assert!(app.shown("rebase:list"), "Enter threw the plan away");
    assert!(!app.shown("dialog:submit"));
    assert!(app.shown(&action(&f, "HEAD~2", "Fixup")));
    app.click("rebase:undo");
    app.press("escape");
    assert!(!app.shown("dialog:submit"), "there was nothing to ask");
    assert!(!app.shown("rebase"));
    assert!(app.shown("graph"));
    // The graph has the keyboard again. Seen red: focus left with the list that is gone.
    app.press("home down");
    assert_eq!(app.what_is_selected(), Selected::Commit(before.clone()));
    assert_eq!(f.id("HEAD"), before);
}

#[gpui::test]
fn a_commit_can_be_dragged_but_not_past_a_merge(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "-c", "side", "HEAD~1"]);
    f.commit("side.txt", "side", "side");
    git(&f.repo, &["switch", "--quiet", "main"]);
    git(
        &f.repo,
        &["merge", "--quiet", "--no-ff", "-m", "merge side", "side"],
    );
    f.commit("six.txt", "six", "six");
    f.commit("seven.txt", "seven", "seven");
    let mut app = f.plan(cx, "HEAD~6");

    let (six, seven) = (row(&f, "HEAD~1"), row(&f, "HEAD"));
    app.drag(&six, &seven, false, false);
    assert!(app.shown("rebase:gap"), "nothing shows where it goes");
    app.drag(&six, &seven, false, true);
    app.makes(&[
        ("new", "six"),
        ("new", "seven"),
        ("same", "merge side"),
        ("same", "side"),
        ("same", "five"),
        ("same", "four"),
        ("same", "three"),
        ("same", "two"),
    ]);
    // Far below the merge is as far as it can go: right above it, where it came from. Seen red:
    // the whole list taken for one stretch, in `drag_over` and `order_after`.
    app.drag(&six, &row(&f, "HEAD~6"), true, false);
    let (gap, merge) = (app.bounds("rebase:gap"), app.bounds(&row(&f, "HEAD~2")));
    assert!(gap.unwrap().bottom() <= merge.unwrap().top());
    app.drag(&six, &row(&f, "HEAD~6"), true, true);
    app.makes(&[
        ("same", "seven"),
        ("same", "six"),
        ("same", "merge side"),
        ("same", "side"),
        ("same", "five"),
        ("same", "four"),
        ("same", "three"),
        ("same", "two"),
    ]);
}

#[gpui::test]
fn a_file_opens_over_the_plan_and_closes_to_it(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.plan(cx, "HEAD~4");
    app.press("up d");
    let commit = f.id("HEAD~3");
    app.workspace.update(app.cx, |workspace, cx| {
        workspace.selection.update(cx, |selection, cx| {
            let source = DiffSource::Commit(commit);
            selection.open_file(source, RepoPath::new("two.txt"), None, cx);
        });
    });
    app.wait_for("diff");
    assert!(!app.shown("rebase:list"));
    // Seen red: the keys still going to the list, which isn't drawn.
    app.press("escape");
    app.wait_for("rebase:list");
    // The plan is as it was, and its list has the keyboard.
    assert!(app.shown(&action(&f, "HEAD~3", "Drop")));
    app.press("p");
    assert!(app.shown(&action(&f, "HEAD~3", "Pick")));
}

#[gpui::test]
fn it_warns_of_commits_on_a_remote_only_when_they_change(cx: &mut TestAppContext) {
    let f = fixture();
    let origin = f.dir.path().join("origin.git");
    let url = origin.to_str().unwrap();
    git(f.dir.path(), &["init", "--quiet", "--bare", url]);
    git(&f.repo, &["remote", "add", "origin", url]);
    let pushed = format!("{}:refs/heads/main", f.id("HEAD~2"));
    git(&f.repo, &["push", "--quiet", "origin", &pushed]);
    let mut app = f.plan(cx, "HEAD~4");
    app.press("home d");
    assert!(!app.shown("rebase:pushed"));
    app.press("down down d");
    assert!(app.shown("rebase:pushed"));
}

#[gpui::test]
fn a_refused_plan_stays_open_and_one_that_stops_makes_way_for_the_conflict(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    for text in ["a", "b"] {
        f.commit("file.txt", text, text);
    }
    std::fs::write(f.repo.join("one.txt"), "mine\n").unwrap();
    let before = f.id("HEAD");
    let mut app = f.plan(cx, "HEAD~1");
    app.press("alt-up");
    // Without a stash, git refuses.
    app.click("rebase:stash");
    app.press(START);
    let (_, state) = app.until_ended();
    let JobState::Done(Err(error)) = state else {
        panic!("git took the dirty worktree");
    };
    assert!(error.contains("You have unstaged changes"), "{error}");
    assert!(app.shown("rebase:list"), "the plan is gone");
    assert_eq!(f.id("HEAD"), before);

    app.click("rebase:stash");
    app.press(START);
    app.until("the conflict has the window", |app| {
        app.draw();
        app.shown("in-progress") && !app.shown("rebase")
    });
    assert_eq!(app.what_is_selected(), Selected::WorkingTree);
    app.operate(|operations, _, _| operations.write(LocalWrite::Abort));
    app.until("it is aborted", |app| {
        app.draw();
        !app.shown("in-progress")
    });
    assert_eq!(f.id("HEAD"), before);
    let mine = std::fs::read_to_string(f.repo.join("one.txt")).unwrap();
    assert_eq!(mine.trim_end(), "mine");
}

#[gpui::test]
fn a_plan_ends_when_head_moves_and_can_be_made_again(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.plan(cx, "HEAD~4");
    app.press("d");
    f.commit("six.txt", "six", "six");
    app.wait_for("rebase:moved");
    app.press(START);
    app.never_rebased();
    app.click("rebase:again");
    app.until("the new commits are read", |app| {
        app.draw();
        app.shown("rebase:result:6")
    });
}

#[gpui::test]
fn one_commit_is_reworded_squashed_and_moved_from_its_menu(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.quick(f.id("HEAD~2"), Quick::Reword);
    app.until_asked();
    app.write_text("fold");
    app.press("enter enter");
    app.write_text("With a body.");
    app.press(START);
    app.until("three is reworded", |_| {
        f.subjects() == ["five", "four", "threefold", "two", "one", "base"]
    });
    app.until_ended();
    let message = git(&f.repo, &["log", "-1", "--format=%B", "HEAD~2"]);
    assert_eq!(message.trim_end(), "threefold\n\nWith a body.");

    app.quick(f.id("HEAD~1"), Quick::MoveUp);
    app.until("four is on top", |_| f.subjects()[..2] == ["four", "five"]);
    app.until_ended();
    app.quick(f.id("HEAD~3"), Quick::MoveDown);
    app.until("two is below one", |_| {
        f.subjects() == ["four", "five", "threefold", "one", "two", "base"]
    });
    app.until_ended();

    app.quick(f.id("HEAD~3"), Quick::SquashIntoParent);
    app.until_asked();
    app.press(START);
    app.until("one is in two", |_| {
        f.subjects() == ["four", "five", "threefold", "two", "base"]
    });
    app.until_ended();
    let message = git(&f.repo, &["log", "-1", "--format=%B", "HEAD~3"]);
    assert_eq!(message.trim_end(), "two\n\none");
}

#[gpui::test]
fn enter_never_drops_a_commit(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.quick(f.id("HEAD~2"), Quick::Drop);
    app.until_asked();
    // Seen red: a `Verdict` that isn't `danger`.
    app.press("enter");
    assert!(!app.shown("dialog:submit"));
    app.never_rebased();
    app.quick(f.id("HEAD~2"), Quick::Drop);
    app.until_asked();
    app.click("dialog:submit");
    app.until("three is gone", |_| {
        f.subjects() == ["five", "four", "two", "one", "base"]
    });
}

#[gpui::test]
fn heads_own_commit_is_amended_with_everything_uncommitted_left_alone(cx: &mut TestAppContext) {
    let f = fixture();
    let parent = f.id("HEAD~1");
    std::fs::write(f.repo.join("one.txt"), "mine\n").unwrap();
    std::fs::write(f.repo.join("two.txt"), "staged\n").unwrap();
    git(&f.repo, &["add", "two.txt"]);
    let status = git(&f.repo, &["status", "--porcelain"]);
    let mut app = f.open(cx);
    app.quick(f.id("HEAD"), Quick::Reword);
    app.until_asked();
    app.write_text("!");
    app.press(START);
    app.until("it is reworded", |_| f.subjects()[0] == "five!");
    app.until_ended();
    assert_eq!(f.id("HEAD~1"), parent);
    assert_eq!(git(&f.repo, &["status", "--porcelain"]), status);

    // To change its files there is nothing to rebase: they are committed again.
    app.quick(f.id("HEAD"), Quick::Edit);
    app.wait_for("commit:button:Amend last commit");
}

#[gpui::test]
fn what_is_staged_goes_into_the_commit_it_belongs_to(cx: &mut TestAppContext) {
    let f = fixture();
    std::fs::write(f.repo.join("two.txt"), "two and more\n").unwrap();
    git(&f.repo, &["add", "two.txt"]);
    let mut app = f.open(cx);
    app.quick(f.id("HEAD~3"), Quick::FixupStaged);
    let (kind, state) = {
        app.until("a Job is there", |app| !app.jobs_seen().is_empty());
        app.until_ended()
    };
    assert!(matches!(
        kind,
        JobKind::Write(LocalWrite::FixupStaged { .. })
    ));
    assert_eq!(state, JobState::Done(Ok(())));
    assert_eq!(f.subjects().len(), 6);
    assert_eq!(git(&f.repo, &["show", "HEAD~3:two.txt"]), "two and more\n");

    app.wait_for("offer:Undo rebase");
    app.click("offer:Undo rebase");
    app.until("it is staged again", |_| {
        git(&f.repo, &["status", "--porcelain"]) == "M  two.txt\n"
    });
}

#[gpui::test]
fn an_edit_stops_and_says_what_to_do(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.quick(f.id("HEAD~2"), Quick::Edit);
    app.wait_for("in-progress");
    let repo = app.workspace.read_with(app.cx, |w, _| w.repo.clone());
    // The strip shows first that a rebase is on its way.
    app.until("it has stopped", |app| {
        repo.read_with(app.cx, |repo, _| {
            repo.state().unwrap().editing == Some(f.id("HEAD"))
        })
    });
    std::fs::write(f.repo.join("three.txt"), "changed\n").unwrap();
    git(&f.repo, &["add", "."]);
    app.operate(|operations, _, _| {
        operations.write(LocalWrite::Continue { message: None });
    });
    app.until("it goes on to the end", |app| {
        app.draw();
        f.subjects().len() == 6 && !app.shown("in-progress")
    });
    assert_eq!(git(&f.repo, &["show", "HEAD~2:three.txt"]), "changed\n");
}

/// Lets this much time pass, and draws a frame.
fn later(app: &mut App, ms: u64) {
    let clock = app.cx.executor();
    clock.advance_clock(std::time::Duration::from_millis(ms));
    app.draw();
}

/// The rows from the top, each by the commit's name in `names`, by where they are drawn now.
fn on_screen(app: &mut App, f: &Fixture, names: &[&'static str]) -> Vec<&'static str> {
    let mut rows: Vec<_> = names
        .iter()
        .map(|name| (app.bounds(&row(f, name)).unwrap().top(), *name))
        .collect();
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    rows.into_iter().map(|(_, name)| name).collect()
}

const FIVE: [&str; 5] = ["HEAD", "HEAD~1", "HEAD~2", "HEAD~3", "HEAD~4"];

#[gpui::test]
fn the_other_commits_make_room_for_the_one_that_is_dragged(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.plan(cx, "HEAD~4");
    let (five, three) = (row(&f, "HEAD"), row(&f, "HEAD~2"));
    let place = app.bounds(&three).unwrap();
    app.drag(&five, &three, true, false);
    later(&mut app, 300);
    // Seen red: `row_at` never asking for the order.
    let moved = ["HEAD~1", "HEAD~2", "HEAD", "HEAD~3", "HEAD~4"];
    assert_eq!(on_screen(&mut app, &f, &FIVE), moved);
    let gap = app.bounds("rebase:gap").unwrap();
    assert_eq!(gap.top(), place.top(), "it is marked where it will be");

    // Let go outside the list, everything is back.
    let release = MouseUpEvent {
        position: gpui::point(gpui::px(2.), gpui::px(2.)),
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 1,
    };
    app.cx.simulate_event(MouseMoveEvent {
        position: release.position,
        modifiers: release.modifiers,
        pressed_button: Some(MouseButton::Left),
    });
    app.cx.simulate_event(release);
    app.draw();
    later(&mut app, 300);
    // Seen red: `over` kept once nothing is dragged.
    assert_eq!(on_screen(&mut app, &f, &FIVE), FIVE);
    assert!(!app.shown("rebase:gap"));

    // Dropped, it stays where it was shown.
    app.drag(&five, &three, true, true);
    later(&mut app, 300);
    assert_eq!(on_screen(&mut app, &f, &FIVE), moved);
    assert_eq!(app.bounds(&five).unwrap().top(), place.top());
}

#[gpui::test]
fn a_commit_moved_by_a_key_goes_there_and_lags_behind_no_key_that_is_held(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.plan(cx, "HEAD~4");
    app.press("home");
    later(&mut app, 300);
    let line = |app: &mut App, name: &str| app.bounds(&row(&f, name)).unwrap().top();
    let (first, second) = (line(&mut app, "HEAD"), line(&mut app, "HEAD~1"));
    let third = line(&mut app, "HEAD~2");
    app.press("alt-down");
    later(&mut app, 30);
    let midway = line(&mut app, "HEAD");
    assert!(first < midway && midway < second, "it is at {midway}");
    later(&mut app, 300);
    assert_eq!(line(&mut app, "HEAD"), second);
    assert_eq!(line(&mut app, "HEAD~1"), first);

    app.press("alt-down");
    later(&mut app, 30);
    app.press("alt-down");
    app.draw();
    // Seen red: `settle` never told of a key pressed again.
    assert!(line(&mut app, "HEAD") > third, "a held key lags behind");
    // Less motion has none at all.
    later(&mut app, 300);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.press("home alt-down");
    app.draw();
    assert_eq!(line(&mut app, "HEAD~1"), second);
}
