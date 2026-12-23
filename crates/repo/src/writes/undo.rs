//! Undoing what a Local write Job did: what to remember before it runs, what to offer after it,
//! and how each step back runs.

use super::Write;
use crate::state::Reading;
use crate::undo::{MoveBack, Operation, Position, Undo, UndoStep};
use crate::{
    InProgress, LocalWrite, Oid, RepoPath, ResetMode, Side, StashRef, SwitchTarget, switch,
};

/// What a Job is about to change that can be taken back.
pub(crate) enum Undoable {
    Head(Operation, MoveBack),
    /// A redo of an undo that moved HEAD, or the other way round.
    Again(Operation, MoveBack, bool),
    /// It ends a merge, a rebase or a pick, by committing or skipping the last step.
    Going,
    Switch {
        makes_branch: bool,
    },
    NewBranch(String),
    Renamed {
        from: String,
        to: String,
    },
    DeletedBranch(String),
    DeletedTag(String),
    DroppedStash(StashRef),
    TakenSide(Vec<RepoPath>, Side),
}

impl Undoable {
    pub(crate) fn of(write: &LocalWrite) -> Option<Self> {
        use MoveBack::*;
        use Operation::*;
        Some(match write.plain() {
            LocalWrite::Commit(request) if request.amend => Self::Head(Amend, KeepAll),
            LocalWrite::Commit(_) | LocalWrite::Continue { .. } | LocalWrite::Skip => Self::Going,
            LocalWrite::Merge { .. } => Self::Head(Merge, KeepChanges),
            LocalWrite::Rebase { .. } => Self::Head(Rebase, KeepChanges),
            LocalWrite::CherryPick(_) => Self::Head(CherryPick, KeepChanges),
            LocalWrite::Revert(_) => Self::Head(Operation::Revert, KeepChanges),
            LocalWrite::IntegrateUpstream(_) => Self::Head(Pull, KeepChanges),
            LocalWrite::Reset { mode, .. } => Self::Head(
                Reset,
                match mode {
                    ResetMode::Soft => KeepAll,
                    ResetMode::Mixed => KeepWorktree,
                    ResetMode::Hard => KeepChanges,
                },
            ),
            LocalWrite::Undo(UndoStep::Move {
                how,
                operation,
                redo,
                ..
            }) => Self::Again(*operation, *how, !redo),
            LocalWrite::SwitchDetached(_) | LocalWrite::Undo(UndoStep::SwitchBack { .. }) => {
                Self::Switch {
                    makes_branch: false,
                }
            }
            LocalWrite::CreateBranch { switch: true, .. } => Self::Switch { makes_branch: true },
            LocalWrite::CreateBranch { name, .. } => Self::NewBranch(name.clone()),
            LocalWrite::RenameBranch { from, to } => Self::Renamed {
                from: from.clone(),
                to: to.clone(),
            },
            LocalWrite::DeleteBranch { name, .. } => Self::DeletedBranch(name.clone()),
            LocalWrite::DeleteTag(name) => Self::DeletedTag(name.clone()),
            LocalWrite::StashDrop(stash) => Self::DroppedStash(stash.clone()),
            LocalWrite::TakeSide { paths, side } => Self::TakenSide(paths.clone(), *side),
            _ => return None,
        })
    }

    /// Reads what an undo will need, before the Job changes it. `None` where that can't be told,
    /// which is no reason for the Job not to run.
    pub(crate) fn before(self, write: &Write) -> Option<Before> {
        Some(match self {
            Self::Head(operation, how) => Before::Moves {
                from: position(write).ok()?,
                operation,
                how,
                redo: false,
            },
            Self::Again(operation, how, redo) => Before::Moves {
                from: position(write).ok()?,
                operation,
                how,
                redo,
            },
            Self::Going => {
                let (from, operation) = started_from(write).ok()?;
                let how = match operation {
                    Operation::Commit => MoveBack::KeepAll,
                    _ => MoveBack::KeepChanges,
                };
                Before::Moves {
                    from,
                    operation,
                    how,
                    redo: false,
                }
            }
            Self::Switch { makes_branch } => Before::Switches {
                from: position(write).ok()?,
                makes_branch,
            },
            Self::NewBranch(name) => Before::NewBranch(name),
            Self::Renamed { from, to } => Before::Known(Undo {
                what: format!("Rename {to} back to {from}"),
                intent: crate::Intent::Write(LocalWrite::RenameBranch { from: to, to: from }),
            }),
            Self::DeletedBranch(name) => Before::Known(Undo::step(UndoStep::RestoreBranch {
                at: id_of(write, &format!("refs/heads/{name}")).ok()??,
                config: branch_config(write, &name).ok()?,
                name,
            })),
            Self::DeletedTag(name) => Before::Known(Undo::step(UndoStep::RestoreTag {
                at: id_of(write, &format!("refs/tags/{name}")).ok()??,
                name,
            })),
            Self::DroppedStash(stash) => {
                let message = stash_message(write, &stash).ok()?;
                Before::Known(Undo::step(UndoStep::RestoreStash {
                    target: stash.target,
                    message,
                }))
            }
            Self::TakenSide(paths, side) => {
                let taken = super::conflict::before_taking(write, paths, side).ok()?;
                Before::Known(Undo::step(UndoStep::ReopenConflicts(taken)))
            }
        })
    }
}

