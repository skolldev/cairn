//! What went wrong: a panel over the bottom of the window with git's whole error, to read,
//! select and copy, and the ways on that the failure offers. It stays until the user dismisses
//! it or takes one.

use cairn_repo::{
    AuthFailureKind, Intent, JobKind, JobSnapshot, JobState, LocalWrite, PullMode, PushRejection,
    PushRequest, RefName,
};
use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::label::Label;
use gpui_component::link::Link;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Icon, Sizable, WindowExt};

use super::{AskForToken, JobsView, links, title};
use crate::actions::DismissFailure;
use crate::icons::IconName;
use crate::repo_model::RepoModel;
use crate::theme::ActivePalette;

/// A way on from a failed Job.
struct Offer {
    /// Its button is `job:<id>`.
    id: &'static str,
    label: &'static str,
    does: Does,
}

#[derive(Clone)]
enum Does {
    Send(Intent),
    /// Asks first, because it loses something.
    AskThenSend(Question, Intent),
    /// Opens the Accounts page for the remote at this URL.
    AddToken(String),
}

#[derive(Clone)]
struct Question {
    title: String,
    /// What is lost.
    detail: String,
    accept: &'static str,
}

/// What a failed Job offers besides dismissing it, the likeliest first.
fn offers(jobs: &JobsView, job: &JobSnapshot, repo: &RepoModel) -> Vec<Offer> {
    let mut offers = Vec::new();
    let mut offer = |id, label, does| offers.push(Offer { id, label, does });
    if let Some(intent) = job.stash_and_switch() {
        offer("stash-and-switch", "Stash and switch", Does::Send(intent));
    }
    if let Some(name) = job.unmerged_branch() {
        let delete = LocalWrite::DeleteBranch {
            name: name.to_owned(),
            force: true,
        };
        let question = Question {
            title: format!("Delete {name} though it isn't merged?"),
            detail: "Commits that only this branch has will be in no branch any more.".to_owned(),
            accept: "Delete",
        };
        let does = Does::AskThenSend(question, Intent::Write(delete));
        offer("delete-anyway", "Delete anyway…", does);
    }
    // A discard that left some files alone has still discarded the others.
    if let Some(intent) = jobs.undo_of(job.id) {
        offer("undo-discard", "Undo the rest", Does::Send(intent));
    }
    match job.push_rejected() {
        // Both sides have moved on, or there would be nothing to push. So a fast-forward can't
        // help, whatever the settings say.
        Some(PushRejection::Behind) => {
            // Only the branch that is checked out can be pulled.
            if pushed_branch(job, repo).as_deref() == repo.branch() {
                let pull = |mode| Does::Send(Intent::Pull(mode));
                offer("pull-merge", "Pull and merge", pull(PullMode::Merge));
                offer("pull-rebase", "Pull and rebase", pull(PullMode::Rebase));
            } else {
                offer("fetch", "Fetch", Does::Send(Intent::Fetch));
            }
            if let Some(does) = overwrite(job, repo) {
                offer("force-push", "Force push…", does);
            }
        }
        // What the user would replace isn't what they last saw, so they look first.
        Some(PushRejection::StaleLease) => {
            offer("fetch", "Fetch to see it", Does::Send(Intent::Fetch));
        }
        Some(PushRejection::NoUpstream) => {
            if let Some(intent) = publish(repo) {
                offer("set-upstream", "Push and set upstream", Does::Send(intent));
            }
        }
        // Neither pushing again nor forcing helps with these. git's words say why.
        Some(PushRejection::TagExists | PushRejection::Refused(_)) | None => {}
    }
    if let Some(failure) = job.auth_failure()
        && let (Some(url), AuthFailureKind::NoCredentials | AuthFailureKind::Rejected) =
            (failure.url, failure.kind)
    {
        offer("add-token", "Add a token…", Does::AddToken(url));
    }
    offers
}

/// The local branch a push was of.
fn pushed_branch(job: &JobSnapshot, repo: &RepoModel) -> Option<String> {
    match &job.kind {
        JobKind::Push(PushRequest::Configured) => repo.branch().map(str::to_owned),
        JobKind::Push(PushRequest::Branch { branch, .. }) => Some(branch.clone()),
        _ => None,
    }
}

