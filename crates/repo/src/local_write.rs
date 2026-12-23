//! Everything the user can change in the local repository, as data: one [`LocalWrite`] is one
//! Local write Job. How each runs git: [`writes`](crate::writes).

use std::sync::Arc;

use cairn_diff::Selection;

use crate::{DiffRequest, FileDiff, Oid, RefName, RepoPath};

/// One change to the local repository. Paths are never empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalWrite {
    /// Stage these files as they are in the worktree, deletions and untracked files included.
    Stage(Vec<RepoPath>),
    StageAll,
    /// Take these files' staged changes back out of the index. The worktree stays as it is.
    Unstage(Vec<RepoPath>),
    UnstageAll,
    /// Stage, unstage or discard part of a file's diff. The Job reads the diff again and fails,
    /// changing nothing, if it is no longer what the user `saw`: `git apply` would otherwise find
    /// a similar place for the lines and put them there without a word.
    ApplyPart {
        /// The diff they were looking at. It must not ignore whitespace.
        request: DiffRequest,
        saw: Arc<FileDiff>,
        part: Selection,
        to: PatchTarget,
    },
    /// Throw away these files' unstaged changes. An untracked file is deleted. It can't be
    /// undone through git, so the caller confirms it first.
    Discard(Vec<RepoPath>),
    Commit(CommitRequest),
    /// `git switch --detach` to this commit.
    SwitchDetached(Oid),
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
    /// Apply these commits to HEAD, oldest first.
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
    /// Go on with the merge, rebase, cherry-pick or revert git stopped in, with this commit
    /// message, or the one git prepared.
    Continue {
        message: Option<String>,
    },
    /// Leave out the step git stopped at.
    Skip,
    /// Give up on what git stopped in, and go back to before it.
    Abort,
    /// Stage these conflicted files as resolved.
    MarkResolved(Vec<RepoPath>),
    /// Resolve these conflicted files with one side's whole version, and stage them.
    TakeSide {
        paths: Vec<RepoPath>,
        side: Side,
    },
    /// `git mergetool` on this file. The Job runs until the user closes the tool.
    OpenMergetool(RepoPath),
    StashPush {
        message: Option<String>,
        untracked: bool,
        /// Only these files, or everything when empty.
        paths: Vec<RepoPath>,
    },
    StashApply {
        stash: StashRef,
        /// Drop it once it applied.
        pop: bool,
    },
    /// The caller confirms this first.
    StashDrop(StashRef),
    AddRemote {
        name: String,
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
    /// `git commit-graph write --reachable`, which makes a large history open fast.
    WriteCommitGraph,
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
    /// The whole message, subject first. Passed on stdin, never as an argument.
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
    /// Reset the index and the worktree, losing uncommitted changes.
    Hard,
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
    /// Delete this branch on the remote, unless it has moved since the last fetch. The caller
    /// confirms this first.
    DeleteBranch {
        remote: String,
        branch: String,
    },
    DeleteTag {
        remote: String,
        tag: String,
    },
}
