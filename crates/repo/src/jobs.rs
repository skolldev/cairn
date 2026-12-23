//! Running Local write Jobs and Network Jobs, and publishing how they go.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cairn_write::{StartGate, Stop};

use crate::credentials::{hide, hide_live};
use crate::network::{self, Ended, Transfer};
use crate::scheduler::QueueHandle;
use crate::tokens::Accounts;
use crate::writes::Write;
use crate::writes::undo::Undoable;
use crate::{
    JobId, JobKind, JobSnapshot, JobState, LocalWrite, Outbox, PullMode, Reads, RefName, Refresh,
    Seen, Undo, switch,
};

/// What every new Job needs, shared with Jobs that start a Job of their own.
#[derive(Clone)]
pub(crate) struct Jobs {
    pub(crate) next: Arc<AtomicU64>,
    pub(crate) reads: Arc<Reads>,
    /// Whether a Quit or a Force quit has begun. Held for the whole of each Intent, and while
    /// a Job starts the Job that follows it, so no Job can be queued behind the markers a
    /// Quit waits for.
    pub(crate) quitting: Arc<Mutex<bool>>,
}

/// Queues Local write Jobs: from an Intent, or from the end of the Job before.
#[derive(Clone)]
pub(crate) struct Writes {
    pub(crate) queue: QueueHandle,
    /// Every Local write Job's git passes through this. A Force quit closes it.
    pub(crate) gate: StartGate,
    pub(crate) jobs: Jobs,
}

/// The second Job of an Intent made of two: given the Job that succeeded, it queues the next
/// one in the same repository.
pub(crate) type Next = Box<dyn FnOnce(&Writes, JobId) + Send>;

impl Jobs {
    /// A publisher for a new Job in the open repository, or `None` after publishing that
    /// no repository is open. `follows` is the Job whose success started this one.
    pub(crate) fn new_job(
        &self,
        kind: JobKind,
        span: tracing::Span,
        follows: Option<JobId>,
    ) -> Option<(JobPublisher, PathBuf)> {
        let workdir = self.reads.open.lock().unwrap().clone();
        let job = JobPublisher {
            follows,
            ..self.publisher(kind, span, workdir.clone().unwrap_or_default())
        };
        match workdir {
            Some(workdir) => Some((job, workdir)),
            None => {
                job.publish(JobState::Done(Err("no repository is open".to_owned())), "");
                None
            }
        }
    }

    /// A publisher for a new Job that needs no open repository. `workdir` is the one it makes, if
    /// it does.
    pub(crate) fn publisher(
        &self,
        kind: JobKind,
        span: tracing::Span,
        workdir: PathBuf,
    ) -> JobPublisher {
        JobPublisher {
            id: JobId(self.next.fetch_add(1, Ordering::Relaxed)),
            kind,
            workdir,
            span,
            follows: None,
            automatic: false,
            outbox: self.reads.outbox.clone(),
        }
    }

    /// Runs `start`, which queues the second Job of an Intent made of two after the first
    /// succeeded in `workdir`, unless that repository is no longer open: another Open has
    /// named a different one, or a Quit or a Force quit has closed it. Decided under the
    /// lock each Intent holds, so a Quit either comes first and nothing starts, or comes
    /// after and waits for the Job `start` queues. Any queue's Job can call it.
    pub(crate) fn start_next(&self, workdir: &Path, start: impl FnOnce()) {
        let _intents = self.quitting.lock().unwrap();
        if self.reads.open.lock().unwrap().as_deref() != Some(workdir) {
            tracing::debug!("the repository is no longer open; the next Job doesn't start");
            return;
        }
        start();
    }
}

impl Writes {
    /// Queues a switch to `branch`, as the Switch Intent does or as the second Job of a
    /// Stash and switch.
    pub(crate) fn queue_switch(&self, branch: String, span: tracing::Span, follows: Option<JobId>) {
        let kind = JobKind::Switch {
            branch: branch.clone(),
        };
        self.queue_undoable(
            kind,
            span,
            follows,
            Some(Undoable::Switch {
                makes_branch: false,
            }),
            move |workdir, gate, output| switch::switch(workdir, &branch, gate, output),
            Refresh::RefsAndStatus,
        );
    }

