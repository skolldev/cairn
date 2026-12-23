//! What a repository is in the middle of, and what the UI needs to know of its config.

use crate::Oid;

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
    /// The message git prepared for the next commit, such as a merge's, without comment lines.
    pub prepared_message: Option<String>,
    /// Sorted by name.
    pub remotes: Vec<Remote>,
    /// `user.name` and `user.email`, when each is set.
    pub user_name: Option<String>,
    pub user_email: Option<String>,
}
