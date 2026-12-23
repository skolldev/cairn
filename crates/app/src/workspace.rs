//! One tab of the window: a repository with the Repo service of its own, the sidebar, the graph
//! or an open file's diff in the middle, and the panel of the working tree or the selected
//! commit on the right. Without a repository it is the welcome page.

use std::path::{Path, PathBuf};
#[cfg(debug_assertions)]
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{GraphOptions, Intent, JobKind, RefName, RepoService, repository_around};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, IntoElement, ParentElement,
    Render, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::{WindowExt as _, h_resizable, resizable_panel, v_resizable};

use crate::actions::{self, Needs};
use crate::banner;
use crate::bridge::{self, Bridge};
use crate::commit_panel::CommitPanel;
use crate::details_panel::DetailsPanel;
use crate::diff_view::DiffView;
use crate::graph_view::GraphView;
use crate::jobs::failure::FailurePanel;
use crate::jobs::log::LogPanel;
use crate::jobs::undo::TakeBack;
use crate::jobs::{AskForToken, DeleteAnyway, JobEnded, JobsView, SendIntent, StopJob};
use crate::lfs_notice;
use crate::operations::Operations;
use crate::quit::{self, QuitView, TabId};
use crate::recent::{RecentView, repo_name};
use crate::refs_view::{RefsView, ShowCounts, SwitchTo, SwitchToRemote};
use crate::repo_model::RepoModel;
use crate::selection::{Selected, Selection};
use crate::settings::Settings;
use crate::settings_view::accounts::{self, ShownTokens};
use crate::tabs::Tabs;
use crate::theme::ActivePalette;
use crate::welcome;

/// How many of HEAD's moves Recent actions lists.
const HEAD_MOVES: usize = 200;

fn minutes(count: u32) -> Duration {
    Duration::from_secs(u64::from(count) * 60)
}

/// What a tab shares with the rest of the window.
#[derive(Clone)]
pub struct Host {
    pub tab: TabId,
    pub tabs: WeakEntity<Tabs>,
    pub quit: Entity<QuitView>,
    pub recent: Entity<RecentView>,
}

/// Why the repository asked for didn't open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenFailure {
    /// The disk hasn't answered yet.
    Looking,
    /// There is nothing at the path.
    Missing,
    /// It is a folder, in no repository.
    NoRepository,
    /// There is a repository, and git's error says what is wrong with it.
    Unreadable,
}

pub struct Workspace {
    pub host: Host,
    pub service: Arc<RepoService>,
    pub operations: Operations,
    pub repo: Entity<RepoModel>,
    pub selection: Entity<Selection>,
    pub refs: Entity<RefsView>,
    pub graph: Entity<GraphView>,
    pub commit_panel: Entity<CommitPanel>,
    pub details: Entity<DetailsPanel>,
    pub diff: Entity<DiffView>,
    pub quit: Entity<QuitView>,
    pub jobs: Entity<JobsView>,
    /// The accounts with a token, once the Accounts page has asked.
    pub tokens: Entity<ShownTokens>,
    pub recent: Entity<RecentView>,
    failure: Entity<FailurePanel>,
    log: Entity<LogPanel>,
    /// The path the newest Open named. Until there is one, the tab shows the welcome page.
    path: Option<PathBuf>,
    open_failure: Option<OpenFailure>,
    /// The local branches the sidebar shows, and those last asked to be counted.
    visible: Vec<RefName>,
    counted: Vec<RefName>,
    /// The graph last asked for. Its `only` names refs of this repository, so it is the tab's own.
    graph_shown: GraphOptions,
    /// The tab is the one on screen.
    active: bool,
    /// What the first look at the repository doesn't need has been asked for.
    asked_for_the_rest: bool,
    /// How often the service was last asked to fetch by itself, in minutes.
    fetched_every: Option<u32>,
    /// Holds focus when nothing inside the window does, so that the window's shortcuts
    /// still reach it: with nothing focused, GPUI dispatches keys to no element.
    focus: FocusHandle,
    _bridge: Entity<Bridge>,
    _subscriptions: Vec<Subscription>,
    #[cfg(debug_assertions)]
    frame_clock: Option<Rc<crate::frame_overlay::FrameClock>>,
    #[cfg(feature = "measure")]
    pub probe: Option<crate::measure::Probe>,
}

