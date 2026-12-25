//! The Accounts page: the tokens Cairn keeps for https remotes. It asks the Repo service of the
//! tab it was opened from, since a locked keyring waits for the user and git tries each token.

use std::rc::Rc;
use std::sync::Arc;

use cairn_repo::{
    Account, Intent, JobKind, JobState, RepoService, Secret, TokenStatus, Tokens, TokensSnapshot,
};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, Focusable, Global, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};
use gpui_component::{Disableable, Icon, Sizable, WindowExt};

use crate::icons::IconName;
use crate::jobs::{JobEnded, JobsView};
use crate::operations::Opening;
use crate::settings_view::group;
use crate::theme::ActivePalette;
use crate::workspace::Workspace;

/// The accounts a tab's service last published, once it was asked.
pub type ShownTokens = Option<Arc<TokensSnapshot>>;

struct Place(Rc<dyn Fn() -> Option<Tokens>>);

impl Global for Place {}

/// Says where every Repo service keeps its tokens. Without this there are none.
pub fn keep_in(place: impl Fn() -> Option<Tokens> + 'static, cx: &mut App) {
    cx.set_global(Place(Rc::new(place)));
}

/// The place for one Repo service's tokens.
pub fn tokens(cx: &App) -> Option<Tokens> {
    (cx.try_global::<Place>()?.0)()
}

pub struct AccountsPage {
    service: Arc<RepoService>,
    shown: Entity<ShownTokens>,
    url: Entity<InputState>,
    username: Entity<InputState>,
    token: Entity<InputState>,
    /// A token has been sent and hasn't been taken or refused yet.
    busy: bool,
    problem: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl AccountsPage {
    pub fn new(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let workspace = workspace.read(cx);
        let service = workspace.service.clone();
        let (shown, jobs) = (workspace.tokens.clone(), workspace.jobs.clone());
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let url = input("https://github.com/owner/repository", window, cx);
        let username = input("Not needed for GitHub and Azure DevOps", window, cx);
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Personal access token")
        });
        let subscriptions = vec![
            cx.observe(&url, |_, _, cx| cx.notify()),
            cx.observe(&token, |_, _, cx| cx.notify()),
            cx.observe(&shown, |_, _, cx| cx.notify()),
            cx.subscribe_in(&jobs, window, Self::job_ended),
        ];
        service.send(Intent::ShowTokens);
        Self {
            service,
            shown,
            url,
            username,
            token,
            busy: false,
            problem: None,
            _subscriptions: subscriptions,
        }
    }

    /// Fills in the remote that wants a token.
    pub fn ask_for(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.url
            .update(cx, |input, cx| input.set_value(url, window, cx));
        self.token.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn job_ended(
        &mut self,
        jobs: &Entity<JobsView>,
        JobEnded(job): &JobEnded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.busy || !matches!(job.kind, JobKind::AddToken { .. }) {
            return;
        }
        self.busy = false;
        match &job.state {
            JobState::Done(Ok(())) => {
                for input in [&self.url, &self.username, &self.token] {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
            }
            JobState::Done(Err(error)) => {
                self.problem = Some(error.trim_end().to_owned().into());
                // Said here, so the panel over the repository needn't.
                jobs.update(cx, |jobs, cx| jobs.dismiss_failure(cx));
            }
            _ => {}
        }
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let url = self.url.read(cx).value().trim().to_owned();
        let username = self.username.read(cx).value().trim().to_owned();
        let token = Secret::new(self.token.read(cx).value().trim());
        let account = Account::for_url(&url, None);
        self.problem = None;
        match (account, token) {
            (Err(error), _) => self.problem = Some(error.to_string().into()),
            (_, Err(error)) => self.problem = Some(error.to_string().into()),
            (Ok(_), Ok(token)) => {
                self.busy = true;
                self.service.send(Intent::AddToken {
                    url,
                    username: (!username.is_empty()).then_some(username),
                    token,
                });
            }
        }
        cx.notify();
    }

    fn confirm_remove(&mut self, account: Account, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let opening = Opening::default();
        window.open_alert_dialog(cx, move |alert, window, cx| {
            let (this, account) = (this.clone(), account.clone());
            let title = format!("Remove the token for {account}?");
            let detail = "It is deleted from this computer's keyring. It stays valid on the \
                          server until you revoke it there.";
            opening
                .question(alert, title, detail, window, cx)
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Remove")
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let account = account.clone();
                            let _ = this.update(cx, |this, _| {
                                this.service.send(Intent::RemoveToken(account));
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
        let intro = div().px_4().pb_5().text_color(palette.muted).child(
            "Git's own credential helpers and ssh keys work as they do in a terminal. A token \
             here is used instead of them, for its host only. It is kept in this computer's \
             keyring.",
        );
        let shown = self.shown.read(cx).clone();
        let accounts = shown.as_ref().map(|shown| shown.accounts.as_slice());
        let problem = self
            .problem
            .clone()
            .or_else(|| shown.as_ref()?.error.clone().map(SharedString::from));
        let rows = accounts.into_iter().flatten().map(|saved| {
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
                .h(px(44.))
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
                .into_any_element()
        });
        let mut rows: Vec<AnyElement> = rows.collect();
        if shown.is_some() && rows.is_empty() {
            let empty = div().flex().items_center().h(px(44.));
            let empty = empty.text_color(palette.muted).child("No tokens saved.");
            rows.push(empty.into_any_element());
        }
        // Before the keyring has answered there is nothing to say, and no empty group either.
        let saved = (!rows.is_empty()).then(|| group(Some("Saved tokens"), rows, cx).pb_6());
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
                .child(div().flex_1().child(input.small().min_h(px(28.))))
        };
        let complete = !self.url.read(cx).value().trim().is_empty()
            && !self.token.read(cx).value().trim().is_empty();
        let form = div()
            .py_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(field("Remote URL", Input::new(&self.url)))
            .child(field("Username", Input::new(&self.username)))
            .child(field("Token", Input::new(&self.token).mask_toggle()))
            .children(problem.map(|problem| {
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
                        .h(px(28.))
                        .px(px(12.))
                        .label("Save token")
                        .loading(self.busy)
                        .disabled(!complete)
                        .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                ),
            )
            .into_any_element();
        div()
            .child(intro)
            .children(saved)
            .child(group(Some("Add a token"), [form], cx))
    }
}
