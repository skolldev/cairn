//! Everything the user can change in the local repository, as data: one [`LocalWrite`] is one
//! Local write Job. How each runs git: [`writes`](crate::writes).

use std::path::PathBuf;
use std::sync::Arc;

use cairn_diff::Selection;

use crate::credentials::without_credentials;
use crate::{
    ChangeKind, ConflictSeen, DiffRequest, FileChange, FileDiff, Oid, RefName, RepoPath, UndoStep,
};

/// One change to the local repository. Paths are never empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalWrite {
    /// Stage these files as they are in the worktree, deletions and untracked files included.
    /// A conflicted file counts as resolved then, as `git add` has it.
    Stage(Vec<RepoPath>),
    /// Everything [`Stage`](Self::Stage) could: conflicted files too.
    StageAll,
    /// Take these files' staged changes back out of the index. The worktree stays as it is.
    /// A rename is two paths to git, so name both: [`unstage`](Self::unstage) does.
    Unstage(Vec<RepoPath>),
    /// Every staged change but the conflicted files, which stay conflicted.
    UnstageAll,
    /// Stage, unstage or discard part of a file's diff. The Job reads the diff again and fails,
    /// changing nothing, if it is no longer what the user `saw`: `git apply` would otherwise find
    /// a similar place for the lines and put them there without a word.
    ///
    /// A discard keeps a copy of the file first, as [`Discard`](Self::Discard) does. git writes
    /// the file as a checkout would, so mixed line endings end up a checkout's.
    ApplyPart {
        /// The diff they were looking at. It must not ignore whitespace.
        request: DiffRequest,
        saw: Arc<FileDiff>,
        part: Selection,
        to: PatchTarget,
    },
    /// Throw away these files' unstaged changes. An untracked file is deleted, and so are the
    /// untracked files in a directory named with its `/`, but not the ignored ones. It can't be
    /// undone through git, so the caller confirms it first.
    ///
    /// Never touches a submodule, a repository inside this one, or a file no path here names.
    /// When that leaves something undone, the Job does the rest and fails, saying what it left.
    ///
    /// A copy is kept first, and
    /// [`JobSnapshot::restore_discarded`](crate::JobSnapshot::restore_discarded) offers it back.
    /// Where a file is too large for that the Job fails and changes nothing, as every write that
    /// keeps a copy does: [`JobSnapshot::too_large_to_keep`](crate::JobSnapshot::too_large_to_keep).
    Discard(Vec<RepoPath>),
    /// Put back what a Job discarded, from the copy it kept. Changes nothing if one of the files
    /// has changed since.
    RestoreDiscarded(Oid),
    /// Write this file into the worktree as it was in the commit `from`, over whatever is there:
    /// `git restore --source=<from> -- <path>`. The index stays as it is, so the difference shows
    /// as unstaged. The caller confirms it first.
    ///
    /// A copy of what was there is kept, and offered back, as of a [`Discard`](Self::Discard).
    /// Fails, changing nothing, if the commit doesn't have the file, or if a directory with files
    /// in it is in its place.
    RestoreFile {
        path: RepoPath,
        from: Oid,
    },
    Commit(CommitRequest),
    /// `git switch --detach` to this commit.
    SwitchDetached(Oid),
    /// The branch tracks nothing, not even when it starts at a remote-tracking one.
    CreateBranch {
        name: String,
        /// Where it starts: a commit or ref name. `None` is HEAD.
        at: Option<String>,
        /// Switch to it too.
        switch: bool,
    },
    RenameBranch {
        from: String,
        to: String,
    },
    DeleteBranch {
        name: String,
        /// Delete it though it isn't merged. The caller confirms that first.
        force: bool,
    },
    /// Set the remote-tracking branch `branch` tracks, or none.
    SetUpstream {
        branch: String,
        upstream: Option<RefName>,
    },
    /// An annotated tag when there is a message, and a lightweight one otherwise.
    CreateTag {
        name: String,
        at: Option<Oid>,
        message: Option<String>,
    },
    DeleteTag(String),
    /// Merge this branch, tag or commit into HEAD.
    Merge {
        what: String,
        mode: MergeMode,
    },
    /// Rebase HEAD's branch onto this branch, tag or commit.
    Rebase {
        onto: String,
    },
    /// Rebase HEAD's commits one by one, as the user planned it: `git rebase -i` with this plan for
    /// its todo list. It stops for the user where a step is [`Edit`](RebaseAction::Edit), and
    /// succeeds then: [`RepoState::editing`](crate::RepoState::editing) says so.
    ///
    /// The range must be the one [`Intent::ShowRebase`](crate::Intent::ShowRebase) showed. If HEAD
    /// has moved since, nothing is changed and the Job fails. The caller says first which commits
    /// on a remote it rewrites. Where only HEAD's own message changes, it amends that commit.
    RebasePlan(RebasePlan),
    /// Meld what is staged into this commit of HEAD's history, which was at `head`: `git commit
    /// --fixup` and a rebase that puts it there, or an amend of HEAD's own commit. Changes that
    /// aren't staged stay as they are. Aborting it stages everything again.
    FixupStaged {
        into: Oid,
        head: Oid,
    },
    /// What [`JobSnapshot::undo_rebase`](crate::JobSnapshot::undo_rebase) offers. Changes nothing
    /// if HEAD or one of the branches has moved since, or an uncommitted change is in the way.
    UndoRebase(RebaseUndo),
    /// Apply these commits to HEAD, oldest first. A merge commit counts as what it changed from
    /// its first parent, here and in a revert.
    CherryPick(Vec<Oid>),
    /// Undo these commits with new ones, newest first.
    Revert(Vec<Oid>),
    /// Move HEAD's branch. The caller confirms a hard reset first.
    Reset {
        to: Oid,
        mode: ResetMode,
    },
    /// The second Job of a Pull: bring HEAD up to its upstream, just fetched.
    IntegrateUpstream(PullMode),
    /// Any of [`Merge`](Self::Merge), [`Rebase`](Self::Rebase) and
    /// [`IntegrateUpstream`](Self::IntegrateUpstream) in spite of local changes: git stashes them
    /// first, and puts them back once it has ended, however many conflicts it stops in before.
    /// If they conflict themselves, they stay in the stash and the Job fails with git's word on
    /// it, though the rest is done. [`JobSnapshot::autostash`](crate::JobSnapshot::autostash)
    /// says when a failed Job offers this.
    Autostash(Box<LocalWrite>),
    /// A write that keeps a copy of what it replaces, though it can keep none of some files, which
    /// are gone for good then. The output names them. The caller confirms it first, naming them.
    WithoutCopy(Box<LocalWrite>),
    /// Go on with the merge, rebase, cherry-pick or revert git stopped in, with this commit
    /// message, or the one git prepared. A step of `git am`, or of a rebase that runs on it,
    /// takes no other message than its patch's.
    Continue {
        message: Option<String>,
    },
    /// Leave out the step git stopped at.
    Skip,
    /// Give up on what git stopped in, and go back to before it.
    Abort,
    /// Stage these conflicted files as resolved.
    MarkResolved(Vec<RepoPath>),
    /// Resolve these conflicted files with one side's whole version, and stage them. Where that
    /// side deleted a file, it is deleted.
    ///
    /// A copy of what was on disk is kept first, which can be resolved in part, and
    /// [`JobSnapshot::undo`](crate::JobSnapshot::undo) puts the conflicts back with it. Fails,
    /// changing nothing, where a file is too large for that and is no side's version.
    TakeSide {
        paths: Vec<RepoPath>,
        side: Side,
    },
    /// Write a conflicted file as the user has resolved it so far, and stage it once that is all.
    ResolveConflict(Arc<ResolveConflict>),
    /// Take back a [`ResolveConflict`](Self::ResolveConflict) that staged the file.
    ReopenConflict(Arc<ReopenConflict>),
    /// `git mergetool` on this file, with the tool the user's git config names. The Job runs
    /// until the user closes the tool, and other Local write Jobs wait for it.
    OpenMergetool(RepoPath),
    /// With nothing to stash it succeeds, and the output holds git's `No local changes to save`.
    StashPush {
        /// git's own `WIP on <branch>` without one.
        message: Option<String>,
        untracked: bool,
        /// Only these files, or everything when empty. For a rename, both its paths. git
        /// refuses an untracked file here unless `untracked` is set.
        paths: Vec<RepoPath>,
    },
    /// Put a stash's changes back, staged ones as staged when they fit the index, and otherwise
    /// all as unstaged. A conflict fails the Job, with the conflicted files left to resolve.
    StashApply {
        stash: StashRef,
        /// Drop it once it applied. A conflict keeps it.
        pop: bool,
    },
    /// The caller confirms this first.
    StashDrop(StashRef),
    AddRemote {
        name: String,
        /// The Job's Snapshot shows it without any username or password, as [`SetRemoteUrl`]'s.
        ///
        /// [`SetRemoteUrl`]: Self::SetRemoteUrl
        url: String,
    },
    RenameRemote {
        from: String,
        to: String,
    },
    SetRemoteUrl {
        name: String,
        url: String,
    },
    /// Remove the remote and its remote-tracking branches.
    RemoveRemote(String),
    /// Make a worktree in this directory, which is new or empty.
    AddWorktree {
        path: PathBuf,
        head: WorktreeHead,
    },
    /// Remove a worktree and its directory. git refuses while it has changed or untracked files:
    /// [`JobSnapshot::dirty_worktree`](crate::JobSnapshot::dirty_worktree). `force` deletes them,
    /// so the caller confirms that first. Its commits and its branch stay.
    RemoveWorktree {
        path: PathBuf,
        force: bool,
    },
    /// Keep a worktree from being removed or forgotten, as when it is on a disk that isn't always
    /// there. The reason may be empty.
    LockWorktree {
        path: PathBuf,
        reason: String,
    },
    UnlockWorktree(PathBuf),
    /// Forget the worktrees whose directory is gone: those with
    /// [`prunable`](crate::Worktree::prunable) set.
    PruneWorktrees,
    /// `git submodule sync`: take each submodule's URL from `.gitmodules` again, after it changed
    /// there.
    SyncSubmodules {
        recursive: bool,
    },
    /// Set `user.name` and `user.email`, in this repository or for all of the user's.
    SetIdentity {
        name: String,
        email: String,
        global: bool,
    },
    /// Have git ignore these from now on. A tracked file stays tracked, which the output says.
    Ignore {
        rules: Vec<IgnoreRule>,
        into: IgnoreFile,
    },
    /// Take back what an earlier Job, or a command in the terminal, did. Fails, changing nothing,
    /// where the repository has moved on since.
    /// [`JobSnapshot::undo`](crate::JobSnapshot::undo) and [`HeadMove`](crate::HeadMove) make it.
    Undo(UndoStep),
    /// `git commit-graph write --reachable`, which makes a large history open fast.
    WriteCommitGraph,
}