    /// Queues a switch to the remote-tracking branch `remote`, as the SwitchToRemote Intent
    /// does or as the second Job of a Stash and switch.
    pub(crate) fn queue_switch_to_remote(
        &self,
        remote: RefName,
        span: tracing::Span,
        follows: Option<JobId>,
    ) {
        let kind = JobKind::SwitchToRemote {
            remote: remote.clone(),
        };
        self.queue_undoable(
            kind,
            span,
            follows,
            Some(Undoable::Switch {
                makes_branch: false,
            }),
            move |workdir, gate, output| switch::switch_to_remote(workdir, &remote, gate, output),
            Refresh::RefsAndStatus,
        );
    }

    /// Queues `write`, as the Write Intent does or as the second Job of a Stash and switch.
    pub(crate) fn queue_write(
        &self,
        write: LocalWrite,
        span: tracing::Span,
        follows: Option<JobId>,
    ) {
        self.queue_checked(Vec::new(), write, span, follows);
    }

    /// Queues `write` as the WriteIfStill Intent does.
    pub(crate) fn queue_write_if_still(
        &self,
        seen: Vec<Seen>,
        write: LocalWrite,
        span: tracing::Span,
    ) {
        self.queue_checked(seen, write, span, None);
    }

    fn queue_checked(
        &self,
        seen: Vec<Seen>,
        write: LocalWrite,
        span: tracing::Span,
        follows: Option<JobId>,
    ) {
        let refresh = write.refresh();
        let undoable = Undoable::of(write.plain());
        self.queue_undoable(
            JobKind::Write(write.shown()),
            span,
            follows,
            undoable,
            move |workdir, gate, output| {
                let mut run = Write {
                    workdir,
                    gate,
                    output,
                    autostash: false,
                };
                for seen in &seen {
                    seen.check(&run)?;
                }
                write.run(&mut run)
            },
            refresh,
        );
    }

    /// Queues the second Job of a Pull, after `fetch` fetched the upstream of `branch`. The user
    /// can have switched meanwhile, and the branch HEAD is on now isn't the one they pulled.
    pub(crate) fn queue_integrate(
        &self,
        mode: PullMode,
        branch: String,
        span: tracing::Span,
        fetch: JobId,
    ) {
        let write = LocalWrite::IntegrateUpstream(mode);
        let refresh = write.refresh();
        let undoable = Undoable::of(&write);
        self.queue_undoable(
            JobKind::Write(write.clone()),
            span,
            Some(fetch),
            undoable,
            move |workdir, gate, output| {
                let mut run = Write {
                    workdir,
                    gate,
                    output,
                    autostash: false,
                };
                let head = run.ask(["symbolic-ref", "--quiet", "HEAD"])?;
                let head = String::from_utf8_lossy(&head.stdout).trim_end().to_owned();
                if head != format!("refs/heads/{branch}") {
                    return Err(format!(
                        "HEAD left the branch {branch} while its upstream was fetched. \
                         Nothing was pulled."
                    ));
                }
                write.run(&mut run)
            },
            refresh,
        );
    }

    /// Queues the Init Intent's Job, which runs git beside the repository it makes.
    pub(crate) fn queue_init(&self, path: PathBuf, span: tracing::Span) {
        let job = self
            .jobs
            .publisher(JobKind::Init { path: path.clone() }, span, path.clone());
        self.push(
            job,
            network::existing_parent(&path),
            move |workdir, gate, output| {
                network::init(
                    &mut Write {
                        workdir,
                        gate,
                        output,
                        autostash: false,
                    },
                    &path,
                )
                .map(|()| None)
            },
            Refresh::RefsAndStatus,
            None,
        );
    }

    /// Queues a Local write Job that runs `run` in the open repository, publishing its
    /// state and live output, and then refreshes what it can change whatever the outcome. If it
    /// succeeds, `next` queues the Job that follows it, before its outcome is published.
    pub(crate) fn queue(
        &self,
        kind: JobKind,
        span: tracing::Span,
        follows: Option<JobId>,
        run: impl FnOnce(&Path, &StartGate, &mut dyn FnMut(&[u8])) -> Result<(), String>
        + Send
        + 'static,
        refresh: Refresh,
        next: Option<Next>,
    ) {
        let run = move |workdir: &Path, gate: &StartGate, output: &mut dyn FnMut(&[u8])| {
            run(workdir, gate, output).map(|()| None)
        };
        if let Some((job, workdir)) = self.jobs.new_job(kind, span, follows) {
            self.push(job, workdir, run, refresh, next);
        }
    }

