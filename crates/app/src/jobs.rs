//! The Jobs `app` has seen, by [`JobId`], from their Snapshots. The status bar shows the newest:
//! queued or running with its latest output line, or done for a moment. One that failed also
//! gets a panel with git's own words, which stays until the user dismisses it. A switch git
//! refused because local changes would be overwritten offers Stash and switch there. The
//! [`log`] lists them all.
//!
//! A queued or running fetch has a Stop button. A Local write Job has none (ADR 0002):
//! Quit and Force quit handle a running one, and [`QuitView`](crate::quit::QuitView) reads
//! the same Snapshots on its own.

pub mod failure;
pub mod log;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cairn_repo::{Intent, JobId, JobKind, JobSnapshot, JobState, LocalWrite};
use gpui::{
    Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Task,
    Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::spinner::Spinner;
use gpui_component::{Icon, Selectable, Sizable};

use crate::actions::ToggleGitLog;
use crate::icons::IconName;
use crate::repo_model::RepoModel;
use crate::theme::ActivePalette;

/// How long a Job that ended well stays in the status bar.
const DONE_SHOWN: Duration = Duration::from_secs(3);

/// How long the offer to undo a discard stays on screen. The log has it afterwards.
const UNDO_SHOWN: Duration = Duration::from_secs(10);

/// How many Jobs the log keeps, with their output.
const KEPT: usize = 500;

/// What the status bar shows of one Job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Banner {
    Queued {
        title: String,
    },
    Running {
        title: String,
        /// The latest complete line git or a hook wrote.
        output: Option<String>,
    },
    Done {
        title: String,
    },
    Stopped {
        title: String,
    },
    /// Git's stderr, exactly as the Job reported it.
    Failed {
        title: String,
        error: String,
        /// The failure offers Stash and switch beside Dismiss.
        stash_and_switch: bool,
    },
}

/// The user took up what a failed Job offered: send this Intent.
pub struct SendIntent(pub Intent);

/// The user asked to stop this Network Job.
pub struct StopJob(pub JobId);

/// A Job has ended. Emitted once for each.
pub struct JobEnded(pub Arc<JobSnapshot>);

impl EventEmitter<SendIntent> for JobsView {}
impl EventEmitter<StopJob> for JobsView {}
impl EventEmitter<JobEnded> for JobsView {}

/// A Job and when the window heard of it, for the log.
pub struct Seen {
    pub job: Arc<JobSnapshot>,
    pub asked: SystemTime,
    started: Option<Instant>,
    /// How long git ran, once it has ended. `None` for a Job stopped before it started.
    pub took: Option<Duration>,
    /// Cairn started it, not the user, so its failure doesn't interrupt.
    pub automatic: bool,
}

/// Who a Fetch Intent was sent for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    ByUser,
    ByTimer,
}

pub struct JobsView {
    repo: Entity<RepoModel>,
    jobs: BTreeMap<JobId, Seen>,
    /// Jobs up to this one are off screen: dismissed, or done and shown for long enough.
    hidden_through: Option<JobId>,
    /// Hides the newest Job once it has been shown done for [`DONE_SHOWN`].
    hide_done: Option<Task<()>>,
    /// A Fetch Intent has been sent, and no Snapshot of its Job has arrived yet.
    fetch_asked: Option<Asked>,
    /// The failed Job whose panel is up.
    failure: Option<JobId>,
    /// The discard whose Undo is offered over the window, for [`UNDO_SHOWN`].
    undo: Option<JobId>,
    hide_undo: Option<Task<()>>,
    log_open: bool,
}

impl JobsView {
    pub fn new(repo: Entity<RepoModel>, cx: &mut Context<Self>) -> Self {
        cx.observe(&repo, |_, _, cx| cx.notify()).detach();
        Self {
            repo,
            jobs: BTreeMap::new(),
            hidden_through: None,
            hide_done: None,
            fetch_asked: None,
            failure: None,
            undo: None,
            hide_undo: None,
            log_open: false,
        }
    }