impl LocalWrite {
    /// Unstages these entries of the Staged list, each rename from both its paths.
    pub fn unstage<'c>(changes: impl IntoIterator<Item = &'c FileChange>) -> Self {
        let mut paths = Vec::new();
        for change in changes {
            paths.push(change.path.clone());
            if let ChangeKind::Renamed { from, .. } = &change.kind {
                paths.push(from.clone());
            }
        }
        Self::Unstage(paths)
    }

    /// What it does, whatever happens to local changes or to files too large to keep.
    pub fn plain(&self) -> &Self {
        match self {
            Self::Autostash(inner) | Self::WithoutCopy(inner) => inner,
            write => write,
        }
    }

    /// This write as a Job's Snapshot names it, with no credentials in a URL.
    pub(crate) fn shown(&self) -> Self {
        match self {
            Self::AddRemote { name, url } => Self::AddRemote {
                name: name.clone(),
                url: without_credentials(url),
            },
            Self::SetRemoteUrl { name, url } => Self::SetRemoteUrl {
                name: name.clone(),
                url: without_credentials(url),
            },
            other => other.clone(),
        }
    }
}

/// What a new worktree has checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeHead {
    /// This local branch, which no other worktree may have checked out.
    Branch(String),
    /// A new branch starting `at` a commit or ref name, or at HEAD. It tracks nothing.
    New {
        name: String,
        at: Option<String>,
    },
    Detached(Oid),
}

