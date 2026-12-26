//! Quitting from the window: `app` asks before stopping a push and before a Force quit,
//! and shows what a Quit is waiting for.
//!
//! Each tab has a Repo service of its own, and each does its own quitting: the window exits once
//! all of them have. [`QuitFlow`] decides from Job Snapshots what a close request means.
//! [`QuitView`] puts the questions to the user. Closing one tab is a Quit of its service alone.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use cairn_repo::{Intent, JobId, JobKind, JobSnapshot, JobState, RepoService};
use gpui::{
    App, Context, Entity, EventEmitter, IntoElement, ParentElement, PromptButton, PromptLevel,
    Render, SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::Sizable;
use gpui_component::button::Button;

use crate::jobs::signs;
use crate::pulls::Pulls;
use crate::theme::ActivePalette;

/// One tab of the window, for as long as the window is open. Never given out twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(pub u64);

/// What a request to close the window, or one tab, leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseStep {
    /// Nothing to ask: send the Quit Intent.
    Quit,
    /// A push hasn't ended, and a Quit would stop it.
    ConfirmStopPush,
    /// A Quit is already waiting, so the only way further is a Force quit.
    ConfirmForceQuit,
}

/// The Jobs that haven't ended, from their Snapshots, and who has been sent a Quit.
#[derive(Default)]
struct QuitFlow {
    /// A Job's id is only its own service's, so it needs the tab beside it.
    jobs: BTreeMap<(TabId, JobId), Arc<JobSnapshot>>,
    quit_sent: bool,
    /// Tabs being closed while the window stays.
    closing: BTreeSet<TabId>,
}

impl QuitFlow {
    fn record(&mut self, tab: TabId, job: Arc<JobSnapshot>) {
        match job.state {
            JobState::Queued | JobState::Running => {
                self.jobs.insert((tab, job.id), job);
            }
            JobState::Done(_) | JobState::Stopped => {
                self.jobs.remove(&(tab, job.id));
            }
        }
    }

    /// A push the user hasn't yet agreed to stop. In a tab that is closing, they have.
    fn pushing(&self, in_tab: impl Fn(TabId) -> bool) -> bool {
        self.jobs.iter().any(|((tab, _), job)| {
            in_tab(*tab) && !self.closing.contains(tab) && matches!(job.kind, JobKind::Push(_))
        })
    }

    fn on_close(&self) -> CloseStep {
        if self.quit_sent {
            CloseStep::ConfirmForceQuit
        } else if self.pushing(|_| true) {
            CloseStep::ConfirmStopPush
        } else {
            CloseStep::Quit
        }
    }

    /// The oldest Local write Job of the tabs a sent Quit is waiting for: the one running,
    /// since a tab's run in order.
    fn waiting_on(&self) -> Option<&Arc<JobSnapshot>> {
        if !self.quit_sent {
            return None;
        }
        self.jobs.values().find(|job| job.kind.is_local_write())
    }

    fn write_in(&self, tab: TabId) -> Option<&Arc<JobSnapshot>> {
        self.jobs
            .iter()
            .find(|((of, _), job)| *of == tab && job.kind.is_local_write())
            .map(|(_, job)| job)
    }
}

/// A yes-or-no question for the user.
struct Question {
    level: PromptLevel,
    message: &'static str,
    detail: &'static str,
    accept: &'static str,
    decline: &'static str,
}

const STOP_PUSH: Question = Question {
    level: PromptLevel::Warning,
    message: "A push is running",
    detail: "Quitting stops it, and your commits may not reach the remote.",
    accept: "Stop push and quit",
    decline: "Keep pushing",
};

const STOP_PUSH_IN_TAB: Question = Question {
    level: PromptLevel::Warning,
    message: "A push is running in this tab",
    detail: "Closing the tab stops it, and your commits may not reach the remote.",
    accept: "Stop push and close",
    decline: "Keep pushing",
};

const FORCE_QUIT: Question = Question {
    level: PromptLevel::Critical,
    message: "Force quit while git is running?",
    detail: "Exiting can kill git mid-step, which can leave a stale index.lock or a half-applied \
             operation in the repository.",
    accept: "Force quit",
    decline: "Keep waiting",
};