    /// [`queue`](Self::queue) for a Job that may be taken back once it has succeeded.
    fn queue_undoable(
        &self,
        kind: JobKind,
        span: tracing::Span,
        follows: Option<JobId>,
        undoable: Option<Undoable>,
        run: impl FnOnce(&Path, &StartGate, &mut dyn FnMut(&[u8])) -> Result<(), String>
        + Send
        + 'static,
        refresh: Refresh,
    ) {
        let run = move |workdir: &Path, gate: &StartGate, output: &mut dyn FnMut(&[u8])| {
            let mut silent = |_: &[u8]| {};
            let asks = Write {
                workdir,
                gate,
                output: &mut silent,
                autostash: false,
            };
            let before = undoable.and_then(|undoable| undoable.before(&asks));
            run(workdir, gate, output)?;
            Ok(before.and_then(|before| before.after(&asks)))
        };
        if let Some((job, workdir)) = self.jobs.new_job(kind, span, follows) {
            self.push(job, workdir, run, refresh, None);
        }
    }

    /// [`queue`](Self::queue) for a Job that has its publisher, and runs in `workdir`.
    fn push(
        &self,
        job: JobPublisher,
        workdir: PathBuf,
        run: impl FnOnce(&Path, &StartGate, &mut dyn FnMut(&[u8])) -> Result<Option<Undo>, String>
        + Send
        + 'static,
        refresh: Refresh,
        next: Option<Next>,
    ) {
        job.publish(JobState::Queued, "");
        let writes = self.clone();
        self.queue.push(move || {
            let _entered =
                tracing::info_span!(parent: &job.span, "local_write_job", id = job.id.0).entered();
            job.publish(JobState::Running, "");
            let mut undo = None;
            let (state, output) = job.run(|output| {
                JobState::Done(run(&workdir, &writes.gate, output).map(|offer| undo = offer))
            });
            writes
                .jobs
                .reads
                .refresh_if_open(&workdir, refresh, &job.span);
            if let (Some(next), JobState::Done(Ok(()))) = (next, &state) {
                let id = job.id;
                writes.jobs.start_next(&workdir, || next(&writes, id));
            }
            job.publish_undoable(state, &output, undo);
        });
    }
}

/// Queues Network Jobs: from an Intent, or from the timer that fetches without being asked.
#[derive(Clone)]
pub(crate) struct Network {
    pub(crate) queue: QueueHandle,
    /// Network Jobs that haven't ended, so a Stop Intent can reach them.
    pub(crate) unended: Arc<Mutex<BTreeMap<JobId, Arc<NetworkJob>>>>,
    pub(crate) writes: Writes,
    pub(crate) accounts: Arc<Accounts>,
    /// The last fetch in the open repository wasn't let in, so no automatic one starts.
    pub(crate) refused: Arc<AtomicBool>,
}

impl Network {
    /// Queues a fetch of every remote, as the Fetch Intent does or, when `automatic`, as the timer
    /// does.
    pub(crate) fn queue_fetch(&self, span: tracing::Span, automatic: bool) {
        if let Some((mut job, workdir)) = self.writes.jobs.new_job(JobKind::Fetch, span, None) {
            job.automatic = automatic;
            self.push(job, workdir, network::fetch, None);
        }
    }

    /// Fetches because the timer says so, unless a Network Job is queued or running, a remote
    /// wouldn't let the last fetch in, no repository is open or a Quit has begun.
    pub(crate) fn fetch_if_idle(&self) {
        // Held as each Intent holds it, so none can queue a Job between the check and the fetch.
        let quitting = self.writes.jobs.quitting.lock().unwrap();
        let idle = self.unended.lock().unwrap().is_empty();
        let open = self.writes.jobs.reads.open.lock().unwrap().is_some();
        if !*quitting && idle && open && !self.refused.load(Ordering::Acquire) {
            self.queue_fetch(tracing::info_span!("auto_fetch"), true);
        }
    }

