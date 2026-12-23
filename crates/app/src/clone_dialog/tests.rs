//! Cloning and creating a repository in the real window, with real git and a remote on this disk.

use std::path::{Path, PathBuf};

use gpui::TestAppContext;

use super::name_for;
use crate::recent::worktree_root;
use crate::testing::{App, git, hermetic, open, repo_with_commit};

const CLONE: &str = if cfg!(target_os = "macos") {
    "cmd-shift-o"
} else {
    "ctrl-shift-o"
};

/// The window on a repository, so that the dialog suggests the folder beside it, and never the
/// user's own home.
fn open_beside<'a>(cx: &'a mut TestAppContext, root: &Path) -> App<'a> {
    let here = repo_with_commit(root, "here");
    let mut app = open(cx, Some(&here));
    app.until("the repository joins the recent list", |app| {
        app.recent() == [here.clone()]
    });
    app
}

impl App<'_> {
    fn clone_from(&mut self, url: &str) {
        self.draw();
        self.cx.simulate_keystrokes(CLONE);
        self.until("the dialog is up", |app| {
            app.draw();
            app.shown("clone-dialog")
        });
        self.cx.simulate_input(url);
        self.cx.run_until_parked();
        self.draw();
        self.click("clone:start");
    }

    fn at(&mut self) -> Option<PathBuf> {
        self.workspace
            .read_with(self.cx, |w, _| w.path().map(Path::to_owned))
    }
}

#[gpui::test]
fn a_clone_lands_beside_the_last_repository_and_opens(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let root = worktree_root(dir.path());
    let source = repo_with_commit(&root, "source");
    git(&source, &["branch", "from-afar"]);
    let bare = root.join("server").join("thing.git");
    git(
        &root,
        &[
            "clone",
            "--quiet",
            "--bare",
            source.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let mut app = open_beside(cx, &root);

    app.clone_from(bare.to_str().unwrap());
    // Seen red: `job_ended` opening nothing.
    app.until("the clone is open", |app| {
        app.draw();
        app.shown("sidebar:refs/remotes/origin/from-afar")
    });
    assert_eq!(app.at(), Some(root.join("thing")));
    assert!(app.shown("tab:here"), "it took the other repository's tab");
}

#[gpui::test]
fn a_clone_that_fails_says_so_in_the_dialog_and_leaves_no_folder(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let root = worktree_root(dir.path());
    let mut app = open_beside(cx, &root);

    app.clone_from(root.join("nowhere.git").to_str().unwrap());
    app.until("git's error shows", |app| {
        app.draw();
        app.shown("clone:failed")
    });
    assert!(!app.shown("job:failed"), "said twice");
    assert!(!root.join("nowhere").exists());
}

/// Azure DevOps puts one in every URL it offers to copy, and a Job never names it.
#[gpui::test]
fn a_clone_from_a_url_with_a_login_ends_in_the_dialog_too(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let root = worktree_root(dir.path());
    let mut app = open_beside(cx, &root);

    // Nothing listens there, so git fails at once.
    app.clone_from("https://org@127.0.0.1:1/org/project/_git/thing");
    // Seen red: looking for a Job with the URL as it was typed, the dialog said "Starting…" for
    // good, and could neither stop the clone nor try another.
    app.until("git's error shows", |app| {
        app.draw();
        app.shown("clone:failed")
    });
    assert!(!app.shown("clone:stop"));
}

#[gpui::test]
fn a_folder_that_is_no_repository_can_be_made_one(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let plain = worktree_root(dir.path()).join("plain folder");
    std::fs::create_dir(&plain).unwrap();
    let mut app = open(cx, Some(&plain));
    app.until("creating is offered", |app| {
        app.draw();
        app.shown("open-failed:create")
    });
    app.click("open-failed:create");
    app.until("it is open", |app| {
        app.draw();
        app.shown("sidebar:filter") && !app.shown("open-failed")
    });
    assert!(plain.join(".git").exists());
}

#[test]
fn the_folder_is_named_as_git_would_name_it() {
    for (url, name) in [
        ("https://github.com/owner/repo.git", "repo"),
        ("https://github.com/owner/repo/", "repo"),
        ("git@github.com:owner/repo.git", "repo"),
        ("host:repo", "repo"),
        ("https://dev.azure.com/org/Some%20Project/_git/repo", "repo"),
        (r"C:\work\repo", "repo"),
        ("/srv/git/repo.git/", "repo"),
        ("", ""),
    ] {
        assert_eq!(name_for(url), name, "{url}");
    }
}
