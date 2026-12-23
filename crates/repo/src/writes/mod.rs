//! The Local write Jobs: how each [`LocalWrite`] runs git.

pub(crate) mod branches;
mod commit;
mod conflict;
mod discard;
mod ignore;
mod index;
pub(crate) mod integrate;
mod kept;
mod paths;
mod rebase_plan;
mod remotes;
pub(crate) mod replaced;
mod seen;
pub(crate) mod stash;
mod tags;
pub(crate) mod undo;
pub(crate) mod worktrees;

use std::path::Path;

use cairn_write::{Git, Invocation, JobClass, Output, StartGate};

pub(crate) use kept::{kept, too_large};
pub(crate) use rebase_plan::undo_in;

use crate::{LocalWrite, PatchTarget, Refresh, Touched, UndoStep};

/// What a Local write Job runs git with: where, the gate a Force quit closes, and where git's
/// output goes as it is written.
pub(crate) struct Write<'a> {
    pub(crate) workdir: &'a Path,
    pub(crate) gate: &'a StartGate,
    pub(crate) output: &'a mut dyn FnMut(&[u8]),
    /// git puts local changes away for a rebase or a merge, and back when it has ended.
    pub(crate) autostash: bool,
    /// The user agreed to lose the files that no copy can be kept of.
    pub(crate) without_copy: bool,
}

/// Whether git says that it couldn't put the changes it had stashed back. It counts as success all
/// the same, though the user's changes are still in the stash. From 2.55 on, git leaves the
/// conflicts in the files and says so in other words.
pub(crate) fn still_stashed(said: &str) -> bool {
    said.contains("changes are safe in the stash")
        || said.contains("Your local changes are stashed, however applying them")
}

impl<'a> Write<'a> {
    pub(crate) fn new(
        workdir: &'a Path,
        gate: &'a StartGate,
        output: &'a mut dyn FnMut(&[u8]),
    ) -> Self {
        Self {
            workdir,
            gate,
            output,
            autostash: false,
            without_copy: false,
        }
    }

    /// Runs git to its end, showing what it and its hooks write. A failure is git's own words.
    pub(crate) fn git<I>(&mut self, args: I) -> Result<Output, String>
    where
        I: IntoIterator,
        I::Item: Into<std::ffi::OsString>,
    {
        let mut git = Invocation::new(JobClass::LocalWrite, self.workdir);
        if self.autostash {
            git = git.args(["-c", "rebase.autoStash=true", "-c", "merge.autoStash=true"]);
        }
        self.run(git.args(args))
    }

    /// Like [`git`](Self::git), with `stdin` as git's input.
    pub(crate) fn git_with_stdin<I>(
        &mut self,
        args: I,
        stdin: impl Into<Vec<u8>>,
    ) -> Result<Output, String>
    where
        I: IntoIterator,
        I::Item: Into<std::ffi::OsString>,
    {
        self.run(
            Invocation::new(JobClass::LocalWrite, self.workdir)
                .args(args)
                .stdin(stdin),
        )
    }

    /// Asks git something this Job needs to know, without showing it. Through the gate too, so
    /// no git starts after a Force quit.
    pub(crate) fn ask<I>(&self, args: I) -> Result<Output, String>
    where
        I: IntoIterator,
        I::Item: Into<std::ffi::OsString>,
    {
        Git::shared()
            .map_err(|e| e.to_string())?
            .run(
                &Invocation::new(JobClass::Read, self.workdir)
                    .args(args)
                    .through(self.gate),
            )
            .map_err(|e| e.to_string())
    }

    fn run(&mut self, invocation: Invocation) -> Result<Output, String> {
        let out = Git::shared()
            .map_err(|e| e.to_string())?
            .run_streaming(&invocation.through(self.gate), &mut *self.output)
            .map_err(|e| e.to_string())?;
        let stderr = out.stderr_text();
        if out.status.success() && !still_stashed(&stderr) {
            return Ok(out);
        }
        // Some commands explain a failure on stdout, such as a merge's conflicts and a commit
        // with nothing staged, and some say nothing at all.
        let said = format!("{}{stderr}", String::from_utf8_lossy(&out.stdout));
        Err(if said.trim().is_empty() {
            format!("git failed with {}", out.status)
        } else {
            said
        })
    }
}

