//! What a repository is in the middle of, and what the UI needs to know of its config.

use std::path::PathBuf;

use crate::{Oid, RefName};

/// An operation git stopped in the middle of, for the user to continue or abort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InProgress {
    Merge,
    CherryPick {
        commit: Oid,
    },
    Revert {
        commit: Oid,
    },
    Rebase {
        /// The branch being rebased, by its short name. `None` when HEAD was detached.
        branch: Option<String>,
        onto: Option<Oid>,
        /// The step git is at, from 1, and how many there are. Both are 0 until git has counted
        /// them, as while the terminal has the todo list open in an editor.
        step: usize,
        total: usize,
    },
    /// `git am`, applying mailed patches.
    ApplyMailbox,
    Bisect,
}

impl InProgress {
    /// The git subcommand that continues, skips or aborts it.
    pub fn command(&self) -> &'static str {
        match self {
            InProgress::Merge => "merge",
            InProgress::CherryPick { .. } => "cherry-pick",
            InProgress::Revert { .. } => "revert",
            InProgress::Rebase { .. } => "rebase",
            InProgress::ApplyMailbox => "am",
            InProgress::Bisect => "bisect",
        }
    }

    /// Whether git can skip the current step of it.
    pub fn can_skip(&self) -> bool {
        !matches!(self, InProgress::Merge)
    }
}

/// One configured remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// `remote.<name>.url` without what signs in to it: a password, and over http(s) the user name
    /// too, which can be a token.
    pub url: String,
    /// Something was left out of `url`. A new URL replaces that too.
    pub hides_sign_in: bool,
}

/// The repository's state beyond its refs and files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoState {
    pub in_progress: Option<InProgress>,
    /// The commit a rebase has stopped at for the user to change, as its plan said to. `None` when
    /// it stopped for any other reason, such as a conflict.
    pub editing: Option<Oid>,
    /// The message git prepared for the next commit, such as a merge's, without comment lines.
    pub prepared_message: Option<String>,
    /// Sorted by name.
    pub remotes: Vec<Remote>,
    /// `user.name` and `user.email`, when each is set.
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    /// Someone is named to commit as, by these, by `author.*` and `committer.*`, or by the
    /// environment. Without, git refuses to commit, or makes a name and an address up from the
    /// computer's.
    pub has_identity: bool,
    /// `commit.gpgSign`: git signs every commit, and fails where it can't.
    pub signs_commits: bool,
    pub commit_template: Option<CommitTemplate>,
    /// What starts a comment line in a message git prepares: `core.commentChar`, or `#`. It is
    /// text like any other in a message Cairn commits.
    pub comment_prefix: String,
    /// Whether the repository keeps files in Git LFS, and whether that works here. `None` when it
    /// uses none, going by the `.gitattributes` at the top, `.git/info/attributes` and what LFS
    /// itself keeps in the git dir.
    pub lfs: Option<Lfs>,
    /// Every worktree of the repository, the main one first. Empty when this is the only one.
    pub worktrees: Vec<Worktree>,
}

impl RepoState {
    /// The worktree beside this one that has this branch checked out. git refuses to switch to
    /// such a branch, and to delete it.
    pub fn checked_out_elsewhere(&self, branch: &RefName) -> Option<&Worktree> {
        self.worktrees
            .iter()
            .find(|worktree| !worktree.is_current && worktree.branch.as_ref() == Some(branch))
    }
}

/// Whether Git LFS works for a repository that uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lfs {
    Ready,
    /// It is installed, and git isn't told to use it: `git lfs install` does that. Until then
    /// files are checked out as pointers, and staged as they are.
    NotSetUp,
    /// There is no `git-lfs` to run.
    Missing,
}

/// One worktree of the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// `None` before its branch's first commit, and in a bare repository.
    pub head: Option<Oid>,
    /// `None` when its HEAD is detached.
    pub branch: Option<RefName>,
    /// The one the repository itself lives in, which can't be removed.
    pub is_main: bool,
    /// The one that is open.
    pub is_current: bool,
    /// The main one is a bare repository, with no files.
    pub is_bare: bool,
    /// Locked, with the reason given, which may be empty. git then neither removes nor forgets it.
    pub locked: Option<String>,
    /// Its directory is gone, says git, and why. Pruning forgets it.
    pub prunable: Option<String>,
}

/// The file `commit.template` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitTemplate {
    /// What a new message starts as: the file without its comment lines, which git would take out.
    /// Often empty, where the file only says what to write.
    pub message: String,
    /// The file as it is, comment lines too.
    pub whole: String,
}