const LEAVE_UNANSWERED: Question = Question {
    level: PromptLevel::Warning,
    message: "Quit before the server has answered?",
    detail: "What you sent may or may not have arrived. Cairn keeps your words, so look at the pull \
             request before you send them again.",
    accept: "Quit anyway",
    decline: "Keep waiting",
};

/// This tab is closing: its Repo service has been sent a Quit, and [`TabQuit`] follows.
pub struct TabClosing(pub TabId);

/// This tab's Repo service has quit, so nothing it holds is needed any more. Only for a tab
/// closed while the window stays.
pub struct TabQuit(pub TabId);

type Save = Box<dyn Fn(&mut App)>;

/// Answers the window's close request, and shows a banner while a Quit waits on git. A hung
/// hook has no stop button (ADR 0002): its output is here, and Force quit is the way out.
pub struct QuitView {
    /// Every tab's service that hasn't quit. The window can't exit before all of them have.
    services: BTreeMap<TabId, Arc<RepoService>>,
    /// What saves a tab's unfinished work, which a Quit then waits for.
    saves: BTreeMap<TabId, Save>,
    /// What ends the app once they have.
    exit: Rc<dyn Fn(&mut App)>,
    flow: QuitFlow,
    /// What the user has sent to a forge is waited for too. A Quit in the middle would leave a
    /// comment or a review of which nobody knows whether it arrived.
    pulls: Entity<Pulls>,
    /// The user won't wait for that.
    leaves_unanswered: bool,
    /// A question is on screen. A second close request mustn't stack another.
    asking: bool,
    _answers: Subscription,
}

impl EventEmitter<TabClosing> for QuitView {}
impl EventEmitter<TabQuit> for QuitView {}

impl QuitView {
    pub fn new(exit: Rc<dyn Fn(&mut App)>, pulls: Entity<Pulls>, cx: &mut Context<Self>) -> Self {
        let answers = cx.observe(&pulls, |this, _, cx| {
            if this.flow.quit_sent {
                this.exit_once_done(cx);
                cx.notify();
            }
        });
        Self {
            services: BTreeMap::new(),
            saves: BTreeMap::new(),
            exit,
            flow: QuitFlow::default(),
            asking: false,
            pulls,
            leaves_unanswered: false,
            _answers: answers,
        }
    }

    /// Whether only a forge's answer is still to come before the app can exit.
    fn waits_for_forge(&self, cx: &App) -> bool {
        self.flow.quit_sent
            && self.flow.waiting_on().is_none()
            && !self.leaves_unanswered
            && self.pulls.read(cx).is_sending()
    }

    fn exit_once_done(&self, cx: &mut Context<Self>) {
        let answered = self.leaves_unanswered || !self.pulls.read(cx).is_sending();
        if self.flow.quit_sent && self.services.is_empty() && answered {
            (self.exit)(cx);
        }
    }

    /// A tab has started its service. From here on, no exit without that service's own Quit.
    pub fn add(&mut self, tab: TabId, service: Arc<RepoService>) {
        debug_assert!(!self.flow.quit_sent, "a tab opened during a Quit");
        self.services.insert(tab, service);
    }

    /// Has `save` run before this tab's service is sent its Quit, after which no Job can start.
    pub fn save_first(&mut self, tab: TabId, save: impl Fn(&mut App) + 'static) {
        self.saves.insert(tab, Box::new(save));
    }

    /// Whether a Quit of the window has been sent. No tab may start a service any more.
    pub fn quitting(&self) -> bool {
        self.flow.quit_sent
    }

    pub fn record_job(&mut self, tab: TabId, job: Arc<JobSnapshot>, cx: &mut Context<Self>) {
        self.flow.record(tab, job);
        if self.flow.quit_sent || self.flow.closing.contains(&tab) {
            cx.notify();
        }
    }

    /// This tab's Repo service has quit. After the last one nothing is left to wait for.
    pub fn service_quit(&mut self, tab: TabId, cx: &mut Context<Self>) {
        // A Force quit publishes a second Quit for a service that had already been sent one.
        if self.services.remove(&tab).is_none() {
            return;
        }
        self.saves.remove(&tab);
        self.flow.closing.remove(&tab);
        self.flow.jobs.retain(|(of, _), _| *of != tab);
        if !self.flow.quit_sent {
            cx.emit(TabQuit(tab));
        } else {
            self.exit_once_done(cx);
        }
        cx.notify();
    }

