//! What can be taken back now: by the Jobs of this window first, and by HEAD's reflog for what
//! the terminal did and for what was done before the window opened. Nothing here is remembered
//! beyond the Jobs: each offer is held against the refs as they are, so one that wouldn't work
//! any more isn't made.

#[cfg(test)]
mod tests;

use cairn_repo::{
    Head, HeadAction, HeadMove, Intent, JobId, JobKind, JobSnapshot, JobState, LocalWrite, Oid,
    Operation, PatchTarget, Refs, Side, SwitchTarget, Undo, UndoStep,
};
use gpui::{App, Context};

use super::{JobsView, Seen, SendIntent};
use crate::repo_model::RepoModel;

/// Jobs seen this close together were asked for by one click.
const TOGETHER: std::time::Duration = std::time::Duration::from_millis(500);

/// How much of a commit's subject a title has room for.
const SUBJECT_SHOWN: usize = 60;

/// Something that can be undone, or done again.
#[derive(Clone, Debug)]
pub struct TakeBack {
    pub undo: Undo,
    /// What the Job wrote over besides, to put back after that.
    pub restore: Option<Undo>,
    /// What doing it is called, by what it takes back: `Undo commit “Fix typo”`.
    pub title: String,
}

/// Whether a Job that ended well offers its way back in a notice. Only what takes something out
/// of sight does, and an undo itself: the Undo button has all the others.
pub(super) fn is_offered(job: &JobSnapshot) -> bool {
    if replaced_files(job) {
        return true;
    }
    let JobKind::Write(write) = &job.kind else {
        return false;
    };
    let hides = matches!(
        write.plain(),
        LocalWrite::Discard(_)
            | LocalWrite::TakeSide { .. }
            | LocalWrite::RestoreFile { .. }
            | LocalWrite::ApplyPart {
                to: PatchTarget::Discard,
                ..
            }
            | LocalWrite::DeleteBranch { .. }
            | LocalWrite::DeleteTag(_)
            | LocalWrite::StashDrop(_)
            | LocalWrite::Reset { .. }
            | LocalWrite::Undo(UndoStep::Move { .. })
    );
    hides && job.undo().is_some()
}

/// Whether git wrote over files it doesn't track for this Job, which kept a copy. For a discard and
/// its like that is what they are for, and not said twice.
fn replaced_files(job: &JobSnapshot) -> bool {
    let is_the_point = match &job.kind {
        JobKind::Write(write) => matches!(
            write.plain(),
            LocalWrite::Discard(_) | LocalWrite::RestoreFile { .. } | LocalWrite::ApplyPart { .. }
        ),
        _ => false,
    };
    !is_the_point && job.restore_discarded().is_some()
}

/// What the notice of such Jobs says. There are several only when branches were deleted together.
pub(super) fn said(jobs: &[&JobSnapshot]) -> String {
    let [job] = jobs else {
        return format!("Deleted {} branches", jobs.len());
    };
    let is_reset = matches!(&job.kind, JobKind::Write(write)
        if matches!(write.plain(), LocalWrite::Reset { .. }));
    if replaced_files(job) && !is_reset {
        return "Files that git ignores were replaced".to_owned();
    }
    let JobKind::Write(write) = &job.kind else {
        return "Pushed. The remote says:".to_owned();
    };
    let undo = job.undo();
    let step = match undo.as_ref().map(|undo| &undo.intent) {
        Some(Intent::Write(LocalWrite::Undo(step))) => Some(step),
        _ => None,
    };
    match (write.plain(), step) {
        (LocalWrite::TakeSide { paths, side }, _) => {
            let what = match &paths[..] {
                [path] => path.to_string(),
                paths => format!("{} files", paths.len()),
            };
            match side {
                Side::Ours => format!("Took ours for {what}"),
                Side::Theirs => format!("Took theirs for {what}"),
            }
        }
        (LocalWrite::Discard(paths), _) => match &paths[..] {
            [path] => format!("Discarded {path}"),
            paths => format!("Discarded {} files", paths.len()),
        },
        (LocalWrite::RestoreFile { path, from }, _) => {
            format!("Restored {path} from {}", from.short(7))
        }
        (_, Some(UndoStep::RestoreBranch { name, at, .. })) => {
            format!("Deleted {name}, which was at {}", at.short(7))
        }
        (_, Some(UndoStep::RestoreTag { name, .. })) => format!("Deleted the tag {name}"),
        (_, Some(UndoStep::RestoreStash { message, .. })) => {
            format!("Dropped the stash “{message}”")
        }
        (LocalWrite::Reset { to, .. }, _) if job.restore_discarded().is_some() => format!(
            "Reset to {}, which replaced files git didn't track",
            to.short(7)
        ),
        (LocalWrite::Reset { to, .. }, _) => format!("Reset to {}", to.short(7)),
        (LocalWrite::Undo(step), _) => done(step),
        _ => "Discarded a part of a file".to_owned(),
    }
}