/// How things were before a Job ran.
pub(crate) enum Before {
    Moves {
        from: Position,
        operation: Operation,
        how: MoveBack,
        redo: bool,
    },
    Switches {
        from: Position,
        makes_branch: bool,
    },
    NewBranch(String),
    /// Whatever the Job did, this takes it back.
    Known(Undo),
}

impl Before {
    /// What to offer now that the Job has succeeded, or `None` where it changed nothing.
    pub(crate) fn after(self, write: &Write) -> Option<Undo> {
        match self {
            Self::Moves {
                from,
                operation,
                how,
                redo,
            } => {
                let now = position(write).ok()?;
                (now.branch == from.branch && now.at != from.at).then(|| {
                    Undo::step(UndoStep::Move {
                        from: now,
                        to: from.at,
                        how,
                        operation,
                        redo,
                    })
                })
            }
            Self::Switches { from, makes_branch } => {
                let now = position(write).ok()?;
                let to = match (from.branch, from.at) {
                    // git can't switch back to a branch that has no commit yet.
                    (_, None) => return None,
                    (Some(branch), _) => SwitchTarget::Branch(branch),
                    (None, Some(id)) => SwitchTarget::Detached(id),
                };
                let moved = match &to {
                    SwitchTarget::Branch(branch) => now.branch.as_ref() != Some(branch),
                    SwitchTarget::Detached(id) => {
                        now.branch.is_some() || now.at.as_ref() != Some(id)
                    }
                    _ => false,
                };
                moved.then(|| {
                    Undo::step(UndoStep::SwitchBack {
                        from: now,
                        to,
                        remove: makes_branch,
                    })
                })
            }
            Self::NewBranch(name) => {
                let at = id_of(write, &format!("refs/heads/{name}")).ok()??;
                Some(Undo::step(UndoStep::RemoveBranch { name, at }))
            }
            Self::Known(undo) => Some(undo),
        }
    }
}

/// Where HEAD is now. gix answers in well under a millisecond, and this runs before and after
/// every commit: a git process each time took a commit over its Budget.
pub(super) fn position(write: &Write) -> Result<Position, String> {
    match cairn_read::Repo::open(write.workdir) {
        Ok(repo) if !repo.reduced_trust() => match repo.head() {
            Ok(head) => return Ok(Position::of(head)),
            Err(error) => tracing::debug!(%error, "gix couldn't read HEAD; asking git"),
        },
        _ => {}
    }
    position_from_git(write)
}

fn position_from_git(write: &Write) -> Result<Position, String> {
    // The options count for what comes after them.
    let out = write.ask(["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"])?;
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    let short = |name: &str| name.strip_prefix("refs/heads/").map(str::to_owned);
    if let [id, name] = lines[..]
        && out.status.success()
    {
        return Ok(Position {
            branch: short(name),
            at: Some(Oid::from_hex(id)),
        });
    }
    let unborn = write
        .ask(["symbolic-ref", "--quiet", "HEAD"])?
        .success()
        .map_err(|e| e.to_string())?;
    Ok(Position {
        branch: short(String::from_utf8_lossy(&unborn.stdout).trim_end()),
        at: None,
    })
}

fn reading(write: &Write) -> Result<Reading, String> {
    let ask = |args: &[&str]| write.ask(args.iter().copied());
    Reading::take(write.workdir, &ask)
}

/// Where HEAD was before what is in progress began, and what that is. Without anything in
/// progress, where it is now, for a plain commit.
fn started_from(write: &Write) -> Result<(Position, Operation), String> {
    let reading = reading(write)?;
    let line = |name: &str| {
        let text = std::fs::read_to_string(reading.git_dir.join(name)).ok()?;
        Some(text.trim().to_owned()).filter(|line| !line.is_empty())
    };
    let now = position(write)?;
    // git keeps where a list of commits started, for its own `--abort`.
    let before_list = |now: Position| match line("sequencer/head") {
        Some(id) => Position {
            at: Some(Oid::from_hex(id)),
            ..now
        },
        None => now,
    };
    Ok(match reading.state.in_progress {
        None => (now, Operation::Commit),
        Some(InProgress::Merge) => (now, Operation::Merge),
        Some(InProgress::CherryPick { .. }) => (before_list(now), Operation::CherryPick),
        Some(InProgress::Revert { .. }) => (before_list(now), Operation::Revert),
        Some(InProgress::Rebase { branch, .. }) => {
            let start = ["rebase-merge/orig-head", "rebase-apply/orig-head"];
            let at = start.into_iter().find_map(line).map(Oid::from_hex);
            (Position { branch, at }, Operation::Rebase)
        }
        Some(_) => return Err("there is no one step to take back".to_owned()),
    })
}

