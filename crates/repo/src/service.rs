//! The Repo service itself: each Intent to the Jobs that answer it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use cairn_write::{StartGate, Stop};

use crate::jobs::{Jobs, NetworkJob, Next, Phase, Writes};
use crate::outbox::Pending;
use crate::queries::read_history;
use crate::reads::{Asked, Shown};
use crate::scheduler::{JobQueue, Lane, Qos, Running, Slot};
use crate::{
    Intent, JobId, JobKind, JobState, LocalWrite, Oid, Outbox, Reads, Refresh, Snapshot,
    SwitchTarget, ahead_behind, fallback, graph, narrow, network, stash, watch,
};

/// Interactive lane workers. Enough for the Read Jobs one click or one `git switch` starts to
/// run side by side: Refs, Staged, Unstaged, Untracked, State and the diff shown (#54).
const INTERACTIVE_THREADS: usize = 6;
/// Background lane workers: one each for the graph, the counts and a search, so that none of
/// them waits seconds for another.
const BACKGROUND_THREADS: usize = 3;

/// The Repo service for one window. Dropping it stops its threads and drops queued Read Jobs.
///
/// Dropping it stops every Network Job and waits for every queued Local write Job to
/// finish, because those are never stopped, unless a Force quit has given up on them.
pub struct RepoService {
    /// Watches the open repository. Declared first so it stops before anything it
    /// refreshes is dropped.
    watcher: Mutex<Option<watch::Watcher>>,
    // Declared before the lane so they drop first: a finishing Job still submits its
    // refresh to the lane.
    writes: JobQueue,
    /// Queues Local write Jobs, from an Intent or from the end of the Job before.
    write_jobs: Writes,
    network: JobQueue,
    /// Network Jobs that haven't ended, so a Stop Intent can reach them.
    network_jobs: Arc<Mutex<BTreeMap<JobId, Arc<NetworkJob>>>>,
    reads: Arc<Reads>,
    // Dropping a lane joins its threads. Kept as fields for that, not read.
    _interactive: Lane,
    _background: Lane,
    jobs: Jobs,
}

impl RepoService {
    /// Starts the service. `wake` is called from a service thread when Snapshots become
    /// ready to drain, at most once until the next [`drain`](Self::drain).
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Self {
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
            state_slot: Slot::new("state", &interactive),
            commits_slot: Slot::new("commits", &interactive),
            commit_slot: Slot::new("commit", &interactive),
            diff_slot: Slot::new("diff", &interactive),
            history_slot: Slot::new("history", &background),
            search_slot: Slot::new("search", &background),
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
        Self {
            watcher: Mutex::new(None),
            write_jobs: Writes {
                queue: writes.handle(),
                gate: StartGate::new(),
                jobs: jobs.clone(),
            },
            writes,
            network: JobQueue::new("network"),
            network_jobs: Arc::default(),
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
                *self.reads.open.lock().unwrap() = Some(path.clone());
                *self.reads.read_mode.lock().unwrap() = Arc::new(fallback::ReadMode::default());
                // Watching starts before the first read, so no change falls between them.
                // The old watcher stops here; its late events are for a repository that is
                // no longer open, which `refresh_if_open` ignores.
                let watcher = watch::start(&path, Arc::downgrade(&self.reads));
                *self.watcher.lock().unwrap() = watcher;
                self.reads.opened(&path);
                self.reads.refresh(
                    &path,
                    Asked {
                        running: Running::Supersede,
                        cause: "open",
                        span: &span,
                    },
                );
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
                self.network_job(JobKind::Fetch, span, network::fetch, None);
            }
            Intent::Push(request) => {
                let span = tracing::info_span!("intent", kind = "push");
                self.network_job(
                    JobKind::Push(request.clone()),
                    span,
                    move |workdir, stop, output| network::push(workdir, &request, stop, output),
                    None,
                );
            }
            Intent::Pull(mode) => {
                let span = tracing::info_span!("intent", kind = "pull", mode = ?mode);
                let write_span = span.clone();
                self.network_job(
                    JobKind::PullFetch,
                    span,
                    network::fetch_upstream,
                    Some(Box::new(move |writes, fetch| {
                        writes.queue_write(
                            LocalWrite::IntegrateUpstream(mode),
                            write_span,
                            Some(fetch),
                        );
                    })),
                );
            }
            Intent::Clone { .. } | Intent::Init(_) => {
                tracing::warn!("cloning and init aren't built yet");
            }
            Intent::Write(write) => {
                // Names only the kind: a commit message or a path is the user's own.
                let span = tracing::info_span!("intent", kind = "write");
                self.write_jobs.queue_write(write, span, None);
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
            Intent::Search(query) => {
                let span = tracing::info_span!("intent", kind = "search");
                self.reads.search(query, &span);
            }
            Intent::Recheck => self.reads.recheck(),
            Intent::Stop(id) => {
                let _span = tracing::info_span!("intent", kind = "stop", job = id.0).entered();
                let job = self.network_jobs.lock().unwrap().get(&id).cloned();
                match job {
                    Some(job) => job.stop(&self.network_jobs),
                    None => tracing::debug!("not a running or queued Network Job; nothing to stop"),
                }
            }
        }
    }

    /// What the first Quit or Force quit does: nothing new reads, refreshes or starts from
    /// here on, and only Local write Jobs keep running. Returns whether this was the first.
    pub(crate) fn wind_down_once(&self, quitting: &mut bool) -> bool {
        if std::mem::replace(quitting, true) {
            return false;
        }
        *self.watcher.lock().unwrap() = None;
        self.reads.close();
        self.stop_network_jobs();
        true
    }