/// A step back that was taken, in words.
fn done(step: &UndoStep) -> String {
    let UndoStep::Move {
        from,
        to,
        operation,
        redo,
        ..
    } = step
    else {
        return step.what();
    };
    let how = if *redo { "again" } else { "undone" };
    match operation {
        Operation::Other => {
            let what = from.branch.as_deref().unwrap_or("HEAD");
            let at = to.as_ref().map_or("no commit", |id| id.short(7));
            format!("{what} is at {at} now")
        }
        Operation::Commit if !redo => "Commit undone. What was in it is staged".to_owned(),
        operation if *redo => format!("{} done {how}", noun(*operation)),
        operation => format!("{} {how}", noun(*operation)),
    }
}

fn noun(operation: Operation) -> &'static str {
    match operation {
        Operation::Commit => "Commit",
        Operation::Amend => "Amend",
        Operation::Merge => "Merge",
        Operation::Rebase => "Rebase",
        Operation::CherryPick => "Cherry-pick",
        Operation::Revert => "Revert",
        Operation::Reset => "Reset",
        Operation::Pull => "Pull",
        Operation::Other => "Move",
    }
}

/// The write an offer ends in. All of them end in one.
fn write_of(undo: &Undo) -> Option<&LocalWrite> {
    match &undo.intent {
        Intent::Write(write) => Some(write),
        _ => None,
    }
}

fn step_of(undo: &Undo) -> Option<&UndoStep> {
    match write_of(undo)? {
        LocalWrite::Undo(step) => Some(step),
        _ => None,
    }
}

fn moves_head(undo: &Undo) -> bool {
    matches!(
        step_of(undo),
        Some(UndoStep::Move { .. } | UndoStep::SwitchBack { .. })
    )
}

fn here(refs: &Refs) -> (Option<&str>, Option<&Oid>) {
    match &refs.head {
        Head::Branch { name, target } => (Some(name.short()), target.as_ref()),
        Head::Detached { target } => (None, Some(target)),
    }
}

/// Whether an offer still stands: the Job behind it would find the refs as it needs them.
fn stands(undo: &Undo, refs: &Refs) -> bool {
    let Some(write) = write_of(undo) else {
        return true;
    };
    let target = |name: &str| {
        let mut local = refs.local.iter();
        let entry = local.find(|entry| entry.name.short() == name)?;
        Some(&entry.target)
    };
    let (branch, at) = here(refs);
    match write {
        LocalWrite::Undo(step) => match step {
            UndoStep::Move { from, .. } => {
                from.branch.as_deref() == branch && from.at.as_ref() == at
            }
            UndoStep::SwitchBack { from, to, remove } => {
                let there = match to {
                    SwitchTarget::Branch(name) => target(name).is_some(),
                    _ => true,
                };
                // What was committed since on a branch that stays is safe there.
                let moved = from.at.as_ref() != at && (*remove || branch.is_none());
                there && from.branch.as_deref() == branch && !moved
            }
            UndoStep::RestoreBranch { name, .. } => target(name).is_none(),
            UndoStep::RemoveBranch { name, at } => {
                target(name) == Some(at) && branch != Some(name.as_str())
            }
            UndoStep::RestoreTag { name, .. } => {
                !refs.tags.iter().any(|tag| tag.name.short() == name)
            }
            UndoStep::RestoreStash { target, .. } => {
                !refs.stashes.iter().any(|stash| stash.target == *target)
            }
            UndoStep::ReopenConflicts(taken) => taken.head.as_ref() == at,
        },
        LocalWrite::RenameBranch { from, to } => target(from).is_some() && target(to).is_none(),
        LocalWrite::UndoRebase(back) => {
            let head = back.head.name.is_local_branch();
            let on = head.then(|| back.head.name.short());
            branch == on
                && at == Some(&back.head.from)
                && back
                    .others
                    .iter()
                    .all(|moved| target(moved.name.short()) == Some(&moved.from))
        }
        _ => true,
    }
}

