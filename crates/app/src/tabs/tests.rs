//! Several repositories in one real window, with real Repo services and git behind them: where
//! one opens, moving between them, the session a launch restores, and what a path that is no
//! repository leads to.

use std::path::{Path, PathBuf};

use cairn_repo::RefName;
use gpui::{Focusable as _, TestAppContext};

use crate::recent::worktree_root;
use crate::settings::Settings;
use crate::testing::{App, git, hermetic, open, open_with, repo_with_commit};
use crate::workspace::OpenFailure;

/// Repositories `a` and `b`, told apart by the branch each has besides `main`.
struct Fixture {
    a: PathBuf,
    b: PathBuf,
    session: PathBuf,
    recent: PathBuf,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let root = worktree_root(dir.path());
    let a = repo_with_commit(&root, "a");
    git(&a, &["branch", "in-a"]);
    let b = repo_with_commit(&root, "b");
    git(&b, &["branch", "in-b"]);
    let data = root.join("app-data");
    Fixture {
        a,
        b,
        session: data.join("session.toml"),
        recent: data.join("recent.txt"),
        root,
        _dir: dir,
    }
}

impl App<'_> {
    fn shows(&mut self, branch: &str) {
        self.until(&format!("the sidebar shows {branch}"), |app| {
            app.draw();
            app.shown(&format!("sidebar:refs/heads/{branch}"))
        });
    }

    fn title(&mut self) -> String {
        self.tabs
            .read_with(self.cx, |tabs, _| tabs.title().to_string())
    }

    fn press_in_window(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        self.draw();
    }

    fn fails_as(&mut self, failure: OpenFailure) {
        self.until("the tab says why it couldn't open", |app| {
            app.draw();
            app.shown(&format!("open-failed:{failure:?}"))
        });
    }
}

#[gpui::test]
fn a_second_repository_opens_in_a_tab_of_its_own_and_the_keys_move_between_them(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let mut app = open(cx, Some(&f.a));
    app.shows("in-a");
    assert!(!app.shown("tabs"), "one repository needs no strip");
    assert_eq!(app.title(), "a - Cairn");

    app.open_in_window(&f.b);
    app.shows("in-b");
    assert!(app.shown("tab:a") && app.shown("tab:b"));
    assert!(!app.shown("sidebar:refs/heads/in-a"));
    assert_eq!(app.title(), "b - Cairn");

    // Seen red: a tab as narrow as its name, whose hidden close button lies under the click.
    app.click("tab:a");
    assert!(app.shown("tab:b") && app.shown("tab:a"));
    assert_eq!(app.title(), "a - Cairn");
    app.press_in_window("ctrl-shift-tab");
    assert_eq!(app.title(), "b - Cairn");

    app.press_in_window("ctrl-tab");
    // At once: the tab kept its Repo service and what it had read.
    assert!(app.shown("sidebar:refs/heads/in-a"));
    assert_eq!(app.title(), "a - Cairn");
    app.press_in_window("ctrl-shift-tab");
    assert!(app.shown("sidebar:refs/heads/in-b"));
}

#[gpui::test]
fn opening_a_repository_that_has_a_tab_goes_to_that_tab(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.a));
    app.shows("in-a");
    let first = app.workspace.clone();
    app.open_in_window(&f.b);
    app.shows("in-b");

    app.open_in_window(&f.a);
    // Seen red: `open` without its `tab_of` starts a second service on the same repository.
    assert_eq!(app.workspace, first);
}

#[gpui::test]
fn closing_tabs_ends_on_the_welcome_page(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.a));
    app.shows("in-a");
    app.open_in_window(&f.b);
    app.shows("in-b");

    let close = if cfg!(target_os = "macos") {
        "cmd-w"
    } else {
        "ctrl-w"
    };
    app.press_in_window(close);
    app.shows("in-a");
    app.press_in_window(close);
    app.until("the welcome page shows", |app| {
        app.draw();
        app.shown("welcome")
    });
    assert_eq!(app.title(), "Cairn");
    // The last one has nothing to close, and the window stays.
    app.press_in_window(close);
    assert!(app.shown("welcome"));
    assert!(!app.exited.get());
}

#[gpui::test]
fn a_launch_restores_the_last_tabs_and_starts_only_the_one_on_screen(cx: &mut TestAppContext) {
    let f = fixture();
    let (recent, session) = (Some(f.recent.clone()), Some(f.session.clone()));
    {
        let mut app = open_with(cx, None, recent.clone(), session.clone());
        app.open_in_window(&f.a);
        app.shows("in-a");
        app.open_in_window(&f.b);
        app.shows("in-b");
        app.until("both have joined the recent list", |app| {
            app.recent() == [f.b.clone(), f.a.clone()]
        });
    }

    let mut app = open_with(cx, None, recent.clone(), session.clone());
    // Seen red: a session that forgets which tab was on screen shows A.
    app.shows("in-b");
    assert!(app.shown("tab:a"));
    let started = app.tabs.read_with(app.cx, |tabs, _| {
        tabs.tabs.iter().filter(|t| t.workspace.is_some()).count()
    });
    assert_eq!(started, 1, "a tab off screen started a Repo service");
    app.press_in_window("ctrl-tab");
    app.shows("in-a");
    drop(app);

    // A path on the command line wins, and the tab that has it isn't doubled.
    let mut app = open_with(cx, Some(&f.b), recent, session);
    app.shows("in-b");
    assert_eq!(app.tabs.read_with(app.cx, |tabs, _| tabs.tabs.len()), 2);
}

