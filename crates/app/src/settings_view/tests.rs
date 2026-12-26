//! The settings page in the real window. Its tokens are kept in memory: no test touches the OS
//! keyring.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cairn_auth::{Account, Helper, MemoryKeyring, Secret, TokenStore};
use cairn_forge::fake::FakeForge;
use cairn_forge::{
    Connect, Forge, ForgeService, Local, LocalRemote, Located, Repository, SignInWith,
};
use cairn_repo::Tokens;
use gpui::{ScrollDelta, ScrollEvent, TestAppContext, point, px, size};

use super::accounts::keep_in;
use crate::pulls;
use crate::settings::{DiffLayout, Settings, ThemeChoice};
use crate::testing::{App, hermetic, open};
use crate::theme::ActivePalette;

const SETTINGS: &str = if cfg!(target_os = "macos") {
    "cmd-,"
} else {
    "ctrl-,"
};

fn open_settings<'a>(cx: &'a mut TestAppContext) -> App<'a> {
    hermetic();
    let mut app = open(cx, None);
    app.draw();
    app.cx.simulate_keystrokes(SETTINGS);
    app.until("the settings are up", |app| {
        app.draw();
        app.shown("settings")
    });
    app
}

#[gpui::test]
fn a_change_holds_at_once_and_escape_goes_back(cx: &mut TestAppContext) {
    let mut app = open_settings(cx);
    app.click("settings:theme:Light");
    app.cx.update(|_, cx| {
        assert_eq!(Settings::get(cx).theme, ThemeChoice::Light);
        assert!(!cx.palette().dark);
    });
    app.click("settings:larger");
    app.click("settings:page:Diffs");
    app.click("settings:diff-layout:Side by side");
    app.cx.update(|_, cx| {
        assert_eq!(Settings::get(cx).font_size, 14.);
        assert_eq!(Settings::get(cx).diff_layout, DiffLayout::SideBySide);
    });

    app.cx.simulate_keystrokes("escape");
    app.cx.run_until_parked();
    app.draw();
    assert!(!app.shown("settings"));
    assert!(app.shown("welcome"));
}

#[gpui::test]
fn every_page_starts_at_its_top(cx: &mut TestAppContext) {
    let mut app = open_settings(cx);
    // Too low for either page, or the shorter one would be at its top whatever happens.
    app.cx.simulate_resize(size(px(640.), px(300.)));
    app.draw();
    let top = app.bounds("settings:theme:Dark").unwrap().top();
    app.click("settings:page:Keyboard shortcuts");
    let first = "shortcut:Cairn:Command palette";
    let position = app.bounds(first).unwrap().center();
    app.cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-300.))),
        ..Default::default()
    });
    app.draw();
    assert!(app.bounds(first).unwrap().center().y < position.y);

    app.click("settings:page:Appearance");
    // Seen red: `show` leaving the page as far down as the one before was scrolled.
    assert_eq!(app.bounds("settings:theme:Dark").unwrap().top(), top);
}

#[gpui::test]
fn a_token_is_removed_only_after_a_yes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("accounts");
    let store = TokenStore::with_keyring(&index, MemoryKeyring::default());
    let account = Account::for_url("https://github.com/owner/repo", None).unwrap();
    store.add(&account, &Secret::new("token").unwrap()).unwrap();
    // git is never run here, so nothing asks the helper.
    let helper = Helper::new("cairn", &index).unwrap();
    let tokens = Cell::new(Some(Tokens::new(store, helper)));
    cx.update(|cx| keep_in(move || tokens.take(), cx));
    // The list of accounts is a file, which reading leaves the keyring out of.
    let saved = || TokenStore::with_keyring(&index, MemoryKeyring::default()).list();
    let mut app = open_settings(cx);

    app.click("settings:page:Accounts");
    app.until("the account is listed", |app| {
        app.draw();
        app.shown("account:github.com")
    });
    app.click("account:remove:github.com");
    app.draw();
    // Seen red: a Remove that asks nothing.
    assert_eq!(saved().len(), 1, "removed without asking");
    // The answer that has the focus first is the safe one.
    press_button(&mut app);
    assert_eq!(saved().len(), 1, "Enter alone removed it");
    app.click("account:remove:github.com");
    app.draw();
    app.cx.simulate_keystrokes("tab");
    press_button(&mut app);
    app.until("the account is gone", |app| {
        app.draw();
        !app.shown("account:github.com")
    });
    assert!(saved().is_empty());
}

