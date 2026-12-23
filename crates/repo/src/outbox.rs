//! Snapshots waiting for the UI, coalesced to the newest per Slot.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{
    Blame, CommitDetails, CommitSummary, Compared, ConflictAnswer, Counts, DiffAnswer, FileChange,
    FileHistory, Generation, HeadMove, History, JobId, JobSnapshot, RebaseRange, Refs, RepoPath,
    RepoState, SearchResults, SlotSnapshot, Submodule, TokensSnapshot, UntrackedDirectory,
};

/// Snapshots waiting for the UI, coalesced to the newest per Slot.
pub(crate) struct Outbox {
    pub(crate) pending: Mutex<Pending>,
    pub(crate) wake: Box<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
pub(crate) struct Pending {
    /// The repository the last Open named: no Slot's Snapshot of another is given out.
    open: Option<PathBuf>,
    pub(crate) refs: Latest<Refs>,
    pub(crate) staged: Latest<Vec<FileChange>>,
    pub(crate) unstaged: Latest<Vec<FileChange>>,
    pub(crate) untracked: Latest<Vec<RepoPath>>,
    pub(crate) untracked_in: Latest<Vec<UntrackedDirectory>>,
    pub(crate) head_moves: Latest<Vec<HeadMove>>,
    pub(crate) submodules: Latest<Vec<Submodule>>,
    pub(crate) counts: Latest<Counts>,
    pub(crate) graph: Latest<History>,
    pub(crate) commits: Latest<Vec<CommitSummary>>,
    pub(crate) commit: Latest<CommitDetails>,
    pub(crate) diff: Latest<DiffAnswer>,
    pub(crate) rebase: Latest<RebaseRange>,
    pub(crate) conflict: Latest<ConflictAnswer>,
    pub(crate) state: Latest<RepoState>,
    pub(crate) search: Latest<SearchResults>,
    pub(crate) file_history: Latest<FileHistory>,
    pub(crate) blame: Latest<Blame>,
    pub(crate) comparison: Latest<Compared>,
    pub(crate) tokens: Option<Arc<TokensSnapshot>>,
    /// The newest Snapshot of each Job, by id.
    pub(crate) jobs: BTreeMap<JobId, Arc<JobSnapshot>>,
    /// A Quit has finished and the UI hasn't drained that yet.
    pub(crate) quit: bool,
    /// A Quit has finished: a Force quit and the Quit it overtook publish it only once.
    pub(crate) quit_published: bool,
}

impl Pending {
    pub(crate) fn is_empty(&self) -> bool {
        self.refs.pending.is_none()
            && self.staged.pending.is_none()
            && self.unstaged.pending.is_none()
            && self.untracked.pending.is_none()
            && self.untracked_in.pending.is_none()
            && self.head_moves.pending.is_none()
            && self.submodules.pending.is_none()
            && self.counts.pending.is_none()
            && self.graph.pending.is_none()
            && self.commits.pending.is_none()
            && self.commit.pending.is_none()
            && self.diff.pending.is_none()
            && self.rebase.pending.is_none()
            && self.conflict.pending.is_none()
            && self.state.pending.is_none()
            && self.search.pending.is_none()
            && self.file_history.pending.is_none()
            && self.blame.pending.is_none()
            && self.comparison.pending.is_none()
            && self.tokens.is_none()
            && self.jobs.is_empty()
            && !self.quit
    }
}

/// One Slot's undrained Snapshot, and the newest generation it ever accepted.
pub(crate) struct Latest<T> {
    pub(crate) pending: Option<Arc<SlotSnapshot<T>>>,
    pub(crate) newest: Option<Generation>,
    /// The newest Snapshot published, drained or not, was an error: a Recheck reads it again.
    pub(crate) failed: bool,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            pending: None,
            newest: None,
            failed: false,
        }
    }
}

impl<T> Latest<T> {
    pub(crate) fn take(&mut self) -> Option<Arc<SlotSnapshot<T>>> {
        self.pending.take()
    }
}

