//! What went wrong: a panel over the bottom of the window with git's whole error, to read,
//! select and copy, and the ways on that the failure offers. It stays until the user dismisses
//! it or takes one.

use std::path::PathBuf;
use std::time::Instant;

use cairn_repo::{
    AuthFailureKind, Intent, JobId, JobKind, JobSnapshot, JobState, LocalWrite, PushRejection,
    PushRequest, Undo,
};
use gpui::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::label::Label;
use gpui_component::link::Link;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Sizable};

use super::{AskForToken, DeleteAnyway, JobsView, links, readable, signs, title, undo};
use crate::actions::DismissFailure;
use crate::icons::IconName;
use crate::motion;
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
fn offers(jobs: &JobsView, job: &JobSnapshot, cx: &App) -> Vec<Offer> {
    let repo = jobs.repo.read(cx);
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
    if let Some(undo) = jobs.undos_of(job.id, cx).pop() {
        offer("undo-discard", "Undo the rest", Does::Send(undo.intent));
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

/// What git said while it still worked, and then what it said of the failure, which is what to read.
fn reason_in(said: &str) -> (Option<SharedString>, SharedString) {
    const WORKING: [&str; 6] = [
        "Enumerating objects",
        "Counting objects",
        "Delta compression",
        "Compressing objects",
        "Writing objects",
        "Total ",
    ];
    let lines = said.split_inclusive('\n');
    let working = lines.take_while(|line| WORKING.iter().any(|start| line.starts_with(start)));
    let (working, reason) = said.split_at(working.map(str::len).sum());
    let working = working.trim_end();
    let working = (!working.is_empty()).then(|| working.to_owned().into());
    (working, reason.to_owned().into())
}

pub struct FailurePanel {
    jobs: Entity<JobsView>,
    /// The Job whose panel or notice is up, and since when.
    up: Option<(JobId, Instant)>,
}

impl FailurePanel {
    pub fn new(jobs: Entity<JobsView>, cx: &mut Context<Self>) -> Self {
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        Self { jobs, up: None }
    }
}

impl FailurePanel {
    /// When what is up for `job` came up. Something else that takes its place comes up anew.
    fn up_since(&mut self, job: JobId, cx: &App) -> Instant {
        let now = cx.background_executor().now();
        let since = self.up.filter(|(up, _)| *up == job).map(|(_, since)| since);
        let since = since.unwrap_or(now);
        self.up = Some((job, since));
        since
    }

    /// What Jobs that ended well leave the user to do, for as long as they are likely to want
    /// it: the way back from a deletion or a discard, or the pages the remote named after a push.
    fn notice(&mut self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let palette = cx.palette().clone();
        let jobs = self.jobs.read(cx);
        let noticed = jobs.noticed(cx);
        let newest = noticed.last()?;
        // Jobs that join a notice add to what it says, and it stays the same one.
        let first = noticed.first()?.id;
        let said = undo::said(&noticed);
        let links = links_shown(newest);
        let undos: Vec<Undo> = noticed
            .iter()
            .flat_map(|job| jobs.undos_of(job.id, cx))
            .collect();
        let label = if jobs.is_undo(newest.id) {
            "Redo"
        } else {
            "Undo"
        };
        let several = noticed.len() > 1;
        let undo = undos.first().cloned().map(|first| {
            Button::new("undo-notice")
                .debug_selector(|| "undo:undo".to_owned())
                .small()
                .label(label)
                .tooltip(if several {
                    "Bring all of them back".to_owned()
                } else {
                    first.what
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let undos = undos.clone();
                    this.jobs.update(cx, |jobs, cx| jobs.take_undo(undos, cx));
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
            .rounded(px(10.))
            .shadow_lg()
            .child(
                div()
                    .min_w_0()
                    .py_1()
                    .child(div().truncate().child(said))
                    .children(links),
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
        let since = self.up_since(first, cx);
        Some(
            div()
                .absolute()
                .bottom(px(10.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(motion::rises(notice, Some(since))),
        )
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
            let notice = self.notice(cx);
            if notice.is_none() {
                self.up = None;
            }
            return notice.unwrap_or_else(div);
        };
        let JobState::Done(Err(error)) = &job.state else {
            return div();
        };
        let error = SharedString::from(readable(error));
        let width = (window.viewport_size().width - px(48.)).min(px(720.));
        let offers = offers(self.jobs.read(cx), &job, cx)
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
        let ended = if job.stopped_in_conflicts() {
            "stopped, because files are in conflict"
        } else {
            "failed"
        };
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .pl_3()
            // Clear of the two buttons in the corner.
            .pr(px(72.))
            .h(px(40.))
            .child(signs::picture(
                IconName::CircleAlert,
                px(16.),
                palette.danger,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} {ended}", title(&job.kind))),
            );
        // Drawn at the top and last, so that Tab comes to the ways on first.
        let corner = div()
            .absolute()
            .top_0()
            .right_0()
            .flex()
            .items_center()
            .gap_2()
            .pr_2()
            .h(px(40.))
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
        let (working, reason) = reason_in(&error);
        let words = div()
            .debug_selector(|| "job:failed".to_owned())
            .max_h((window.viewport_size().height * 0.4).min(px(320.)))
            .overflow_y_scrollbar()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .line_height(gpui::relative(1.45))
                    .children(working.map(|working| {
                        Label::new(working)
                            .selectable(true)
                            .text_color(palette.muted)
                    }))
                    .child(Label::new(reason).selectable(true)),
            );
        // Where the eye is once git's words are read.
        let ways_on = (offers.len() > 0).then(|| {
            div()
                .flex()
                .flex_wrap()
                .justify_start()
                .gap_2()
                .px_3()
                .pb_3()
                .children(offers)
        });
        let panel = div()
            .occlude()
            .w(width)
            .bg(palette.raised)
            .border_1()
            .border_color(palette.border)
            .rounded(px(10.))
            .shadow_lg()
            .overflow_hidden()
            .child(head)
            .child(
                div()
                    .mx_3()
                    .mb_3()
                    .rounded(px(6.))
                    .bg(palette.panel)
                    .child(words),
            )
            .children(ways_on)
            .child(corner);
        let since = self.up_since(job.id, cx);
        div()
            .absolute()
            .bottom(px(10.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(motion::rises(panel, Some(since)))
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

    #[test]
    fn what_git_said_while_it_worked_is_told_from_the_reason() {
        let push = "Enumerating objects: 5, done.\nTotal 3 (delta 0)\nremote: error: no\nTo host\n";
        let (working, reason) = reason_in(push);
        assert_eq!(
            working.as_deref(),
            Some("Enumerating objects: 5, done.\nTotal 3 (delta 0)")
        );
        assert_eq!(reason.as_ref(), "remote: error: no\nTo host\n");
        // Seen red: a split at any such line, and not only at those before the reason.
        let quoted = "fatal: no\nTotal chaos\n";
        assert_eq!(reason_in(quoted), (None, quoted.into()));
    }
}
