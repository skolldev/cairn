//! Staging, unstaging and committing in the real window, with real git behind it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cairn_repo::{DiffSource, Intent, JobState, LocalWrite};
use gpui::{Modifiers, MouseButton, TestAppContext, point, px};

use crate::testing::{App, Release, block_until, git, hermetic, open, repo_with_commit, slash};

struct Fixture {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

/// A repository whose files are committed, and then each has another line.
fn changed(files: &[&str]) -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "repo");
    who(&repo);
    for file in files {
        let file = repo.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "one\n").unwrap();
    }
    git(&repo, &["add", "-A"]);
    git(
        &repo,
        &["commit", "--quiet", "--allow-empty", "-m", "files"],
    );
    for file in files {
        std::fs::write(repo.join(file), "one\ntwo\n").unwrap();
    }
    Fixture { dir, repo }
}

/// Lets git commit in `repo` as the app runs it, without the tests' own `-c` options.
fn who(repo: &Path) {
    git(repo, &["config", "user.name", "Cairn Test"]);
    git(repo, &["config", "user.email", "test@cairn.invalid"]);
}

fn hook(repo: &Path, name: &str, body: &str) {
    let hook = repo.join(".git/hooks").join(name);
    std::fs::write(&hook, format!("#!/bin/sh\n{body}")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn staged(repo: &Path) -> Vec<String> {
    let out = git(repo, &["diff", "--cached", "--name-only", "--no-renames"]);
    out.lines().map(str::to_owned).collect()
}

fn head_message(repo: &Path) -> String {
    git(repo, &["log", "-1", "--format=%B"]).trim().to_owned()
}

/// The window with `repo` open and its refs read. Each Slot answers on its own, and until the refs
/// are there the panel neither commits nor knows whose draft it holds.
fn opened<'a>(cx: &'a mut TestAppContext, repo: &Path) -> App<'a> {
    let mut app = open(cx, Some(repo));
    app.until_shown("sidebar:refs/heads/main");
    app
}

impl App<'_> {
    /// Waits until `selector` is drawn.
    fn until_shown(&mut self, selector: &str) {
        self.until(&format!("{selector} is shown"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    fn until_gone(&mut self, selector: &str) {
        self.until(&format!("{selector} is gone"), |app| {
            app.draw();
            !app.shown(selector)
        });
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        self.draw();
    }

    fn click_with(&mut self, selector: &str, modifiers: Modifiers) {
        let at = self.bounds(selector).unwrap().center();
        self.cx.simulate_click(at, modifiers);
        self.cx.run_until_parked();
        self.draw();
    }

    /// Puts the pointer on a row, which shows its button, and clicks that.
    fn click_button_of(&mut self, row: &str, button: &str) {
        // A list read again under the pointer takes the button away until it moves.
        self.until(&format!("{button} shows"), |app| {
            app.draw();
            let Some(at) = app.bounds(row).map(|bounds| bounds.center()) else {
                return false;
            };
            app.cx.simulate_mouse_move(at, None, Modifiers::default());
            app.draw();
            app.shown(button)
        });
        self.click(button);
    }

    fn type_message(&mut self, message: &str) {
        self.click("commit:message");
        self.cx.simulate_input(message);
        self.draw();
    }

    fn message(&mut self) -> String {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let panel = workspace.commit_panel.read(cx);
            panel.commit_box.read(cx).message(cx)
        })
    }

    /// The path and source of the file whose diff is open.
    fn open_file(&mut self) -> Option<(String, DiffSource)> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let file = workspace.selection.read(cx).file()?;
            Some((file.path.to_string(), file.source.clone()))
        })
    }

    fn open_path(&mut self) -> Option<String> {
        self.open_file().map(|(path, _)| path)
    }

    /// Waits for git to have exactly these files staged, and for the window to show them.
    fn until_staged(&mut self, repo: &Path, files: &[&str]) {
        let count = format!("count:Staged:{}", files.len());
        self.until(&format!("{files:?} are staged"), |app| {
            app.draw();
            staged(repo) == files && app.shown(&count)
        });
    }
}