    /// Queues the two Jobs of a Pull.
    pub(crate) fn queue_pull(&self, mode: PullMode, span: tracing::Span) {
        let Some((job, workdir)) = self
            .writes
            .jobs
            .new_job(JobKind::PullFetch, span.clone(), None)
        else {
            return;
        };
        let branch = Arc::new(OnceLock::<String>::new());
        let fetched = branch.clone();
        self.push(
            job,
            workdir,
            move |transfer| {
                let _ = fetched.set(network::fetch_upstream(transfer)?);
                Ok(())
            },
            Some(Box::new(move |writes, fetch| {
                if let Some(branch) = branch.get() {
                    writes.queue_integrate(mode, branch.clone(), span, fetch);
                }
            })),
        );
    }

    /// Queues a Network Job that runs `run` in `workdir`, publishing its state and live output, and
    /// then refreshes refs whatever the outcome, a stop included. A Job stopped while queued never
    /// runs, so it changes nothing and isn't refreshed. If it succeeds, `next` queues the Local
    /// write Job that follows it, before its outcome is published.
    pub(crate) fn push(
        &self,
        publisher: JobPublisher,
        workdir: PathBuf,
        run: impl FnOnce(&mut Transfer) -> Result<(), Ended> + Send + 'static,
        next: Option<Next>,
    ) {
        // Queued is published before a Stop Intent can find the Job, so that a stop's
        // Snapshot always comes after it.
        publisher.publish(JobState::Queued, "");
        let id = publisher.id;
        let job = Arc::new(NetworkJob {
            publisher,
            stop: Stop::new(),
            phase: Mutex::new(Phase::Queued),
        });
        self.unended.lock().unwrap().insert(id, job.clone());
        let network = self.clone();
        self.queue.push(move || {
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
            let (state, output) = publisher.run(|output| {
                run(&mut Transfer {
                    workdir: &workdir,
                    stop: &job.stop,
                    output,
                    tokens: network.accounts.tokens(),
                    automatic: publisher.automatic,
                })
                .into()
            });
            // A remote may have taken or refused a token.
            network.accounts.publish_changes();
            network.note_refusal(&publisher.kind, &workdir, &state);
            let jobs = &network.writes.jobs;
            let refresh = match &publisher.kind {
                // It writes files too, and maybe this repository's config.
                JobKind::UpdateSubmodules { .. } => Refresh::RefsAndStatus,
                _ => Refresh::Refs,
            };
            jobs.reads
                .refresh_if_open(&workdir, refresh, &publisher.span);
            *job.phase.lock().unwrap() = Phase::Ended;
            if let (Some(next), JobState::Done(Ok(()))) = (next, &state) {
                jobs.start_next(&workdir, || next(&network.writes, id));
            }
            network.unended.lock().unwrap().remove(&id);
            publisher.publish(state, &output);
        });
    }

    /// Remembers whether a fetch was let in, for the automatic ones that would follow.
    fn note_refusal(&self, kind: &JobKind, workdir: &Path, state: &JobState) {
        let refused = match (kind, state) {
            (JobKind::Fetch | JobKind::PullFetch, JobState::Done(Err(error))) => {
                cairn_auth::auth_failure(error).is_some()
            }
            (JobKind::AddToken { .. }, JobState::Done(Ok(()))) => false,
            _ => return,
        };
        // Held across the change, so that an Open of another repository comes before or after.
        let open = self.writes.jobs.reads.open.lock().unwrap();
        if !refused || open.as_deref() == Some(workdir) {
            self.refused.store(refused, Ordering::Release);
        }
    }
}

/// A Network Job that hasn't ended, as a Stop Intent finds it.
pub(crate) struct NetworkJob {
    pub(crate) publisher: JobPublisher,
    pub(crate) stop: Stop,
    /// Where the Job stands. Changed and published under this lock, so a stop and the
    /// Job's own start never publish out of order.
    pub(crate) phase: Mutex<Phase>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Queued,
    Running,
    Ended,
}

impl NetworkJob {
    /// A queued Job ends Stopped at once and never starts. A running one's git is killed,
    /// and the Job then ends as it does after any outcome: refresh, then Stopped.
    pub(crate) fn stop(&self, network_jobs: &Mutex<BTreeMap<JobId, Arc<NetworkJob>>>) {
        let mut phase = self.phase.lock().unwrap();
        match *phase {
            Phase::Queued => {
                *phase = Phase::Ended;
                self.publisher.publish(JobState::Stopped, "");
                network_jobs.lock().unwrap().remove(&self.publisher.id);
            }
            Phase::Running => self.stop.stop(),
            Phase::Ended => {}
        }
    }
}

