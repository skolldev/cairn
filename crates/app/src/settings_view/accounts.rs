//! The Accounts page: the tokens Cairn keeps for https remotes and for pull requests there. It asks
//! the Repo service of the tab it was opened from, since a locked keyring waits for the user and
//! git tries each token.

use std::rc::Rc;
use std::sync::Arc;

use cairn_forge::{Located, Repository, Site};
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
use crate::pulls;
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

/// Has the window's pull requests asked for again once a tab's service has saved or removed a token.
/// Not the page's to do: git can still be trying a token when the user has left it.
pub fn tell_pulls(
    jobs: &Entity<JobsView>,
    tokens: &Entity<ShownTokens>,
    cx: &mut App,
) -> [Subscription; 2] {
    let saved = cx.subscribe(jobs, |_, JobEnded(job), cx| {
        if matches!(job.kind, JobKind::AddToken { .. }) && job.state == JobState::Done(Ok(())) {
            pulls::shared(cx).update(cx, |pulls, cx| pulls.signed_in(cx));
        }
    });
    let mut had = 0;
    let removed = cx.observe(tokens, move |shown, cx| {
        let has = shown
            .read(cx)
            .as_ref()
            .map_or(0, |shown| shown.accounts.len());
        if std::mem::replace(&mut had, has) > has {
            pulls::shared(cx).update(cx, |pulls, cx| pulls.signed_in(cx));
        }
    });
    [saved, removed]
}

/// What a token has to be allowed at each forge for all that Cairn does there, in the forge's words.
/// GitHub offers no permission for check runs on a fine-grained token.
const ALLOWED: [(Site, &str); 3] = [
    (
        Site::GitHub,
        "A classic token with the repo scope. Or a fine-grained one with Contents and Pull \
         requests (read and write) and Commit statuses (read), which can't see the checks of a \
         private repository.",
    ),
    (Site::AzureDevOps, "The scope Code (read & write)."),
    (
        Site::Forgejo,
        "The scopes repository and issue (read and write) and user (read), for all repositories.",
    ),
];

/// The forge an account is at, as far as its host says. `None` for one Cairn doesn't speak to.
fn site_of(account: &Account) -> Option<Site> {
    if account.organisation().is_some() {
        return Some(Site::AzureDevOps);
    }
    let anywhere = format!("https://{}/owner/repository", account.host());
    match Repository::locate(&anywhere)? {
        Located::On(at) | Located::Perhaps(at) => Some(at.site),
    }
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
        // Forgejo reads a token from the password, whatever name is beside it.
        let username = input(
            "Not needed for GitHub, Azure DevOps and Forgejo",
            window,
            cx,
        );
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
            "Fetching, pushing and pull requests sign in as git does in a terminal, with your \
             credential helpers. An ssh key works for fetching and pushing, not for pull \
             requests. A token here is used instead, for its host only, and is kept in this \
             computer's keyring.",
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
                .debug_selector(|| format!("accounts:field:{label}"))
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
        let url = self.url.read(cx).value();
        let at = Account::for_url(url.trim(), None).ok();
        // All of them until the URL says which.
        let allowed: Vec<AnyElement> = ALLOWED
            .into_iter()
            .filter(|(site, _)| at.as_ref().is_none_or(|at| site_of(at) == Some(*site)))
            .map(|(site, allowed)| {
                div()
                    .debug_selector(|| format!("accounts:allowed:{}", site.name()))
                    .flex()
                    .gap_3()
                    .child(div().w(px(90.)).flex_none().child(site.name()))
                    .child(div().flex_1().min_w_0().child(allowed))
                    .into_any_element()
            })
            .collect();
        let allowed = (!allowed.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .text_xs()
                .text_color(palette.muted)
                .child("What the token needs:")
                .children(allowed)
        });
        let form = div()
            .py_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(field("Remote URL", Input::new(&self.url)))
            .child(field("Username", Input::new(&self.username)))
            .child(field("Token", Input::new(&self.token).mask_toggle()))
            .children(allowed)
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
