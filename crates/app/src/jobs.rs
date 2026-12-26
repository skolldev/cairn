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
pub mod signs;
#[cfg(test)]
mod tests;
pub mod undo;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use cairn_repo::{
    Generation, Intent, JobId, JobKind, JobSnapshot, JobState, LocalWrite, PushRequest,
};
use gpui::{
    App, Context, Entity, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled,
    Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme, Selectable, Sizable};

use crate::actions::ToggleGitLog;
use crate::icons::IconName;
use crate::motion;
use crate::repo_model::RepoModel;
use crate::theme::ActivePalette;

/// How long a Job that ended well stays in the status bar.
const DONE_SHOWN: Duration = Duration::from_secs(3);

/// How long the notice of a Job that ended well stays on screen. The log has it afterwards.
const NOTICE_SHOWN: Duration = Duration::from_secs(10);

/// How long the toolbar's button of a Job that ended well says so.
const LANDED_SHOWN: Duration = Duration::from_secs(1);

/// How many Jobs the log keeps, with their output.
const KEPT: usize = 500;

/// What the toolbar has a button for that a Job then does, one Job or several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Errand {
    Fetch,
    Pull,
    Push,
    Stash,
    Pop,
}

impl Errand {
    fn of(kind: &JobKind) -> Option<Self> {
        match kind {
            JobKind::Fetch => Some(Self::Fetch),
            JobKind::PullFetch => Some(Self::Pull),
            JobKind::Push(_) => Some(Self::Push),
            JobKind::Stash { .. } => Some(Self::Stash),
            JobKind::Write(write) => match write.plain() {
                LocalWrite::IntegrateUpstream(_) => Some(Self::Pull),
                LocalWrite::StashPush { .. } => Some(Self::Stash),
                LocalWrite::StashApply { pop: true, .. } => Some(Self::Pop),
                _ => None,
            },
            _ => None,
        }
    }
}