/// Replaces the remote's branch with the one pushed. It names the commit that is lost, the one
/// the last fetch saw, and git refuses if the remote's branch isn't at it any more.
fn overwrite(job: &JobSnapshot, repo: &RepoModel) -> Option<Does> {
    let branch = pushed_branch(job, repo)?;
    let local = RefName::new(format!("refs/heads/{branch}"));
    let refs = repo.refs()?;
    let entry = refs.local.iter().find(|entry| entry.name == local)?;
    let (remote, to, expected) = match &job.kind {
        JobKind::Push(PushRequest::Branch { remote, to, .. }) => {
            let there = RefName::new(format!("refs/remotes/{remote}/{to}"));
            let entry = refs.remote.iter().find(|entry| entry.name == there)?;
            (remote.clone(), to.clone(), entry.target.clone())
        }
        _ => {
            let upstream = entry.upstream.as_ref()?;
            // A remote's own name can hold a slash, so the configured ones say where to cut.
            let short = upstream
                .name
                .is_remote_branch()
                .then(|| upstream.name.short())?;
            let (remote, to) = repo
                .state()?
                .remotes
                .iter()
                .filter_map(|remote| {
                    let to = short.strip_prefix(&remote.name)?.strip_prefix('/')?;
                    Some((remote.name.clone(), to.to_owned()))
                })
                .max_by_key(|(remote, _)| remote.len())?;
            (remote, to, upstream.target.clone()?)
        }
    };
    let question = Question {
        title: format!("Replace {remote}/{to} with your {branch}?"),
        detail: format!(
            "Commits there that {branch} doesn't have are gone from it, for everyone. The last \
             fetch saw it at {}. If it has moved since, git refuses and nothing is lost.",
            expected.short(8)
        ),
        accept: "Force push",
    };
    let push = PushRequest::Overwrite {
        branch,
        remote,
        to,
        expected,
    };
    Some(Does::AskThenSend(question, Intent::Push(push)))
}

/// Pushes HEAD's branch to the remote a new branch goes to, `origin` or the only one, under its
/// own name. With several others there is no telling which.
fn publish(repo: &RepoModel) -> Option<Intent> {
    let branch = repo.branch()?.to_owned();
    let remotes = &repo.state()?.remotes;
    let remote = match &remotes[..] {
        [only] => only,
        several => several.iter().find(|remote| remote.name == "origin")?,
    };
    Some(Intent::Push(PushRequest::Branch {
        to: branch.clone(),
        branch,
        remote: remote.name.clone(),
        set_upstream: true,
        force_with_lease: false,
        tags: false,
    }))
}

/// Asks before an offer that loses something.
fn ask(
    jobs: Entity<JobsView>,
    question: Question,
    intent: Intent,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (jobs, intent) = (jobs.clone(), intent.clone());
        alert
            .title(question.title.clone())
            .description(question.detail.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text(question.accept)
                    .ok_variant(ButtonVariant::Danger)
                    .show_cancel(true)
                    .on_ok(move |_, _, cx| {
                        jobs.update(cx, |jobs, cx| jobs.take_offer(intent.clone(), cx));
                        true
                    }),
            )
    });
}

pub struct FailurePanel {
    jobs: Entity<JobsView>,
}

impl FailurePanel {
    pub fn new(jobs: Entity<JobsView>, cx: &mut Context<Self>) -> Self {
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        Self { jobs }
    }
}