/// The object a ref names, or `None` if there is no such ref.
fn id_of(write: &Write, name: &str) -> Result<Option<Oid>, String> {
    let out = write.ask(["rev-parse", "--quiet", "--verify", name])?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && !id.is_empty()).then(|| Oid::from_hex(id)))
}

/// What the repository's own config says of a branch, which git deletes with it.
fn branch_config(write: &Write, name: &str) -> Result<Vec<(String, String)>, String> {
    let out = write.ask(["config", "--local", "--null", "--list"])?;
    let prefix = format!("branch.{name}.");
    Ok(out
        .records()
        .filter_map(|record| {
            let record = std::str::from_utf8(record).ok()?;
            let (key, value) = record.split_once('\n')?;
            let variable = key.strip_prefix(&prefix)?;
            // `branch.a.b.remote` is a setting of the branch `a.b`.
            (!variable.contains('.')).then(|| (key.to_owned(), value.to_owned()))
        })
        .collect())
}

fn stash_message(write: &Write, stash: &StashRef) -> Result<String, String> {
    let name = format!("stash@{{{}}}", stash.index);
    let out = write
        .ask([
            "log",
            "--walk-reflogs",
            "--max-count=1",
            "--format=%gs",
            &name,
            "--",
        ])?
        .success()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

/// Takes one step back.
pub(super) fn undo(write: &mut Write, step: &UndoStep) -> Result<(), String> {
    match step {
        UndoStep::Move {
            from,
            to,
            how,
            operation,
            redo,
        } => {
            let message = matches!((operation, redo), (Operation::Commit, false));
            move_back(write, from, to.as_ref(), *how, message)
        }
        UndoStep::SwitchBack { from, to, remove } => switch_back(write, from, to, *remove),
        UndoStep::RestoreBranch { name, at, config } => {
            if id_of(write, &format!("refs/heads/{name}"))?.is_some() {
                return Err(format!(
                    "There is a branch {name} again. Nothing was undone."
                ));
            }
            write.git(["branch", "--no-track", "--", name, at.as_str()])?;
            for (key, value) in config {
                write.git(["config", "--local", "--add", key, value])?;
            }
            Ok(())
        }
        UndoStep::RemoveBranch { name, at } => remove_branch(write, name, at),
        UndoStep::RestoreTag { name, at } => {
            let full = format!("refs/tags/{name}");
            if id_of(write, &full)?.is_some() {
                return Err(format!("There is a tag {name} again. Nothing was undone."));
            }
            // The empty old value has git check that once more. `git tag` would wrap an annotated
            // tag in another.
            write
                .git(["update-ref", "--", &full, at.as_str(), ""])
                .map(drop)
        }
        UndoStep::RestoreStash { target, message } => {
            let listed = write.ask(["stash", "list", "--format=%H"])?;
            let listed = String::from_utf8_lossy(&listed.stdout);
            if listed.lines().any(|id| id == target.as_str()) {
                return Err("That stash is still listed. Nothing was undone.".to_owned());
            }
            write
                .git(["stash", "store", "--message", message, target.as_str()])
                .map(drop)
        }
        UndoStep::ReopenConflicts(taken) => super::conflict::give_back(write, taken),
    }
}

fn moved_on(now: &Position, from: &Position) -> String {
    let which = |position: &Position| match &position.branch {
        Some(branch) => branch.clone(),
        None => "a detached HEAD".to_owned(),
    };
    if now.branch != from.branch {
        return format!(
            "HEAD is on {} now, and not on {} any more. Nothing was undone.",
            which(now),
            which(from)
        );
    }
    let name = from.branch.as_deref().unwrap_or("HEAD");
    let at = |position: &Position| match &position.at {
        Some(id) => id.short(7).to_owned(),
        None => "no commit".to_owned(),
    };
    format!(
        "{name} has moved on: it is at {} now, and not at {} any more. Nothing was undone.",
        at(now),
        at(from)
    )
}

fn move_back(
    write: &mut Write,
    from: &Position,
    to: Option<&Oid>,
    how: MoveBack,
    keep_message: bool,
) -> Result<(), String> {
    let now = position(write)?;
    if now != *from {
        return Err(moved_on(&now, from));
    }
    let reading = reading(write)?;
    if let Some(operation) = reading.state.in_progress {
        return Err(format!(
            "git is in the middle of a {}. Finish or abort that first.",
            operation.command()
        ));
    }
    match how {
        MoveBack::KeepAll => {}
        MoveBack::KeepWorktree => refuse_staged(write, "Unstage or commit them first", |_| true)?,
        // `reset --keep` keeps what a file holds in the worktree, and not what is staged of it.
        MoveBack::KeepChanges => refuse_staged(
            write,
            "They have changed again since they were staged, and only one of the two would be \
             kept. Stage or unstage all of each first",
            |worktree| worktree != b'.',
        )?,
    }
    let message = match (&now.at, keep_message) {
        (Some(id), true) => Some(message_of(write, id)?),
        _ => None,
    };
    let branch = from
        .branch
        .as_ref()
        .map(|name| format!("refs/heads/{name}"));
    match (to, &from.at, branch) {
        (Some(to), Some(_), _) => {
            let mode = match how {
                MoveBack::KeepAll => "--soft",
                MoveBack::KeepWorktree => "--mixed",
                MoveBack::KeepChanges => "--keep",
            };
            if how == MoveBack::KeepChanges {
                super::replaced::before_taking(write, to.as_str())?;
            }
            write.git(["reset", mode, to.as_str(), "--"])?;
        }
        // To and from a branch with no commit, where there is nothing to reset to.
        (None, Some(id), Some(branch)) if how == MoveBack::KeepAll => {
            write.git(["update-ref", "-d", "--", &branch, id.as_str()])?;
        }
        (Some(to), None, Some(branch)) if how == MoveBack::KeepAll => {
            write.git(["update-ref", "--", &branch, to.as_str(), ""])?;
        }
        _ => return Err("There is nothing before the first commit to go back to.".to_owned()),
    }
    if let Some(message) = message {
        // Where `git merge --squash` leaves the message it prepared: `git commit` offers it, in a
        // terminal too, and so does the State Snapshot. A reset removes it, so it comes last.
        let at = reading.git_dir.join("SQUASH_MSG");
        if let Err(e) = std::fs::write(&at, message) {
            let lost = format!(
                "The commit's message couldn't be kept in {}: {e}\n",
                at.display()
            );
            (write.output)(lost.as_bytes());
        }
    }
    Ok(())
}

/// The whole message of a commit, in UTF-8.
fn message_of(write: &Write, id: &Oid) -> Result<Vec<u8>, String> {
    let out = write
        .ask([
            "show",
            "--no-patch",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%B",
            id.as_str(),
        ])?
        .success()
        .map_err(|e| e.to_string())?;
    Ok(out.stdout)
}

/// Fails if a file with staged changes is one `lost` picks, given how the worktree's version
/// differs from the staged one: `.` where it doesn't.
fn refuse_staged(write: &Write, remedy: &str, lost: impl Fn(u8) -> bool) -> Result<(), String> {
    let out = write
        .ask([
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            "--untracked-files=no",
        ])?
        .success()
        .map_err(|e| e.to_string())?;
    // `1 XY <sub> <mH> <mI> <mW> <hH> <hI> <path>`
    let staged: Vec<RepoPath> = out
        .records()
        .filter(|record| record.starts_with(b"1 ") && record[2] != b'.' && lost(record[3]))
        .filter_map(|record| record.splitn(9, |&b| b == b' ').nth(8))
        .map(RepoPath::new)
        .collect();
    if staged.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Nothing was undone, because these files have staged changes. {remedy}:\n{}",
        super::paths::lines(staged.iter().map(RepoPath::as_bytes))
    ))
}

