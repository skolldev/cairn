//! Taking back what a Job did, as data for the UI. How each step runs: `writes::undo`.

use crate::Head;
#[cfg(doc)]
use crate::JobSnapshot;
use crate::{ConflictSeen, InProgress, Intent, LocalWrite, Oid, RepoPath, Side, SwitchTarget};

/// An offer to take something back.
#[derive(Clone, Debug)]
pub struct Undo {
    /// What a button or a menu entry says, such as `Undo commit` or `Bring back the branch x`.
    pub what: String,
    /// Does it, as one Local write Job. That fails and changes nothing where the repository has
    /// moved on since, or where uncommitted work would be lost.
    pub intent: Intent,
}

impl Undo {
    /// With the copy its Job kept, for a step that needs it.
    pub(crate) fn with_copy(mut self, copy: Option<Oid>) -> Self {
        if let Intent::Write(LocalWrite::Undo(UndoStep::ReopenConflicts(taken))) = &mut self.intent
        {
            taken.copy = copy;
        }
        self
    }

    pub(crate) fn step(step: UndoStep) -> Self {
        Self {
            what: step.what(),
            intent: Intent::Write(LocalWrite::Undo(step)),
        }
    }
}

/// Where HEAD is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position {
    /// The branch HEAD is on, by its short name, or `None` when it is detached.
    pub branch: Option<String>,
    /// `None` before the branch's first commit.
    pub at: Option<Oid>,
}

impl Position {
    pub(crate) fn of(head: Head) -> Self {
        match head {
            Head::Branch { name, target } => Self {
                branch: name.is_local_branch().then(|| name.short().to_owned()),
                at: target,
            },
            Head::Detached { target } => Self {
                branch: None,
                at: Some(target),
            },
        }
    }
}

/// What [`LocalWrite::Undo`] takes back. [`JobSnapshot::undo`] and
/// [`HeadMove`](crate::HeadMove) make these: each names what it was made for, so that the Job can
/// tell whether that still stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UndoStep {
    /// Move the branch HEAD is on, or a detached HEAD, off `from` and to the commit `to`.
    Move {
        from: Position,
        /// `None` is before the first commit.
        to: Option<Oid>,
        how: MoveBack,
        operation: Operation,
        /// It goes forward again, to where an undo came from.
        redo: bool,
    },
    /// Switch back from the branch or commit `from`.
    SwitchBack {
        from: Position,
        to: SwitchTarget,
        /// Delete the branch HEAD is on now too: the switch had made it.
        remove: bool,
    },
    /// Make a deleted branch again, with its config, such as its upstream.
    RestoreBranch {
        name: String,
        at: Oid,
        config: Vec<(String, String)>,
    },
    /// Delete a branch just made.
    RemoveBranch { name: String, at: Oid },
    /// Make a deleted tag again.
    RestoreTag {
        name: String,
        /// The tag object, for an annotated tag.
        at: Oid,
    },
    /// List a dropped stash again, as the newest.
    RestoreStash { target: Oid, message: String },
    /// Put files back in conflict that [`LocalWrite::TakeSide`] resolved, as they were on disk.
    ReopenConflicts(TakenSide),
}

/// What a [`LocalWrite::TakeSide`] resolved, and what was there before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenSide {
    pub side: Side,
    /// Each file with its stages in the index.
    pub conflicts: Vec<(RepoPath, ConflictSeen)>,
    /// Those of them that weren't on disk.
    pub absent: Vec<RepoPath>,
    pub head: Option<Oid>,
    pub in_progress: Option<InProgress>,
    /// The copy the Job kept of those that were.
    pub copy: Option<Oid>,
}

/// What happens to the files when HEAD moves back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveBack {
    /// The index and the worktree stay, so what was committed is staged again.
    KeepAll,
    /// The worktree stays, and the index follows. Refused while something is staged.
    KeepWorktree,
    /// The files follow, except for uncommitted changes. git refuses where the two meet.
    KeepChanges,
}

/// What moved HEAD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Commit,
    Amend,
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Reset,
    Pull,
    /// Anything else, such as a command from the terminal.
    Other,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Operation::Commit => "commit",
            Operation::Amend => "amend",
            Operation::Merge => "merge",
            Operation::Rebase => "rebase",
            Operation::CherryPick => "cherry-pick",
            Operation::Revert => "revert",
            Operation::Reset => "reset",
            Operation::Pull => "pull",
            Operation::Other => "move",
        }
    }
}

impl UndoStep {
    /// What a button that takes this step says.
    pub fn what(&self) -> String {
        match self {
            // What it was has no name, so this says where HEAD goes.
            UndoStep::Move {
                operation: Operation::Other,
                from,
                to: Some(to),
                ..
            } => {
                let what = from.branch.as_deref().unwrap_or("HEAD");
                format!("Move {what} to {}", to.short(7))
            }
            UndoStep::Move {
                operation, redo, ..
            } => {
                let verb = if *redo { "Redo" } else { "Undo" };
                format!("{verb} {}", operation.name())
            }
            UndoStep::SwitchBack { to, .. } => format!("Switch back to {}", target(to)),
            UndoStep::RestoreBranch { name, .. } => format!("Bring back the branch {name}"),
            UndoStep::RemoveBranch { name, .. } => format!("Delete the new branch {name}"),
            UndoStep::RestoreTag { name, .. } => format!("Bring back the tag {name}"),
            UndoStep::RestoreStash { .. } => "Bring back the stash".to_owned(),
            UndoStep::ReopenConflicts(taken) => match &taken.conflicts[..] {
                [(path, _)] => format!("Bring back the conflict in {path}"),
                several => format!("Bring back the conflicts in {} files", several.len()),
            },
        }
    }
}

fn target(to: &SwitchTarget) -> &str {
    match to {
        SwitchTarget::Branch(name) | SwitchTarget::New { name, .. } => name,
        SwitchTarget::Remote(name) => name.short(),
        SwitchTarget::Detached(id) => id.short(7),
    }
}
