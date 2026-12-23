//! The settings page in the real window. Its tokens are kept in memory: no test touches the OS
//! keyring.

use std::sync::Arc;

use cairn_auth::{Account, MemoryKeyring, Secret, TokenStore};
use gpui::TestAppContext;

use super::accounts::keep_in;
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
fn a_token_is_removed_only_after_a_yes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::with_keyring(
        dir.path().join("accounts"),
        MemoryKeyring::default(),
    ));
    let account = Account::for_url("https://github.com/owner/repo", None).unwrap();
    store.add(&account, &Secret::new("token").unwrap()).unwrap();
    cx.update(|cx| keep_in(store.clone(), cx));
    let mut app = open_settings(cx);

    app.click("settings:page:Accounts");
    app.until("the account is listed", |app| {
        app.draw();
        app.shown("account:github.com")
    });
    app.click("account:remove:github.com");
    app.draw();
    // Seen red: a Remove that asks nothing.
    assert_eq!(store.list().len(), 1, "removed without asking");
    // The answer that has the focus first is the safe one.
    press_button(&mut app);
    assert_eq!(store.list().len(), 1, "Enter alone removed it");
    app.click("account:remove:github.com");
    app.draw();
    app.cx.simulate_keystrokes("tab");
    press_button(&mut app);
    app.until("the account is gone", |app| {
        app.draw();
        !app.shown("account:github.com")
    });
    assert!(store.list().is_empty());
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