    pub fn record_job(&mut self, job: Arc<JobSnapshot>, cx: &mut Context<Self>) {
        let id = job.id;
        let mut automatic = false;
        if job.kind == JobKind::Fetch && !self.jobs.contains_key(&id) {
            automatic = self.fetch_asked.take() == Some(Asked::ByTimer);
        }
        let seen = self.jobs.entry(id).or_insert_with(|| Seen {
            job: job.clone(),
            asked: SystemTime::now(),
            started: None,
            took: None,
            automatic,
        });
        let had_ended = ended(&seen.job.state);
        seen.job = job.clone();
        if job.state != JobState::Queued && seen.started.is_none() && !ended(&job.state) {
            seen.started = Some(Instant::now());
        }
        let ends = ended(&job.state) && (!had_ended || seen.took.is_none());
        if ends {
            // A Job so short that the window never saw it run took next to nothing.
            let ran = job.state != JobState::Stopped || seen.started.is_some();
            let took = seen.started.map_or(Duration::ZERO, |at| at.elapsed());
            seen.took = ran.then_some(took);
        }
        match &job.state {
            JobState::Done(Err(_)) if !seen.automatic => self.failure = Some(id),
            JobState::Done(Ok(())) => {
                if job.restore_discarded().is_some() {
                    self.offer_undo(id, cx);
                }
                if self.undo.is_some_and(|undo| self.undo_of(undo).is_none()) {
                    self.undo = None;
                }
                let settled = self.failure().is_some_and(|failed| settles(&job, failed));
                if settled {
                    self.failure = None;
                }
            }
            _ => {}
        }
        let ended_well = matches!(job.state, JobState::Done(Ok(())) | JobState::Stopped);
        if self.newest().is_some_and(|newest| newest.job.id == id) {
            self.hide_done = ended_well.then(|| {
                let timer = cx.background_executor().timer(DONE_SHOWN);
                cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |this, cx| this.hide_through(id, cx));
                })
            });
        }
        while self.jobs.len() > KEPT {
            let Some((oldest, _)) = self.jobs.iter().find(|(_, seen)| ended(&seen.job.state))
            else {
                break;
            };
            let oldest = *oldest;
            self.jobs.remove(&oldest);
        }
        if ends {
            cx.emit(JobEnded(job));
        }
        cx.notify();
    }

    /// Every Job seen, oldest first, as its newest Snapshot.
    pub fn seen(&self) -> impl Iterator<Item = &Arc<JobSnapshot>> {
        self.jobs.values().map(|seen| &seen.job)
    }

    /// The same, newest first, with when each ran.
    fn history(&self) -> impl Iterator<Item = &Seen> {
        self.jobs.values().rev()
    }

    /// Records that a Fetch Intent has been sent, until its Job's first Snapshot arrives.
    pub fn record_fetch_sent(&mut self) {
        self.fetch_asked = Some(Asked::ByUser);
    }

    /// The same for one the auto-fetch timer sent: if it fails, only the status bar and the log
    /// say so.
    pub fn record_automatic_fetch_sent(&mut self) {
        self.fetch_asked = Some(Asked::ByTimer);
    }

    /// Whether a fetch has been asked for and hasn't ended, so another would only queue.
    pub fn fetching(&self) -> bool {
        self.fetch_asked.is_some() || self.running(|kind| *kind == JobKind::Fetch)
    }

    /// Whether a Job like this is queued or running.
    pub fn running(&self, like: impl Fn(&JobKind) -> bool) -> bool {
        self.seen().any(|job| !ended(&job.state) && like(&job.kind))
    }

    fn newest(&self) -> Option<&Seen> {
        self.jobs.values().next_back()
    }

    /// The newest Job, if the user can stop it: a Network Job that hasn't ended. A push isn't
    /// offered, because stopping one can leave the user's work unpublished.
    fn stoppable(&self) -> Option<JobId> {
        let job = &self.newest()?.job;
        let stops = !job.kind.is_local_write() && !matches!(job.kind, JobKind::Push(_));
        (stops && !ended(&job.state)).then_some(job.id)
    }

    fn hide_through(&mut self, id: JobId, cx: &mut Context<Self>) {
        self.hidden_through = Some(id);
        cx.notify();
    }

    /// The failed Job whose panel is up.
    pub fn failure(&self) -> Option<&Arc<JobSnapshot>> {
        Some(&self.jobs.get(&self.failure?)?.job)
    }

    /// Takes the failure's panel off the screen. The log keeps it. Returns whether one was up.
    pub fn dismiss_failure(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.failure.take() else {
            return false;
        };
        if self.newest().is_some_and(|newest| newest.job.id == id) {
            self.hidden_through = Some(id);
        }
        cx.notify();
        true
    }

    fn offer_undo(&mut self, id: JobId, cx: &mut Context<Self>) {
        self.undo = Some(id);
        let timer = cx.background_executor().timer(UNDO_SHOWN);
        self.hide_undo = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| this.dismiss_undo(cx));
        }));
    }

    pub fn dismiss_undo(&mut self, cx: &mut Context<Self>) {
        self.undo = None;
        cx.notify();
    }

    /// The Intent that brings back what the Job `id` discarded, unless that has been done.
    fn undo_of(&self, id: JobId) -> Option<Intent> {
        let undo = self.jobs.get(&id)?.job.restore_discarded()?;
        let Intent::Write(write) = &undo else {
            return None;
        };
        let undone = self.seen().any(|job| {
            job.state == JobState::Done(Ok(()))
                && matches!(&job.kind, JobKind::Write(done) if done == write)
        });
        (!undone).then_some(undo)
    }

    /// The discard whose Undo is on offer, in words, and the Intent that undoes it.
    fn undo(&self) -> Option<(String, Intent)> {
        let id = self.undo?;
        let said = match &self.jobs.get(&id)?.job.kind {
            JobKind::Write(LocalWrite::Discard(paths)) => match &paths[..] {
                [path] => format!("Discarded {path}"),
                paths => format!("Discarded {} files", paths.len()),
            },
            _ => "Discarded a part of a file".to_owned(),
        };
        Some((said, self.undo_of(id)?))
    }

    /// Sends the Intent of an Undo, wherever it was clicked.
    fn take_undo(&mut self, intent: Intent, cx: &mut Context<Self>) {
        self.dismiss_undo(cx);
        cx.emit(SendIntent(intent));
    }

    /// The merge tool is open, and no other Local write starts until the user closes it.
    fn merge_tool_open(&self) -> bool {
        self.running(|kind| matches!(kind, JobKind::Write(LocalWrite::OpenMergetool(_))))
    }

    /// Dismisses the failure and does what it offered.
    fn take_offer(&mut self, intent: Intent, cx: &mut Context<Self>) {
        self.dismiss_failure(cx);
        cx.emit(SendIntent(intent));
    }

    pub fn log_open(&self) -> bool {
        self.log_open
    }

    pub fn toggle_log(&mut self, cx: &mut Context<Self>) {
        self.log_open = !self.log_open;
        cx.notify();
    }

    /// What the status bar shows, if anything: the newest Job, unless it is hidden.
    pub fn banner(&self) -> Option<Banner> {
        let job = &self.newest()?.job;
        if self.hidden_through.is_some_and(|hidden| job.id <= hidden) {
            return None;
        }
        let title = title(&job.kind);
        Some(match &job.state {
            JobState::Queued => Banner::Queued { title },
            JobState::Running => Banner::Running {
                title,
                output: job.progress.clone(),
            },
            JobState::Done(Ok(())) => Banner::Done { title },
            JobState::Stopped => Banner::Stopped { title },
            JobState::Done(Err(error)) => Banner::Failed {
                title,
                error: error.clone(),
                stash_and_switch: job.stash_and_switch().is_some(),
            },
        })
    }
}