/// What [`LocalWrite::Ignore`] ignores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IgnoreRule {
    /// This file alone, or everything in this directory when it ends in `/`.
    Path(RepoPath),
    /// A line of a `.gitignore` as it is, such as `*.log`.
    Pattern(String),
}

/// Where an [`IgnoreRule`] goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IgnoreFile {
    /// The `.gitignore` at the top of the worktree, for everyone who clones the repository.
    Root,
    /// The closest `.gitignore` above each path, or the top one where there is none, and for a
    /// pattern.
    Nearest,
    /// `.git/info/exclude`, for this clone alone.
    Exclude,
}

/// The text of a conflicted file, from [`Conflict`](crate::Conflict).
#[derive(Clone, PartialEq, Eq)]
pub struct ResolveConflict {
    pub path: RepoPath,
    /// What the user was looking at. The Job fails and changes nothing if the file or the
    /// conflict is no longer that.
    pub saw: ConflictSeen,
    /// The whole file, with the line endings and in the encoding it has on disk.
    pub content: Arc<[u8]>,
    /// Whether the file can be run, where the two sides don't agree.
    pub executable: Option<bool>,
    /// Stage it as resolved, whatever is in it: the caller confirms markers that are left.
    /// Otherwise it is only written, and stays in conflict.
    pub stage: bool,
}

/// A conflict to put back as it was. The Job fails and changes nothing if the file is no longer
/// as it was resolved, or a commit was made since.
#[derive(Clone, PartialEq, Eq)]
pub struct ReopenConflict {
    pub path: RepoPath,
    pub saw: ConflictSeen,
    /// What the file was resolved to.
    pub content: Arc<[u8]>,
    /// HEAD when it was.
    pub head: Option<Oid>,
}