impl JobsView {
    /// A Local write Job ended well: works out whether it took back what an earlier one did.
    pub(super) fn note_undo(&mut self, job: &JobSnapshot) {
        let JobKind::Write(write) = &job.kind else {
            return;
        };
        // The newest one it fits, since what was undone and done again is offered twice.
        let undone = self.jobs.range(..job.id).rev().find(|(_, seen)| {
            !seen.taken_back
                && seen.job.workdir == job.workdir
                && seen.job.undo().as_ref().and_then(write_of) == Some(write)
        });
        let undone = undone.map(|(id, seen)| (*id, seen.undoes));
        let undoes = match undone {
            Some((id, undid)) => {
                if let Some(seen) = self.jobs.get_mut(&id) {
                    seen.taken_back = true;
                }
                !undid
            }
            // It took back what the terminal did. One without a name goes back to where HEAD once
            // was because the user chose to, which can be undone like anything else.
            None => match write {
                LocalWrite::Undo(UndoStep::Move {
                    operation, redo, ..
                }) => *operation != Operation::Other && !redo,
                LocalWrite::Undo(_) => true,
                _ => false,
            },
        };
        if let Some(seen) = self.jobs.get_mut(&job.id) {
            seen.undoes = undoes;
        }
    }

    /// Whether this branch's deletion was asked for together with those in the notice.
    pub(super) fn is_deleted_with_the_last(&self, id: JobId) -> bool {
        let deletes = |seen: &Seen| {
            matches!(
                &seen.job.kind,
                JobKind::Write(LocalWrite::DeleteBranch { .. })
            )
        };
        let last = self.notice.last().and_then(|id| self.jobs.get(id));
        let (Some(last), Some(this)) = (last, self.jobs.get(&id)) else {
            return false;
        };
        let apart = this.asked.duration_since(last.asked).unwrap_or_default();
        deletes(last) && deletes(this) && apart < TOGETHER
    }

    /// The Jobs whose notice is up, unless it has nothing to offer any more.
    pub(super) fn noticed(&self, cx: &App) -> Vec<&JobSnapshot> {
        let seen = || self.notice.iter().filter_map(|id| self.jobs.get(id));
        // All of them or none, or Undo would bring back some of the branches deleted together.
        if seen().any(|seen| self.awaits_refs(seen, cx)) {
            return Vec::new();
        }
        seen()
            .map(|seen| &*seen.job)
            .filter(|job| !self.undos_of(job.id, cx).is_empty() || super::tells_of_links(job))
            .collect()
    }

    /// The way back from the Job `id`, while it is open: one step, or for a hard reset that
    /// replaced untracked files another one, that brings those back.
    pub(super) fn undos_of(&self, id: JobId, cx: &App) -> Vec<Undo> {
        let repo = self.repo.read(cx);
        let (Some(seen), Some(refs)) = (self.jobs.get(&id), repo.refs()) else {
            return Vec::new();
        };
        if repo.workdir() != Some(seen.job.workdir.as_path()) {
            return Vec::new();
        }
        if self.awaits_refs(seen, cx) {
            return Vec::new();
        }
        let undo = (seen.job.undo())
            .filter(|undo| !seen.taken_back && stands(undo, refs))
            .into_iter();
        undo.chain(self.restores(&seen.job)).collect()
    }

