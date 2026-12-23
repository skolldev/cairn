//! What the Repo service publishes for the UI to show.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_graph::Layout;

use crate::Intent;
use crate::Submodule;
use crate::SwitchTarget;
use crate::network::{self, PushRejection};
use crate::writes::{branches, integrate, worktrees};
use crate::{
    AuthFailure, Blame, CommitDetails, CommitSummary, Compared, ConflictAnswer, DiffRequest,
    FileChange, FileDiff, FileHistory, GraphOptions, HeadMove, LocalWrite, Oid, PatchTarget,
    PushRequest, RebaseRange, RefName, Refs, RepoPath, RepoState, ResetMode, SearchQuery,
    TokensSnapshot, Undo, UndoStep, switch, writes,
};

/// Which submission of a Slot a Snapshot answers. Within a Slot, a larger generation is
/// always the newer answer, so a smaller one is stale. Generations of different Slots are
/// unrelated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(pub(crate) u64);

impl Generation {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// An immutable view of repository state, shared by `Arc`. Each variant comes from its
/// own Slot, so each is published, superseded and generation-numbered on its own.
#[derive(Debug, Clone)]
pub enum Snapshot {
    Refs(Arc<RefsSnapshot>),
    /// HEAD vs index.
    Staged(Arc<ChangesSnapshot>),
    /// Index vs worktree.
    Unstaged(Arc<ChangesSnapshot>),
    /// Files in the worktree that git doesn't track and doesn't ignore.
    Untracked(Arc<UntrackedSnapshot>),
    /// The files in the directories [`Intent::ShowUntrackedIn`] named.
    UntrackedIn(Arc<UntrackedInSnapshot>),
    /// Ahead/behind counts of the branches [`Intent::ShowCounts`] named. Unlike the other
    /// Slots, one generation can publish more than once, each time with more counted: a
    /// later one of the same generation replaces an earlier one.
    Counts(Arc<CountsSnapshot>),
    /// The commit graph. One generation publishes more than once, each with more rows, and a
    /// later one replaces an earlier one, until [`History::complete`].
    Graph(Arc<GraphSnapshot>),
    /// The commits [`Intent::ShowCommits`] named.
    Commits(Arc<CommitsSnapshot>),
    /// The commit [`Intent::ShowCommit`] named.
    Commit(Arc<CommitSnapshot>),
    /// The diff [`Intent::ShowDiff`] asked for. A generation can publish twice: first the diff,
    /// and then the same diff with its colours.
    Diff(Arc<DiffSnapshot>),
    /// The commits [`Intent::ShowRebase`] asked for.
    Rebase(Arc<RebaseSnapshot>),
    /// The conflicted file [`Intent::ShowConflict`] named. A generation can publish twice, the
    /// second time with what git makes of the file.
    Conflict(Arc<ConflictSnapshot>),
    /// What the repository is in the middle of, its remotes and its user.
    State(Arc<StateSnapshot>),
    /// The hits of [`Intent::Search`], published as they are found, as the graph is.
    Search(Arc<SearchSnapshot>),
    /// The accounts Cairn has a token for: the answer to [`Intent::ShowTokens`].
    Tokens(Arc<TokensSnapshot>),
    /// What moved HEAD lately, newest first: the answer to [`Intent::ShowHeadMoves`].
    HeadMoves(Arc<HeadMovesSnapshot>),
    /// The submodules, by path: the answer to [`Intent::ShowSubmodules`].
    Submodules(Arc<SubmodulesSnapshot>),
    /// The history [`Intent::ShowFileHistory`] asked for, published as it is found, as the graph
    /// is.
    FileHistory(Arc<FileHistorySnapshot>),
    /// The blame [`Intent::ShowBlame`] asked for, published as it is found too.
    Blame(Arc<BlameSnapshot>),
    /// The files [`Intent::ShowComparison`] asked about.
    Comparison(Arc<ComparisonSnapshot>),
    /// Where one Job stands: queued, running with its output so far, or done.
    Job(Arc<JobSnapshot>),
    /// A Quit or a Force quit has finished: exit the process. Published once, and after the
    /// final Snapshot of every Job the Quit waited for.
    Quit,
}

/// Which Job a [`JobSnapshot`] is about. Jobs are numbered in the order they were asked
/// for, so a larger id is a later Job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId(pub(crate) u64);

impl JobId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// What a Job does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// `git switch` to this local branch.
    Switch {
        branch: String,
    },
    /// `git stash push`, with `-u` when `untracked`: the first Job of Stash and switch.
    Stash {
        untracked: bool,
    },
    /// A switch to this remote-tracking branch: to the local branch that tracks it, or to a
    /// new one made by `git switch --track`.
    SwitchToRemote {
        remote: RefName,
    },
    /// `git fetch --all --prune`.
    Fetch,
    /// `git push`. Stopping one can leave the user's work unpublished, so `app` asks first.
    Push(PushRequest),
    /// The first Job of a Pull: a fetch of the remote HEAD's branch tracks.
    PullFetch,
    Clone {
        /// Without any username or password.
        url: String,
        into: PathBuf,
    },
    /// Trying a token on the remote at `url`, and keeping it.
    AddToken {
        /// Without any username or password.
        url: String,
    },
    /// `git submodule update --init` of these, or of all when there are none here.
    UpdateSubmodules {
        paths: Vec<RepoPath>,
        recursive: bool,
    },
    Init {
        path: PathBuf,
    },
    /// Any other change to the local repository. A remote's URL is without any username or
    /// password.
    Write(LocalWrite),
}