#[gpui::test]
fn space_stages_a_file_and_goes_on_to_the_next(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b/b.txt", "c.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:3");

    app.click("status:M:a.txt");
    assert_eq!(
        app.open_file(),
        Some(("a.txt".into(), DiffSource::Unstaged))
    );

    app.keys("space");
    // At once, not when git is done. Seen red: without opening the next file in `move_files`.
    assert_eq!(app.open_path().as_deref(), Some("b/b.txt"));
    app.until_staged(&f.repo, &["a.txt"]);

    app.keys("enter");
    app.until_staged(&f.repo, &["a.txt", "b/b.txt"]);
    assert_eq!(app.open_path().as_deref(), Some("c.txt"));

    app.keys("space");
    app.until_staged(&f.repo, &["a.txt", "b/b.txt", "c.txt"]);
    assert_eq!(app.open_path(), None, "a diff of nothing is open");
}

#[gpui::test]
fn the_last_file_of_a_list_gives_way_to_the_one_before_it(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:2");

    app.click("status:M:a.txt");
    app.keys("down space");
    app.until_staged(&f.repo, &["b.txt"]);
    // Seen red: `leave` looking only below the cursor.
    assert_eq!(app.open_path().as_deref(), Some("a.txt"));
}

#[gpui::test]
fn a_shift_click_selects_a_range_and_stages_all_of_it(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt", "c.txt", "d.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:4");

    app.click("status:M:b.txt");
    app.click_with("status:M:d.txt", Modifiers::shift());
    app.keys("space");
    // Seen red: Shift taken for a plain click.
    app.until_staged(&f.repo, &["b.txt", "c.txt", "d.txt"]);

    // Back out: two that aren't neighbours.
    app.click("status:M:b.txt");
    let toggle = app.cx.update(|_, cx| Modifiers::secondary_key(cx));
    app.click_with("status:M:d.txt", toggle);
    app.keys("space");
    app.until_staged(&f.repo, &["c.txt"]);
}

#[gpui::test]
fn shift_and_the_arrows_grow_and_shrink_the_selection(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt", "c.txt", "d.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:4");

    app.click("status:M:b.txt");
    app.keys("shift-down shift-down shift-up space");
    // Seen red: a range that reaches one row too far.
    app.until_staged(&f.repo, &["b.txt", "c.txt"]);
}

#[gpui::test]
fn select_all_stays_within_its_list(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt", "c.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    std::fs::write(f.repo.join("new file.txt"), "new\n").unwrap();
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:3");

    app.click("status:M:b.txt");
    app.keys(if cfg!(target_os = "macos") {
        "cmd-a space"
    } else {
        "ctrl-a space"
    });
    app.until_staged(&f.repo, &["a.txt", "b.txt", "c.txt", "new file.txt"]);
    app.until_shown("count:Unstaged:0");
}

#[gpui::test]
fn a_rows_button_acts_on_that_row_alone(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt", "c.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:3");

    app.click("status:M:a.txt");
    app.click_button_of("status:M:c.txt", "unstaged:act:c.txt");
    // Seen red: a button that acts on the selection.
    app.until_staged(&f.repo, &["c.txt"]);
    // It isn't where the user was, so what is open stays open.
    assert_eq!(app.open_path().as_deref(), Some("a.txt"));

    app.click_button_of("staged:c.txt", "staged:act:c.txt");
    app.until_staged(&f.repo, &[]);
}