/// One clone on GitHub, whose sign-in is there while the accounts in the file `index` have one. It
/// remembers whether each forge was made with it.
#[derive(Clone)]
struct OneClone {
    index: PathBuf,
    made_with_it: Arc<Mutex<Vec<bool>>>,
}

impl Local for OneClone {
    fn remotes(&self, _: &Path) -> Vec<LocalRemote> {
        vec![LocalRemote {
            name: "origin".to_owned(),
            url: "https://github.com/owner/repo".to_owned(),
        }]
    }

    fn sign_in(&self, _: &Path, url: &str) -> Result<Option<SignInWith>, String> {
        let store = TokenStore::with_keyring(&self.index, MemoryKeyring::default());
        Ok(store.saved_for(url).map(|_| SignInWith {
            username: "git".to_owned(),
            secret: "token".to_owned(),
        }))
    }
}

impl Connect for OneClone {
    fn locate(&self, remote_url: &str) -> Option<Repository> {
        match Repository::locate(remote_url)? {
            Located::On(repository) | Located::Perhaps(repository) => Some(repository),
        }
    }

    fn connect(&self, repository: &Repository, with: Option<SignInWith>) -> Arc<dyn Forge> {
        self.made_with_it.lock().unwrap().push(with.is_some());
        Arc::new(FakeForge::new(repository, Vec::new()))
    }
}

#[gpui::test]
fn a_saved_or_removed_token_has_the_pull_requests_asked_for_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("accounts");
    let store = TokenStore::with_keyring(&index, MemoryKeyring::default());
    // The URL names no repository, so nothing tries the token.
    let helper = Helper::new("cairn", &index).unwrap();
    let tokens = Cell::new(Some(Tokens::new(store, helper)));
    let clone = OneClone {
        index,
        made_with_it: Arc::default(),
    };
    let made = clone.made_with_it.clone();
    let last = move || made.lock().unwrap().last().copied();
    cx.update(|cx| {
        keep_in(move || tokens.take(), cx);
        let start = move |wake| ForgeService::start(wake, clone.clone(), clone.clone());
        pulls::start_with(start, cx);
    });
    let mut app = open_settings(cx);
    let folder = dir.path().to_owned();
    app.cx.update(|_, cx| {
        pulls::shared(cx).update(cx, |pulls, cx| {
            pulls.set_folders(vec![folder], cx);
            pulls.look(cx);
        });
    });
    app.until("the forge was asked", |_| last() == Some(false));

    app.click("settings:page:Accounts");
    // Until the URL says which forge, each has its line.
    assert!(app.shown("accounts:allowed:GitHub") && app.shown("accounts:allowed:Forgejo"));
    app.click("accounts:field:Remote URL");
    app.write_text("https://github.com");
    assert!(app.shown("accounts:allowed:GitHub") && !app.shown("accounts:allowed:Forgejo"));
    app.click("accounts:field:Token");
    app.write_text("ghp_0123");
    app.click("accounts:add");
    // Left at once: what became of the token isn't the page's to tell.
    // Seen red: with nothing but the page listening.
    app.cx.simulate_keystrokes("escape");
    app.until("it was asked with the token", |_| last() == Some(true));

    app.cx.simulate_keystrokes(SETTINGS);
    app.draw();
    app.click("settings:page:Accounts");
    app.until("the account is listed", |app| {
        app.draw();
        app.shown("account:github.com")
    });
    app.click("account:remove:github.com");
    app.draw();
    app.cx.simulate_keystrokes("tab");
    press_button(&mut app);
    app.until("it was asked without one", |_| last() == Some(false));
}

/// Presses Enter on the focused button, which acts as the key comes back up.
fn press_button(app: &mut App) {
    app.cx.simulate_keystrokes("enter");
    app.cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    app.cx.run_until_parked();
    app.draw();
}