    /// Queues a marker behind the last Job of each queue. New Jobs can't follow them, so
    /// the second marker to run means both queues have drained. Waiting for the Network
    /// queue too gives a stopped git its time to remove its lock files.
    pub(crate) fn publish_quit_once_queues_drain(&self) {
        let remaining = Arc::new(AtomicUsize::new(2));
        for queue in [&self.writes, &self.network] {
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
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        for job in jobs {
            job.stop(&self.network_jobs);
        }
    }

    /// Walks the open repository's history from all refs and HEAD, in the order of `git
    /// rev-list --topo-order --date-order --all`, as a Read Job in the Background lane: through
    /// gix when the repository has a commit-graph and `git rev-list` when it doesn't. gix may
    /// order commits of equal date differently from git.
    ///
    /// The answer comes back on the returned channel rather than as a Snapshot, until the
    /// graph Snapshot replaces this in Phase 2 (ADR 0006). Nothing starts a walk yet. The
    /// channel closes without an answer if the walk is Superseded by another walk or an
    /// Open, or dropped by a Quit.
    pub fn walk_history(&self) -> mpsc::Receiver<Result<Vec<Oid>, String>> {
        let (answer, answered) = mpsc::channel();
        // Held across the submit, as `Reads::close` requires.
        let open = self.reads.open.lock().unwrap();
        let Some(path) = open.clone() else {
            let _ = answer.send(Err("no repository is open".to_owned()));
            return answered;
        };
        let mode = self.reads.read_mode.lock().unwrap().clone();
        let span = tracing::info_span!("walk_history", path = %path.display());
        let _entered = span.enter();
        self.reads
            .history_slot
            .submit(Running::Supersede, "walk_history", move |job| {
                let walked = read_history(&path, job, &mode);
                if job.is_current() {
                    let _ = answer.send(walked);
                } else {
                    tracing::debug!("superseded while running; result dropped");
                }
            });
        answered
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
            pending.counts.take().map(Snapshot::Counts),
            pending.state.take().map(Snapshot::State),
            pending.graph.take().map(Snapshot::Graph),
            pending.commits.take().map(Snapshot::Commits),
            pending.commit.take().map(Snapshot::Commit),
            pending.diff.take().map(Snapshot::Diff),
            pending.search.take().map(Snapshot::Search),
        ];
        let jobs = std::mem::take(&mut pending.jobs);
        let quit = std::mem::take(&mut pending.quit).then_some(Snapshot::Quit);
        reads
            .into_iter()
            .flatten()
            .chain(jobs.into_values().map(Snapshot::Job))
            .chain(quit)
            .collect()
    }

    /// Queues a Network Job that runs `run` in the open repository, publishing its state
    /// and live output, and then refreshes refs whatever the outcome, a stop included.
    /// `run` gets the Stop that a Stop Intent uses. A Job stopped while queued never runs,
    /// so it changes nothing and isn't refreshed. If it succeeds, `next` queues the Local
    /// write Job that follows it, before its outcome is published.
    pub(crate) fn network_job(
        &self,
        kind: JobKind,
        span: tracing::Span,
        run: impl FnOnce(&Path, &Stop, &mut dyn FnMut(&[u8])) -> JobState + Send + 'static,
        next: Option<Next>,
    ) {
        let Some((publisher, workdir)) = self.jobs.new_job(kind, span, None) else {
            return;
        };
        // Queued is published before a Stop Intent can find the Job, so that a stop's
        // Snapshot always comes after it.
        publisher.publish(JobState::Queued, "");
        let id = publisher.id;
        let job = Arc::new(NetworkJob {
            publisher,
            stop: Stop::new(),
            phase: Mutex::new(Phase::Queued),
        });
        self.network_jobs.lock().unwrap().insert(id, job.clone());
        let reads = self.reads.clone();
        let network_jobs = self.network_jobs.clone();
        let writes = self.write_jobs.clone();
        self.network.push(move || {
            let publisher = &job.publisher;
            let _entered =
                tracing::info_span!(parent: &publisher.span, "network_job", id = id.0).entered();
            {
                let mut phase = job.phase.lock().unwrap();
                if *phase == Phase::Ended {
                    tracing::debug!("stopped while queued; never started");
                    return;
                }
                *phase = Phase::Running;
                publisher.publish(JobState::Running, "");
            }
            let (state, output) = publisher.run(|output| run(&workdir, &job.stop, output));
            reads.refresh_if_open(&workdir, Refresh::Refs, &publisher.span);
            *job.phase.lock().unwrap() = Phase::Ended;
            if let (Some(next), JobState::Done(Ok(()))) = (next, &state) {
                writes.jobs.start_next(&workdir, || next(&writes, id));
            }
            network_jobs.lock().unwrap().remove(&id);
            publisher.publish(state, &output);
        });
    }
}

impl Drop for RepoService {
    /// Stops every Network Job, so that dropping the Network queue doesn't wait on the
    /// network. The fields then drop in order.
    fn drop(&mut self) {
        self.stop_network_jobs();
        // A walk can take seconds, and dropping the Background lane waits for it.
        self.reads.history_slot.drop_jobs();
        // So can a count, on a large repository.
        self.reads.counter.drop_jobs();
        self.reads.grapher.drop_jobs();
        self.reads.search_slot.drop_jobs();
    }
}