/// The list was read again after the frame the user clicks on was drawn.
#[gpui::test]
fn a_click_on_a_row_that_has_just_gone_does_nothing_to_the_one_in_its_place(
    cx: &mut TestAppContext,
) {
    let f = changed(&["a.txt", "b.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:2");
    let at = |app: &mut App, row: &str| app.bounds(row).unwrap().center();
    let (a, b) = (
        at(&mut app, "status:M:a.txt"),
        at(&mut app, "status:M:b.txt"),
    );
    app.cx.simulate_mouse_move(a, None, Modifiers::default());
    app.draw();
    let stage = at(&mut app, "unstaged:act:a.txt");

    let list = app.workspace.read_with(app.cx, |workspace, cx| {
        workspace.commit_panel.read(cx).unstaged_list.clone()
    });
    // Seen red: by its place in the list, the button staged b.txt, and the click on the second
    // of now one row was a panic.
    app.click_before_a_frame(&[stage, b], |_, cx| {
        list.update(cx, |list, cx| {
            let left = list.items()[1..].to_vec();
            list.set_items(left, cx);
        });
    });
    // A marker: Local writes run in the order they were asked for.
    app.send(Intent::Write(LocalWrite::CreateTag {
        name: "marker".to_owned(),
        at: None,
        message: None,
    }));
    app.until("the marker is written", |_| {
        !git(&f.repo, &["tag", "--list", "marker"]).is_empty()
    });
    assert!(staged(&f.repo).is_empty(), "something was staged");
}

#[gpui::test]
fn unstaging_a_rename_takes_back_both_of_its_paths(cx: &mut TestAppContext) {
    let f = changed(&[]);
    git(&f.repo, &["mv", "file.txt", "moved.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("status:R:moved.txt");

    app.click("status:R:moved.txt");
    app.keys("space");
    // Seen red: naming only the new path leaves the deletion of the old one staged.
    app.until_staged(&f.repo, &[]);
    app.until_shown("status:D:file.txt");
}

#[gpui::test]
fn a_file_staged_elsewhere_closes_its_diff(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:1");
    app.click("status:M:a.txt");
    assert!(app.shown("unstaged:open:a.txt"));

    git(&f.repo, &["add", "a.txt"]);
    app.until_shown("count:Unstaged:0");
    // Seen red: a panel that doesn't follow the open file.
    assert_eq!(app.open_path(), None);
}

#[gpui::test]
fn folders_stage_what_is_in_them(cx: &mut TestAppContext) {
    let f = changed(&["src/ui/a.txt", "src/ui/b.txt", "src/c.txt", "z.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:4");

    app.click("tree");
    app.until_shown("folder:src/ui/");
    // Closed by the click, it still stands for its files.
    app.click("folder:src/ui/");
    assert!(!app.shown("status:M:src/ui/a.txt"));
    app.keys("space");
    // Seen red: a click that opens or closes a folder without selecting it.
    app.until_staged(&f.repo, &["src/ui/a.txt", "src/ui/b.txt"]);
}

impl App<'_> {
    /// Draws a frame, and says whether something in it asked for the next one.
    fn moves(&mut self) -> bool {
        let frame = |app: &mut Self| {
            app.cx
                .update(|window, cx| window.simulate_next_frame(cx) > 0)
        };
        // What the frames before asked for.
        frame(self);
        self.draw();
        frame(self)
    }

    fn pass(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.draw();
    }
}

#[gpui::test]
fn a_row_the_user_staged_is_tinted_for_half_a_second(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:2");

    // Not the user, so there is nothing to follow with the eye.
    git(&f.repo, &["add", "b.txt"]);
    app.until_shown("count:Staged:1");
    // Seen red: every new row tinted.
    assert!(!app.shown("staged:arrived:b.txt"));

    app.click("status:M:a.txt");
    app.keys("space");
    app.until_shown("staged:arrived:a.txt");
    assert!(app.moves());
    assert!(!app.shown("staged:arrived:b.txt"));
    app.pass(500);
    // Seen red: a tint without an end.
    assert!(!app.shown("staged:arrived:a.txt"));
    // Seen red: frames asked for as long as the list knows what arrived.
    assert!(!app.moves(), "the window is idle and still draws");

    // Back again, and with less motion.
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    app.click("staged:a.txt");
    app.keys("space");
    app.until_shown("count:Unstaged:1");
    assert!(!app.shown("unstaged:arrived:a.txt"));
}

#[gpui::test]
fn many_files_staged_at_once_are_not_tinted(cx: &mut TestAppContext) {
    let names: Vec<String> = (10..31).map(|n| format!("{n}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for (files, tinted) in [(&names[..20], true), (&names[..], false)] {
        let f = changed(files);
        let mut app = opened(cx, &f.repo);
        app.until_shown(&format!("count:Unstaged:{}", files.len()));
        app.click("stage-all");
        app.until_shown(&format!("count:Staged:{}", files.len()));
        // Seen red: one more file allowed.
        assert_eq!(app.shown("staged:arrived:10.txt"), tinted);
    }
}

/// git names a directory, a file in it, or neither, by what else is in it.
#[gpui::test]
fn what_the_user_moved_is_found_under_the_name_git_gives_it(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    std::fs::write(f.repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::create_dir(f.repo.join("tool")).unwrap();
    std::fs::write(f.repo.join("tool/x"), "x\n").unwrap();
    std::fs::write(f.repo.join("tool/y"), "y\n").unwrap();
    let mut app = opened(cx, &f.repo);
    app.until_shown("status:?:tool/");

    // The other half of it is there already, so no row is new.
    app.until_shown("unstaged:a.txt");
    app.click("unstaged:a.txt");
    app.keys("space");
    app.until_shown("staged:arrived:a.txt");

    app.click("status:?:tool/");
    app.keys("space");
    app.until_shown("staged:arrived:tool/x");
    assert!(app.shown("staged:arrived:tool/y"));

    app.click("staged:tool/x");
    app.keys("space");
    app.until_shown("unstaged:arrived:tool/x");
    app.click("staged:tool/y");
    app.keys("space");
    // The last of its files was untracked again, and git names only the directory.
    app.until_shown("unstaged:arrived:tool/");
}

#[gpui::test]
fn the_shortcut_commits_and_clears_the_message(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:1");
    app.until_shown("commit:button:Commit 1 file to main");

    app.type_message("Say two\n\nBecause one is not enough.");
    app.keys(COMMIT);
    app.until("the message is cleared", |app| app.message().is_empty());

    assert_eq!(
        head_message(&f.repo),
        "Say two\n\nBecause one is not enough."
    );
    // Only what was staged.
    let files = git(&f.repo, &["show", "--name-only", "--format="]);
    assert_eq!(files.trim(), "a.txt");
    app.until_shown("count:Staged:0");
}

/// Opens the menu of a file, by its row.
fn open_menu(app: &mut App, row: &str) {
    let position = app.bounds(row).unwrap().center();
    app.cx.simulate_event(gpui::MouseDownEvent {
        position,
        modifiers: Modifiers::default(),
        button: MouseButton::Right,
        click_count: 1,
        first_mouse: false,
    });
    app.cx.run_until_parked();
    app.draw();
    app.draw();
}

#[gpui::test]
fn the_shortcuts_work_after_a_dialog_that_a_menu_opened(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("status:M:a.txt");
    let asking = |app: &mut App| app.cx.update(gpui_component::WindowExt::has_active_dialog);
    open_menu(&mut app, "status:M:a.txt");
    // Stage, Stash, Discard….
    app.keys("down down down enter");
    app.draw();
    assert!(asking(&mut app), "the menu opened no dialog");
    app.click("dialog:cancel");
    app.until("it has closed", |app| {
        app.draw();
        !asking(app)
    });
    // Seen red: the focus went back to the menu, which was gone, and no key reached anything.
    app.keys(if cfg!(target_os = "macos") {
        "cmd-shift-s"
    } else {
        "ctrl-shift-s"
    });
    assert!(asking(&mut app), "the shortcut did nothing");
}

const COMMIT: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};

#[gpui::test]
fn a_hook_that_refuses_leaves_the_message_and_shows_its_words(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    hook(&f.repo, "commit-msg", "echo 'name a ticket' >&2\nexit 1\n");
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Staged:1");
    app.until_shown("count:Unstaged:0");

    app.type_message("Say two");
    app.keys(COMMIT);
    // The box says it, so no panel says it again.
    app.until_shown("commit:failure");
    assert!(!app.shown("job:failed"));
    app.until_shown("commit:failure");
    assert_eq!(app.message(), "Say two");
    assert_eq!(staged(&f.repo), ["a.txt"]);
    let said = app.workspace.read_with(app.cx, |workspace, cx| {
        let panel = workspace.commit_panel.read(cx);
        panel.commit_box.read(cx).said()
    });
    // Seen red: a failure kept without git's words.
    assert_eq!(said.as_deref(), Some("name a ticket"));

    hook(&f.repo, "commit-msg", "exit 0\n");
    app.keys(COMMIT);
    app.until("the message is cleared", |app| app.message().is_empty());
    app.draw();
    assert!(!app.shown("commit:failure"));
    assert_eq!(head_message(&f.repo), "Say two");
}

#[gpui::test]
fn with_nothing_staged_only_the_button_stages_everything(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("commit:button:Stage all and commit");

    app.type_message("Say two");
    app.keys(COMMIT);
    // Seen red: the shortcut pressing the button.
    assert!(app.shown("commit:hint"));
    assert!(app.jobs_seen().is_empty(), "the shortcut started a Job");

    app.click("commit:button:Stage all and commit");
    app.until("the message is cleared", |app| app.message().is_empty());
    assert_eq!(head_message(&f.repo), "Say two");
    app.until_shown("status:clean");
}

#[gpui::test]
fn an_empty_message_commits_nothing(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:0");
    app.until_shown("commit:button:Commit 1 file to main");

    app.type_message("  ");
    app.keys(COMMIT);
    // Seen red: spaces taken for a message.
    assert!(app.shown("commit:hint"));
    app.click("commit:button:Commit 1 file to main");
    assert!(app.jobs_seen().is_empty());
}

#[gpui::test]
fn an_amend_starts_from_the_last_message_and_gives_the_draft_back(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Staged:1");
    app.until_shown("count:Unstaged:0");

    app.click("commit:amend");
    app.until("HEAD's message is there", |app| app.message() == "files");
    app.draw();
    assert!(app.shown("commit:button:Amend last commit"));
    app.click("commit:amend");
    // Seen red: an amend switched off that leaves HEAD's message.
    assert_eq!(app.message(), "", "the empty draft didn't come back");

    // A message already there is the one to amend with.
    app.type_message("Better");
    app.click("commit:amend");
    assert_eq!(app.message(), "Better");
    app.click("commit:button:Amend last commit");
    app.until("the message is cleared", |app| app.message().is_empty());
    assert_eq!(head_message(&f.repo), "Better");
    assert_eq!(git(&f.repo, &["rev-list", "--count", "HEAD"]).trim(), "2");
    app.until_shown("status:clean");
    assert!(!app.shown("commit:button:Amend last commit"));
}

#[gpui::test]
fn each_repository_keeps_its_draft(cx: &mut TestAppContext) {
    let one = changed(&["a.txt"]);
    let two = changed(&["b.txt"]);
    let mut app = opened(cx, &one.repo);
    app.until_shown("status:M:a.txt");
    app.type_message("About a");

    app.open_repo(&two.repo);
    app.until_shown("status:M:b.txt");
    app.until("the other draft is empty", |app| app.message().is_empty());
    assert!(!app.shown("status:M:a.txt"));
    app.type_message("About b");

    app.open_repo(&one.repo);
    // Seen red: a draft kept without its text.
    app.until("the draft is back", |app| app.message() == "About a");
}

/// Blocks the next commit in a hook until the returned file exists.
fn slow_commit(f: &Fixture) -> Release {
    let release = Release(f.dir.path().join("release"));
    let block = block_until(&release.0, f.dir.path());
    hook(&f.repo, "pre-commit", &block);
    release
}

#[gpui::test]
fn what_is_typed_while_git_commits_is_kept(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    let release = slow_commit(&f);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Staged:1");
    app.until_shown("count:Unstaged:0");

    app.type_message("First");
    app.keys(COMMIT);
    // Most commits are made before a word about it could be read.
    assert!(app.shown("commit:button:Commit 1 file to main"));
    assert!(!app.shown("commit:output"));
    app.until_shown("commit:button:Committing…");
    assert!(app.shown("commit:output"));
    app.cx.simulate_input(" and more");
    // A second press while git works is not a second commit.
    app.keys(COMMIT);
    release.release();
    app.until_shown("status:clean");
    // Seen red: clearing the field whatever it holds loses the words.
    assert_eq!(app.message(), "First and more");
    assert_eq!(head_message(&f.repo), "First");
    assert_eq!(app.jobs_seen().len(), 1);
}

#[gpui::test]
fn a_commit_that_ends_after_its_repository_was_left_clears_that_draft(cx: &mut TestAppContext) {
    let one = changed(&["a.txt"]);
    let two = changed(&["b.txt"]);
    git(&one.repo, &["add", "a.txt"]);
    let release = slow_commit(&one);
    let mut app = opened(cx, &one.repo);
    app.until_shown("count:Staged:1");
    app.until_shown("count:Unstaged:0");
    app.type_message("About a");
    app.keys(COMMIT);
    app.until_shown("commit:button:Committing…");

    app.open_repo(&two.repo);
    app.until_shown("status:M:b.txt");
    app.until("the other draft is empty", |app| app.message().is_empty());
    app.type_message("About b");
    release.release();
    app.until("the commit is done", |app| {
        matches!(app.jobs_seen().as_slice(), [(_, JobState::Done(Ok(())))])
    });
    assert_eq!(app.message(), "About b");

    app.open_repo(&one.repo);
    app.until_shown("status:clean");
    // Seen red: clearing only the open repository's field.
    app.until("its draft is empty", |app| app.message().is_empty());
}

#[gpui::test]
fn files_dragged_to_the_other_list_are_staged(cx: &mut TestAppContext) {
    let f = changed(&["a.txt", "b.txt", "c.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Unstaged:3");

    app.click("status:M:a.txt");
    app.click_with("status:M:b.txt", Modifiers::shift());
    let from = app.bounds("status:M:a.txt").unwrap().center();
    let to = app.bounds("staged").unwrap().center();
    app.cx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    for at in [from + point(px(10.), px(10.)), to] {
        app.cx
            .simulate_mouse_move(at, MouseButton::Left, Modifiers::default());
        app.draw();
    }
    app.cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    // Seen red: a drop that does nothing.
    app.until_staged(&f.repo, &["a.txt", "b.txt"]);
}

#[gpui::test]
fn a_pasted_message_has_no_carriage_returns(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    let mut app = opened(cx, &f.repo);
    app.until_shown("status:M:a.txt");
    app.cx
        .write_to_clipboard(gpui::ClipboardItem::new_string("One\r\n\r\nTwo\r\n".into()));
    app.click("commit:message");
    app.keys(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    // Seen red: the field's own paste.
    assert_eq!(app.message(), "One\n\nTwo\n");
}

/// `main` and `theirs` both changed `file.txt`, and a merge of `theirs` stopped there.
fn conflicted() -> Fixture {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["checkout", "--quiet", "--", "a.txt"]);
    git(&f.repo, &["switch", "--quiet", "-c", "theirs"]);
    std::fs::write(f.repo.join("file.txt"), "theirs\n").unwrap();
    git(&f.repo, &["commit", "--quiet", "-am", "theirs"]);
    git(&f.repo, &["switch", "--quiet", "main"]);
    std::fs::write(f.repo.join("file.txt"), "ours\n").unwrap();
    git(&f.repo, &["commit", "--quiet", "-am", "ours"]);
    // Exits with 1, which `git` would take for a failure.
    git(
        &f.repo,
        &["-c", "alias.m=!git merge theirs >/dev/null; true", "m"],
    );
    std::fs::write(f.repo.join("a.txt"), "one\ntwo\n").unwrap();
    f
}

#[gpui::test]
fn conflicts_have_their_own_section_and_stage_all_leaves_them(cx: &mut TestAppContext) {
    let f = conflicted();
    let mut app = opened(cx, &f.repo);
    app.until_shown("count:Conflicts:1");
    app.until_shown("count:Unstaged:1");

    // Seen red: with `git add -A` the file would count as resolved, markers and all.
    app.click("stage-all");
    app.until_shown("count:Staged:1");
    assert!(app.shown("count:Conflicts:1"));
    let unmerged = git(&f.repo, &["diff", "--name-only", "--diff-filter=U"]);
    assert_eq!(unmerged.trim(), "file.txt");

    // Nor does a stray key resolve it.
    app.click("status:U:file.txt");
    let jobs = app.jobs_seen().len();
    app.keys("space");
    assert_eq!(app.jobs_seen().len(), jobs);
}

#[gpui::test]
fn each_step_of_a_rebase_brings_its_own_message(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "steps");
    let commit = |text: &str, message: &str| {
        std::fs::write(repo.join("file.txt"), text).unwrap();
        git(&repo, &["commit", "--quiet", "-am", message]);
    };
    git(&repo, &["switch", "--quiet", "-c", "topic"]);
    commit("a\n", "first of topic");
    commit("b\n", "second of topic");
    git(&repo, &["switch", "--quiet", "main"]);
    commit("main\n", "on main");
    git(&repo, &["switch", "--quiet", "topic"]);
    let mut app = open(cx, Some(&repo));
    app.until_shown("commit:message");
    app.send(Intent::Write(LocalWrite::Rebase {
        onto: "main".to_owned(),
    }));
    app.until("the first message is there", |app| {
        app.draw();
        app.message() == "first of topic"
    });
    // git writes the next step's message over the last one's, and nobody may see it in between.
    std::fs::write(repo.join(".git/MERGE_MSG"), "second of topic\n").unwrap();
    // Seen red: the first message stayed, and would have been committed for the second step.
    app.until("the second message has taken its place", |app| {
        app.draw();
        app.message() == "second of topic"
    });
    app.send(Intent::Write(LocalWrite::Abort));
    app.until("the box is empty again", |app| {
        app.draw();
        app.message().is_empty()
    });
}

#[gpui::test]
fn a_resolved_merge_commits_with_gits_message(cx: &mut TestAppContext) {
    let f = conflicted();
    let mut app = opened(cx, &f.repo);
    app.until_shown("take-theirs:file.txt");
    app.until("git's message is there", |app| {
        app.message().starts_with("Merge branch 'theirs'")
    });

    app.click("take-theirs:file.txt");
    app.until_gone("conflicts-section");
    assert_eq!(
        std::fs::read_to_string(f.repo.join("file.txt")).unwrap(),
        "theirs\n"
    );
    app.click("commit:button:Commit merge");
    app.until("the message is cleared", |app| app.message().is_empty());
    assert_eq!(head_message(&f.repo), "Merge branch 'theirs'");
    assert_eq!(
        git(&f.repo, &["log", "-1", "--format=%P"])
            .split(' ')
            .count(),
        2
    );
}

/// Has the next windows keep what is written in `dir`, as a launch does.
fn keep_drafts(cx: &mut TestAppContext, dir: &Path) {
    let folder = dir.join("drafts");
    cx.update(|cx| crate::drafts::keep_in(folder, cx));
}

fn drafts_kept(dir: &Path) -> Vec<String> {
    crate::app_data::flush();
    let files = std::fs::read_dir(dir.join("drafts")).into_iter().flatten();
    files
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .collect()
}

#[gpui::test]
fn a_message_not_yet_committed_outlives_the_window_and_not_its_commit(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    git(&f.repo, &["add", "a.txt"]);
    keep_drafts(cx, f.dir.path());
    let mut app = opened(cx, &f.repo);
    app.type_message("Half of a subject");
    // A crash asks nobody to save anything, so it is written while it is typed.
    // Seen red: it lived in the window alone.
    app.until("it is written down", |_| {
        drafts_kept(f.dir.path()).len() == 1
    });
    drop(app);

    // By another name of the same folder, as a command line can have it.
    let mut app = opened(cx, &f.repo.join("..").join("repo"));
    app.until("it is back", |app| app.message() == "Half of a subject");
    app.until_shown("count:Staged:1");
    app.until_shown("count:Unstaged:0");
    app.keys(COMMIT);
    app.until_shown("status:clean");
    app.until("the box is empty", |app| app.message().is_empty());
    assert_eq!(head_message(&f.repo), "Half of a subject");
    app.until("the draft is gone", |_| {
        drafts_kept(f.dir.path()).is_empty()
    });
}

#[gpui::test]
fn closing_a_tab_writes_down_the_last_words(cx: &mut TestAppContext) {
    let f = changed(&["a.txt"]);
    keep_drafts(cx, f.dir.path());
    let mut app = opened(cx, &f.repo);
    app.type_message("Typed");
    app.until("it is written down", |_| {
        drafts_kept(f.dir.path()).len() == 1
    });
    app.type_message(" a moment ago");
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.close(0, window, cx));
    app.cx.run_until_parked();
    // Seen red: it was to be saved half a second later, and the tab was gone by then.
    let kept = drafts_kept(f.dir.path());
    assert!(kept[0].ends_with("\n\nTyped a moment ago"), "{kept:?}");
}

#[gpui::test]
fn an_amend_not_yet_made_is_one_again_while_its_commit_is_the_last(cx: &mut TestAppContext) {
    for moved_on in [false, true] {
        let f = changed(&["a.txt"]);
        keep_drafts(cx, f.dir.path());
        let mut app = opened(cx, &f.repo);
        app.click("commit:amend");
        app.until("the last message is there", |app| !app.message().is_empty());
        app.type_message(", said better");
        let written = app.message();
        app.until("it is written down", |_| {
            drafts_kept(f.dir.path()).len() == 1
        });
        drop(app);

        if moved_on {
            let args = ["commit", "--quiet", "--allow-empty", "-m", "since"];
            git(&f.repo, &args);
        }
        let mut app = opened(cx, &f.repo);
        app.until("it is back", |app| app.message() == written);
        app.draw();
        let amends = app.shown("commit:button:Amend last commit");
        assert_eq!(amends, !moved_on);
    }
}

/// Has git wait for the returned file whenever it stages `a.txt`, and then fail if `fails`.
fn slow_staging(f: &Fixture, fails: bool) -> Release {
    let release = Release(f.dir.path().join("staged"));
    let filter = f.dir.path().join("filter.sh");
    let block = block_until(&release.0, f.dir.path());
    let end = if fails { "exit 1" } else { "cat" };
    std::fs::write(&filter, format!("{block}{end}\n")).unwrap();
    let clean = format!("sh '{}'", slash(&filter));
    git(&f.repo, &["config", "filter.slow.clean", &clean]);
    git(&f.repo, &["config", "filter.slow.required", "true"]);
    std::fs::write(f.repo.join(".git/info/attributes"), "a.txt filter=slow\n").unwrap();
    release
}

#[gpui::test]
fn a_commit_asked_for_while_files_are_staged_waits_for_them(cx: &mut TestAppContext) {
    for (fails, others) in [(false, false), (false, true), (true, true)] {
        let f = changed(&["a.txt", "b.txt"]);
        if others {
            git(&f.repo, &["add", "b.txt"]);
        }
        let before = head_message(&f.repo);
        let mut app = opened(cx, &f.repo);
        app.until_shown("status:M:a.txt");
        app.until_shown(if others {
            "count:Staged:1"
        } else {
            "count:Unstaged:2"
        });
        app.type_message("What I saw");
        let release = slow_staging(&f, fails);
        app.click_button_of("status:M:a.txt", "unstaged:act:a.txt");
        // Seen red: alone, "Nothing is staged" and no commit. With `b.txt` staged and `a.txt`
        // refused, a commit of `b.txt` alone.
        app.click("commit:message");
        app.keys(COMMIT);
        app.until_shown("commit:button:Staging first…");
        app.keys(COMMIT);
        release.release();
        if fails {
            app.until_shown("commit:hint");
            // The lists change under it, as they can right after. Seen red: any new count hid it.
            std::fs::write(f.repo.join("c.txt"), "new\n").unwrap();
            app.until_shown("status:?:c.txt");
            app.draw();
            assert!(app.shown("commit:hint"));
            assert_eq!(head_message(&f.repo), before);
            assert_eq!(app.message(), "What I saw");
            continue;
        }
        app.until("the box is empty", |app| app.message().is_empty());
        let files = git(&f.repo, &["show", "--format=%s", "--name-only", "HEAD"]);
        let both = if others { "\nb.txt" } else { "" };
        assert_eq!(files.trim(), format!("What I saw\n\na.txt{both}"));
        assert_eq!(app.jobs_seen().len(), 2);
    }
}
