//! What HEAD did lately, from its reflog: Cairn's Jobs and the terminal's commands alike.

use std::path::Path;

use crate::credentials::hide;
use crate::scheduler::JobContext;
use crate::{
    Head, Intent, LocalWrite, MoveBack, Oid, Operation, Position, Refs, SwitchTarget, Undo,
    UndoStep, fallback,
};

/// One thing that moved HEAD. A rebase is one, however many commits it made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadMove {
    pub action: HeadAction,
    /// What git noted beside the action, such as a commit's subject.
    pub detail: String,
    /// `None` for the first commit, and where the reflog doesn't go further back.
    pub from: Option<Oid>,
    pub to: Oid,
    /// The branch HEAD was on afterwards, by its short name, unless it was detached or that can't
    /// be told.
    pub branch: Option<String>,
    /// In seconds since 1970.
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadAction {
    Commit,
    Amend,
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Reset,
    Pull,
    /// Between branches, or to a commit. As git was told them, so a commit can be a short id.
    Switch {
        from: String,
        to: String,
    },
    Clone,
    /// Anything else, as git or a tool that names its own actions wrote it.
    Other(String),
}

impl HeadMove {
    /// Takes this one back, if it is what HEAD did last: the first of a
    /// [`HeadMovesSnapshot`](crate::HeadMovesSnapshot), with refs read since.
    pub fn undo(&self, refs: &Refs) -> Option<Undo> {
        let now = position(&refs.head);
        if now.at.as_ref() != Some(&self.to) || now.branch != self.branch {
            return None;
        }
        let (operation, how) = match &self.action {
            HeadAction::Switch { from, .. } => {
                let to = if refs.local.iter().any(|b| b.name.short() == from) {
                    SwitchTarget::Branch(from.clone())
                } else {
                    SwitchTarget::Detached(self.from.clone()?)
                };
                return Some(Undo::step(UndoStep::SwitchBack {
                    from: now,
                    to,
                    remove: false,
                }));
            }
            HeadAction::Commit => (Operation::Commit, MoveBack::KeepAll),
            HeadAction::Amend => (Operation::Amend, MoveBack::KeepAll),
            HeadAction::Merge => (Operation::Merge, MoveBack::KeepChanges),
            HeadAction::Rebase => (Operation::Rebase, MoveBack::KeepChanges),
            HeadAction::CherryPick => (Operation::CherryPick, MoveBack::KeepChanges),
            HeadAction::Revert => (Operation::Revert, MoveBack::KeepChanges),
            HeadAction::Pull => (Operation::Pull, MoveBack::KeepChanges),
            // The reflog doesn't say which kind it was, and this one loses nothing after any.
            HeadAction::Reset => (Operation::Reset, MoveBack::KeepChanges),
            HeadAction::Other(_) => (Operation::Other, MoveBack::KeepChanges),
            HeadAction::Clone => return None,
        };
        // Only a first commit has nothing before it. Any other is where the reflog ends.
        if self.from.is_none() && self.action != HeadAction::Commit {
            return None;
        }
        (self.from.as_ref() != Some(&self.to)).then(|| {
            Undo::step(UndoStep::Move {
                from: now,
                to: self.from.clone(),
                how,
                operation,
                redo: false,
            })
        })
    }

    /// Goes back to where HEAD was right after this. The branch HEAD is on moves only if it is the
    /// same one. Another branch is switched to where it is still at that commit, and otherwise the
    /// commit itself is, so no other branch ever moves. `None` when HEAD is there now.
    pub fn go_back(&self, refs: &Refs) -> Option<Undo> {
        let now = position(&refs.head);
        let id = self.to.short(7);
        if now.branch == self.branch {
            if now.at.as_ref() == Some(&self.to) {
                return None;
            }
            let Some(branch) = &now.branch else {
                return Some(self.look());
            };
            return Some(Undo {
                what: format!("Move {branch} back to {id}"),
                intent: Intent::Write(LocalWrite::Undo(UndoStep::Move {
                    to: Some(self.to.clone()),
                    how: MoveBack::KeepChanges,
                    operation: Operation::Other,
                    redo: false,
                    from: now,
                })),
            });
        }
        let still_there = |branch: &&String| {
            let mut local = refs.local.iter();
            local.any(|entry| entry.name.short() == **branch && entry.target == self.to)
        };
        Some(match self.branch.as_ref().filter(still_there) {
            Some(branch) => Undo {
                what: format!("Switch back to {branch}"),
                intent: Intent::Switch(branch.clone()),
            },
            None => self.look(),
        })
    }

    fn look(&self) -> Undo {
        Undo {
            what: format!("Check out {}", self.to.short(7)),
            intent: Intent::Write(LocalWrite::SwitchDetached(self.to.clone())),
        }
    }
}

fn position(head: &Head) -> Position {
    match head {
        Head::Branch { name, target } => Position {
            branch: Some(name.short().to_owned()),
            at: target.clone(),
        },
        Head::Detached { target } => Position {
            branch: None,
            at: Some(target.clone()),
        },
    }
}

/// One line of the reflog.
struct Entry {
    to: Oid,
    at: i64,
    what: String,
}