/// How an [`Errand`] is getting on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Idle,
    Busy,
    /// It ended well at this moment, and says so until [`LANDED_SHOWN`] later.
    Landed(Instant),
    /// It has said so, since this moment.
    Told(Instant),
}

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
    /// Git stopped for the user to resolve conflicts.
    Conflicts {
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

/// The user wants to give a token for the remote at this URL, which let nobody in.
pub struct AskForToken(pub String);

/// The user wants this branch deleted though git found it unmerged. It is asked about first.
pub struct DeleteAnyway(pub String);

/// A Job has ended. Emitted once for each.
pub struct JobEnded(pub Arc<JobSnapshot>);

impl EventEmitter<SendIntent> for JobsView {}
impl EventEmitter<StopJob> for JobsView {}
impl EventEmitter<AskForToken> for JobsView {}
impl EventEmitter<DeleteAnyway> for JobsView {}
impl EventEmitter<JobEnded> for JobsView {}

/// A Job and when the window heard of it, for the log.
pub struct Seen {
    pub job: Arc<JobSnapshot>,
    pub asked: SystemTime,
    started: Option<Instant>,
    ended: Option<Instant>,
    /// How long git ran, once it has ended. `None` for a Job stopped before it started.
    pub took: Option<Duration>,
    /// It took back something: a Job here, or what the terminal did.
    undoes: bool,
    /// What it did has been taken back since.
    taken_back: bool,
    /// The refs shown as it ended. They can be from before it, because a Job ends without waiting
    /// for them to be read again.
    refs_at_end: Option<Generation>,
}

pub struct JobsView {
    repo: Entity<RepoModel>,
    jobs: BTreeMap<JobId, Seen>,
    /// Jobs up to this one are off screen: dismissed, or done and shown for long enough.
    hidden_through: Option<JobId>,
    /// Hides the newest Job once it has been shown done for [`DONE_SHOWN`].
    hide_done: Option<Task<()>>,
    /// A Fetch Intent has been sent, and no Snapshot of its Job has arrived yet.
    fetch_asked: bool,
    /// The failed Job whose panel is up.
    failure: Option<JobId>,
    /// The Job that ended well with something to offer, over the window for [`NOTICE_SHOWN`]: a
    /// deletion or a discard its Undo, and a push the links its remote printed. Branches deleted
    /// together share one.
    notice: Vec<JobId>,
    hide_notice: Option<Task<()>>,
    log_open: bool,
    /// The errands whose last Job ended well, and when.
    landed: BTreeMap<Errand, Instant>,
    /// Whether the status bar shows a Job, and since when it does or doesn't.
    line: (bool, Option<Instant>),
    /// Whether git is stopped in the middle of something, once that is known, and since when, if
    /// it began while the window looked on.
    stopped_midway: (Option<bool>, Option<Instant>),
}

impl JobsView {
    pub fn new(repo: Entity<RepoModel>, cx: &mut Context<Self>) -> Self {
        cx.observe(&repo, |this, repo, cx| {
            let state = repo.read(cx).state();
            let midway = state.map(|state| state.in_progress.is_some());
            if midway != this.stopped_midway.0 {
                let began = this.stopped_midway.0 == Some(false) && midway == Some(true);
                this.stopped_midway = (midway, began.then(|| cx.background_executor().now()));
            }
            cx.notify();
        })
        .detach();
        Self {
            repo,
            jobs: BTreeMap::new(),
            hidden_through: None,
            hide_done: None,
            fetch_asked: false,
            failure: None,
            notice: Vec::new(),
            hide_notice: None,
            log_open: false,
            landed: BTreeMap::new(),
            line: (false, None),
            stopped_midway: (None, None),
        }
    }

    pub fn record_job(&mut self, job: Arc<JobSnapshot>, cx: &mut Context<Self>) {
        let id = job.id;
        if job.kind == JobKind::Fetch && !job.automatic {
            self.fetch_asked = false;
        }
        let seen = self.jobs.entry(id).or_insert_with(|| Seen {
            job: job.clone(),
            asked: SystemTime::now(),
            started: None,
            ended: None,
            took: None,
            undoes: false,
            taken_back: false,
            refs_at_end: None,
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
            seen.ended = Some(cx.background_executor().now());
            seen.refs_at_end = self.repo.read(cx).refs_generation();
        }
        if ends && job.state == JobState::Done(Ok(())) {
            self.note_undo(&job);
        }
        match &job.state {
            // Nobody asked for an automatic one, so its failure doesn't interrupt.
            JobState::Done(Err(_)) if !job.automatic => self.failure = Some(id),
            JobState::Done(Ok(())) => {
                if ends && (undo::is_offered(&job) || tells_of_links(&job)) {
                    self.show_notice(id, cx);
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
        if !job.automatic
            && let Some(errand) = Errand::of(&job.kind)
        {
            if !ended(&job.state) {
                self.landed.remove(&errand);
            } else if ends && job.state == JobState::Done(Ok(())) && job.kind != JobKind::PullFetch
            {
                // A Pull has only landed once the second of its Jobs has.
                self.land(errand, cx);
            }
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
        self.note_line(cx);
        cx.notify();
    }

    fn land(&mut self, errand: Errand, cx: &mut Context<Self>) {
        self.landed.insert(errand, cx.background_executor().now());
        let timer = cx.background_executor().timer(LANDED_SHOWN);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// How the last of this errand that the user went on is getting on.
    pub fn standing(&self, errand: Errand, cx: &App) -> Standing {
        let busy = match errand {
            Errand::Fetch => self.fetching(),
            errand => self.running(|kind| Errand::of(kind) == Some(errand)),
        };
        if busy {
            return Standing::Busy;
        }
        match self.landed.get(&errand) {
            None => Standing::Idle,
            Some(&at) if cx.background_executor().now() - at < LANDED_SHOWN => Standing::Landed(at),
            Some(&at) => Standing::Told(at + LANDED_SHOWN),
        }
    }

    /// When git stopped in the middle of something. `None` if nobody saw it happen.
    pub fn stopped_midway_at(&self) -> Option<Instant> {
        self.stopped_midway.1
    }

    /// Notes when the status bar turned from the folder to a Job, or back.
    fn note_line(&mut self, cx: &App) {
        let shown = self.banner().is_some();
        if shown != self.line.0 {
            self.line = (shown, Some(cx.background_executor().now()));
        }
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
        self.fetch_asked = true;
    }

    /// Whether a fetch has been asked for and hasn't ended, so another would only queue.
    pub fn fetching(&self) -> bool {
        self.fetch_asked
            || self
                .seen()
                .any(|job| job.kind == JobKind::Fetch && !job.automatic && !ended(&job.state))
    }

    /// Whether a Job like this is queued or running.
    pub fn running(&self, like: impl Fn(&JobKind) -> bool) -> bool {
        self.seen().any(|job| !ended(&job.state) && like(&job.kind))
    }

    /// The newest Job somebody asked for. An automatic one is only in the log.
    fn newest(&self) -> Option<&Seen> {
        self.jobs.values().rev().find(|seen| !seen.job.automatic)
    }

    /// The automatic fetch that the newest Job, a Network Job, has to wait for.
    fn waits_for_automatic(&self) -> Option<JobId> {
        let job = &self.newest()?.job;
        if job.state != JobState::Queued || job.kind.is_local_write() {
            return None;
        }
        self.seen()
            .find(|other| other.automatic && other.state == JobState::Running)
            .map(|other| other.id)
    }

    /// The newest Job, if the user can stop it: a Network Job that hasn't ended. A push isn't
    /// offered, because stopping one can leave the user's work unpublished.
    fn stoppable(&self) -> Option<JobId> {
        // What stands in the way of the user's own Job goes first.
        if let Some(automatic) = self.waits_for_automatic() {
            return Some(automatic);
        }
        let job = &self.newest()?.job;
        let stops = !job.kind.is_local_write() && !matches!(job.kind, JobKind::Push(_));
        (stops && !ended(&job.state)).then_some(job.id)
    }

    fn hide_through(&mut self, id: JobId, cx: &mut Context<Self>) {
        self.hidden_through = Some(id);
        self.note_line(cx);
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
        self.note_line(cx);
        cx.notify();
        true
    }

    /// Leaves out the panel of this failure, because the user hears of it in another way. The
    /// status bar still opens it.
    pub fn told_elsewhere(&mut self, id: JobId, cx: &mut Context<Self>) {
        if self.failure == Some(id) {
            self.failure = None;
            cx.notify();
        }
    }

    fn show_notice(&mut self, id: JobId, cx: &mut Context<Self>) {
        if !self.is_deleted_with_the_last(id) {
            self.notice.clear();
        }
        self.notice.push(id);
        let timer = cx.background_executor().timer(NOTICE_SHOWN);
        self.hide_notice = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| this.dismiss_notice(cx));
        }));
    }

    pub fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.notice.clear();
        cx.notify();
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
            JobState::Done(Err(_)) if job.stopped_in_conflicts() => Banner::Conflicts { title },
            JobState::Done(Err(error)) => Banner::Failed {
                title,
                error: error.clone(),
                stash_and_switch: job.stash_and_switch().is_some(),
            },
        })
    }
}