// Without the content, which is the user's, and long.
impl std::fmt::Debug for ResolveConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolveConflict")
            .field("path", &self.path)
            .field("stage", &self.stage)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ReopenConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReopenConflict")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// What [`LocalWrite::ApplyPart`] does with the part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchTarget {
    /// Into the index.
    Stage,
    /// In reverse, out of the index.
    Unstage,
    /// In reverse, out of the worktree. The caller confirms this first.
    Discard,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitRequest {
    /// The whole message, subject first. Passed on stdin, never as an argument. A line that
    /// starts with `#` is part of it.
    pub message: String,
    /// Replace HEAD's commit instead of adding one.
    pub amend: bool,
    /// Skip the pre-commit and commit-msg hooks.
    pub no_verify: bool,
    /// Add a `Signed-off-by` line.
    pub sign_off: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeMode {
    /// As the user's config says: fast-forward when possible, by default.
    #[default]
    Default,
    FastForwardOnly,
    /// Always make a merge commit.
    NoFastForward,
    /// Stage the result without committing.
    Squash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetMode {
    /// Move the branch only.
    Soft,
    /// Reset the index too.
    Mixed,
    /// Reset the index and the worktree, losing uncommitted changes. A copy is kept first of the
    /// untracked files it replaces, which [`JobSnapshot::restore_discarded`] offers back.
    ///
    /// [`JobSnapshot::restore_discarded`]: crate::JobSnapshot::restore_discarded
    Hard,
}

/// What becomes of the commits after `base`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebasePlan {
    /// The commit the first one goes onto. `None` when that is the first of all.
    pub base: Option<Oid>,
    /// Each commit of the range once, the ones to drop too, oldest first as git takes them. Only
    /// commits of one [`stretch`](crate::RebaseCommit::stretch) can change places.
    pub steps: Vec<RebaseStep>,
    /// Where HEAD was when the user saw the commits.
    pub expected_head: Oid,
    /// Stash uncommitted changes and put them back at the end. git refuses to start with any
    /// otherwise.
    pub autostash: bool,
    /// Move the other branches that point into the range along: `--update-refs`, git 2.38.
    pub update_refs: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseStep {
    pub commit: Oid,
    pub action: RebaseAction,
}

/// What a rebase does with one commit. A merge commit can only be picked or reworded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebaseAction {
    Pick,
    /// Pick it with this message. A line that starts with `#` is part of it.
    Reword(String),
    /// Pick it, and stop for the user to change it.
    Edit,
    /// Meld it into the commit before it, which gets this message. Of several in a row the last
    /// one's counts.
    Squash(String),
    /// Meld it into the commit before it, whose message stays.
    Fixup,
    Drop,
}

/// Where a rebase moved HEAD, and the way back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseUndo {
    /// HEAD's branch, or `HEAD` while it was detached.
    pub head: MovedRef,
    /// The branches that moved along.
    pub others: Vec<MovedRef>,
    /// The commit HEAD was at when what was staged was melded: whatever `head` goes back to has
    /// over it is staged again.
    pub staged_on: Option<Oid>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedRef {
    pub name: RefName,
    /// Where it was moved to, and has to be still.
    pub from: Oid,
    /// Where it goes back to.
    pub to: Oid,
}

/// How a Pull brings the branch up to its upstream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PullMode {
    /// Fail rather than merge or rebase when the branches have diverged.
    #[default]
    FastForwardOnly,
    Merge,
    Rebase,
}

/// A side of a conflict, named as `git checkout` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

/// A stash entry. Its index shifts when another is dropped, so the Job checks that the entry
/// at `index` is still `target` and fails, changing nothing, if it isn't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashRef {
    pub index: usize,
    pub target: Oid,
}

/// What to push.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PushRequest {
    /// As the user's own `git push` would.
    #[default]
    Configured,
    Branch {
        /// The local branch, by its short name.
        branch: String,
        remote: String,
        /// Its name on the remote.
        to: String,
        set_upstream: bool,
        /// Replace the remote's branch, but only commits that this branch once had, such as those
        /// a rebase or an amend rewrote. Anything else there, even if a background fetch has
        /// brought it here, makes the push fail as [`StaleLease`](crate::PushRejection::StaleLease).
        /// The caller confirms this first.
        force_with_lease: bool,
        /// Push the annotated tags that point into it too: `--follow-tags`.
        tags: bool,
    },
    /// Replace the remote's branch `to` with this one, whatever is lost, as long as it is still at
    /// `expected`: the commit the user was shown and confirmed. For after a
    /// [`StaleLease`](crate::PushRejection::StaleLease).
    Overwrite {
        branch: String,
        remote: String,
        to: String,
        expected: Oid,
    },
    Tag {
        remote: String,
        tag: String,
    },
    /// Delete this branch on the remote, as long as it is still at `expected`: the commit the user
    /// was shown and confirmed. An automatic fetch can have brought more since.
    DeleteBranch {
        remote: String,
        branch: String,
        expected: Oid,
    },
    DeleteTag {
        remote: String,
        tag: String,
    },
}