impl JobKind {
    /// Whether this is a Local write Job: one a Quit waits for, and that nothing stops.
    pub fn is_local_write(&self) -> bool {
        match self {
            JobKind::Switch { .. }
            | JobKind::Stash { .. }
            | JobKind::SwitchToRemote { .. }
            | JobKind::Init { .. }
            | JobKind::Write(_) => true,
            JobKind::Fetch
            | JobKind::Push(_)
            | JobKind::PullFetch
            | JobKind::Clone { .. }
            | JobKind::UpdateSubmodules { .. }
            | JobKind::AddToken { .. } => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobState {
    /// Waiting behind the Jobs queued before it.
    Queued,
    Running,
    /// Finished: success, or git's error as git wrote it.
    Done(Result<(), String>),
    /// Ended by a Stop Intent before it finished. Only a Network Job can be stopped.
    Stopped,
}

/// One Job's state. A Job publishes a new one each time its state or output changes, and
/// each holds everything before it, so only the newest per Job matters. Jobs carry a
/// [`JobId`] rather than a [`Generation`]: nothing Supersedes a Job, and one Job's
/// Snapshots are published in order.
#[derive(Debug)]
pub struct JobSnapshot {
    pub id: JobId,
    pub kind: JobKind,
    /// The repository the Job runs in, or the one it makes. Empty where there is none.
    pub workdir: PathBuf,
    pub state: JobState,
    /// What git and its hooks have written so far, live while the Job runs. Of more than some
    /// hundred kilobytes, here and in an error, the middle is left out.
    pub output: String,
    /// The last complete line of [`output`](Self::output), such as git's newest
    /// `--progress` report, which git ends with a carriage return so the next replaces it.
    pub progress: Option<String>,
    /// The span of the Intent this Job answers.
    pub span: tracing::Span,
    /// The Job whose success started this one, when this is the second Job of an Intent
    /// made of two, such as the switch of a Stash and switch.
    pub follows: Option<JobId>,
    /// Nobody asked for it now: a fetch that [`Intent::AutoFetch`] started, which needn't be shown.
    pub automatic: bool,
    pub(crate) undo: Option<Undo>,
}

/// What [`JobSnapshot::too_large_to_keep`] warns of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LostForGood {
    pub files: Vec<String>,
    /// How many there are beside those named.
    pub more: usize,
    /// The write that loses them.
    pub anyway: LocalWrite,
}

impl JobSnapshot {
    /// The Stash and switch this Job offers: only a switch git refused because local
    /// changes would be overwritten, and not the switch of a Stash and switch. It stashes
    /// untracked files when git's refusal named any.
    pub fn stash_and_switch(&self) -> Option<Intent> {
        let (JobState::Done(Err(error)), None) = (&self.state, self.follows) else {
            return None;
        };
        let to = match &self.kind {
            JobKind::Switch { branch } => SwitchTarget::Branch(branch.clone()),
            JobKind::SwitchToRemote { remote } => SwitchTarget::Remote(remote.clone()),
            JobKind::Write(LocalWrite::SwitchDetached(id)) => SwitchTarget::Detached(id.clone()),
            JobKind::Write(LocalWrite::CreateBranch {
                name,
                at,
                switch: true,
            }) => SwitchTarget::New {
                name: name.clone(),
                at: at.clone(),
            },
            JobKind::Write(LocalWrite::Undo(UndoStep::SwitchBack { to, .. })) => to.clone(),
            _ => return None,
        };
        let refusal = switch::refusal(error)?;
        Some(Intent::StashAndSwitch {
            to,
            untracked: refusal.untracked,
        })
    }

    /// The remote that wouldn't let this Network Job in, or its error if git failed for another
    /// reason. "Add token" fixes [`NoCredentials`](crate::AuthFailureKind::NoCredentials) and
    /// [`Rejected`](crate::AuthFailureKind::Rejected), and not the ssh ones.
    pub fn auth_failure(&self) -> Option<AuthFailure> {
        match &self.state {
            JobState::Done(Err(error)) if !self.kind.is_local_write() => {
                cairn_auth::auth_failure(error)
            }
            _ => None,
        }
    }

    /// Why this push was rejected, where there is something to offer beside git's error.
    pub fn push_rejected(&self) -> Option<PushRejection> {
        match (&self.kind, &self.state) {
            (JobKind::Push(_), JobState::Done(Err(error))) => network::rejection(error),
            _ => None,
        }
    }

    /// Whether git stopped because changes conflict, and left the files for the user to resolve.
    /// Nothing went wrong then: [`RepoState::in_progress`] says what goes on once they have.
    pub fn stopped_in_conflicts(&self) -> bool {
        let (JobKind::Write(write), JobState::Done(Err(error))) = (&self.kind, &self.state) else {
            return false;
        };
        let applies = matches!(
            write.plain(),
            LocalWrite::Merge { .. }
                | LocalWrite::Rebase { .. }
                | LocalWrite::RebasePlan(_)
                | LocalWrite::FixupStaged { .. }
                | LocalWrite::CherryPick(_)
                | LocalWrite::Revert(_)
                | LocalWrite::IntegrateUpstream(_)
                | LocalWrite::StashApply { .. }
                | LocalWrite::Continue { .. }
                | LocalWrite::Skip
        );
        applies && error.contains("CONFLICT (")
    }

    /// The same merge or rebase with local changes stashed meanwhile, if git refused it only
    /// because there are some.
    pub fn autostash(&self) -> Option<Intent> {
        let (JobKind::Write(write), JobState::Done(Err(error))) = (&self.kind, &self.state) else {
            return None;
        };
        let takes_it = matches!(
            write,
            LocalWrite::Merge { .. } | LocalWrite::Rebase { .. } | LocalWrite::IntegrateUpstream(_)
        );
        (takes_it && integrate::is_dirty(error))
            .then(|| Intent::Write(LocalWrite::Autostash(Box::new(write.clone()))))
    }

    /// The links the remote printed, such as GitHub's to create a pull request, in order. The
    /// remote chose them, so show each in full and open it only when the user asks.
    pub fn remote_links(&self) -> Vec<String> {
        if self.kind.is_local_write() {
            return Vec::new();
        }
        network::remote_links(&self.output)
    }

    /// Takes back what this Job did, if it succeeded and that can be done without losing anything:
    /// a commit, an amend, a merge, a rebase, a reset, a switch, a deleted branch or tag, a dropped
    /// stash, a discard. An undo that moved HEAD offers to go forward again.
    ///
    /// An offer stands until something else happens, so it is the newest Job's to make. Taken
    /// later, its Job fails if the repository has moved on, and changes nothing.
    pub fn undo(&self) -> Option<Undo> {
        let discarded = || {
            let what = match self.write() {
                Some(LocalWrite::RestoreFile { path, .. }) => {
                    format!("Bring back {path} as it was")
                }
                _ => "Bring back what was discarded".to_owned(),
            };
            Some(Undo {
                what,
                intent: self.restore_discarded()?,
            })
        };
        let rebased = self.undo_rebase().map(|intent| Undo {
            what: "Undo the rebase".to_owned(),
            intent,
        });
        // More than HEAD moved, or what is one commit now was staged before.
        let whole = rebased.clone().filter(|undo| match &undo.intent {
            Intent::Write(LocalWrite::UndoRebase(back)) => {
                !back.others.is_empty() || back.staged_on.is_some()
            }
            _ => false,
        });
        (whole.or_else(|| self.undo.clone()))
            .or_else(discarded)
            .or(rebased)
    }

    /// Whether the changes git put away for this Job are still in the newest stash, because they
    /// no longer fit the files.
    pub fn still_stashed(&self) -> bool {
        writes::still_stashed(&self.output)
    }

    /// Undoes what this Job discarded or wrote over, if it has ended and kept a copy.
    /// For a hard reset, only the untracked files it replaced.
    pub fn restore_discarded(&self) -> Option<Intent> {
        let discards = matches!(
            self.write(),
            Some(
                LocalWrite::Discard(_)
                    | LocalWrite::Reset {
                        mode: ResetMode::Hard,
                        ..
                    }
                    | LocalWrite::RestoreFile { .. }
                    | LocalWrite::ApplyPart {
                        to: PatchTarget::Discard,
                        ..
                    }
            )
        );
        if !discards || !matches!(self.state, JobState::Done(_)) {
            return None;
        }
        let copy = writes::kept(&self.output)?;
        Some(Intent::Write(LocalWrite::RestoreDiscarded(copy)))
    }

    /// The files this Job would have thrown away for good, having no way to keep a copy of ones so
    /// large, and the write that goes ahead all the same. It changed nothing. Offer that behind a
    /// confirmation that names them.
    pub fn too_large_to_keep(&self) -> Option<LostForGood> {
        let (JobKind::Write(write), JobState::Done(Err(error))) = (&self.kind, &self.state) else {
            return None;
        };
        let (files, more) = writes::too_large(error)?;
        Some(LostForGood {
            files,
            more,
            anyway: LocalWrite::WithoutCopy(Box::new(write.clone())),
        })
    }

    /// What a Local write changes, whatever it does with local changes in its way.
    fn write(&self) -> Option<&LocalWrite> {
        match &self.kind {
            JobKind::Write(write) => Some(write.plain()),
            _ => None,
        }
    }

    /// Undoes the rebase, or the amend that stood in for one, if this Job finished it. A rebase that
    /// stopped is finished by the Job that went on with it.
    pub fn undo_rebase(&self) -> Option<Intent> {
        let finishes = matches!(
            self.write(),
            Some(
                LocalWrite::RebasePlan(_)
                    | LocalWrite::FixupStaged { .. }
                    | LocalWrite::Rebase { .. }
                    | LocalWrite::IntegrateUpstream(_)
                    | LocalWrite::Continue { .. }
                    | LocalWrite::Skip
            )
        );
        if !finishes || self.state != JobState::Done(Ok(())) {
            return None;
        }
        let undo = writes::undo_in(&self.output)?;
        Some(Intent::Write(LocalWrite::UndoRebase(undo)))
    }

    /// The worktree git refused to remove only because it has changed or untracked files. Removing
    /// it with `force` loses them, so offer that behind a confirmation.
    pub fn dirty_worktree(&self) -> Option<&Path> {
        match (&self.kind, &self.state) {
            (
                JobKind::Write(LocalWrite::RemoveWorktree { path, force: false }),
                JobState::Done(Err(error)),
            ) => worktrees::is_dirty(error).then_some(path),
            _ => None,
        }
    }

    /// The branch git refused to delete only because it isn't merged. Deleting it with `force`
    /// loses its commits, so offer that behind a confirmation.
    pub fn unmerged_branch(&self) -> Option<&str> {
        match (&self.kind, &self.state) {
            (
                JobKind::Write(LocalWrite::DeleteBranch { name, force: false }),
                JobState::Done(Err(error)),
            ) => branches::is_unmerged(error, name).then_some(name),
            _ => None,
        }
    }
}

/// One Slot's answer: what it read, or why it couldn't.
#[derive(Debug)]
pub struct SlotSnapshot<T> {
    pub generation: Generation,
    /// The path the Open Intent named.
    pub workdir: PathBuf,
    /// What was read, or the error text from git or gix.
    pub result: Result<T, String>,
    /// The span of the Intent this answers, so the UI can record when it was shown.
    pub span: tracing::Span,
}

/// Every ref Cairn shows.
pub type RefsSnapshot = SlotSnapshot<Refs>;
/// The Staged or Unstaged list, sorted by path.
pub type ChangesSnapshot = SlotSnapshot<Vec<FileChange>>;
/// Untracked paths, sorted. A directory whose contents are all untracked is one entry
/// ending in `/`, as `git status` shows it, unless `status.showUntrackedFiles=all`.
pub type UntrackedSnapshot = SlotSnapshot<Vec<RepoPath>>;
/// One answer for each directory asked for, in the same order.
pub type UntrackedInSnapshot = SlotSnapshot<Vec<UntrackedDirectory>>;
/// Ahead/behind counts against each branch's upstream.
pub type CountsSnapshot = SlotSnapshot<Counts>;
pub type GraphSnapshot = SlotSnapshot<History>;
/// Every commit asked for that exists, in the order asked.
pub type CommitsSnapshot = SlotSnapshot<Vec<CommitSummary>>;
pub type CommitSnapshot = SlotSnapshot<CommitDetails>;
pub type DiffSnapshot = SlotSnapshot<DiffAnswer>;
pub type RebaseSnapshot = SlotSnapshot<RebaseRange>;
pub type ConflictSnapshot = SlotSnapshot<ConflictAnswer>;
pub type StateSnapshot = SlotSnapshot<RepoState>;
pub type HeadMovesSnapshot = SlotSnapshot<Vec<HeadMove>>;
pub type SubmodulesSnapshot = SlotSnapshot<Vec<Submodule>>;
pub type SearchSnapshot = SlotSnapshot<SearchResults>;
pub type FileHistorySnapshot = SlotSnapshot<FileHistory>;
pub type BlameSnapshot = SlotSnapshot<Blame>;
pub type ComparisonSnapshot = SlotSnapshot<Compared>;

/// The untracked files in one directory, which the Untracked list shows as a single `dir/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UntrackedDirectory {
    /// As it was asked for.
    pub path: RepoPath,
    /// Every file in it and below it, sorted. A repository in there is one entry ending in `/`.
    pub files: Vec<RepoPath>,
    /// There are more, which aren't listed.
    pub more: bool,
    /// It is a git repository of its own, so its files are not this one's to stage.
    pub is_repository: bool,
}

/// The history the graph shows. Row 0 is the working tree (ADR 0012), whose id is all zeros.
#[derive(Clone, Debug)]
pub struct History {
    pub options: GraphOptions,
    pub layout: Layout,
    /// Every row is here. Until then, more follow.
    pub complete: bool,
    /// The repository has a commit-graph file. Without one a large history opens slowly, and
    /// [`LocalWrite::WriteCommitGraph`] makes one.
    pub commit_graph: bool,
}

/// A diff, and the question it answers.
#[derive(Clone, Debug)]
pub struct DiffAnswer {
    pub request: DiffRequest,
    /// `None` when the two sides are the same, as after the last change was staged.
    pub diff: Option<Arc<FileDiff>>,
    /// Both sides' content, when git calls the file binary and its name says that it is a
    /// picture. Not when one of them is too big to show.
    pub picture: Option<Sides>,
}

/// A file's content before and after, `None` where it isn't there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sides {
    pub old: Option<Arc<[u8]>>,
    pub new: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResults {
    pub query: SearchQuery,
    /// In the graph's order.
    pub hits: Vec<Oid>,
    pub complete: bool,
}
/// The counts of the visible local branches whose upstream exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counts {
    /// The Refs Snapshot generation whose oids these counts are for.
    pub refs: Generation,
    /// Each counted branch, by full name. A branch counted before the Refs Snapshot moved it
    /// is counted again, so check [`Count::local`] and [`Count::upstream`] against the Refs
    /// Snapshot shown before showing a count.
    pub branches: BTreeMap<RefName, Count>,
    /// Visible branches still waiting for their count, in the order they will be counted.
    pub pending: Vec<RefName>,
}

/// One branch's divergence from its upstream, as `git rev-list --left-right --count
/// <local>...<upstream>` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Count {
    pub local: Oid,
    pub upstream: Oid,
    /// Commits on the branch that its upstream doesn't have.
    pub ahead: usize,
    /// Commits on the upstream that the branch doesn't have.
    pub behind: usize,
}
