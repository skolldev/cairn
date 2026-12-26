//! The Repo service itself: each Intent to the Jobs that answer it.

use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cairn_write::StartGate;

use crate::auto_fetch::AutoFetch;
use crate::credentials::without_credentials;
use crate::jobs::{Jobs, Network, Next, Writes};
use crate::outbox::Pending;
use crate::reads::Shown;
use crate::scheduler::{JobQueue, Lane, Qos, Slot};
use crate::tokens::{self, Accounts};
use crate::{
    Intent, JobKind, LocalWrite, Outbox, Reads, Refresh, Snapshot, SwitchTarget, Tokens,
    ahead_behind, fallback, graph, narrow, network, stash, watch,
};

/// Interactive lane workers. Enough for the Read Jobs one click or one `git switch` starts to
/// run side by side: Refs, Staged, Unstaged, Untracked, State and the diff shown (#54).
const INTERACTIVE_THREADS: usize = 6;
/// Background lane workers: one each for the graph, the counts, a search, a file's history and a
/// blame, so that none of them waits seconds for another.
const BACKGROUND_THREADS: usize = 5;

/// The Repo service for one window. Dropping it stops its threads and drops queued Read Jobs.
///
/// Dropping it stops every Network Job and waits for every queued Local write Job to
/// finish, because those are never stopped, unless a Force quit has given up on them.
pub struct RepoService {
    /// Watches the open repository.
    watching: watch::Watching,
    /// Queues automatic fetches, so it stops before the Network queue does.
    auto_fetch: AutoFetch,
    // Declared before the lane so they drop first: a finishing Job still submits its
    // refresh to the lane.
    writes: JobQueue,
    /// Queues Local write Jobs, from an Intent or from the end of the Job before.
    write_jobs: Writes,
    network: JobQueue,
    /// Queues Network Jobs, and finds those that haven't ended.
    network_jobs: Network,
    /// Lists and removes the accounts with a token.
    accounts: JobQueue,
    reads: Arc<Reads>,
    // Dropping a lane joins its threads. Kept as fields for that, not read.
    _interactive: Lane,
    _background: Lane,
    jobs: Jobs,
}