/// Reads the newest `most` moves.
pub(crate) fn read(path: &Path, job: &JobContext, most: usize) -> Result<Vec<HeadMove>, String> {
    let run = |args: &[&str]| fallback::run_raw(path, job.cli_stop(), args);
    let head = run(&["symbolic-ref", "--quiet", "HEAD"])?;
    let on = String::from_utf8_lossy(&head.stdout).trim_end().to_owned();
    if !run(&["rev-parse", "--quiet", "--verify", "HEAD"])?
        .status
        .success()
    {
        // Before the first commit there is no log, unless undoing that commit left one.
        return Ok(Vec::new());
    }
    // One more than asked for says where the last one came from. A rebase takes several.
    let count = format!("--max-count={}", most.saturating_mul(4).max(200));
    let out = run(&[
        "log",
        "--walk-reflogs",
        "-z",
        "--no-show-signature",
        "--date=raw",
        &count,
        "--format=%H%x00%gd%x00%gs",
        "HEAD",
        "--",
    ])?
    .success()
    .map_err(|e| e.to_string())?;
    let fields: Vec<&[u8]> = out.records().collect();
    let entries = fields.as_chunks::<3>().0.iter().map(|[id, date, what]| {
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        // `HEAD@{1700000000 +0100}`
        let date = text(date);
        let seconds = date.split(['{', ' ']).nth(1);
        Entry {
            to: Oid::from_hex(text(id)),
            at: seconds.and_then(|s| s.parse().ok()).unwrap_or_default(),
            what: hide(&text(what)).into_owned(),
        }
    });
    let branch = on.strip_prefix("refs/heads/").map(str::to_owned);
    let mut moves = moves(entries.collect(), branch);
    moves.truncate(most);
    Ok(moves)
}

/// The moves that `entries` tell of, newest first as they are, given the branch HEAD is on now.
fn moves(entries: Vec<Entry>, mut branch: Option<String>) -> Vec<HeadMove> {
    let mut moves: Vec<HeadMove> = Vec::new();
    let mut rest = entries.as_slice();
    while let Some((Entry { to, at, what }, older)) = rest.split_first() {
        // HEAD is detached during a rebase, and was on the same branch before.
        rest = &older[steps_before(what, older)..];
        let (action, detail) = action(what);
        let from = rest.first().map(|entry| entry.to.clone());
        let before = match &action {
            HeadAction::Switch { from, .. } => Some(from.clone()).filter(|name| !is_id(name)),
            _ => renamed_from(what).map_or_else(|| branch.clone(), |name| Some(name.to_owned())),
        };
        moves.push(HeadMove {
            action,
            detail,
            from,
            to: to.clone(),
            branch: std::mem::replace(&mut branch, before),
            at: *at,
        });
    }
    moves
}

/// How many of the `older` entries belong to the rebase that `what` is the newest entry of: all down
/// to its start, with the commits made by hand where it stopped.
fn steps_before(what: &str, older: &[Entry]) -> usize {
    let Some(command) = step_of(what).filter(|_| !is_start(what)) else {
        return 0;
    };
    let of_another = |entry: &&Entry| is_end(&entry.what) || entry.what.starts_with("checkout:");
    let reach = older.iter().take_while(|entry| !of_another(entry)).count();
    let is_step = |entry: &Entry| step_of(&entry.what) == Some(command);
    let started = older[..reach]
        .iter()
        .position(|entry| is_step(entry) && is_start(&entry.what));
    match started {
        Some(start) => start + 1,
        None => older[..reach].iter().take_while(|e| is_step(e)).count(),
    }
}

/// The command that this is one step of, for the steps of a rebase: `rebase (pick): subject`, or
/// `pull --rebase (finish): returning to refs/heads/main`.
fn step_of(what: &str) -> Option<&str> {
    let command = what.split(':').next()?.split(' ').next()?;
    (command == "rebase" || (command == "pull" && marks(what, "("))).then_some(command)
}

fn is_start(what: &str) -> bool {
    marks(what, "(start)")
}

fn is_end(what: &str) -> bool {
    marks(what, "(finish)") || marks(what, "(abort)") || marks(what, "finished")
}

fn marks(what: &str, mark: &str) -> bool {
    what.split(':').next().is_some_and(|w| w.contains(mark))
}

/// The branch HEAD was on before `Branch: renamed refs/heads/old to refs/heads/new`.
fn renamed_from(what: &str) -> Option<&str> {
    let names = what.strip_prefix("Branch: renamed refs/heads/")?;
    names.split_once(" to refs/heads/").map(|(from, _)| from)
}

/// git names a detached HEAD by its whole id.
fn is_id(name: &str) -> bool {
    matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// What git's note means: `commit (amend): subject`, `merge topic: Fast-forward`, and so on.
fn action(what: &str) -> (HeadAction, String) {
    let (before, detail) = what.split_once(": ").unwrap_or((what, ""));
    let detail = detail.to_owned();
    let mut words = before.split(' ');
    let action = match (words.next().unwrap_or_default(), words.next()) {
        ("commit", Some("(amend)")) => HeadAction::Amend,
        ("commit", Some("(merge)")) => HeadAction::Merge,
        ("commit", Some("(cherry-pick)")) => HeadAction::CherryPick,
        ("commit", _) => HeadAction::Commit,
        ("merge", Some(_)) => return (HeadAction::Merge, before["merge ".len()..].to_owned()),
        ("pull", _) => HeadAction::Pull,
        ("rebase", _) => HeadAction::Rebase,
        ("cherry-pick", _) => HeadAction::CherryPick,
        ("revert", _) => HeadAction::Revert,
        ("reset", _) => HeadAction::Reset,
        ("clone", _) => HeadAction::Clone,
        ("checkout", _) => {
            let names = detail
                .strip_prefix("moving from ")
                .and_then(|names| names.split_once(" to "));
            match names {
                Some((from, to)) => HeadAction::Switch {
                    from: from.to_owned(),
                    to: to.to_owned(),
                },
                None => HeadAction::Other(before.to_owned()),
            }
        }
        _ => HeadAction::Other(before.to_owned()),
    };
    (action, detail)
}