impl LocalWrite {
    /// Which Slots it can change.
    pub(crate) fn refresh(&self) -> Refresh {
        match self {
            LocalWrite::WithoutCopy(inner) => inner.refresh(),
            // The worktree stays as it is, so only the entries the index changed can move
            // between the lists. The paths are read too, in case the lists were out of date.
            LocalWrite::Stage(paths) | LocalWrite::Unstage(paths) => Refresh::Index(Touched {
                paths: paths
                    .iter()
                    .map(|path| path.as_bytes())
                    .map(|path| path.strip_suffix(b"/").unwrap_or(path).to_vec())
                    .collect(),
                excludes: false,
            }),
            LocalWrite::StageAll
            | LocalWrite::UnstageAll
            | LocalWrite::ApplyPart {
                to: PatchTarget::Stage | PatchTarget::Unstage,
                ..
            } => Refresh::Index(Touched::default()),
            LocalWrite::Discard(_)
            | LocalWrite::RestoreDiscarded(_)
            | LocalWrite::RestoreFile { .. }
            | LocalWrite::ApplyPart {
                to: PatchTarget::Discard,
                ..
            } => Refresh::Status,
            LocalWrite::StashDrop(_)
            | LocalWrite::Undo(
                UndoStep::RestoreBranch { .. }
                | UndoStep::RemoveBranch { .. }
                | UndoStep::RestoreTag { .. }
                | UndoStep::RestoreStash { .. },
            ) => Refresh::Refs,
            LocalWrite::CreateBranch { switch: false, .. }
            | LocalWrite::RenameBranch { .. }
            | LocalWrite::DeleteBranch { .. }
            | LocalWrite::SetUpstream { .. }
            | LocalWrite::CreateTag { .. }
            | LocalWrite::DeleteTag(_)
            // These take the remote's branches along.
            | LocalWrite::RenameRemote { .. }
            | LocalWrite::RemoveRemote(_) => Refresh::Refs,
            LocalWrite::AddRemote { .. }
            | LocalWrite::SetRemoteUrl { .. }
            | LocalWrite::LockWorktree { .. }
            | LocalWrite::UnlockWorktree(_)
            | LocalWrite::PruneWorktrees
            | LocalWrite::SetIdentity { .. } => Refresh::State,
            LocalWrite::MarkResolved(_)
            | LocalWrite::Ignore { .. }
            | LocalWrite::TakeSide { .. }
            | LocalWrite::ResolveConflict(_)
            | LocalWrite::ReopenConflict(_)
            | LocalWrite::OpenMergetool(_)
            | LocalWrite::Undo(UndoStep::ReopenConflicts(_)) => Refresh::Status,
            // Some change any file, and so can a commit's hooks.
            _ => Refresh::RefsAndStatus,
        }
    }