impl Outbox {
    /// Another repository is open from here on. What its Slots said of the one before is dropped,
    /// drained or not: the UI would take it for the new one's, and act on files by those names.
    pub(crate) fn opened(&self, path: &Path) {
        let mut pending = self.pending.lock().unwrap();
        // Every Slot starts over, one added later too. What isn't a repository's stays.
        *pending = Pending {
            open: Some(path.to_path_buf()),
            tokens: pending.tokens.take(),
            jobs: std::mem::take(&mut pending.jobs),
            quit: pending.quit,
            quit_published: pending.quit_published,
            ..Pending::default()
        };
    }

    /// Publishes a Job's Snapshot, replacing any undrained one of the same Job. A Job
    /// publishes from one thread at a time, so its Snapshots arrive here in order.
    pub(crate) fn publish_job(&self, snapshot: Arc<JobSnapshot>) {
        self.put(|pending| {
            pending.jobs.insert(snapshot.id, snapshot);
        });
    }

    /// Publishes the accounts with a token, replacing any undrained list.
    pub(crate) fn publish_tokens(&self, snapshot: Arc<TokensSnapshot>) {
        self.put(|pending| pending.tokens = Some(snapshot));
    }

    fn put(&self, put: impl FnOnce(&mut Pending)) {
        let was_empty = {
            let mut pending = self.pending.lock().unwrap();
            let was_empty = pending.is_empty();
            put(&mut pending);
            was_empty
        };
        if was_empty {
            (self.wake)();
        }
    }

    /// Publishes that a Quit has finished, unless that has been published already.
    pub(crate) fn publish_quit(&self) {
        let was_empty = {
            let mut pending = self.pending.lock().unwrap();
            if std::mem::replace(&mut pending.quit_published, true) {
                return;
            }
            let was_empty = pending.is_empty();
            pending.quit = true;
            was_empty
        };
        if was_empty {
            (self.wake)();
        }
    }

    pub(crate) fn publish<T>(
        &self,
        cell: fn(&mut Pending) -> &mut Latest<T>,
        snapshot: Arc<SlotSnapshot<T>>,
    ) {
        self.publish_unless_stale(cell, snapshot, false);
    }

    /// Publishes like [`publish`](Self::publish), but a Snapshot of the generation already
    /// published replaces it too: a Read Job that publishes as it goes, from one thread.
    pub(crate) fn publish_progress<T>(
        &self,
        cell: fn(&mut Pending) -> &mut Latest<T>,
        snapshot: Arc<SlotSnapshot<T>>,
    ) {
        self.publish_unless_stale(cell, snapshot, true);
    }

    /// Publishes `snapshot` unless another repository has been opened, or a newer generation has
    /// been published, or the same one and `replaces_same` is false.
    pub(crate) fn publish_unless_stale<T>(
        &self,
        cell: fn(&mut Pending) -> &mut Latest<T>,
        snapshot: Arc<SlotSnapshot<T>>,
        replaces_same: bool,
    ) {
        let _span = tracing::debug_span!("publish", generation = snapshot.generation.0).entered();
        let was_empty = {
            let mut pending = self.pending.lock().unwrap();
            let was_empty = pending.is_empty();
            if pending.open.as_ref() != Some(&snapshot.workdir) {
                tracing::debug!("of a repository no longer open; dropped");
                return;
            }
            let latest = cell(&mut pending);
            // A newer generation may have been published, even drained, while this one
            // was checking whether it was still current. Never let it follow that one.
            if latest.newest.is_some_and(|newest| {
                newest > snapshot.generation || (newest == snapshot.generation && !replaces_same)
            }) {
                tracing::debug!("stale; dropped");
                return;
            }
            latest.newest = Some(snapshot.generation);
            latest.failed = snapshot.result.is_err();
            latest.pending = Some(snapshot);
            was_empty
        };
        if was_empty {
            (self.wake)();
        }
    }
}
