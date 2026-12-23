//! Worktrees beside the one that is open.

use std::ffi::OsString;
use std::path::Path;

use super::Write;
use crate::WorktreeHead;

/// `git worktree` with `path` last, whatever it starts with.
fn on(write: &mut Write, args: &[&str], path: &Path, after: Option<&str>) -> Result<(), String> {
    let args = ["worktree"].iter().chain(args).map(OsString::from);
    let path = ["--".into(), path.as_os_str().to_owned()];
    write
        .git(args.chain(path).chain(after.map(OsString::from)))
        .map(drop)
}

pub(super) fn add(write: &mut Write, path: &Path, head: &WorktreeHead) -> Result<(), String> {
    match head {
        WorktreeHead::Branch(branch) => on(write, &["add"], path, Some(branch)),
        // As a branch made without a worktree, it tracks nothing.
        WorktreeHead::New { name, at } => on(
            write,
            &["add", "--no-track", "-b", name],
            path,
            Some(at.as_deref().unwrap_or("HEAD")),
        ),
        WorktreeHead::Detached(id) => on(write, &["add", "--detach"], path, Some(id.as_str())),
    }
}

pub(super) fn remove(write: &mut Write, path: &Path, force: bool) -> Result<(), String> {
    let same = |a: &Path, b: &Path| {
        a.canonicalize()
            .is_ok_and(|a| Ok(a) == b.canonicalize().map_err(drop))
    };
    if same(path, write.workdir) {
        // git would take the directory away from under Cairn.
        return Err("This is the worktree that is open. Open another one to remove it.".to_owned());
    }
    let force: &[&str] = if force {
        &["remove", "--force"]
    } else {
        &["remove"]
    };
    on(write, force, path, None)
}

/// Whether `git worktree remove` failed only because there is something in it to lose.
pub(crate) fn is_dirty(error: &str) -> bool {
    error.lines().any(|line| {
        line.starts_with("fatal: ")
            && line.contains("contains modified or untracked files, use --force to delete it")
    })
}

pub(super) fn lock(write: &mut Write, path: &Path, reason: &str) -> Result<(), String> {
    let reason = format!("--reason={reason}");
    on(write, &["lock", &reason], path, None)
}

pub(super) fn unlock(write: &mut Write, path: &Path) -> Result<(), String> {
    on(write, &["unlock"], path, None)
}

/// Forgets the worktrees whose directory is gone, unless they are locked.
pub(super) fn prune(write: &mut Write) -> Result<(), String> {
    // By default git waits three months, and here the user has seen which go.
    write
        .git(["worktree", "prune", "--verbose", "--expire=now"])
        .map(drop)
}
