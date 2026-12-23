//! The palette in the real window: finding a command, a branch and a repository, and what
//! choosing each does.

use gpui::TestAppContext;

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
    // Not whether it is drawn, which it is until it has faded out.
    let open = app
        .cx
        .update(|window, cx| gpui_component::WindowExt::has_active_dialog(window, cx));
    // Seen red: an entry that can be chosen although it is refused.
    assert!(open, "a disabled entry was chosen");
}