/// The web pages the remote named after a push, such as the one to open a pull request. The
/// remote chose them, so each is shown in full, and only an https one can be opened.
fn links(job: &JobSnapshot) -> Vec<String> {
    if !matches!(job.kind, JobKind::Push(_)) {
        return Vec::new();
    }
    let mut links = job.remote_links();
    links.retain(|link| link.starts_with("https://"));
    links
}

/// Whether a push's links get a notice. A branch's first push doesn't: `Operations` offers the
/// pull request then, which is what the remote's link is for.
fn tells_of_links(job: &JobSnapshot) -> bool {
    let first = matches!(
        job.kind,
        JobKind::Push(PushRequest::Branch {
            set_upstream: true,
            ..
        })
    );
    !first && !links(job).is_empty()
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
            discriminant(done.plain()) == discriminant(failed.plain())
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
        JobKind::FetchPull(pull) => format!("git fetch {} (#{})", pull.remote, pull.number),
        JobKind::Clone { url, .. } => format!("git clone {}", without_login(url)),
        JobKind::AddToken { url } => format!("git ls-remote {}", without_login(url)),
        JobKind::UpdateSubmodules { .. } => "git submodule update --init".to_owned(),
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
        LocalWrite::ResolveConflict(request) if request.stage => {
            return format!("Resolve {}", request.path);
        }
        LocalWrite::ResolveConflict(request) => return format!("Save {}", request.path),
        LocalWrite::ReopenConflict(request) => return format!("Reopen {}", request.path),
        LocalWrite::RestoreDiscarded(_) => return "Undo discard".to_owned(),
        LocalWrite::RestoreFile { path, from } => {
            return format!("git restore --source={} {path}", from.short(10));
        }
        LocalWrite::Ignore { .. } => return "Ignore".to_owned(),
        LocalWrite::SyncSubmodules { .. } => "submodule sync",
        LocalWrite::AddWorktree { .. } => "worktree add",
        LocalWrite::RemoveWorktree { .. } => "worktree remove",
        LocalWrite::LockWorktree { .. } => "worktree lock",
        LocalWrite::UnlockWorktree(_) => "worktree unlock",
        LocalWrite::PruneWorktrees => "worktree prune",
        LocalWrite::Undo(step) => return step.what(),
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
        LocalWrite::RebasePlan(_) => "rebase --interactive",
        LocalWrite::FixupStaged { into, .. } => {
            return format!("git commit --fixup {}", into.short(10));
        }
        LocalWrite::UndoRebase(_) => return "Undo rebase".to_owned(),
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
        LocalWrite::SetIdentity { .. } => "config user.name and user.email",
        LocalWrite::WithoutCopy(inner) => return write_title(inner),
        LocalWrite::Autostash(inner) => {
            return match write_title(inner).split_once(' ') {
                Some((git, command)) => format!("{git} {command} --autostash"),
                None => write_title(inner),
            };
        }
    };
    format!("git {command}")
}

