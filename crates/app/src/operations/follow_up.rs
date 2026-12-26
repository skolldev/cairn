//! What comes after a Job the user asked for: the step that had to wait for it, a way back from
//! what it did, or a way on when git refused.

use std::rc::Rc;

use cairn_forge::PullId;
use cairn_repo::{
    Intent, JobId, JobKind, JobSnapshot, JobState, LocalWrite, PullMode, PushRejection, PushRequest,
};
use gpui::{App, IntoElement, RenderOnce, SharedString, Window, prelude::*};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::{Sizable as _, WindowExt as _, h_flex};

use super::{Operations, Way, count};

type Then = Box<dyn FnOnce(&Operations, &mut Window, &mut App)>;
type Act = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Default)]
pub struct FollowUps {
    /// What to do once a Job of this kind has ended well. Dropped if it fails.
    waiting: Vec<(JobKind, Then)>,
    /// The newest Jobs that were followed up, since each can publish its end only once but
    /// the window reads every Snapshot.
    ended: Vec<JobId>,
}

/// Notifications that offer a way on: a new one replaces the last.
struct WayOn;

impl Operations {
    /// Runs `then` once the next Job of this kind has ended well, and never if it fails.
    pub(super) fn after(
        &self,
        kind: JobKind,
        then: impl FnOnce(&Operations, &mut Window, &mut App) + 'static,
    ) {
        let mut follow_ups = self.follow_ups.borrow_mut();
        follow_ups.waiting.push((kind, Box::new(then)));
    }

    /// Every Job Snapshot passes through here. Returns whether this tells the user of the
    /// failure it ended in, so that nothing else has to.
    pub fn job_changed(&self, job: &JobSnapshot, window: &mut Window, cx: &mut App) -> bool {
        let ended = match &job.state {
            JobState::Queued | JobState::Running => return false,
            JobState::Done(result) => Some(result),
            JobState::Stopped => None,
        };
        let then = {
            let mut follow_ups = self.follow_ups.borrow_mut();
            if follow_ups.ended.contains(&job.id) {
                return false;
            }
            follow_ups.ended.push(job.id);
            if follow_ups.ended.len() > 64 {
                follow_ups.ended.remove(0);
            }
            let waiting = follow_ups
                .waiting
                .iter()
                .position(|(kind, _)| *kind == job.kind);
            waiting.map(|at| follow_ups.waiting.remove(at).1)
        };
        // Another repository can be open by now, and none of this is about that one.
        if self.repo.read(cx).workdir() != Some(job.workdir.as_path()) {
            return false;
        }
        // A pull has its own Undo, and is too common to say more of.
        let pulls = matches!(&job.kind, JobKind::Write(write)
            if matches!(write.plain(), LocalWrite::IntegrateUpstream(_)));
        if let Some(undo) = job.undo_rebase().filter(|_| !pulls) {
            self.offer_undo_rebase(job, undo, window, cx);
        }
        match ended {
            Some(Ok(())) => {
                if let Some(then) = then {
                    then(self, window, cx);
                }
                false
            }
            Some(Err(error)) => self.refused(job, error, window, cx),
            None => false,
        }
    }

    fn refused(&self, job: &JobSnapshot, error: &str, window: &mut Window, cx: &mut App) -> bool {
        if let Some(path) = job.dirty_worktree() {
            if !window.has_active_dialog(cx) {
                self.force_remove_worktree(path, window, cx);
            }
            // Its panel offers it again once the dialog was cancelled.
            return false;
        }
        if let Some(branch) = job.unmerged_branch() {
            if !window.has_active_dialog(cx) {
                self.force_delete_branch(branch, window, cx);
            }
            // Its panel offers the deletion again once the dialog was cancelled.
            return false;
        }
        if let Some(lost) = job.too_large_to_keep()
            && !window.has_active_dialog(cx)
        {
            self.lose_for_good(lost, window, cx);
            return true;
        }
        match &job.kind {
            JobKind::Push(push) => match job.push_rejected() {
                Some(PushRejection::Behind) => self.push_rejected(push, error, window, cx),
                Some(PushRejection::StaleLease) => self.lease_is_stale(push, window, cx),
                _ => false,
            },
            JobKind::Write(LocalWrite::IntegrateUpstream(PullMode::FastForwardOnly))
                if diverged(error) =>
            {
                self.pull_diverged(window, cx);
                true
            }
            // The strip over the panels says it, and the files wait beside it. A stash has no
            // strip, and git says that it was kept.
            JobKind::Write(LocalWrite::StashApply { .. }) => false,
            _ => job.stopped_in_conflicts(),
        }
    }