    /// Whether the refs may still be from before this Job, so that nobody can tell yet if its way
    /// back stands. Offering what does by then could be half of it, or an older Job's.
    fn awaits_refs(&self, seen: &Seen, cx: &App) -> bool {
        let repo = self.repo.read(cx);
        let undo = seen.job.undo().filter(|_| !seen.taken_back);
        let (Some(undo), Some(refs)) = (undo, repo.refs()) else {
            return false;
        };
        !stands(&undo, refs) && seen.refs_at_end == repo.refs_generation()
    }

    /// What brings back the untracked files a Job replaced, unless that has been done.
    fn restores(&self, job: &JobSnapshot) -> Option<Undo> {
        if !replaced_files(job) {
            return None;
        }
        let intent = job.restore_discarded()?;
        let Intent::Write(write) = &intent else {
            return None;
        };
        let mut later = self.jobs.range(job.id..).map(|(_, seen)| &seen.job);
        let done = later.any(|later| {
            later.state == JobState::Done(Ok(()))
                && matches!(&later.kind, JobKind::Write(done) if done == write)
        });
        (!done).then(|| Undo {
            what: "Bring back the files it replaced".to_owned(),
            intent,
        })
    }

    /// Whether taking back the Job `id` is a redo, because it was an undo itself.
    pub(super) fn is_undo(&self, id: JobId) -> bool {
        self.jobs.get(&id).is_some_and(|seen| seen.undoes)
    }

    /// Sends what an Undo ends in, wherever it was clicked.
    pub(super) fn take_undo(&mut self, undos: Vec<Undo>, cx: &mut Context<Self>) {
        self.dismiss_notice(cx);
        for undo in undos {
            cx.emit(SendIntent(undo.intent));
        }
    }

    /// The last thing done that can be undone, by a Job here or by a command in the terminal.
    pub fn next_undo(&self, cx: &App) -> Option<TakeBack> {
        let repo = self.repo.read(cx);
        let refs = repo.refs()?;
        let newest = self.history().find(|seen| self.is_here(seen, repo));
        if newest.is_some_and(|newest| self.awaits_refs(newest, cx)) {
            return None;
        }
        let mut newest_move = true;
        let mut found = None;
        for seen in self.history().filter(|seen| self.is_here(seen, repo)) {
            if seen.undoes || seen.taken_back {
                continue;
            }
            let Some(undo) = seen.job.undo() else {
                continue;
            };
            let moves = moves_head(&undo);
            // Where the newest Job to move HEAD can't be undone any more, something else has moved
            // it since, and the Jobs before that one aren't next either.
            if moves && !std::mem::replace(&mut newest_move, false) {
                continue;
            }
            if stands(&undo, refs) {
                if moves {
                    return Some(self.titled(undo, Some(&seen.job), repo));
                }
                found = Some((seen, undo));
                break;
            }
        }
        let moved = self.last_move(repo, refs);
        match (found, moved) {
            (Some((seen, undo)), Some((entry, before))) => {
                let ended = seen.asked + seen.took.unwrap_or_default();
                let ended = ended.duration_since(std::time::UNIX_EPOCH);
                let ended = ended.map_or(0, |time| time.as_secs() as i64);
                Some(if entry.at > ended {
                    self.titled(before, None, repo)
                } else {
                    self.titled(undo, Some(&seen.job), repo)
                })
            }
            (Some((seen, undo)), None) => Some(self.titled(undo, Some(&seen.job), repo)),
            (None, Some((_, before))) => Some(self.titled(before, None, repo)),
            (None, None) => None,
        }
    }

    /// The last thing undone, while nothing has happened since that it would be in the way of.
    pub fn next_redo(&self, cx: &App) -> Option<TakeBack> {
        let repo = self.repo.read(cx);
        let refs = repo.refs()?;
        self.history()
            .filter(|seen| self.is_here(seen, repo) && seen.undoes && !seen.taken_back)
            .filter_map(|seen| Some((seen, seen.job.undo()?)))
            .find(|(_, undo)| stands(undo, refs))
            .map(|(seen, undo)| self.titled(undo, Some(&seen.job), repo))
    }