    pub fn close_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.waits_for_forge(cx) {
            self.confirm_leaving_unanswered(window, cx);
            return;
        }
        match self.flow.on_close() {
            CloseStep::Quit => self.send_quit(cx),
            CloseStep::ConfirmStopPush => {
                self.ask(STOP_PUSH, |this, cx| this.send_quit(cx), window, cx);
            }
            CloseStep::ConfirmForceQuit => self.confirm_force_quit(window, cx),
        }
    }

    /// Quits every tab's service, asking nothing.
    pub fn send_quit(&mut self, cx: &mut Context<Self>) {
        self.flow.quit_sent = true;
        for save in self.saves.values() {
            save(cx);
        }
        for service in self.services.values() {
            service.send(Intent::Quit);
        }
        self.exit_once_done(cx);
        cx.notify();
    }

    /// Quits one tab's service, asking first if that stops a push.
    pub fn close_tab(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow.quit_sent || self.flow.closing.contains(&tab) {
            return;
        }
        let send = move |this: &mut Self, cx: &mut Context<Self>| {
            // The window may have begun to quit while the question was up.
            if let Some(service) = this.services.get(&tab)
                && !this.flow.quit_sent
            {
                this.flow.closing.insert(tab);
                if let Some(save) = this.saves.get(&tab) {
                    save(cx);
                }
                service.send(Intent::Quit);
                cx.emit(TabClosing(tab));
                cx.notify();
            }
        };
        if self.flow.pushing(|of| of == tab) {
            self.ask(STOP_PUSH_IN_TAB, send, window, cx);
        } else {
            send(self, cx);
        }
    }

    /// The Local write Job that keeps a closing tab open.
    pub fn closing_waits_on(&self, tab: TabId) -> Option<&Arc<JobSnapshot>> {
        let closing = self.flow.closing.contains(&tab);
        self.flow.write_in(tab).filter(|_| closing)
    }

    fn confirm_force_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            FORCE_QUIT,
            |this, _| {
                for service in this.services.values() {
                    service.send(Intent::ForceQuit);
                }
            },
            window,
            cx,
        );
    }

    fn confirm_leaving_unanswered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            LEAVE_UNANSWERED,
            |this, cx| {
                this.leaves_unanswered = true;
                this.exit_once_done(cx);
                cx.notify();
            },
            window,
            cx,
        );
    }

    /// Puts one question to the user, and runs `confirmed` if they accept. Any other answer
    /// changes nothing.
    fn ask(
        &mut self,
        question: Question,
        confirmed: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::replace(&mut self.asking, true) {
            return;
        }
        let buttons = [
            PromptButton::new(question.accept),
            PromptButton::cancel(question.decline),
        ];
        let answer = window.prompt(
            question.level,
            question.message,
            Some(question.detail),
            &buttons,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let accepted = answer.await == Ok(0);
            let _ = this.update(cx, |this, cx| {
                this.asking = false;
                if accepted {
                    confirmed(this, cx);
                }
            });
        })
        .detach();
    }
}

/// The strip that says what a Quit, or a closing tab, is waiting for.
pub fn waiting_strip(message: &'static str, output: Option<SharedString>, cx: &App) -> gpui::Div {
    let palette = cx.palette();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(32.))
        .px_3()
        .bg(palette.panel)
        .border_b_1()
        .border_color(palette.border)
        .child(signs::running(px(14.), palette.accent))
        .child(div().flex_none().child(message))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(palette.muted)
                .children(output),
        )
}

impl Render for QuitView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.waits_for_forge(cx) {
            let message = "Sending what you wrote before quitting…";
            return waiting_strip(message, None, cx).child(
                Button::new("quit-anyway")
                    .debug_selector(|| "quit-anyway".to_owned())
                    .small()
                    .label("Quit anyway…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_leaving_unanswered(window, cx);
                    })),
            );
        }
        let Some(job) = self.flow.waiting_on() else {
            return div();
        };
        let output = job.progress.clone().map(Into::into);
        waiting_strip("Waiting for git to finish before quitting…", output, cx).child(
            Button::new("force-quit")
                .debug_selector(|| "force-quit".to_owned())
                .small()
                .label("Force quit…")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.confirm_force_quit(window, cx);
                })),
        )
    }
}

#[cfg(test)]
mod tests;
