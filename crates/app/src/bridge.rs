//! The coalesced bridge: the one place Snapshots cross from the Repo service into GPUI.
//!
//! The service wakes the bridge from its own threads. The bridge drains at most once per
//! frame, drops stale generations, swaps each Snapshot into the entity that shows it, and
//! notifies only entities whose Snapshot changed. That caps the notify rate, which matters
//! for zed#61469 on Windows. A window that draws no frames still drains, more slowly,
//! because the app can't exit until it has seen the Quit Snapshot.

use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{Generation, RepoService, Snapshot};
use gpui::{Context, Entity, Task, Window};

use crate::blame_view::BlameView;
use crate::commit_panel::CommitPanel;
use crate::compare_view::CompareView;
use crate::conflict_view::ConflictView;
use crate::details_panel::DetailsPanel;
use crate::diff_view::DiffView;
use crate::file_history::HistoryView;
use crate::graph_view::GraphView;
use crate::jobs::JobsView;
use crate::operations::Operations;
use crate::pulls::new_pull::NewPullView;
use crate::pulls::review::Review;
use crate::quit::{QuitView, TabId};
use crate::rebase_view::RebaseView;
use crate::recent::RecentView;
use crate::refs_view::RefsView;
use crate::repo_model::RepoModel;
use crate::settings_view::accounts::ShownTokens;

/// How long a drain waits for the next frame before going ahead without one. Several frames
/// long, so a window that is drawing always drains on its frames.
const FRAMELESS_DRAIN: Duration = Duration::from_millis(100);

/// The entities that show Snapshots.
pub struct Views {
    /// Whose service this is, for the two views that serve every tab: `quit` and `recent`.
    pub tab: TabId,
    pub operations: Operations,
    pub refs: Entity<RefsView>,
    pub status: Entity<CommitPanel>,
    pub quit: Entity<QuitView>,
    pub jobs: Entity<JobsView>,
    pub recent: Entity<RecentView>,
    pub repo: Entity<RepoModel>,
    pub tokens: Entity<ShownTokens>,
    pub graph: Entity<GraphView>,
    pub details: Entity<DetailsPanel>,
    pub diff: Entity<DiffView>,
    pub rebase: Entity<RebaseView>,
    pub history: Entity<HistoryView>,
    pub blame: Entity<BlameView>,
    pub compare: Entity<CompareView>,
    pub conflict: Entity<ConflictView>,
    pub review: Entity<Review>,
    pub new_pull: Entity<NewPullView>,
}

pub struct Bridge {
    service: Arc<RepoService>,
    views: Views,
    /// The newest generation shown, per Slot. Generations of different Slots are unrelated.
    refs_shown: Option<Generation>,
    staged_shown: Option<Generation>,
    unstaged_shown: Option<Generation>,
    untracked_shown: Option<Generation>,
    untracked_in_shown: Option<Generation>,
    head_moves_shown: Option<Generation>,
    submodules_shown: Option<Generation>,
    /// The counts Slot publishes a generation more than once, so an equal one is newer too.
    counts_shown: Option<Generation>,
    state_shown: Option<Generation>,
    commits_shown: Option<Generation>,
    commit_shown: Option<Generation>,
    /// These publish a generation more than once too.
    graph_shown: Option<Generation>,
    diff_shown: Option<Generation>,
    conflict_shown: Option<Generation>,
    search_shown: Option<Generation>,
    history_shown: Option<Generation>,
    blame_shown: Option<Generation>,
    comparison_shown: Option<Generation>,
    /// A drain already ran this frame. The next-frame callback drains whatever came since.
    armed: bool,
    /// Ends the wait if no frame comes. Replacing it cancels the last one.
    frameless_drain: Option<Task<()>>,
}