fn ended(state: &JobState) -> bool {
    matches!(state, JobState::Done(_) | JobState::Stopped)
}

/// Whether `done`, which ended well, makes an earlier failure old news: the user tried the same
/// thing again and it worked, or got out of the conflicts it stopped in.
fn settles(done: &JobSnapshot, failed: &JobSnapshot) -> bool {
    use std::mem::discriminant;
    match (&done.kind, &failed.kind) {
        (JobKind::Write(LocalWrite::Continue { .. } | LocalWrite::Abort), JobKind::Write(_)) => {
            true
        }
        (JobKind::Write(done), JobKind::Write(failed)) => {
            discriminant(done) == discriminant(failed)
        }
        (
            JobKind::Switch { .. } | JobKind::SwitchToRemote { .. },
            JobKind::Switch { .. } | JobKind::SwitchToRemote { .. },
        ) => true,
        (done, failed) => discriminant(done) == discriminant(failed),
    }
}

/// The git command a Job runs, as the user would type it.
fn title(kind: &JobKind) -> String {
    match kind {
        JobKind::Switch { branch } => format!("git switch {branch}"),
        JobKind::Stash { .. } => "git stash push".to_owned(),
        JobKind::SwitchToRemote { remote } => format!("git switch --track {}", remote.short()),
        JobKind::Fetch => "git fetch".to_owned(),
        JobKind::Push(_) => "git push".to_owned(),
        JobKind::PullFetch => "git pull".to_owned(),
        JobKind::Clone { url, .. } => format!("git clone {}", without_login(url)),
        JobKind::Init { path } => format!("git init {}", path.display()),
        JobKind::Write(write) => write_title(write),
    }
}