#[gpui::test]
fn a_corrupt_session_opens_an_empty_window(cx: &mut TestAppContext) {
    let f = fixture();
    std::fs::create_dir_all(f.session.parent().unwrap()).unwrap();
    for corrupt in [
        &b"\xff\xfe\x00tabs"[..],
        b"tabs = [\"unclosed\nactive_tab = 9",
        b"tabs = 3\nwindow.width = \"wide\"",
        b"tabs = [\"relative/path\"]\nactive_tab = -4",
    ] {
        std::fs::write(&f.session, corrupt).unwrap();
        let mut app = open_with(cx, None, None, Some(f.session.clone()));
        app.draw();
        assert!(app.shown("welcome"), "{corrupt:?}");
    }
}

#[gpui::test]
fn a_path_inside_a_repository_opens_its_root(cx: &mut TestAppContext) {
    let f = fixture();
    let inside = f.a.join("src/deep");
    std::fs::create_dir_all(&inside).unwrap();
    let mut app = open_with(cx, Some(&inside), Some(f.recent.clone()), None);
    // Seen red: git reads refs from a subfolder too, so without `OpenedInside` it stays there.
    app.until("the root is open and in the recent list", |app| {
        let at = app
            .workspace
            .read_with(app.cx, |w, _| w.path().map(Path::to_owned));
        at.as_deref() == Some(f.a.as_path()) && app.recent() == [f.a.clone()]
    });
    app.shows("in-a");
}

#[gpui::test]
fn a_folder_in_no_repository_says_so_and_offers_to_make_one(cx: &mut TestAppContext) {
    let f = fixture();
    let plain = f.root.join("plain folder");
    std::fs::create_dir(&plain).unwrap();
    let mut app = open(cx, Some(&plain));
    app.fails_as(OpenFailure::NoRepository);
    assert!(app.shown("open-failed:create"));

    // Another choice takes the place of the one that failed.
    app.open_in_window(&f.a);
    app.shows("in-a");
    assert!(!app.shown("tabs"), "the failed one kept a tab");
}

#[gpui::test]
fn a_folder_that_is_gone_offers_nothing_to_make(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.root.join("gone")));
    app.fails_as(OpenFailure::Missing);
    // Control: `a_folder_in_no_repository_says_so_and_offers_to_make_one`.
    assert!(!app.shown("open-failed:create"));
}

#[gpui::test]
fn a_repository_git_cant_read_shows_the_error(cx: &mut TestAppContext) {
    let f = fixture();
    std::fs::write(f.a.join(".git/config"), "[broken\n").unwrap();
    let mut app = open(cx, Some(&f.a));
    app.until("the tab says why", |app| {
        app.draw();
        app.shown("open-failed:Unreadable") || app.shown("open-failed:NoRepository")
    });
    // It can be tried again where it is, once it is mended.
    std::fs::write(
        f.a.join(".git/config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n",
    )
    .unwrap();
    app.open_in_window(&f.a);
    app.shows("in-a");
}

#[gpui::test]
fn the_graph_of_the_tab_on_screen_has_the_keyboard(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.a));
    app.shows("in-a");
    app.open_in_window(&f.b);
    app.shows("in-b");
    for _ in 0..2 {
        app.press_in_window("ctrl-tab");
        let graph = app.workspace.read_with(app.cx, |w, _| w.graph.clone());
        // Seen red: `Workspace::focus` without its `settle_focus`.
        assert!(
            app.cx
                .update(|window, cx| { graph.focus_handle(cx).contains_focused(window, cx) })
        );
    }
}

#[gpui::test]
fn the_refs_one_tab_shows_alone_are_nothing_to_the_others_or_the_next_launch(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let mut app = open(cx, Some(&f.a));
    app.shows("in-a");
    let only = vec![RefName::new("refs/heads/in-a")];
    let operations = app.workspace.read_with(app.cx, |w, _| w.operations.clone());
    app.cx
        .update(|_, cx| operations.show_only(only.clone(), cx));
    let shown = |app: &mut App| app.cx.update(|_, cx| Settings::get(cx).graph.only.clone());

    app.open_in_window(&f.b);
    app.shows("in-b");
    // Seen red: a new tab that leaves the settings as the last one had them.
    assert!(shown(&mut app).is_empty(), "A's ref in B's graph");
    app.press_in_window("ctrl-tab");
    assert_eq!(shown(&mut app), only, "A forgot what it showed");
}

#[gpui::test]
fn a_closed_tab_lets_go_of_its_repository(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.a));
    app.shows("in-a");
    app.open_in_window(&f.b);
    app.shows("in-b");
    let service = app.workspace.read_with(app.cx, |workspace, _| {
        std::sync::Arc::downgrade(&workspace.service)
    });
    app.press_in_window(if cfg!(target_os = "macos") {
        "cmd-w"
    } else {
        "ctrl-w"
    });
    app.shows("in-a");
    // Its threads and its watcher end with it.
    app.until("the closed tab's Repo service has ended", |_| {
        service.strong_count() == 0
    });
}

#[gpui::test]
fn a_repository_whose_folder_goes_away_says_so_and_opens_again_once_it_is_back(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "one");
    let away = dir.path().join("moved");
    let mut app = open(cx, Some(&repo));
    app.until("it has opened", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/main")
    });

    // Windows keeps a folder that is being watched from moving for a moment.
    app.until("its folder moves", |_| {
        std::fs::rename(&repo, &away).is_ok()
    });
    let look = |app: &mut App| {
        app.cx.deactivate_window();
        app.cx.update(|window, _| window.activate_window());
        app.draw();
    };
    app.until("the window says that it is gone", |app| {
        look(app);
        app.shown("open-failed:Missing")
    });

    std::fs::rename(&away, &repo).unwrap();
    app.until("it is open again", |app| {
        look(app);
        app.shown("sidebar:refs/heads/main")
    });
}
