//! The Accounts page: the tokens Cairn keeps for https remotes. Everything that asks the OS
//! keyring runs off the UI thread, since a locked one waits for the user.

use std::sync::Arc;

use cairn_auth::{Account, SavedToken, Secret, TokenStatus, TokenStore};
use gpui::{
    App, AppContext, Context, Entity, Global, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};
use gpui_component::{Disableable, Icon, Sizable, WindowExt};

use crate::icons::IconName;
use crate::theme::ActivePalette;

/// Where the tokens are. None of it may run on the UI thread.
pub trait Accounts: Send + Sync {
    fn list(&self) -> Vec<SavedToken>;
    fn add(&self, account: &Account, token: &Secret) -> Result<(), String>;
    fn remove(&self, account: &Account) -> Result<(), String>;
}

impl Accounts for TokenStore {
    fn list(&self) -> Vec<SavedToken> {
        TokenStore::list(self)
    }

    fn add(&self, account: &Account, token: &Secret) -> Result<(), String> {
        TokenStore::add(self, account, token).map_err(|e| e.to_string())
    }

    fn remove(&self, account: &Account) -> Result<(), String> {
        TokenStore::remove(self, account).map_err(|e| e.to_string())
    }
}

struct Store(Arc<dyn Accounts>);

impl Global for Store {}

/// Gives the Accounts page its tokens. Without this it says that it has nowhere to keep them.
pub fn keep_in(store: Arc<dyn Accounts>, cx: &mut App) {
    cx.set_global(Store(store));
}

pub struct AccountsPage {
    store: Option<Arc<dyn Accounts>>,
    /// `None` until the first list has been read.
    saved: Option<Vec<SavedToken>>,
    url: Entity<InputState>,
    username: Entity<InputState>,
    token: Entity<InputState>,
    /// A change is on its way to the keyring.
    busy: bool,
    problem: Option<SharedString>,
}

impl AccountsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let url = input("https://github.com", window, cx);
        let username = input("Not needed for GitHub and Azure DevOps", window, cx);
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Personal access token")
        });
        for input in [&url, &username, &token] {
            cx.observe(input, |_, _, cx| cx.notify()).detach();
        }
        let this = Self {
            store: cx.try_global::<Store>().map(|store| store.0.clone()),
            saved: None,
            url,
            username,
            token,
            busy: false,
            problem: None,
        };
        this.reload(cx);
        this
    }

    fn reload(&self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let list = cx.background_executor().spawn(async move { store.list() });
        cx.spawn(async move |this, cx| {
            let saved = list.await;
            let _ = this.update(cx, |this, cx| {
                this.saved = Some(saved);
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs a change off the UI thread, then shows the list again, or what went wrong.
    fn change(
        &mut self,
        change: impl FnOnce(&dyn Accounts) -> Result<(), String> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store.clone().filter(|_| !self.busy) else {
            return;
        };
        self.busy = true;
        self.problem = None;
        let changed = cx
            .background_executor()
            .spawn(async move { change(store.as_ref()) });
        cx.spawn_in(window, async move |this, cx| {
            let changed = changed.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match changed {
                    Ok(()) => done(this, window, cx),
                    Err(error) => this.problem = Some(error.into()),
                }
                this.reload(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url.read(cx).value();
        let username = self.username.read(cx).value();
        let username = Some(username.trim()).filter(|name| !name.is_empty());
        let account = match Account::for_url(url.trim(), username) {
            Ok(account) => account,
            Err(error) => {
                self.problem = Some(error.to_string().into());
                cx.notify();
                return;
            }
        };
        let token = match Secret::new(self.token.read(cx).value().trim()) {
            Ok(token) => token,
            Err(error) => {
                self.problem = Some(error.to_string().into());
                cx.notify();
                return;
            }
        };
        self.change(
            move |store| store.add(&account, &token),
            |this, window, cx| {
                for input in [&this.url, &this.username, &this.token] {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
            },
            window,
            cx,
        );
    }

    fn confirm_remove(&mut self, account: Account, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, account) = (this.clone(), account.clone());
            alert
                .title(format!("Remove the token for {account}?"))
                .description(
                    "It is deleted from this computer's keyring. It stays valid on the server \
                     until you revoke it there.",
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Remove")
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true)
                        .on_ok(move |_, window, cx| {
                            let account = account.clone();
                            let _ = this.update(cx, |this, cx| {
                                this.change(
                                    move |store| store.remove(&account),
                                    |_, _, _| {},
                                    window,
                                    cx,
                                );
                            });
                            true
                        }),
                )
        });
    }
}

impl Render for AccountsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let intro = div().pb_3().text_color(palette.muted).child(
            "Git's own credential helpers and ssh keys work as they do in a terminal. A token \
             here is used instead of them, for its host only. It is kept in this computer's \
             keyring.",
        );
        if self.store.is_none() {
            return div()
                .child(intro)
                .child("Cairn has no folder to keep a list of tokens in.");
        }
        let rows = self.saved.iter().flatten().map(|saved| {
            let account = saved.account.clone();
            let (icon, color, status) = match saved.status {
                TokenStatus::Unused => (IconName::KeyRound, palette.muted, "Not used yet"),
                TokenStatus::Accepted => (IconName::Check, palette.success, "Working"),
                TokenStatus::Rejected => (
                    IconName::TriangleAlert,
                    palette.warning,
                    "Refused: wrong, expired or revoked",
                ),
            };
            let name = account.to_string();
            div()
                .debug_selector(|| format!("account:{name}"))
                .flex()
                .items_center()
                .gap_2()
                .h(px(32.))
                .border_b_1()
                .border_color(palette.border)
                .child(Icon::new(icon).size(px(14.)).text_color(color))
                .child(div().min_w_0().truncate().child(name.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(palette.muted)
                        .child(status),
                )
                .child(
                    Button::new(SharedString::from(format!("remove-{name}")))
                        .debug_selector(|| format!("account:remove:{name}"))
                        .ghost()
                        .xsmall()
                        .label("Remove…")
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.confirm_remove(account.clone(), window, cx);
                        })),
                )
        });
        let rows: Vec<_> = rows.collect();
        let empty = (self.saved.is_some() && rows.is_empty()).then(|| {
            div()
                .py_1()
                .text_color(palette.muted)
                .child("No tokens saved.")
        });
        let field = |label: &'static str, input: Input| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .text_color(palette.muted)
                        .child(label),
                )
                .child(div().flex_1().child(input.small()))
        };
        let complete = !self.url.read(cx).value().trim().is_empty()
            && !self.token.read(cx).value().trim().is_empty();
        div().child(intro).children(rows).children(empty).child(
            div()
                .pt_6()
                .flex()
                .flex_col()
                .gap_2()
                .max_w(px(520.))
                .child("Add a token")
                .child(field("Remote URL", Input::new(&self.url)))
                .child(field("Username", Input::new(&self.username)))
                .child(field("Token", Input::new(&self.token).mask_toggle()))
                .children(self.problem.clone().map(|problem| {
                    div()
                        .debug_selector(|| "accounts:problem".to_owned())
                        .text_color(palette.danger)
                        .child(problem)
                }))
                .child(
                    div().flex().justify_end().child(
                        Button::new("add-token")
                            .debug_selector(|| "accounts:add".to_owned())
                            .primary()
                            .small()
                            .label("Save token")
                            .loading(self.busy)
                            .disabled(!complete)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
                ),
        )
    }
}