impl Workspace {
    pub fn new(
        host: Host,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A bounded channel of one: wakes that arrive before the bridge runs coalesce.
        let (wake, woken) = async_channel::bounded(1);
        let wake = move || {
            let _ = wake.try_send(());
        };
        let service = Arc::new(match accounts::tokens(cx) {
            Some(tokens) => RepoService::start_with_tokens(wake, tokens),
            None => RepoService::start(wake),
        });
        let (quit, recent) = (host.quit.clone(), host.recent.clone());
        quit.update(cx, |quit, _| quit.add(host.tab, service.clone()));
        let repo = cx.new(|_| RepoModel::default());
        let operations = Operations::new(service.clone(), repo.clone(), host.tabs.clone());
        let selection = cx.new(|_| Selection::new(service.clone()));
        let refs = cx.new(|cx| RefsView::new(operations.clone(), selection.clone(), window, cx));
        let graph = cx.new(|cx| GraphView::new(operations.clone(), selection.clone(), window, cx));
        let commit_panel =
            cx.new(|cx| CommitPanel::new(operations.clone(), selection.clone(), window, cx));
        let details = cx.new(|cx| DetailsPanel::new(operations.clone(), selection.clone(), cx));
        let diff = cx.new(|cx| DiffView::new(operations.clone(), selection.clone(), window, cx));
        let jobs = cx.new(|cx| JobsView::new(repo.clone(), cx));
        let tokens = cx.new(|_| None);
        let failure = cx.new(|cx| FailurePanel::new(jobs.clone(), cx));
        let log = cx.new(|cx| LogPanel::new(jobs.clone(), cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &refs,
                window,
                |workspace, _, SwitchTo(branch), window, cx| {
                    workspace.operations.switch(branch, window, cx);
                },
            ),
            cx.subscribe_in(
                &refs,
                window,
                |workspace, _, SwitchToRemote(remote), window, cx| {
                    workspace.operations.switch_to_remote(remote, window, cx);
                },
            ),
            cx.subscribe(&refs, |workspace, _, ShowCounts(branches), cx| {
                workspace.visible = branches.clone();
                workspace.show_counts(cx);
            }),
            cx.subscribe(&jobs, |workspace, _, SendIntent(intent), _| {
                workspace.service.send(intent.clone());
            }),
            cx.subscribe(&jobs, |workspace, _, StopJob(id), _| {
                workspace.service.send(Intent::Stop(*id));
            }),
            cx.subscribe_in(
                &jobs,
                window,
                |workspace, _, AskForToken(url), window, cx| {
                    let (tabs, url) = (workspace.host.tabs.clone(), url.clone());
                    // Deferred, because the page looks at this workspace.
                    window.defer(cx, move |window, cx| {
                        let _ = tabs.update(cx, |tabs, cx| tabs.ask_for_token(url, window, cx));
                    });
                },
            ),
            cx.subscribe_in(
                &jobs,
                window,
                |workspace, _, DeleteAnyway(name), window, cx| {
                    workspace.operations.force_delete_branch(name, window, cx);
                },
            ),
            cx.subscribe_in(&jobs, window, |workspace, _, JobEnded(job), window, cx| {
                workspace.job_ended(job, window, cx);
            }),
            cx.observe_global::<Settings>(Self::follow_settings),
            cx.observe(&jobs, |_, _, cx| cx.notify()),
            cx.observe(&quit, |_, _, cx| cx.notify()),
            cx.observe(&recent, |_, _, cx| cx.notify()),
            cx.observe_in(&repo, window, |workspace, _, window, cx| {
                workspace.ask_for_the_rest(cx);
                workspace.tell_of_lfs(window, cx);
                workspace.show_counts(cx);
                workspace.look_at_failure(cx);
                cx.notify();
            }),
            cx.observe_in(&selection, window, |workspace, _, window, cx| {
                workspace.settle_focus(window, cx);
                cx.notify();
            }),
            cx.observe_in(&graph, window, |workspace, _, window, cx| {
                workspace.settle_focus(window, cx);
            }),
            // Coming back to the window is when the user looks again, often after fixing in a
            // terminal what a read failed on (ADR 0009). The service ignores it with nothing
            // open.
            cx.observe_window_activation(window, |workspace, window, _| {
                if window.is_window_active() {
                    workspace.service.send(Intent::Recheck);
                }
            }),
        ];
        let bridge = cx.new(|cx| {
            Bridge::new(
                service.clone(),
                woken,
                bridge::Views {
                    tab: host.tab,
                    operations: operations.clone(),
                    refs: refs.clone(),
                    status: commit_panel.clone(),
                    quit: quit.clone(),
                    jobs: jobs.clone(),
                    recent: recent.clone(),
                    repo: repo.clone(),
                    tokens: tokens.clone(),
                    graph: graph.clone(),
                    details: details.clone(),
                    diff: diff.clone(),
                },
                window,
                cx,
            )
        });
        let fetched_every = Settings::get(cx).auto_fetch_minutes;
        service.send(Intent::AutoFetch(fetched_every.map(minutes)));
        let graph_shown = GraphOptions {
            only: Vec::new(),
            ..Settings::get(cx).graph.clone()
        };
        service.send(Intent::ShowGraph(graph_shown.clone()));
        if let Some(path) = &path {
            recent.update(cx, |recent, _| recent.opening(host.tab, path.clone()));
            service.send(Intent::Open(path.clone()));
        }
        #[cfg(feature = "measure")]
        crate::measure::mark(cairn_budget::probe::Mark::Service);
        Self {
            host,
            service,
            operations,
            repo,
            selection,
            refs,
            graph,
            commit_panel,
            details,
            diff,
            quit,
            jobs,
            tokens,
            recent,
            failure,
            log,
            path,
            open_failure: None,
            visible: Vec::new(),
            counted: Vec::new(),
            graph_shown,
            active: true,
            asked_for_the_rest: false,
            fetched_every,
            focus: cx.focus_handle(),
            _bridge: bridge,
            _subscriptions: subscriptions,
            #[cfg(debug_assertions)]
            frame_clock: crate::frame_overlay::FrameClock::enabled().then(Default::default),
            #[cfg(feature = "measure")]
            probe: None,
        }
    }

