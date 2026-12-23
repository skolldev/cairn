//! What went wrong: a panel over the bottom of the window with git's whole error, to read,
//! select and copy, and the ways on that the failure offers. It stays until the user dismisses
//! it or takes one.

use std::path::PathBuf;

use cairn_repo::{
    AuthFailureKind, Intent, JobKind, JobSnapshot, JobState, LocalWrite, PushRejection, PushRequest,
};
use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::label::Label;
use gpui_component::link::Link;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Icon, Sizable};

use super::{AskForToken, DeleteAnyway, JobsView, links, readable, title};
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
    /// Opens the Accounts page for the remote at this URL.
    AddToken(String),
    /// Asks, and deletes the branch though it isn't merged.
    DeleteAnyway(String),
    /// Shows this file in the system's file manager.
    Reveal(PathBuf),
}

/// The lock that git found in its way, such as `.git/index.lock`. Another git holds it, or left
/// it behind when it was killed, and only the user can tell which.
fn lock_in_the_way(error: &str) -> Option<PathBuf> {
    error.lines().find_map(|line| {
        let (_, rest) = line.split_once("Unable to create '")?;
        let (path, _) = rest.split_once("': File exists")?;
        path.ends_with(".lock").then(|| PathBuf::from(path))
    })
}

/// What a failed Job offers besides dismissing it, the likeliest first. `Operations` follows up
/// a push the remote is ahead of, a stale lease and a pull that can't fast-forward, so those
/// have none here.
fn offers(jobs: &JobsView, job: &JobSnapshot, repo: &RepoModel) -> Vec<Offer> {
    let mut offers = Vec::new();
    let mut offer = |id, label, does| offers.push(Offer { id, label, does });
    if let Some(intent) = job.stash_and_switch() {
        offer("stash-and-switch", "Stash and switch", Does::Send(intent));
    }
    if let Some(intent) = job.autostash() {
        let label = match &job.kind {
            JobKind::Write(LocalWrite::Rebase { .. }) => "Stash, rebase and restore",
            JobKind::Write(LocalWrite::Merge { .. }) => "Stash, merge and restore",
            _ => "Stash, pull and restore",
        };
        offer("autostash", label, Does::Send(intent));
    }
    if let Some(name) = job.unmerged_branch() {
        let does = Does::DeleteAnyway(name.to_owned());
        offer("delete-anyway", "Delete anyway…", does);
    }
    // A discard that left some files alone has still discarded the others.
    if let Some(intent) = jobs.undo_of(job.id) {
        offer("undo-discard", "Undo the rest", Does::Send(intent));
    }
    if job.push_rejected() == Some(PushRejection::NoUpstream)
        && let Some(intent) = publish(repo)
    {
        offer("set-upstream", "Push and set upstream", Does::Send(intent));
    }
    if let Some(failure) = job.auth_failure()
        && let (Some(url), AuthFailureKind::NoCredentials | AuthFailureKind::Rejected) =
            (failure.url, failure.kind)
    {
        offer("add-token", "Add a token…", Does::AddToken(url));
    }
    if let JobState::Done(Err(error)) = &job.state
        && let Some(lock) = lock_in_the_way(error)
    {
        offer("show-lock", "Show the lock file", Does::Reveal(lock));
    }
    offers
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
            JobKind::Write(LocalWrite::Reset { .. }) => {
                "The reset replaced files git didn't track".to_owned()
            }
            JobKind::Write(LocalWrite::RestoreFile { path, from }) => {
                format!("Restored {path} from {}", from.short(7))
            }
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
        let error = SharedString::from(readable(error));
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
                button.on_click(cx.listener(move |this, _, _, cx| {
                    let jobs = this.jobs.clone();
                    match does.clone() {
                        Does::Send(intent) => {
                            jobs.update(cx, |jobs, cx| jobs.take_offer(intent, cx))
                        }
                        Does::DeleteAnyway(name) => {
                            jobs.update(cx, |_, cx| cx.emit(DeleteAnyway(name)));
                        }
                        Does::AddToken(url) => jobs.update(cx, |_, cx| cx.emit(AskForToken(url))),
                        Does::Reveal(path) => cx.reveal_path(&path),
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
                    .child(if job.stopped_in_conflicts() {
                        format!(
                            "{} stopped, because files are in conflict",
                            title(&job.kind)
                        )
                    } else {
                        format!("{} failed", title(&job.kind))
                    }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_is_the_file_git_names() {
        let error = "fatal: Unable to create 'C:/my repo/.git/index.lock': File exists.\n\nAnother \
                     git process seems to be running in this repository, e.g.\n";
        assert_eq!(
            lock_in_the_way(error),
            Some(PathBuf::from("C:/my repo/.git/index.lock"))
        );
        assert_eq!(
            lock_in_the_way("fatal: Unable to create 'x': File exists"),
            None
        );
    }
}