impl Bridge {
    pub fn new(
        service: Arc<RepoService>,
        woken: async_channel::Receiver<()>,
        views: Views,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.spawn_in(window, async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this
                    .update_in(cx, |bridge, window, cx| bridge.pump(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            service,
            views,
            refs_shown: None,
            staged_shown: None,
            unstaged_shown: None,
            untracked_shown: None,
            untracked_in_shown: None,
            head_moves_shown: None,
            submodules_shown: None,
            counts_shown: None,
            state_shown: None,
            commits_shown: None,
            commit_shown: None,
            graph_shown: None,
            diff_shown: None,
            conflict_shown: None,
            search_shown: None,
            history_shown: None,
            blame_shown: None,
            comparison_shown: None,
            armed: false,
            frameless_drain: None,
        }
    }

    fn pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.armed {
            return;
        }
        let snapshots = self.service.drain();
        if snapshots.is_empty() {
            return;
        }
        self.apply(snapshots, window, cx);
        self.armed = true;
        let this = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = this.update(cx, |bridge, cx| {
                bridge.armed = false;
                bridge.pump(window, cx);
            });
        });
        let timer = cx.background_executor().timer(FRAMELESS_DRAIN);
        self.frameless_drain = Some(cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let _ = this.update_in(cx, |bridge, window, cx| {
                bridge.armed = false;
                bridge.pump(window, cx);
            });
        }));
    }

    fn apply(&mut self, snapshots: Vec<Snapshot>, window: &mut Window, cx: &mut Context<Self>) {
        let _span = tracing::debug_span!("bridge.drain", count = snapshots.len()).entered();
        // The lists come first, and they can show what a Job did before anyone here has heard of it.
        for snapshot in &snapshots {
            if let Snapshot::Job(job) = snapshot {
                self.views
                    .status
                    .update(cx, |view, cx| view.expect_moves(job, cx));
            }
        }
        for snapshot in snapshots {
            match snapshot {
                Snapshot::Refs(refs) => {
                    if newer(&mut self.refs_shown, refs.generation, "refs", &refs.span) {
                        let tab = self.views.tab;
                        self.views
                            .recent
                            .update(cx, |view, cx| view.refs_shown(tab, &refs, cx));
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_refs(refs.clone(), cx));
                        self.views.refs.update(cx, |view, cx| {
                            view.set_snapshot(refs, cx);
                            cx.notify();
                        });
                    }
                }
                Snapshot::Staged(staged) => {
                    if newer(
                        &mut self.staged_shown,
                        staged.generation,
                        "staged",
                        &staged.span,
                    ) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_staged(staged.clone(), cx));
                        self.views
                            .status
                            .update(cx, |view, cx| view.set_staged(staged, cx));
                    }
                }
                Snapshot::Unstaged(unstaged) => {
                    if newer(
                        &mut self.unstaged_shown,
                        unstaged.generation,
                        "unstaged",
                        &unstaged.span,
                    ) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_unstaged(unstaged.clone(), cx));
                        self.views
                            .status
                            .update(cx, |view, cx| view.set_unstaged(unstaged, cx));
                    }
                }
                // The status bar shows the newest Job; a waiting Quit reads them on its own.
                Snapshot::Job(job) => {
                    let tab = self.views.tab;
                    self.views
                        .quit
                        .update(cx, |view, cx| view.record_job(tab, job.clone(), cx));
                    let mut told = self
                        .views
                        .status
                        .update(cx, |view, cx| view.record_job(&job, cx));
                    self.views
                        .diff
                        .update(cx, |view, cx| view.record_job(&job, cx));
                    self.views
                        .conflict
                        .update(cx, |view, cx| view.record_job(&job, cx));
                    self.views
                        .jobs
                        .update(cx, |view, cx| view.record_job(job.clone(), cx));
                    self.views
                        .rebase
                        .update(cx, |view, cx| view.record_job(&job, cx));
                    told |= self.views.operations.job_changed(&job, window, cx);
                    told |= (self.views.review).update(cx, |view, cx| view.record_job(&job, cx));
                    told |= (self.views.new_pull).update(cx, |view, cx| view.record_job(&job, cx));
                    if told {
                        self.views
                            .jobs
                            .update(cx, |view, cx| view.told_elsewhere(job.id, cx));
                    }
                }
                Snapshot::Counts(counts) => {
                    if not_older(&mut self.counts_shown, counts.generation) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_counts(counts.clone(), cx));
                        self.views.refs.update(cx, |view, cx| {
                            view.set_counts(counts);
                            cx.notify();
                        });
                    }
                }
                Snapshot::State(state) => {
                    if newer(
                        &mut self.state_shown,
                        state.generation,
                        "state",
                        &state.span,
                    ) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_state(state, cx));
                    }
                }
                Snapshot::Graph(graph) => {
                    if not_older(&mut self.graph_shown, graph.generation) {
                        self.views
                            .repo
                            .update(cx, |repo, _| repo.set_graph(graph.clone()));
                        self.views
                            .graph
                            .update(cx, |view, cx| view.set_graph(graph, cx));
                    }
                }
                Snapshot::Commits(commits) => {
                    if newer(
                        &mut self.commits_shown,
                        commits.generation,
                        "commits",
                        &commits.span,
                    ) {
                        self.views
                            .graph
                            .update(cx, |view, cx| view.set_commits(commits, cx));
                    }
                }
                Snapshot::Commit(commit) => {
                    if newer(
                        &mut self.commit_shown,
                        commit.generation,
                        "commit",
                        &commit.span,
                    ) {
                        self.views
                            .status
                            .update(cx, |view, cx| view.set_commit(&commit, cx));
                        self.views
                            .details
                            .update(cx, |view, cx| view.set_commit(commit, cx));
                    }
                }
                // One answer to each question, so none is stale.
                Snapshot::Rebase(range) => {
                    self.views
                        .rebase
                        .update(cx, |view, cx| view.set_range(&range, window, cx));
                }
                Snapshot::Diff(diff) => {
                    if not_older(&mut self.diff_shown, diff.generation) {
                        self.views
                            .diff
                            .update(cx, |view, cx| view.set_diff(diff, cx));
                    }
                }
                Snapshot::Tokens(tokens) => {
                    self.views.tokens.update(cx, |shown, cx| {
                        *shown = Some(tokens);
                        cx.notify();
                    });
                }
                Snapshot::HeadMoves(moves) => {
                    if newer(
                        &mut self.head_moves_shown,
                        moves.generation,
                        "head_moves",
                        &moves.span,
                    ) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_head_moves(moves, cx));
                    }
                }
                Snapshot::Submodules(list) => {
                    if newer(
                        &mut self.submodules_shown,
                        list.generation,
                        "submodules",
                        &list.span,
                    ) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_submodules(list, cx));
                    }
                }
                Snapshot::UntrackedIn(list) => {
                    if newer(
                        &mut self.untracked_in_shown,
                        list.generation,
                        "untracked_in",
                        &list.span,
                    ) {
                        self.views
                            .status
                            .update(cx, |view, cx| view.set_untracked_in(list, cx));
                    }
                }
                Snapshot::Conflict(conflict) => {
                    if not_older(&mut self.conflict_shown, conflict.generation) {
                        self.views
                            .conflict
                            .update(cx, |view, cx| view.set_conflict(conflict, window, cx));
                    }
                }
                Snapshot::Search(search) => {
                    if not_older(&mut self.search_shown, search.generation) {
                        self.views
                            .graph
                            .update(cx, |view, cx| view.set_search(search, cx));
                    }
                }
                Snapshot::FileHistory(history) => {
                    if not_older(&mut self.history_shown, history.generation) {
                        self.views
                            .history
                            .update(cx, |view, cx| view.set_history(history, cx));
                    }
                }
                Snapshot::Blame(blame) => {
                    if not_older(&mut self.blame_shown, blame.generation) {
                        self.views
                            .blame
                            .update(cx, |view, cx| view.set_blame(blame, cx));
                    }
                }
                Snapshot::Comparison(comparison) => {
                    if newer(
                        &mut self.comparison_shown,
                        comparison.generation,
                        "comparison",
                        &comparison.span,
                    ) {
                        // Each takes only the answer to what it asked.
                        (self.views.review)
                            .update(cx, |view, cx| view.set_comparison(&comparison, cx));
                        (self.views.new_pull)
                            .update(cx, |view, cx| view.set_comparison(&comparison, cx));
                        self.views
                            .compare
                            .update(cx, |view, cx| view.set_comparison(comparison, cx));
                    }
                }
                Snapshot::Quit => {
                    let tab = self.views.tab;
                    self.views
                        .quit
                        .update(cx, |view, cx| view.service_quit(tab, cx));
                }
                Snapshot::Untracked(untracked) => {
                    if newer(
                        &mut self.untracked_shown,
                        untracked.generation,
                        "untracked",
                        &untracked.span,
                    ) {
                        self.views
                            .repo
                            .update(cx, |repo, cx| repo.set_untracked(untracked.clone(), cx));
                        self.views
                            .status
                            .update(cx, |view, cx| view.set_untracked(untracked, cx));
                    }
                }
            }
        }
    }
}

/// Records `generation` as shown and returns true, unless it is no newer than `shown`.
fn newer(
    shown: &mut Option<Generation>,
    generation: Generation,
    slot: &str,
    span: &tracing::Span,
) -> bool {
    if shown.is_some_and(|shown| shown >= generation) {
        tracing::debug!(parent: span, slot, generation = generation.get(), "stale snapshot dropped");
        return false;
    }
    #[cfg(feature = "measure")]
    if shown.is_none()
        && let Some(slot) = cairn_budget::probe::Slot::from_name(slot)
    {
        crate::measure::mark(cairn_budget::probe::Mark::Drained(slot));
    }
    *shown = Some(generation);
    true
}

/// Like [`newer`], for a Slot that publishes one generation more than once: an equal one is
/// newer too.
fn not_older(shown: &mut Option<Generation>, generation: Generation) -> bool {
    if shown.is_some_and(|shown| shown > generation) {
        tracing::debug!(generation = generation.get(), "stale snapshot dropped");
        return false;
    }
    *shown = Some(generation);
    true
}