    pub(crate) fn run(&self, write: &mut Write) -> Result<(), String> {
        match self {
            LocalWrite::Stage(paths) => index::stage(write, paths),
            LocalWrite::StageAll => index::stage_all(write),
            LocalWrite::Unstage(paths) => index::unstage(write, paths),
            LocalWrite::UnstageAll => index::unstage_all(write),
            LocalWrite::ApplyPart {
                request,
                saw,
                part,
                to,
            } => index::apply_part(write, request, saw, part, *to),
            LocalWrite::Discard(paths) => discard::discard(write, paths),
            LocalWrite::RestoreDiscarded(copy) => kept::restore(write, copy),
            LocalWrite::RestoreFile { path, from } => discard::restore_from(write, path, from),
            LocalWrite::Commit(request) => commit::commit(write, request),
            LocalWrite::SwitchDetached(id) => branches::switch_detached(write, id),
            LocalWrite::CreateBranch { name, at, switch } => {
                branches::create(write, name, at.as_deref(), *switch)
            }
            LocalWrite::RenameBranch { from, to } => branches::rename(write, from, to),
            LocalWrite::DeleteBranch { name, force } => branches::delete(write, name, *force),
            LocalWrite::SetUpstream { branch, upstream } => {
                branches::set_upstream(write, branch, upstream.as_ref())
            }
            LocalWrite::CreateTag { name, at, message } => {
                tags::create(write, name, at.as_ref(), message.as_deref())
            }
            LocalWrite::DeleteTag(name) => tags::delete(write, name),
            LocalWrite::Merge { what, mode } => integrate::merge(write, what, *mode),
            LocalWrite::Rebase { onto } => integrate::rebase(write, onto),
            LocalWrite::RebasePlan(plan) => rebase_plan::run(write, plan),
            LocalWrite::FixupStaged { into, head } => rebase_plan::fixup_staged(write, into, head),
            LocalWrite::UndoRebase(undo) => rebase_plan::undo(write, undo),
            LocalWrite::CherryPick(commits) => integrate::cherry_pick(write, commits),
            LocalWrite::Revert(commits) => integrate::revert(write, commits),
            LocalWrite::Reset { to, mode } => integrate::reset(write, to, *mode),
            LocalWrite::IntegrateUpstream(mode) => integrate::upstream(write, *mode),
            LocalWrite::Continue { message } => integrate::go_on(write, message.as_deref()),
            LocalWrite::Skip => integrate::skip(write),
            LocalWrite::Abort => integrate::abort(write),
            LocalWrite::Autostash(inner) => {
                write.autostash = true;
                inner.run(write)
            }
            LocalWrite::WithoutCopy(inner) => {
                write.without_copy = true;
                inner.run(write)
            }
            LocalWrite::MarkResolved(paths) => integrate::mark_resolved(write, paths),
            LocalWrite::TakeSide { paths, side } => integrate::take_side(write, paths, *side),
            LocalWrite::ResolveConflict(request) => conflict::resolve(write, request),
            LocalWrite::ReopenConflict(request) => conflict::reopen(write, request),
            LocalWrite::OpenMergetool(path) => integrate::mergetool(write, path),
            LocalWrite::StashPush {
                message,
                untracked,
                paths,
            } => stash::push(write, message.as_deref(), *untracked, paths),
            LocalWrite::StashApply { stash, pop } => stash::apply(write, stash, *pop),
            LocalWrite::StashDrop(stash) => stash::drop(write, stash),
            LocalWrite::AddRemote { name, url } => remotes::add(write, name, url),
            LocalWrite::RenameRemote { from, to } => remotes::rename(write, from, to),
            LocalWrite::SetRemoteUrl { name, url } => remotes::set_url(write, name, url),
            LocalWrite::RemoveRemote(name) => remotes::remove(write, name),
            LocalWrite::Ignore { rules, into } => ignore::ignore(write, rules, *into),
            LocalWrite::AddWorktree { path, head } => worktrees::add(write, path, head),
            LocalWrite::RemoveWorktree { path, force } => worktrees::remove(write, path, *force),
            LocalWrite::LockWorktree { path, reason } => worktrees::lock(write, path, reason),
            LocalWrite::UnlockWorktree(path) => worktrees::unlock(write, path),
            LocalWrite::PruneWorktrees => worktrees::prune(write),
            LocalWrite::SyncSubmodules { recursive } => {
                let mut args = vec!["submodule", "sync"];
                args.extend(recursive.then_some("--recursive"));
                write.git(args).map(drop)
            }
            LocalWrite::SetIdentity {
                name,
                email,
                global,
            } => commit::set_identity(write, name, email, *global),
            LocalWrite::Undo(step) => undo::undo(write, step),
            LocalWrite::WriteCommitGraph => write
                .git(["commit-graph", "write", "--reachable", "--changed-paths"])
                .map(drop),
        }
    }
}