/// `url` without a username and password in it, either of which can be a token.
fn without_login(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    match rest[..end].rsplit_once('@') {
        Some((_, host)) => format!("{scheme}://{host}{}", &rest[end..]),
        None => url.to_owned(),
    }
}

/// The same for a Local write Job. A remote's URL is left out: it can hold a token.
fn write_title(write: &LocalWrite) -> String {
    let command = match write {
        LocalWrite::Stage(_) | LocalWrite::StageAll | LocalWrite::MarkResolved(_) => "add",
        LocalWrite::Unstage(_) | LocalWrite::UnstageAll | LocalWrite::Discard(_) => "restore",
        LocalWrite::RestoreDiscarded(_) => return "Undo discard".to_owned(),
        LocalWrite::ApplyPart { .. } => "apply",
        LocalWrite::Commit(_) => "commit",
        LocalWrite::SwitchDetached(id) => return format!("git switch --detach {}", id.short(10)),
        LocalWrite::CreateBranch { name, switch, .. } if *switch => {
            return format!("git switch -c {name}");
        }
        LocalWrite::CreateBranch { name, .. } => return format!("git branch {name}"),
        LocalWrite::RenameBranch { from, to } => return format!("git branch -m {from} {to}"),
        LocalWrite::DeleteBranch { name, force } => {
            return format!("git branch {} {name}", if *force { "-D" } else { "-d" });
        }
        LocalWrite::SetUpstream { .. } => "branch",
        LocalWrite::CreateTag { name, .. } => return format!("git tag {name}"),
        LocalWrite::DeleteTag(name) => return format!("git tag -d {name}"),
        LocalWrite::Merge { what, .. } => return format!("git merge {what}"),
        LocalWrite::Rebase { onto } => return format!("git rebase {onto}"),
        LocalWrite::CherryPick(_) => "cherry-pick",
        LocalWrite::Revert(_) => "revert",
        LocalWrite::Reset { to, .. } => return format!("git reset {}", to.short(10)),
        LocalWrite::IntegrateUpstream(_) => "pull",
        LocalWrite::Continue { .. } => return "Continue".to_owned(),
        LocalWrite::Skip => return "Skip".to_owned(),
        LocalWrite::Abort => return "Abort".to_owned(),
        LocalWrite::TakeSide { .. } => "checkout",
        LocalWrite::OpenMergetool(path) => return format!("git mergetool {path}"),
        LocalWrite::StashPush { .. } => "stash push",
        LocalWrite::StashApply { pop, .. } if *pop => "stash pop",
        LocalWrite::StashApply { .. } => "stash apply",
        LocalWrite::StashDrop(_) => "stash drop",
        LocalWrite::AddRemote { name, .. } => return format!("git remote add {name}"),
        LocalWrite::RenameRemote { from, to } => return format!("git remote rename {from} {to}"),
        LocalWrite::SetRemoteUrl { name, .. } => return format!("git remote set-url {name}"),
        LocalWrite::RemoveRemote(name) => return format!("git remote remove {name}"),
        LocalWrite::WriteCommitGraph => "commit-graph write",
    };
    format!("git {command}")
}