    /// Names an offer by what it takes back.
    fn titled(&self, undo: Undo, job: Option<&JobSnapshot>, repo: &RepoModel) -> TakeBack {
        TakeBack {
            title: match about(&undo, job, repo) {
                Some(of) => format!("{} {of}", undo.what),
                None => undo.what.clone(),
            },
            undo,
            restore: job.and_then(|job| self.restores(job)),
        }
    }

    fn is_here(&self, seen: &Seen, repo: &RepoModel) -> bool {
        repo.workdir() == Some(seen.job.workdir.as_path())
            && matches!(seen.job.state, JobState::Done(_))
    }

    /// The last of HEAD's moves that wasn't an undo made here, nor what such an undo took back.
    fn last_move<'m>(&self, repo: &'m RepoModel, refs: &Refs) -> Option<(&'m HeadMove, Undo)> {
        let moves = repo.head_moves();
        let mut at = 0;
        loop {
            let entry = moves.get(at)?;
            if !self.undid(entry) {
                return Some((entry, entry.undo(refs)?));
            }
            // An undo put HEAD where an older move had: that one is next.
            let older = moves[at + 1..]
                .iter()
                .position(|older| older.to == entry.to && older.branch == entry.branch);
            at += 1 + older?;
        }
    }

    /// Whether a move of HEAD was an undo made here, and one that still counts.
    fn undid(&self, entry: &HeadMove) -> bool {
        let undos = self.history().filter(|s| s.undoes && !s.taken_back);
        undos.into_iter().any(|seen| match &seen.job.kind {
            JobKind::Write(LocalWrite::Undo(UndoStep::Move { from, to, .. })) => {
                from.at == entry.from && to.as_ref() == Some(&entry.to)
            }
            JobKind::Write(LocalWrite::Undo(UndoStep::SwitchBack { from, to, .. })) => {
                let HeadAction::Switch { from: left, to: at } = &entry.action else {
                    return false;
                };
                let there = match to {
                    SwitchTarget::Branch(name) => name == at,
                    SwitchTarget::Detached(id) => *id == entry.to,
                    _ => false,
                };
                there && from.branch.as_ref().is_none_or(|branch| branch == left)
            }
            _ => false,
        })
    }
}

/// Which commit or merge it was, for one that has a name.
fn about(undo: &Undo, job: Option<&JobSnapshot>, repo: &RepoModel) -> Option<String> {
    let Some(UndoStep::Move {
        from,
        to,
        operation,
        redo,
        ..
    }) = step_of(undo)
    else {
        return None;
    };
    let commit = if *redo { to.as_ref() } else { from.at.as_ref() }?;
    let mut moves = repo.head_moves().iter();
    // An undo of it is a reset to a commit too, and says nothing of it.
    let entry = moves.find(|entry| entry.to == *commit && entry.action != HeadAction::Reset);
    match operation {
        Operation::Commit | Operation::Amend | Operation::CherryPick | Operation::Revert => {
            let subject = match (entry, job.map(|job| &job.kind)) {
                (Some(entry), _) => entry.detail.as_str(),
                (None, Some(JobKind::Write(LocalWrite::Commit(request)))) => {
                    request.message.trim_start().lines().next()?
                }
                _ => return None,
            };
            (!subject.is_empty()).then(|| format!("“{}”", shortened(subject)))
        }
        Operation::Merge => {
            // `topic: Fast-forward`, or the subject that the user gave the merge.
            let detail = entry?.detail.as_str();
            match detail.rsplit_once(": ") {
                Some((what, "Fast-forward")) => Some(format!("of {what}")),
                Some((what, how)) if how.starts_with("Merge made by") => Some(format!("of {what}")),
                _ => Some(format!("“{}”", shortened(detail))),
            }
        }
        _ => None,
    }
}

pub fn shortened(subject: &str) -> String {
    let subject = subject.trim_end();
    if subject.chars().count() <= SUBJECT_SHOWN {
        return subject.to_owned();
    }
    let start: String = subject.chars().take(SUBJECT_SHOWN).collect();
    format!("{}…", start.trim_end())
}