    /// The remote has commits the branch doesn't: take them in, or replace them.
    fn push_rejected(
        &self,
        push: &PushRequest,
        error: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let repo = self.repo.read(cx);
        let Some(current) = repo.branch().map(str::to_owned) else {
            return false;
        };
        let branch = match push {
            PushRequest::Configured => current.clone(),
            PushRequest::Branch { branch, .. } | PushRequest::Overwrite { branch, .. } => {
                branch.clone()
            }
            _ => return false,
        };
        let there = self.push_target(&branch, push, cx);
        let Some((remote, to)) = there else {
            return false;
        };
        let title = format!("{remote}/{to} has commits {branch} doesn't");
        // git says `fetch first` of commits nobody here has seen, which somebody else must have
        // pushed. Those it knows were most often replaced by an amend or a rebase.
        let new = error.contains("(fetch first)");
        let message = if new {
            "Somebody pushed since you last fetched. Pull their commits in, then push again."
        } else {
            "If you amended or rebased commits you had pushed, replace them. If not, pull them in, \
             then push again."
        };
        // A fast-forward can't join the two, so that isn't offered.
        let pull = |mode| {
            let this = self.clone();
            move |window: &mut Window, cx: &mut App| this.pull_as(mode, window, cx)
        };
        let force = self.clone();
        // Only the branch that is checked out can be pulled.
        let pulls = branch == current && repo.local(&branch).is_some_and(|b| b.upstream.is_some());
        let force_branch = branch.clone();
        let pulls = pulls.then(|| {
            [
                offer_button("Pull and rebase", new, pull(PullMode::Rebase)),
                offer_button("Pull and merge", false, pull(PullMode::Merge)),
            ]
        });
        let force = offer_button("Force with lease…", false, move |window, cx| {
            force.force_push(&force_branch, &remote, &to, window, cx);
        });
        let mut offers: Vec<Offer> = pulls.into_iter().flatten().collect();
        offers.insert(if new { offers.len() } else { 0 }, force);
        self.offer(title, message, offers, window, cx);
        true
    }

    /// The remote's branch isn't where the user saw it, so what they agreed to lose isn't all
    /// that would be lost. They have to see it first.
    fn lease_is_stale(&self, push: &PushRequest, window: &mut Window, cx: &mut App) -> bool {
        let there = match push {
            PushRequest::Branch { remote, to, .. } | PushRequest::Overwrite { remote, to, .. } => {
                format!("{remote}/{to}")
            }
            PushRequest::DeleteBranch { remote, branch, .. } => format!("{remote}/{branch}"),
            _ => return false,
        };
        let this = self.clone();
        self.offer(
            format!("{there} has moved since you last fetched"),
            "Nothing was changed there. Fetch, look at what is new, and try again.",
            [offer_button("Fetch", true, move |_, _| {
                this.send(Intent::Fetch)
            })],
            window,
            cx,
        );
        true
    }

    /// Both sides have commits the other doesn't, which a fast-forward can't join.
    fn pull_diverged(&self, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let branch = repo.head_name();
        let upstream = repo
            .branch()
            .and_then(|name| repo.local(name)?.upstream.as_ref())
            .map_or("its upstream".to_owned(), |up| up.name.short().to_owned());
        let integrate = |mode| {
            let this = self.clone();
            move |_: &mut Window, _: &mut App| this.integrate(mode)
        };
        self.offer(
            format!("{branch} and {upstream} have both moved on"),
            "A fast-forward can't join them. Merge them, or put your commits on top.",
            [
                offer_button("Merge", false, integrate(PullMode::Merge)),
                offer_button("Rebase", false, integrate(PullMode::Rebase)),
            ],
            window,
            cx,
        );
    }

