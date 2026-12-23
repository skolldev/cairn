//! Running Local write Jobs and Network Jobs, and publishing how they go.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cairn_write::{StartGate, Stop};

use crate::scheduler::QueueHandle;
use crate::writes::Write;
use crate::{
    JobId, JobKind, JobSnapshot, JobState, LocalWrite, Outbox, Reads, RefName, Refresh, switch,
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
        let id = JobId(self.next.fetch_add(1, Ordering::Relaxed));
        let workdir = self.reads.open.lock().unwrap().clone();
        let job = JobPublisher {
            id,
            kind,
            workdir: workdir.clone().unwrap_or_default(),
            span,
            follows,
            outbox: self.reads.outbox.clone(),
        };
        match workdir {
            Some(workdir) => Some((job, workdir)),
            None => {
                job.publish(JobState::Done(Err("no repository is open".to_owned())), "");
                None
            }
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
        self.queue(
            kind,
            span,
            follows,
            move |workdir, gate, output| switch::switch(workdir, &branch, gate, output),
            Refresh::RefsAndStatus,
            None,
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
        self.queue(
            kind,
            span,
            follows,
            move |workdir, gate, output| switch::switch_to_remote(workdir, &remote, gate, output),
            Refresh::RefsAndStatus,
            None,
        );
    }

    /// Queues `write`, as the Write Intent does or as the second Job of a Pull.
    pub(crate) fn queue_write(
        &self,
        write: LocalWrite,
        span: tracing::Span,
        follows: Option<JobId>,
    ) {
        let refresh = write.refresh();
        self.queue(
            JobKind::Write(write.clone()),
            span,
            follows,
            move |workdir, gate, output| {
                write.run(&mut Write {
                    workdir,
                    gate,
                    output,
                })
            },
            refresh,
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
        let Some((job, workdir)) = self.jobs.new_job(kind, span, follows) else {
            return;
        };
        job.publish(JobState::Queued, "");
        let writes = self.clone();
        self.queue.push(move || {
            let _entered =
                tracing::info_span!(parent: &job.span, "local_write_job", id = job.id.0).entered();
            job.publish(JobState::Running, "");
            let (state, output) =
                job.run(|output| JobState::Done(run(&workdir, &writes.gate, output)));
            writes
                .jobs
                .reads
                .refresh_if_open(&workdir, refresh, &job.span);
            if let (Some(next), JobState::Done(Ok(()))) = (next, &state) {
                let id = job.id;
                writes.jobs.start_next(&workdir, || next(&writes, id));
            }
            job.publish(state, &output);
        });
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
    pub(crate) outbox: Arc<Outbox>,
}

impl JobPublisher {
    pub(crate) fn publish(&self, state: JobState, output: &str) {
        self.outbox.publish_job(Arc::new(JobSnapshot {
            id: self.id,
            kind: self.kind.clone(),
            workdir: self.workdir.clone(),
            state,
            output: output.to_owned(),
            progress: last_line(output),
            span: self.span.clone(),
            follows: self.follows,
        }));
    }

    /// Runs a started Job's work, publishing its output live, and returns how it ended
    /// with all of its output.
    pub(crate) fn run(
        &self,
        work: impl FnOnce(&mut dyn FnMut(&[u8])) -> JobState,
    ) -> (JobState, String) {
        let mut output = Vec::new();
        // A panic must still end the Job and refresh, or its Snapshot would stay Running.
        let state = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            work(&mut |chunk| {
                output.extend_from_slice(chunk);
                self.publish(JobState::Running, &String::from_utf8_lossy(&output));
            })
        }))
        .unwrap_or_else(|_| {
            tracing::error!("job panicked");
            JobState::Done(Err(
                "Cairn hit an internal error while running this Job".to_owned()
            ))
        });
        (state, String::from_utf8_lossy(&output).into_owned())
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