/// `output` as a terminal would leave it: a line that git rewrote with carriage returns, as it
/// does to show progress, is only what it said last.
fn readable(output: &str) -> String {
    let lines = output.trim_end().split('\n').map(|line| {
        let line = line.trim_end_matches('\r');
        line.rsplit('\r').next().unwrap_or(line)
    });
    lines.collect::<Vec<_>>().join("\n")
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
        let turned = self.line.1;
        let Some(banner) = self.banner() else {
            let workdir = self.repo.read(cx).workdir().map(|dir| dir.display());
            let folder = div()
                .flex_1()
                .min_w_0()
                .truncate()
                .children(workdir.map(|dir| dir.to_string()));
            return motion::appears(folder, turned).into_any_element();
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
        let across = px(13.);
        let icon = |name: IconName, color| signs::picture(name, across, color);
        // It takes the ring's place, so that the words beside it stay where they are.
        let ended = self.newest().and_then(|seen| seen.ended);
        let ending = |icon: IconName, color| match ended {
            Some(at) => signs::Landing {
                icon,
                across,
                color,
                at,
            }
            .into_any_element(),
            None => signs::picture(icon, across, color).into_any_element(),
        };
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
        } else if self.waits_for_automatic().is_some() {
            ("Waiting for an automatic fetch to end", "Running")
        } else {
            ("Waiting for the Job before it", "Running")
        };
        let conflicts = matches!(banner, Banner::Conflicts { .. });
        let row = match banner {
            Banner::Queued { title } => row
                .child(icon(IconName::Clock, palette.muted))
                .child(named(title))
                .child(line("job:queued", behind.into()))
                .children(stop),
            Banner::Running { title, output } => row
                .child(signs::running(across, palette.accent))
                .child(named(title))
                .child(line("job:running", running.into()))
                .children(output.map(|output| {
                    line("job:output", output.into())
                        .flex_initial()
                        .min_w_0()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(11.))
                }))
                .children(stop),
            Banner::Done { title } => row
                .child(ending(IconName::Check, palette.success))
                .child(named(title))
                .child(line("job:done", "Done".into())),
            Banner::Stopped { title } => row
                .child(ending(IconName::CircleStop, palette.muted))
                .child(named(title))
                .child(line("job:stopped", "Stopped".into())),
            Banner::Conflicts { title } | Banner::Failed { title, .. } => {
                let (name, color, said) = if conflicts {
                    let said = "Stopped, because files are in conflict";
                    (IconName::TriangleAlert, palette.conflicted, said)
                } else {
                    (IconName::CircleAlert, palette.danger, "Failed")
                };
                let id = self.newest().map(|seen| seen.job.id);
                let failed = div()
                    .id("job-failed-line")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .tooltip(|window, cx| Tooltip::new("Show what git said").build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.failure = id;
                        cx.notify();
                    }))
                    .child(ending(name, color))
                    .child(named(title))
                    .child(line("job:failed-line", said.into()).text_color(color));
                row.child(failed)
            }
        };
        motion::appears(row, turned).into_any_element()
    }
}