    /// Says what a rebase did, and offers the way back.
    fn offer_undo_rebase(
        &self,
        job: &JobSnapshot,
        undo: Intent,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Intent::Write(LocalWrite::UndoRebase(back)) = &undo else {
            return;
        };
        let mut message = self.rebased(job, back);
        // git says both only where nobody reads it.
        let emptied = job
            .output
            .matches("-- patch contents already upstream")
            .count();
        if emptied > 0 {
            message += &format!(
                " {} had no changes left and went.",
                count(emptied, "commit")
            );
        }
        let kept = job.still_stashed();
        if kept {
            message += " Your uncommitted changes don't fit any more, and are in the newest stash.";
        }
        let this = self.clone();
        let back = offer_button("Undo rebase", false, move |_, _| this.send(undo.clone()));
        let note = if kept {
            Notification::warning(message)
        } else {
            Notification::success(message)
        };
        show(note.autohide(false), [back], window, cx);
    }

    /// A branch is on a remote for the first time: most often a pull request is next.
    pub(super) fn offer_pull_request(
        &self,
        local: &str,
        remote: &str,
        branch: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.repo.read(cx).is_default_branch(remote, branch) {
            return;
        }
        let this = self.clone();
        let offer = match self.pull_way(local, Some((remote, branch)), cx) {
            Some(Way::Show(pull)) => self.show_button(pull),
            Some(Way::Create) => {
                let local = local.to_owned();
                offer_button("Create pull request", false, move |_, cx| {
                    this.new_pull(local.clone(), cx);
                })
            }
            Some(Way::OnTheWeb {
                url: Some(url),
                called,
            }) => offer_button(format!("Create {called}"), false, move |_, cx| {
                cx.open_url(&url);
            }),
            _ => return,
        };
        let note = Notification::success(format!("{branch} is on {remote} now."));
        show(note, [offer], window, cx);
    }

    /// A pull request was made while the user was elsewhere.
    pub fn offer_to_show(&self, pull: PullId, window: &mut Window, cx: &mut App) {
        let note = Notification::success(format!("Pull request #{} is open.", pull.number));
        show(note, [self.show_button(pull)], window, cx);
    }

    fn show_button(&self, pull: PullId) -> Offer {
        let this = self.clone();
        let label = format!("Show pull request #{}", pull.number);
        offer_button(label, false, move |_, cx| this.show_pull(pull.clone(), cx))
    }

    fn offer(
        &self,
        title: impl Into<SharedString>,
        message: &'static str,
        offers: impl IntoIterator<Item = Offer>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let note = Notification::warning(message).title(title).autohide(false);
        show(note, offers, window, cx);
    }
}

fn show(
    note: Notification,
    offers: impl IntoIterator<Item = Offer>,
    window: &mut Window,
    cx: &mut App,
) {
    let offers: Vec<Offer> = offers.into_iter().collect();
    let note = note.id::<WayOn>().content(move |_, _, _| {
        h_flex()
            .flex_wrap()
            .pt_2()
            .gap_2()
            .children(offers.clone())
            .into_any_element()
    });
    window.push_notification(note, cx);
}

/// A button in a notification, which it closes.
#[derive(Clone, IntoElement)]
struct Offer {
    label: SharedString,
    primary: bool,
    act: Act,
}

fn offer_button(
    label: impl Into<SharedString>,
    primary: bool,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> Offer {
    Offer {
        label: label.into(),
        primary,
        act: Rc::new(act),
    }
}

impl RenderOnce for Offer {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let label = self.label;
        let selector = format!("offer:{label}");
        Button::new(label.clone())
            .debug_selector(move || selector)
            .label(label)
            .small()
            .when(self.primary, |button| button.primary())
            .on_click(move |_, window, cx| {
                window.remove_notification::<WayOn>(cx);
                (self.act)(window, cx);
            })
    }
}

fn diverged(error: &str) -> bool {
    error.contains("Not possible to fast-forward") || error.contains("Diverging branches")
}