fn switch_back(
    write: &mut Write,
    from: &Position,
    to: &SwitchTarget,
    remove: bool,
) -> Result<(), String> {
    let now = position(write)?;
    // A commit made since on a branch stays on it. One made on a detached HEAD, or on the branch
    // that goes, would be left behind with no name.
    let must_stand = remove || from.branch.is_none();
    if now.branch != from.branch || (must_stand && now.at != from.at) {
        return Err(moved_on(&now, from));
    }
    match to {
        SwitchTarget::Branch(branch) => {
            switch::switch(write.workdir, branch, write.gate, write.output)?;
        }
        SwitchTarget::Detached(id) => super::branches::switch_detached(write, id)?,
        SwitchTarget::Remote(_) | SwitchTarget::New { .. } => {
            return Err("There is no switch back to that.".to_owned());
        }
    }
    match (&from.branch, &from.at) {
        (Some(branch), Some(at)) if remove => remove_branch(write, branch, at),
        _ => Ok(()),
    }
}

fn remove_branch(write: &mut Write, name: &str, at: &Oid) -> Result<(), String> {
    match id_of(write, &format!("refs/heads/{name}"))? {
        Some(now) if now == *at => super::branches::delete(write, name, true),
        Some(_) => Err(format!(
            "{name} has commits of its own by now, so it wasn't deleted."
        )),
        None => Ok(()),
    }
}