impl FailurePanel {
    /// What a Job that ended well leaves the user to do, for as long as they are likely to want
    /// it: the way back from a discard, or the pages the remote named after a push.
    fn notice(&self, job: &JobSnapshot, undo: Option<Intent>, cx: &mut Context<Self>) -> gpui::Div {
        let palette = cx.palette().clone();
        let said = match &job.kind {
            JobKind::Write(LocalWrite::Discard(paths)) => match &paths[..] {
                [path] => format!("Discarded {path}"),
                paths => format!("Discarded {} files", paths.len()),
            },
            JobKind::Push(_) => "Pushed. The remote says:".to_owned(),
            _ => "Discarded a part of a file".to_owned(),
        };
        let undo = undo.map(|intent| {
            Button::new("undo-discard")
                .debug_selector(|| "undo:undo".to_owned())
                .small()
                .label("Undo")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let intent = intent.clone();
                    this.jobs.update(cx, |jobs, cx| jobs.take_undo(intent, cx));
                }))
        });
        let notice = div()
            .debug_selector(|| "undo".to_owned())
            .occlude()
            .flex()
            .items_center()
            .gap_2()
            .max_w(px(640.))
            .min_h(px(36.))
            .pl_3()
            .pr_1()
            .bg(palette.raised)
            .border_1()
            .border_color(palette.border)
            .rounded_md()
            .shadow_lg()
            .child(
                div()
                    .min_w_0()
                    .py_1()
                    .child(div().truncate().child(said))
                    .children(links_shown(job)),
            )
            .children(undo)
            .child(
                Button::new("dismiss-notice")
                    .debug_selector(|| "undo:dismiss".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("Dismiss. The git log keeps it")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jobs.update(cx, |jobs, cx| jobs.dismiss_notice(cx));
                    })),
            );
        div()
            .absolute()
            .bottom(px(10.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(notice)
    }
}

/// The links of a push, each in full, since the remote chose them.
pub(super) fn links_shown(job: &JobSnapshot) -> Vec<gpui::AnyElement> {
    let links = links(job).into_iter();
    links
        .map(|link| {
            Link::new(SharedString::from(link.clone()))
                .href(link.clone())
                .child(link)
                .into_any_element()
        })
        .collect()
}

impl Render for FailurePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(job) = self.jobs.read(cx).failure().cloned() else {
            let jobs = self.jobs.read(cx);
            return match jobs.notice().cloned() {
                Some(job) => {
                    let undo = jobs.undo_of(job.id);
                    self.notice(&job, undo, cx)
                }
                None => div(),
            };
        };
        let JobState::Done(Err(error)) = &job.state else {
            return div();
        };
        let error = SharedString::from(error.trim_end().to_owned());
        let width = (window.viewport_size().width - px(48.)).min(px(720.));
        let offers = offers(self.jobs.read(cx), &job, self.jobs.read(cx).repo.read(cx))
            .into_iter()
            .enumerate()
            .map(|(ix, offer)| {
                let Offer { id, label, does } = offer;
                let button = Button::new(id)
                    .debug_selector(move || format!("job:{id}"))
                    .small()
                    .label(label);
                let button = if ix == 0 { button.primary() } else { button };
                button.on_click(cx.listener(move |this, _, window, cx| {
                    let jobs = this.jobs.clone();
                    match does.clone() {
                        Does::Send(intent) => {
                            jobs.update(cx, |jobs, cx| jobs.take_offer(intent, cx))
                        }
                        Does::AskThenSend(asks, intent) => ask(jobs, asks, intent, window, cx),
                        Does::AddToken(url) => jobs.update(cx, |_, cx| cx.emit(AskForToken(url))),
                    }
                }))
            });
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .pl_3()
            .pr_2()
            .h(px(36.))
            .child(
                Icon::new(IconName::CircleAlert)
                    .size(px(15.))
                    .text_color(palette.danger),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{} failed", title(&job.kind))),
            )
            .children(offers)
            .child(
                Clipboard::new("copy-error")
                    .value(error.clone())
                    .tooltip("Copy"),
            )
            .child(
                Button::new("dismiss")
                    .debug_selector(|| "job:dismiss".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip_with_action("Dismiss", &DismissFailure, None)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jobs.update(cx, |jobs, cx| jobs.dismiss_failure(cx));
                    })),
            );
        let words = div()
            .debug_selector(|| "job:failed".to_owned())
            .max_h((window.viewport_size().height * 0.4).min(px(320.)))
            .overflow_y_scrollbar()
            .child(
                div()
                    .px_3()
                    .pb_3()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .line_height(gpui::relative(1.45))
                    .child(Label::new(error).selectable(true)),
            );
        div()
            .absolute()
            .bottom(px(10.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .occlude()
                    .w(width)
                    .bg(palette.raised)
                    .border_1()
                    .border_color(palette.danger.opacity(0.5))
                    .rounded_md()
                    .shadow_lg()
                    .overflow_hidden()
                    .child(head)
                    .child(words),
            )
    }
}