impl RepoService {
    /// Starts the service. `wake` is called from a service thread when Snapshots become
    /// ready to drain, at most once until the next [`drain`](Self::drain).
    ///
    /// It has no tokens: only the user's own credential helpers let git in, and
    /// [`Intent::AddToken`] fails.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self::start_inner(wake, None)
    }

    /// Like [`start`](Self::start), with a place to keep tokens, which every Network Job offers
    /// git. Neither the keyring nor the file is touched before a Job or an Intent needs it, and
    /// never on this thread.
    pub fn start_with_tokens(wake: impl Fn() + Send + Sync + 'static, tokens: Tokens) -> Self {
        Self::start_inner(wake, Some(tokens))
    }

    fn start_inner(wake: impl Fn() + Send + Sync + 'static, tokens: Option<Tokens>) -> Self {
        let interactive = Lane::new("interactive", INTERACTIVE_THREADS, Qos::UserInitiated);
        let background = Lane::new("background", BACKGROUND_THREADS, Qos::Utility);
        let outbox = Arc::new(Outbox {
            pending: Mutex::new(Pending::default()),
            wake: Box::new(wake),
        });
        let reads = Arc::new(Reads {
            refs_slot: Slot::new("refs", &interactive),
            staged_slot: Slot::new("staged", &interactive),
            unstaged_slot: Slot::new("unstaged", &interactive),
            untracked_slot: Slot::new("untracked", &interactive),
            untracked_in_slot: Slot::new("untracked_in", &interactive),
            // The window keeps both up to date for whenever they are looked at.
            head_moves_slot: Slot::new("head_moves", &background),
            submodules_slot: Slot::new("submodules", &background),
            submodule_paths: Arc::default(),
            state_slot: Slot::new("state", &interactive),
            commits_slot: Slot::new("commits", &interactive),
            commit_slot: Slot::new("commit", &interactive),
            diff_slot: Slot::new("diff", &interactive),
            rebase_slot: Slot::new("rebase", &interactive),
            conflict_slot: Slot::new("conflict", &interactive),
            comparison_slot: Slot::new("comparison", &interactive),
            search_slot: Slot::new("search", &background),
            file_history_slot: Slot::new("file_history", &background),
            blame_slot: Slot::new("blame", &background),
            last_history: Arc::default(),
            last_blame: Arc::default(),
            grapher: graph::Grapher::new(&background, outbox.clone()),
            shown: Mutex::new(Shown::default()),
            unstaged_narrowed: Arc::new(narrow::Narrowed::new()),
            untracked_narrowed: Arc::new(narrow::Narrowed::new()),
            counter: ahead_behind::Counter::new(&background, outbox.clone()),
            outbox,
            open: Mutex::new(None),
            read_mode: Mutex::new(Arc::new(fallback::ReadMode::default())),
        });
        let jobs = Jobs {
            next: Arc::new(AtomicU64::new(1)),
            reads: reads.clone(),
            quitting: Arc::new(Mutex::new(false)),
        };
        let writes = JobQueue::new("local-write");
        let write_jobs = Writes {
            queue: writes.handle(),
            gate: StartGate::new(),
            jobs: jobs.clone(),
        };
        let network = JobQueue::new("network");
        let network_jobs = Network {
            queue: network.handle(),
            unended: Arc::default(),
            writes: write_jobs.clone(),
            accounts: Arc::new(Accounts::new(tokens, reads.outbox.clone())),
            refused: Arc::default(),
        };
        let timed = network_jobs.clone();
        Self {
            watching: watch::Watching::default(),
            auto_fetch: AutoFetch::new(move || timed.fetch_if_idle()),
            write_jobs,
            writes,
            network,
            network_jobs,
            accounts: JobQueue::new("tokens"),
            reads,
            _interactive: interactive,
            _background: background,
            jobs,
        }
    }

    pub fn send(&self, intent: Intent) {
        let mut quitting = self.jobs.quitting.lock().unwrap();
        match intent {
            Intent::Quit => {
                let _span = tracing::info_span!("intent", kind = "quit").entered();
                if self.wind_down_once(&mut quitting) {
                    self.publish_quit_once_queues_drain();
                }
            }
            Intent::ForceQuit => {
                let _span = tracing::info_span!("intent", kind = "force_quit").entered();
                self.wind_down_once(&mut quitting);
                self.writes.abandon();
                self.network.abandon();
                self.accounts.abandon();
                // After the queues, so that nothing is left to start, and before the Quit, so
                // that a Job taken off the queue just now can't start git as the app exits.
                self.write_jobs.gate.close();
                self.reads.outbox.publish_quit();
            }
            Intent::Open(_) if *quitting => {
                tracing::debug!("quitting; open ignored");
            }
            Intent::Open(path) => {
                let span = tracing::info_span!("intent", kind = "open", path = %path.display());
                let _entered = span.enter();
                {
                    let mut open = self.reads.open.lock().unwrap();
                    *open = Some(path.clone());
                    // Another repository, or another try.
                    self.network_jobs.refused.store(false, Ordering::Release);
                }
                self.auto_fetch.restart();
                *self.reads.read_mode.lock().unwrap() = Arc::new(fallback::ReadMode::default());
                self.reads.opened(&path);
                self.watch(&path, &span);
            }
            Intent::Switch(branch) => {
                let span = tracing::info_span!("intent", kind = "switch", branch = %branch);
                self.write_jobs.queue_switch(branch, span, None);
            }
            Intent::StashAndSwitch { to, untracked } => {
                let span = tracing::info_span!(
                    "intent",
                    kind = "stash_and_switch",
                    to = ?to,
                    untracked
                );
                let switch_span = span.clone();
                let next: Next = Box::new(move |writes, stash| match to {
                    SwitchTarget::Branch(branch) => {
                        writes.queue_switch(branch, switch_span, Some(stash))
                    }
                    SwitchTarget::Remote(remote) => {
                        writes.queue_switch_to_remote(remote, switch_span, Some(stash))
                    }
                    SwitchTarget::Detached(id) => {
                        writes.queue_write(LocalWrite::SwitchDetached(id), switch_span, Some(stash))
                    }
                    SwitchTarget::New { name, at } => writes.queue_write(
                        LocalWrite::CreateBranch {
                            name,
                            at,
                            switch: true,
                        },
                        switch_span,
                        Some(stash),
                    ),
                });
                self.write_jobs.queue(
                    JobKind::Stash { untracked },
                    span,
                    None,
                    move |workdir, gate, output| stash::stash(workdir, untracked, gate, output),
                    Refresh::RefsAndStatus,
                    Some(next),
                );
            }
            Intent::SwitchToRemote(remote) => {
                let span =
                    tracing::info_span!("intent", kind = "switch_to_remote", remote = %remote);
                self.write_jobs.queue_switch_to_remote(remote, span, None);
            }
            Intent::ShowCounts(branches) => {
                let _span =
                    tracing::info_span!("intent", kind = "show_counts", branches = branches.len())
                        .entered();
                self.reads.counter.show(branches);
            }
            Intent::Fetch => {
                let span = tracing::info_span!("intent", kind = "fetch");
                self.fetched_by_user();
                self.network_jobs.queue_fetch(span, false);
            }
            Intent::AutoFetch(every) => {
                let _span =
                    tracing::info_span!("intent", kind = "auto_fetch", every = ?every).entered();
                self.auto_fetch.set(every);
            }
            Intent::Push(request) => {
                let span = tracing::info_span!("intent", kind = "push");
                let kind = JobKind::Push(request.clone());
                if let Some((job, workdir)) = self.jobs.new_job(kind, span, None) {
                    self.network_jobs.push(
                        job,
                        workdir,
                        move |transfer| network::push(transfer, &request),
                        None,
                    );
                }
            }
            Intent::Pull(mode) => {
                let span = tracing::info_span!("intent", kind = "pull", mode = ?mode);
                self.fetched_by_user();
                self.network_jobs.queue_pull(mode, span);
            }
            Intent::FetchPull(pull) => {
                let span = tracing::info_span!("intent", kind = "fetch_pull", number = pull.number);
                let kind = JobKind::FetchPull(pull.clone());
                if let Some((job, workdir)) = self.jobs.new_job(kind, span, None) {
                    self.network_jobs.push(
                        job,
                        workdir,
                        move |transfer| network::fetch_pull(transfer, &pull),
                        None,
                    );
                }
            }
            // These need no open repository, whose absence keeps every other Job from starting
            // once a Quit has begun.
            Intent::Clone { .. }
            | Intent::Init(_)
            | Intent::ShowTokens
            | Intent::AddToken { .. }
            | Intent::RemoveToken(_)
                if *quitting =>
            {
                tracing::debug!("quitting; ignored");
            }
            Intent::Clone { url, into } => {
                // Without the URL, which can hold a password.
                let span = tracing::info_span!("intent", kind = "clone");
                let kind = JobKind::Clone {
                    url: without_credentials(&url),
                    into: into.clone(),
                };
                self.network_jobs.push(
                    self.jobs.publisher(kind, span, into.clone()),
                    network::existing_parent(&into),
                    move |transfer| network::clone(transfer, &url, &into),
                    None,
                );
            }
            Intent::Init(path) => {
                let span = tracing::info_span!("intent", kind = "init", path = %path.display());
                self.write_jobs.queue_init(path, span);
            }
            Intent::ShowTokens => {
                let accounts = self.network_jobs.accounts.clone();
                self.accounts.push(move || accounts.publish(None));
            }
            Intent::RemoveToken(account) => {
                let accounts = self.network_jobs.accounts.clone();
                self.accounts.push(move || accounts.remove(&account));
            }
            Intent::AddToken {
                url,
                username,
                token,
            } => {
                let span = tracing::info_span!("intent", kind = "add_token");
                let kind = JobKind::AddToken {
                    url: without_credentials(&url),
                };
                // The open repository's config, such as a proxy, counts for its remotes.
                let open = self.reads.open.lock().unwrap().clone();
                self.network_jobs.push(
                    self.jobs
                        .publisher(kind, span, open.clone().unwrap_or_default()),
                    open.unwrap_or_else(|| self.network_jobs.accounts.directory()),
                    move |transfer| tokens::add(transfer, &url, username.as_deref(), &token),
                    None,
                );
            }
            Intent::Write(write) => {
                // Names only the kind: a commit message or a path is the user's own.
                let span = tracing::info_span!("intent", kind = "write");
                self.write_jobs.queue_write(write, span, None);
            }
            Intent::WriteIfStill { seen, write } => {
                let span = tracing::info_span!("intent", kind = "write_if_still");
                self.write_jobs.queue_write_if_still(seen, write, span);
            }
            Intent::ShowGraph(options) => {
                let span = tracing::info_span!("intent", kind = "show_graph", options = ?options);
                self.reads.show_graph(options, &span);
            }
            Intent::ShowCommits(ids) => {
                let span =
                    tracing::debug_span!("intent", kind = "show_commits", commits = ids.len());
                self.reads.show_commits(ids, &span);
            }
            Intent::ShowCommit(id) => {
                let span = tracing::info_span!("intent", kind = "show_commit", commit = %id);
                self.reads.show_commit(id, &span);
            }
            Intent::ShowDiff(request) => {
                let span = tracing::info_span!("intent", kind = "show_diff");
                self.reads.show_diff(request, &span);
            }
            Intent::ShowRebase(from) => {
                let span = tracing::info_span!("intent", kind = "show_rebase");
                self.reads.show_rebase(from, &span);
            }
            Intent::ShowUntrackedIn(directories) => {
                let span = tracing::info_span!("intent", kind = "show_untracked_in");
                self.reads.show_untracked_in(directories, &span);
            }
            Intent::ShowHeadMoves(most) => {
                let span = tracing::info_span!("intent", kind = "show_head_moves");
                self.reads.show_head_moves(most, &span);
            }
            Intent::ShowSubmodules(show) => {
                let span = tracing::info_span!("intent", kind = "show_submodules");
                self.reads.show_submodules(show, &span);
            }
            Intent::UpdateSubmodules { paths, recursive } => {
                let span = tracing::info_span!("intent", kind = "update_submodules");
                let kind = JobKind::UpdateSubmodules {
                    paths: paths.clone(),
                    recursive,
                };
                if let Some((job, workdir)) = self.jobs.new_job(kind, span, None) {
                    self.network_jobs.push(
                        job,
                        workdir,
                        move |transfer| network::update_submodules(transfer, &paths, recursive),
                        None,
                    );
                }
            }
            Intent::ShowFileHistory(request) => {
                let span = tracing::info_span!("intent", kind = "show_file_history");
                self.reads.show_file_history(request, &span);
            }
            Intent::ShowBlame(request) => {
                let span = tracing::info_span!("intent", kind = "show_blame");
                self.reads.show_blame(request, &span);
            }
            Intent::ShowComparison(comparison) => {
                let span = tracing::info_span!("intent", kind = "show_comparison");
                self.reads.show_comparison(comparison, &span);
            }
            Intent::ShowConflict(path) => {
                let span = tracing::info_span!("intent", kind = "show_conflict");
                self.reads.show_conflict(path, &span);
            }
            Intent::Search(query) => {
                let span = tracing::info_span!("intent", kind = "search");
                self.reads.search(query, &span);
            }
            Intent::Recheck => {
                // Nothing tells Cairn of changes there, so looking again is all there is.
                if self.watching.failed() {
                    let open = self.reads.open.lock().unwrap().clone();
                    if let Some(path) = open {
                        let span =
                            tracing::info_span!("intent", kind = "recheck", path = %path.display());
                        self.watch(&path, &span);
                    }
                }
                self.reads.recheck();
            }
            Intent::Stop(id) => {
                let _span = tracing::info_span!("intent", kind = "stop", job = id.0).entered();
                let job = self.network_jobs.unended.lock().unwrap().get(&id).cloned();
                match job {
                    Some(job) => job.stop(&self.network_jobs.unended),
                    None => tracing::debug!("not a running or queued Network Job; nothing to stop"),
                }
            }
        }
    }

    /// Watches the repository at `path` and reads all of it.
    fn watch(&self, path: &Path, span: &tracing::Span) {
        let (opened, span) = (path.to_path_buf(), span.clone());
        self.watching.start(path, &self.reads, move |reads| {
            reads.first(&opened, &span);
        });
    }

    /// The user fetches now, so an automatic fetch can wait, and one that wasn't let in before may
    /// have another try after this.
    fn fetched_by_user(&self) {
        self.network_jobs.refused.store(false, Ordering::Release);
        self.auto_fetch.restart();
    }

    /// What the first Quit or Force quit does: nothing new reads, refreshes or starts from
    /// here on, and only Local write Jobs keep running. Returns whether this was the first.
    pub(crate) fn wind_down_once(&self, quitting: &mut bool) -> bool {
        if std::mem::replace(quitting, true) {
            return false;
        }
        self.watching.stop();
        self.auto_fetch.close();
        self.reads.close();
        self.stop_network_jobs();
        true
    }

    /// Queues a marker behind the last Job of each queue. New Jobs can't follow them, so
    /// the last marker to run means every queue has drained. Waiting for the Network queue too
    /// gives a stopped git its time to remove its lock files, and a stopped clone's directory.
    pub(crate) fn publish_quit_once_queues_drain(&self) {
        let queues = [&self.writes, &self.network, &self.accounts];
        let remaining = Arc::new(AtomicUsize::new(queues.len()));
        for queue in queues {
            let remaining = remaining.clone();
            let outbox = self.reads.outbox.clone();
            queue.push(move || {
                if remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                    outbox.publish_quit();
                }
            });
        }
    }

    pub(crate) fn stop_network_jobs(&self) {
        let jobs: Vec<_> = self
            .network_jobs
            .unended
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for job in jobs {
            job.stop(&self.network_jobs.unended);
        }
    }

    /// Takes the Snapshots published since the last drain: the newest one per Slot, then
    /// the newest one per Job, in Job order, then the Quit, which follows every Job.
    pub fn drain(&self) -> Vec<Snapshot> {
        let mut pending = self.reads.outbox.pending.lock().unwrap();
        let reads = [
            pending.refs.take().map(Snapshot::Refs),
            pending.staged.take().map(Snapshot::Staged),
            pending.unstaged.take().map(Snapshot::Unstaged),
            pending.untracked.take().map(Snapshot::Untracked),
            pending.untracked_in.take().map(Snapshot::UntrackedIn),
            pending.head_moves.take().map(Snapshot::HeadMoves),
            pending.submodules.take().map(Snapshot::Submodules),
            pending.counts.take().map(Snapshot::Counts),
            pending.state.take().map(Snapshot::State),
            pending.graph.take().map(Snapshot::Graph),
            pending.commits.take().map(Snapshot::Commits),
            pending.commit.take().map(Snapshot::Commit),
            pending.diff.take().map(Snapshot::Diff),
            pending.rebase.take().map(Snapshot::Rebase),
            pending.conflict.take().map(Snapshot::Conflict),
            pending.search.take().map(Snapshot::Search),
            pending.file_history.take().map(Snapshot::FileHistory),
            pending.blame.take().map(Snapshot::Blame),
            pending.comparison.take().map(Snapshot::Comparison),
        ];
        let tokens = pending.tokens.take().map(Snapshot::Tokens);
        let jobs = std::mem::take(&mut pending.jobs);
        let quit = std::mem::take(&mut pending.quit).then_some(Snapshot::Quit);
        reads
            .into_iter()
            .flatten()
            .chain(tokens)
            .chain(jobs.into_values().map(Snapshot::Job))
            .chain(quit)
            .collect()
    }
}

impl Drop for RepoService {
    /// Stops every Network Job, so that dropping the Network queue doesn't wait on the
    /// network. The fields then drop in order.
    fn drop(&mut self) {
        // Before anything it refreshes is dropped.
        self.watching.stop();
        self.auto_fetch.end();
        self.stop_network_jobs();
        // Dropping a lane waits for what runs in it: a walk that takes seconds, or a git that
        // waits on a slow disk or a filter.
        self.reads.drop_jobs();
    }
}