impl Render for JobsView {
    /// The status bar.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_3()
            .h(px(24.))
            .pl_2()
            .pr_1()
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.border)
            .text_size(px(12.))
            .text_color(palette.muted)
            .overflow_hidden();
        let log = Button::new("git-log")
            .debug_selector(|| "statusbar:git-log".to_owned())
            .ghost()
            .xsmall()
            .icon(IconName::SquareTerminal)
            .label("Git log")
            .selected(self.log_open)
            .tooltip_with_action("What Cairn ran, and what git said", &ToggleGitLog, None)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_log(cx)));
        bar.child(self.newest_line(cx)).child(log)
    }
}

impl JobsView {
    fn newest_line(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let palette = cx.palette().clone();
        let Some(banner) = self.banner() else {
            let workdir = self.repo.read(cx).workdir().map(|dir| dir.display());
            return div()
                .flex_1()
                .min_w_0()
                .truncate()
                .children(workdir.map(|dir| dir.to_string()))
                .into_any_element();
        };
        let row = div()
            .debug_selector(|| "job".to_owned())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2();
        let named = |title: String| {
            div()
                .flex_none()
                .max_w(gpui::relative(0.6))
                .truncate()
                .text_color(palette.text)
                .child(title)
        };
        let line = |selector: &'static str, text: SharedString| {
            div()
                .debug_selector(move || selector.to_owned())
                .flex_none()
                .child(text)
        };
        let icon = |name: IconName, color| Icon::new(name).size(px(13.)).text_color(color);
        let spinner = Spinner::new().with_size(px(13.)).color(palette.accent);
        let stop = self.stoppable().map(|id| {
            Button::new("job-stop")
                .debug_selector(|| "job:stop".to_owned())
                .xsmall()
                .label("Stop")
                .tooltip("Stop git")
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(StopJob(id))))
        });
        let newest_writes = self
            .newest()
            .is_some_and(|seen| seen.job.kind.is_local_write());
        let (behind, running) = if self.merge_tool_open() && newest_writes {
            (
                "Waiting for you to close the merge tool",
                "Open. Other changes wait until you close it",
            )
        } else {
            ("Waiting for the Job before it", "Running")
        };
        match banner {
            Banner::Queued { title } => row
                .child(icon(IconName::Clock, palette.muted))
                .child(named(title))
                .child(line("job:queued", behind.into()))
                .children(stop)
                .into_any_element(),
            Banner::Running { title, output } => row
                .child(spinner)
                .child(named(title))
                .child(line("job:running", running.into()))
                .children(output.map(|output| {
                    line("job:output", output.into())
                        .flex_initial()
                        .min_w_0()
                        .truncate()
                }))
                .children(stop)
                .into_any_element(),
            Banner::Done { title } => row
                .child(icon(IconName::Check, palette.success))
                .child(named(title))
                .child(line("job:done", "Done".into()))
                .into_any_element(),
            Banner::Stopped { title } => row
                .child(icon(IconName::CircleStop, palette.muted))
                .child(named(title))
                .child(line("job:stopped", "Stopped".into()))
                .into_any_element(),
            Banner::Failed { title, .. } => {
                let id = self.newest().map(|seen| seen.job.id);
                row.id("job-failed-line")
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.failure = id;
                        cx.notify();
                    }))
                    .child(icon(IconName::CircleAlert, palette.danger))
                    .child(named(title))
                    .child(line("job:failed-line", "Failed".into()).text_color(palette.danger))
                    .into_any_element()
            }
        }
    }
}