    /// Opens the repository at `path` in this tab. It joins the recent list only once it has
    /// opened.
    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = Some(path.clone());
        self.open_failure = None;
        self.visible.clear();
        self.counted.clear();
        self.asked_for_the_rest = false;
        self.graph_shown.only.clear();
        if self.active {
            Settings::update(cx, |settings| settings.graph.only.clear());
        }
        self.service
            .send(Intent::ShowGraph(self.graph_shown.clone()));
        let tab = self.host.tab;
        self.recent
            .update(cx, |recent, _| recent.opening(tab, path.clone()));
        self.refs.update(cx, |refs, _| refs.opening());
        self.repo.update(cx, |repo, cx| repo.opening(cx));
        self.selection
            .update(cx, |selection, cx| selection.opening(cx));
        self.graph.update(cx, |graph, cx| graph.opening(cx));
        self.service.send(Intent::Open(path));
        cx.notify();
    }

    /// The path the newest Open named.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Whether another repository can open in this tab without taking one away.
    pub fn is_free(&self) -> bool {
        self.path.is_none() || self.open_failure.is_some()
    }

    /// Whether a repository is open, so that commands about one do something.
    fn has_repo(&self) -> bool {
        self.path.is_some() && self.open_failure.is_none()
    }

    /// The tab came on screen, or left it.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        self.active = active;
        if active {
            let only = self.graph_shown.only.clone();
            Settings::update(cx, |settings| settings.graph.only = only);
            self.service.send(Intent::Recheck);
        }
    }

    /// What has the focus when nothing in the tab does.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Takes the focus, unless something in the tab has it, and passes it on to the graph.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.contains_focused(window, cx) {
            self.focus.focus(window, cx);
        }
        self.settle_focus(window, cx);
    }

    /// The settings changed: fetches as often as they say, and draws the graph they ask for.
    fn follow_settings(&mut self, cx: &mut Context<Self>) {
        let every = Settings::get(cx).auto_fetch_minutes;
        if every != self.fetched_every {
            self.fetched_every = every;
            self.service.send(Intent::AutoFetch(every.map(minutes)));
        }
        let mut wanted = Settings::get(cx).graph.clone();
        if !self.active {
            wanted.only = self.graph_shown.only.clone();
        }
        if wanted != self.graph_shown {
            self.graph_shown = wanted.clone();
            self.service.send(Intent::ShowGraph(wanted));
        }
    }

    /// Counts the branches on screen, and always HEAD's, for the numbers on Pull and Push.
    fn show_counts(&mut self, cx: &mut Context<Self>) {
        let mut wanted = self.visible.clone();
        if let Some(head) = self.repo.read(cx).head_entry()
            && head.upstream.is_some()
            && !wanted.contains(&head.name)
        {
            wanted.push(head.name.clone());
        }
        if wanted != self.counted {
            self.counted = wanted.clone();
            self.service.send(Intent::ShowCounts(wanted));
        }
    }

    /// An Open failed: finds out what is there, to say so in better words than git's, and to
    /// open the repository a subfolder is in.
    fn look_at_failure(&mut self, cx: &mut Context<Self>) {
        if self.open_failure.is_some() || self.repo.read(cx).open_error().is_none() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        self.open_failure = Some(OpenFailure::Looking);
        let asked = path.clone();
        let found = cx.background_executor().spawn(async move {
            if matches!(path.try_exists(), Ok(false)) {
                return Err(OpenFailure::Missing);
            }
            match repository_around(&path) {
                None => Err(OpenFailure::NoRepository),
                Some(root) => Ok(root),
            }
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                if this.path.as_ref() != Some(&asked)
                    || this.open_failure != Some(OpenFailure::Looking)
                {
                    return;
                }
                match found {
                    // Only from inside it: the root itself has just failed to open.
                    Ok(root) if asked.starts_with(&root) && asked != root => this.open(root, cx),
                    Ok(_) => this.open_failure = Some(OpenFailure::Unreadable),
                    Err(failure) => this.open_failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn job_ended(
        &mut self,
        job: &cairn_repo::JobSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if job.state != cairn_repo::JobState::Done(Ok(())) {
            return;
        }
        let made = match &job.kind {
            JobKind::Clone { into, .. } => into.clone(),
            JobKind::Init { path } => path.clone(),
            _ => return,
        };
        let tabs = self.host.tabs.clone();
        // Deferred: the tabs may put the repository in this very tab.
        window.defer(cx, move |window, cx| {
            let _ = tabs.update(cx, |tabs, cx| tabs.open(made, window, cx));
        });
    }

    /// Why a command can't do anything here now, or `None` if it can.
    pub fn refuses(&self, needs: Needs, cx: &App) -> Option<&'static str> {
        if needs == Needs::Nothing {
            return None;
        }
        if !self.has_repo() {
            return Some("Open a repository first");
        }
        let repo = self.repo.read(cx);
        match needs {
            Needs::Nothing | Needs::Repository => None,
            Needs::Branch if repo.refs().is_none() => Some("Still reading the repository"),
            Needs::Branch if repo.branch().is_none() => {
                Some("HEAD is detached: switch to a branch first")
            }
            Needs::Branch => repo
                .head_entry()
                .is_none()
                .then_some("The branch has no commits yet"),
            Needs::Stash => repo
                .refs()
                .is_none_or(|refs| refs.stashes.is_empty())
                .then_some("There is no stash"),
            Needs::InProgress => repo
                .in_progress()
                .is_none()
                .then_some("Nothing is in progress"),
            Needs::Undo => self
                .jobs
                .read(cx)
                .next_undo(cx)
                .is_none()
                .then_some("There is nothing to undo"),
            Needs::Redo => self
                .jobs
                .read(cx)
                .next_redo(cx)
                .is_none()
                .then_some("There is nothing to do again"),
            Needs::Worktrees => repo
                .worktrees()
                .is_empty()
                .then_some("There is only this worktree"),
            Needs::Submodules => repo
                .submodules()
                .is_empty()
                .then_some("There are no submodules"),
        }
    }

    fn allows(&self, needs: Needs, cx: &App) -> bool {
        self.refuses(needs, cx).is_none()
    }

    /// Fetches every remote, while a repository is open and no fetch is queued or running.
    pub fn fetch(&mut self, cx: &mut Context<Self>) {
        if !self.allows(Needs::Repository, cx) || self.jobs.read(cx).fetching() {
            return;
        }
        self.jobs.update(cx, |jobs, _| jobs.record_fetch_sent());
        self.service.send(Intent::Fetch);
    }

    pub fn pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allows(Needs::Branch, cx) {
            self.operations.pull(window, cx);
        }
    }

    pub fn push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allows(Needs::Branch, cx) {
            self.operations.push(window, cx);
        }
    }

    pub fn create_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allows(Needs::Repository, cx) {
            self.operations.create_branch(None, window, cx);
        }
    }

    pub fn stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allows(Needs::Repository, cx) {
            self.operations.stash(window, cx);
        }
    }

    /// Reads what no panel needs for its first picture: what HEAD did lately, for Undo, and the
    /// submodules. Both take git processes, so they come after everything that is waited for.
    fn ask_for_the_rest(&mut self, cx: &mut Context<Self>) {
        let repo = self.repo.read(cx);
        let shown = repo.refs().is_some() && repo.state().is_some() && repo.changes().is_some();
        if shown && !self.asked_for_the_rest {
            self.asked_for_the_rest = true;
            self.service.send(Intent::ShowHeadMoves(HEAD_MOVES));
            self.service.send(Intent::ShowSubmodules(true));
        }
    }

    /// Says once, for each repository, that its large files need a program that isn't there.
    fn tell_of_lfs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo.read(cx);
        let lfs = repo.state().and_then(|state| state.lfs);
        if let (Some(lfs), Some(workdir)) = (lfs, repo.workdir()) {
            lfs_notice::tell(lfs, workdir.to_owned(), window, cx);
        }
    }

    /// Asks, and takes back what was done last.
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.jobs.read(cx).next_undo(cx);
        self.take_back(next, window, cx);
    }

    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.jobs.read(cx).next_redo(cx);
        self.take_back(next, window, cx);
    }

    fn take_back(&mut self, next: Option<TakeBack>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = next
            && !window.has_active_dialog(cx)
        {
            self.operations.take_back(next, window, cx);
        }
    }

    pub fn add_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allows(Needs::Repository, cx) {
            self.operations.add_worktree(None, window, cx);
        }
    }

    pub fn pop_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.allows(Needs::Stash, cx) {
            self.operations.pop_newest_stash(window, cx);
        }
    }

    /// Gives the keyboard to the graph when nothing else has it, and takes it back while an open
    /// diff is in the graph's place: keys sent to an element that isn't drawn reach nothing.
    fn settle_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = self.graph.focus_handle(cx);
        let shows_graph = self.has_repo() && self.selection.read(cx).file().is_none();
        if shows_graph && self.focus.is_focused(window) {
            window.focus(&graph, cx);
        } else if !shows_graph && graph.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// Runs a command of the graph, which an open diff gives its place back to first.
    fn in_graph(
        &mut self,
        cx: &mut Context<Self>,
        command: impl FnOnce(&mut GraphView, &mut Context<GraphView>),
    ) {
        self.selection
            .update(cx, |selection, cx| selection.close_file(cx));
        self.graph.update(cx, command);
    }

    /// The panels of an open repository.
    fn panels(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = Settings::get(cx);
        let (sidebar, details) = (settings.sidebar_width, settings.details_width);
        let selection = self.selection.read(cx);
        let middle: AnyElement = if selection.file().is_some() {
            self.diff.clone().into_any_element()
        } else {
            self.graph.clone().into_any_element()
        };
        let right: AnyElement = match selection.selected() {
            Selected::WorkingTree => self.commit_panel.clone().into_any_element(),
            Selected::Commit(_) => self.details.clone().into_any_element(),
        };
        let panels = h_resizable("panels")
            .on_resize(|state, _, cx| {
                let sizes = state.read(cx).sizes().clone();
                if let [sidebar, _, details] = sizes[..] {
                    Settings::update(cx, |settings| {
                        settings.sidebar_width = f32::from(sidebar).round();
                        settings.details_width = f32::from(details).round();
                    });
                }
            })
            .child(
                resizable_panel()
                    .size(px(sidebar))
                    .size_range(px(160.)..px(600.))
                    .child(self.refs.clone()),
            )
            .child(resizable_panel().child(middle))
            .child(
                resizable_panel()
                    .size(px(details))
                    .size_range(px(240.)..px(800.))
                    .child(right),
            );
        let area = self.area(panels.into_any_element());
        let log_open = self.jobs.read(cx).log_open();
        // Always the same split, so that opening the log leaves the panels' widths alone.
        div()
            .flex_1()
            .min_h_0()
            .child(
                v_resizable("with-log")
                    .child(resizable_panel().child(area))
                    .child(
                        resizable_panel()
                            .visible(log_open)
                            .size(px(240.))
                            .size_range(px(200.)..px(600.))
                            .child(self.log.clone()),
                    ),
            )
            .into_any_element()
    }

    /// `main` with the failure over its lower edge, so that neither hides the git log.
    fn area(&self, main: AnyElement) -> gpui::Div {
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(main)
            .child(self.failure.clone())
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        if let Some(clock) = &self.frame_clock {
            clock.begin();
        }
        let content = match (&self.path, self.open_failure) {
            (None, _) => {
                let page = welcome::page(self, cx);
                self.area(page).flex_1().min_h_0().into_any_element()
            }
            (Some(path), Some(failure)) => {
                let page = welcome::failed(self, &path.clone(), failure, cx);
                self.area(page).flex_1().min_h_0().into_any_element()
            }
            (Some(_), None) => self.panels(cx),
        };
        let closing = self
            .quit
            .read(cx)
            .closing_waits_on(self.host.tab)
            .cloned()
            .map(|job| {
                quit::waiting_strip(
                    "Waiting for git to finish before closing this tab…",
                    &job,
                    cx,
                )
            });
        let in_progress = self
            .has_repo()
            .then(|| banner::in_progress(self, cx))
            .flatten();
        let palette = cx.palette().clone();
        #[allow(unused_mut)]
        let mut root = div()
            .key_context("Cairn")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &actions::Fetch, _, cx| this.fetch(cx)))
            .on_action(cx.listener(|this, _: &actions::Pull, window, cx| this.pull(window, cx)))
            .on_action(cx.listener(|this, _: &actions::Push, window, cx| this.push(window, cx)))
            .on_action(cx.listener(|this, _: &actions::CreateBranch, window, cx| {
                this.create_branch(window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::StashChanges, window, cx| {
                this.stash(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::PopStash, window, cx| this.pop_stash(window, cx)),
            )
            .on_action(cx.listener(|this, _: &actions::UndoLast, window, cx| {
                this.undo(window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::RedoLast, window, cx| {
                this.redo(window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::AddWorktree, window, cx| {
                this.add_worktree(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::PruneWorktrees, window, cx| {
                    if this.allows(Needs::Worktrees, cx) {
                        this.operations.prune_worktrees(window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::UpdateSubmodules, window, cx| {
                    if this.allows(Needs::Submodules, cx) {
                        this.operations.update_submodules(Vec::new(), window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &actions::SyncSubmodules, _, cx| {
                if this.allows(Needs::Submodules, cx) {
                    this.operations.sync_submodules();
                }
            }))
            .on_action(cx.listener(|this, _: &actions::ContinueOperation, _, cx| {
                banner::go_on(this, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SkipStep, _, cx| banner::skip(this, cx)))
            .on_action(
                cx.listener(|this, _: &actions::AbortOperation, window, cx| {
                    banner::abort(this, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::ToggleGitLog, _, cx| {
                this.jobs.update(cx, |jobs, cx| jobs.toggle_log(cx));
            }))
            .on_action(cx.listener(|this, _: &actions::DismissFailure, _, cx| {
                this.jobs.update(cx, |jobs, cx| jobs.dismiss_failure(cx));
            }))
            .on_action(cx.listener(|this, _: &actions::RevealRepository, _, cx| {
                if let Some(path) = this.path.as_ref().filter(|_| this.has_repo()) {
                    cx.reveal_path(path);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::FindCommit, window, cx| {
                this.in_graph(cx, |graph, cx| graph.find_commit(window, cx));
            }))
            .on_action(cx.listener(|this, _: &actions::GoToHead, window, cx| {
                this.in_graph(cx, |graph, cx| graph.go_to_head(window, cx));
            }))
            .on_action(
                cx.listener(|this, _: &actions::ShowWorkingTree, window, cx| {
                    this.in_graph(cx, |graph, cx| graph.show_working_tree(window, cx));
                }),
            )
            .on_action(cx.listener(|this, _: &actions::SelectNext, _, cx| {
                this.in_graph(cx, |graph, cx| graph.move_selection(1, cx));
            }))
            .on_action(cx.listener(|this, _: &actions::SelectPrevious, _, cx| {
                this.in_graph(cx, |graph, cx| graph.move_selection(-1, cx));
            }))
            // Escape takes away what is on top first.
            .on_action(cx.listener(|this, _: &actions::CloseFile, _, cx| {
                if !this.jobs.update(cx, |jobs, cx| jobs.dismiss_failure(cx)) {
                    this.selection
                        .update(cx, |selection, cx| selection.close_file(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::Commit, _, cx| {
                // The message it would commit has to be in view.
                if *this.selection.read(cx).selected() == Selected::WorkingTree {
                    this.commit_panel.update(cx, |panel, cx| panel.commit(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::StageAll, _, cx| {
                this.commit_panel
                    .update(cx, |panel, cx| panel.stage_all(cx));
            }))
            .on_action(cx.listener(|this, _: &actions::UnstageAll, _, cx| {
                this.commit_panel
                    .update(cx, |panel, cx| panel.unstage_all(cx));
            }))
            .on_action(
                cx.listener(|this, _: &actions::FocusCommitMessage, window, cx| {
                    this.selection.update(cx, |selection, cx| {
                        selection.select(Selected::WorkingTree, cx)
                    });
                    this.commit_panel
                        .update(cx, |panel, cx| panel.focus_message(window, cx));
                }),
            )
            .size_full()
            .min_h_0()
            .relative()
            .flex()
            .flex_col()
            .bg(palette.background)
            .children(closing)
            .children(in_progress)
            .child(content)
            .child(self.jobs.clone());
        #[cfg(debug_assertions)]
        if let Some(clock) = &self.frame_clock {
            root = root.child(clock.overlay()).child(clock.end_marker());
        }
        #[cfg(feature = "measure")]
        if let Some(probe) = &self.probe {
            // Last, so that it paints after everything the frame shows.
            root = probe.attach(
                root,
                self.refs.clone(),
                self.commit_panel.clone(),
                _window,
                cx,
            );
        }
        root
    }
}

impl Workspace {
    /// What to call the tab.
    pub fn name(&self) -> gpui::SharedString {
        match &self.path {
            Some(path) => repo_name(path),
            None => "New tab".into(),
        }
    }
}