/// What a Job needs to publish its own Snapshots.
pub(crate) struct JobPublisher {
    pub(crate) id: JobId,
    pub(crate) kind: JobKind,
    pub(crate) workdir: PathBuf,
    pub(crate) span: tracing::Span,
    pub(crate) follows: Option<JobId>,
    pub(crate) automatic: bool,
    pub(crate) outbox: Arc<Outbox>,
}

impl JobPublisher {
    /// Publishes where the Job stands, without any credentials that git, a hook or a remote wrote
    /// into its output or its error.
    pub(crate) fn publish(&self, state: JobState, output: &str) {
        self.publish_undoable(state, output, None);
    }

    /// [`publish`](Self::publish) for a Job that ended, with what takes it back.
    fn publish_undoable(&self, state: JobState, output: &str, undo: Option<Undo>) {
        let (state, output) = match state {
            JobState::Done(Err(error)) => {
                (JobState::Done(Err(hide(&error).into_owned())), hide(output))
            }
            JobState::Running => (state, hide_live(output)),
            _ => (state, hide(output)),
        };
        self.outbox.publish_job(Arc::new(JobSnapshot {
            id: self.id,
            kind: self.kind.clone(),
            workdir: self.workdir.clone(),
            state,
            progress: last_line(&output),
            output: output.into_owned(),
            span: self.span.clone(),
            follows: self.follows,
            automatic: self.automatic,
            undo,
        }));
    }

    /// Runs a started Job's work, publishing its output live, and returns how it ended
    /// with all of its output.
    pub(crate) fn run(
        &self,
        work: impl FnOnce(&mut dyn FnMut(&[u8])) -> JobState,
    ) -> (JobState, String) {
        let mut output = Said::default();
        // A panic must still end the Job and refresh, or its Snapshot would stay Running.
        let state = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            work(&mut |chunk| {
                output.hear(chunk);
                self.publish(JobState::Running, &output.text());
            })
        }))
        .unwrap_or_else(|_| {
            tracing::error!("job panicked");
            JobState::Done(Err(
                "Cairn hit an internal error while running this Job".to_owned()
            ))
        });
        let state = match state {
            JobState::Done(Err(error)) => {
                let mut said = Said::default();
                said.hear(error.as_bytes());
                JobState::Done(Err(said.text()))
            }
            state => state,
        };
        (state, output.text())
    }
}

/// What a Job's git wrote: all of it, or its beginning and its end. Each piece publishes the whole
/// again and the window lays it out, and a hook that runs a test suite can write for minutes. git
/// says what it did, or why it didn't, first or last.
#[derive(Default)]
struct Said {
    first: Vec<u8>,
    last: Vec<u8>,
    left_out: bool,
}

impl Said {
    const FIRST: usize = 32 << 10;
    const LAST: usize = 96 << 10;

    fn hear(&mut self, mut bytes: &[u8]) {
        if self.last.is_empty() && self.first.len() < Self::FIRST {
            let (first, rest) = bytes.split_at(bytes.len().min(Self::FIRST - self.first.len()));
            self.first.extend_from_slice(first);
            bytes = rest;
        }
        self.last.extend_from_slice(bytes);
        // Twice as much before any goes, so that most pieces move nothing.
        if self.last.len() > 2 * Self::LAST {
            self.last.drain(..self.last.len() - Self::LAST);
            self.left_out = true;
        }
    }

    fn text(&self) -> String {
        if !self.left_out {
            return String::from_utf8_lossy(&[&self.first[..], &self.last].concat()).into_owned();
        }
        // Whole lines on both sides of the gap.
        let first = self.first.iter().rposition(|&b| b == b'\n');
        let last = self.last.iter().position(|&b| b == b'\n');
        format!(
            "{}\n\n[Cairn left out what came between. The rest is the end.]\n\n{}",
            String::from_utf8_lossy(&self.first[..first.unwrap_or(self.first.len())]),
            String::from_utf8_lossy(&self.last[last.map_or(0, |at| at + 1)..]),
        )
    }
}

/// The last non-blank line of `output` that git has finished, by newline or by the
/// carriage return that ends a `--progress` report.
pub(crate) fn last_line(output: &str) -> Option<String> {
    let finished = &output[..output.rfind(['\r', '\n'])?];
    finished
        .rsplit(['\r', '\n'])
        .find(|line| !line.trim().is_empty())
        .map(str::to_owned)
}
