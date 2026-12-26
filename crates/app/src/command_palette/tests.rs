//! The palette in the real window: finding a command, a branch and a repository, and what
//! choosing each does.

use std::time::{Duration, Instant};

use gpui::TestAppContext;

use super::{HEADING_HEIGHT, Highlight, ROW_HEIGHT, reveal};
use crate::actions::COMMANDS;
use crate::icons::{self, IconName};
use crate::motion::SETTLE;
use crate::recent::worktree_root;
use crate::testing::{App, git, hermetic, open_with_recent, repo_with_commit};

const PALETTE: &str = if cfg!(target_os = "macos") {
    "cmd-k"
} else {
    "ctrl-k"
};

impl App<'_> {
    fn type_in_palette(&mut self, text: &str) {
        self.draw();
        self.cx.simulate_keystrokes(PALETTE);
        self.cx.run_until_parked();
        self.until("the palette is up", |app| {
            app.draw();
            app.shown("command-palette")
        });
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
        self.draw();
    }

    fn palette_is_open(&mut self) -> bool {
        // Not whether it is drawn, which one that fades out still would be.
        self.cx.update(gpui_component::WindowExt::has_active_dialog)
    }

    fn enter(&mut self) {
        self.cx.simulate_keystrokes("enter");
        self.cx.run_until_parked();
        self.draw();
    }
}

#[gpui::test]
fn a_few_letters_run_a_command_switch_a_branch_and_open_a_repository(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let root = worktree_root(dir.path());
    let here = repo_with_commit(&root, "here");
    git(&here, &["branch", "feature/login-page"]);
    let elsewhere = repo_with_commit(&root, "elsewhere");
    git(&elsewhere, &["branch", "over-there"]);
    let store = root.join("recent.txt");
    let mut app = open_with_recent(cx, None, Some(store));
    for repo in [&elsewhere, &here] {
        app.open_repo(repo);
        app.until("it joins the recent list", |app| {
            app.recent().first() == Some(repo)
        });
    }
    app.until("the branch is listed", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/feature/login-page")
    });

    app.type_in_palette("flp");
    assert!(app.shown("palette:feature/login-page"));
    app.enter();
    // Seen red: `choose` sending nothing for a branch.
    app.until("the branch is current", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/feature/login-page")
    });

    app.type_in_palette("gitlog");
    app.enter();
    app.until("the git log opens", |app| {
        app.draw();
        app.shown("git-log")
    });

    app.type_in_palette("elsewh");
    app.enter();
    app.until("the other repository opens", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/over-there")
    });
}

#[gpui::test]
fn what_cant_be_done_now_says_why_and_does_nothing(cx: &mut TestAppContext) {
    hermetic();
    let mut app = open_with_recent(cx, None, None);
    app.type_in_palette("fetch");
    assert!(app.shown("palette:Fetch"));
    app.enter();
    // Seen red: an entry that can be chosen although it is refused.
    assert!(app.palette_is_open(), "a disabled entry was chosen");
}

#[gpui::test]
fn the_arrows_go_past_what_is_refused_and_escape_clears_before_it_closes(cx: &mut TestAppContext) {
    hermetic();
    let mut app = open_with_recent(cx, None, None);
    app.type_in_palette("reposit");
    let other = "palette:Toggle side-by-side diff";
    assert!(!app.shown(other));
    app.press("escape");
    assert!(app.palette_is_open(), "the words go first");
    // Seen red: `Cancel` leaving what was typed.
    assert!(app.shown(other));
    app.press("escape");
    assert!(!app.palette_is_open());

    // Among others, and with one below that needs a repository.
    app.type_in_palette("set");
    for command in ["Settings", "Close tab", "Show repository folder"] {
        assert!(app.shown(&format!("palette:{command}")), "{command}");
    }
    app.press("up down");
    app.enter();
    // Seen red: `select_by` that stops at the ends of the list.
    app.until("the settings are up", |app| {
        app.draw();
        app.shown("settings")
    });
}

#[gpui::test]
fn a_search_that_finds_nothing_says_so_and_enter_does_nothing(cx: &mut TestAppContext) {
    hermetic();
    let mut app = open_with_recent(cx, None, None);
    app.type_in_palette("settings");
    assert!(!app.shown("palette-empty"));
    app.write_text("qqq");
    assert!(app.shown("palette-empty"));
    app.enter();
    assert!(app.palette_is_open());
}

#[test]
fn every_command_has_an_icon_of_its_own_meaning() {
    for command in COMMANDS.iter().filter(|c| c.title != "Command palette") {
        // Seen red: a command left out of `of_command`.
        assert!(
            icons::of_command(command) != IconName::Command,
            "{} has none",
            command.title
        );
    }
}

#[test]
fn the_highlight_glides_to_the_next_row_and_scrolls_with_it() {
    let start = Instant::now();
    let mut highlight = Highlight::new();
    assert_eq!(highlight.place(40., start), 40.);
    highlight.key(start);
    // The first frame still has it where it was, and then it only gets closer.
    assert_eq!(highlight.place(72., start), 40.);
    let midway = start + Duration::from_millis(40);
    let there = highlight.place(72., midway);
    assert!(there > 40. && there < 72.);
    // Seen red: a highlight that glides between places in the window, not behind its row.
    assert_eq!(highlight.place(62., midway), there - 10.);
    assert_eq!(highlight.place(72., start + SETTLE), 72.);
    assert!(!highlight.behind.moving(start + SETTLE));
}

#[test]
fn the_highlight_never_trails_behind_a_key_that_is_held_down() {
    let start = Instant::now();
    let mut highlight = Highlight::new();
    highlight.place(0., start);
    let mut row = 0.;
    for press in 0..8 {
        let now = start + Duration::from_millis(500 + 33 * press);
        row += ROW_HEIGHT;
        highlight.key(now);
        let at = highlight.place(row, now);
        if press > 0 {
            // Seen red: asking only whether it still moves, which lets every other press glide.
            assert_eq!(at, row, "press {press}");
        }
    }
}

#[test]
fn the_highlight_jumps_to_another_place_in_the_list() {
    let start = Instant::now();
    let mut highlight = Highlight::new();
    highlight.place(0., start);
    // Round from the first row to the last one.
    highlight.key(start);
    assert_eq!(highlight.place(400., start), 400.);
    // The pointer, in the middle of a glide.
    let later = start + SETTLE * 2;
    highlight.key(later);
    highlight.place(400. - ROW_HEIGHT - HEADING_HEIGHT, later);
    assert!(highlight.behind.moving(later));
    highlight.jump();
    assert_eq!(highlight.place(200., later), 200.);
}

#[test]
fn a_list_scrolls_no_farther_than_it_takes_to_show_a_row() {
    assert_eq!(reveal(0., 100.0..132., 400.), 0.);
    assert_eq!(reveal(0., 390.0..422., 400.), 22.);
    assert_eq!(reveal(300., 100.0..132., 400.), 100.);
    // More than there is room for: its start counts.
    assert_eq!(reveal(0., 50.0..100., 30.), 50.);
}
