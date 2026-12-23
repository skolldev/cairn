//! Stashes.

use super::Write;
use super::paths::{in_the_way, lines};
use crate::{RepoPath, StashRef};

/// `git stash push`. With nothing to stash, git says so on stdout and succeeds, so the Job's
/// output shows that.
pub(super) fn push(
    write: &mut Write,
    message: Option<&str>,
    untracked: bool,
    paths: &[RepoPath],
) -> Result<(), String> {
    if !untracked {
        refuse_to_lose_untracked(write, paths)?;
    }
    let mut args = vec!["stash", "push"];
    if untracked {
        args.push("--include-untracked");
    }
    if let Some(message) = message.filter(|m| !m.trim().is_empty()) {
        args.extend(["--message", message]);
    }
    let out = if paths.is_empty() {
        write.git(args)?
    } else {
        write.git_on(&args, paths.iter().map(RepoPath::as_bytes))?
    };
    (write.output)(&out.stdout);
    Ok(())
}

/// Stashing puts back a tracked file that a directory took the place of, and git removes that
/// directory to do it, with the untracked files the stash was told to leave out (`BUG: this
/// nukes untracked files in the way` in git's `builtin/stash.c`).
pub(crate) fn refuse_to_lose_untracked(write: &Write, paths: &[RepoPath]) -> Result<(), String> {
    let paths: Vec<&[u8]> = paths.iter().map(RepoPath::as_bytes).collect();
    let deleted = write.list(
        &["diff-files", "-z", "--name-only", "--diff-filter=D"],
        &paths,
    )?;
    let mut ways: Vec<Vec<u8>> = deleted
        .iter()
        .filter_map(|path| in_the_way(write.workdir, path))
        .collect();
    ways.sort();
    ways.dedup();
    if ways.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Nothing was stashed, because git would delete these untracked files, which took the \
         place of tracked ones. Stash untracked files too:\n{}",
        lines(ways.iter().map(Vec::as_slice))
    ))
}

/// `git stash apply --index`, or `pop`, which puts back what was staged as staged. When that
/// doesn't fit the index, git changes nothing and says to try without, so this does.
pub(super) fn apply(write: &mut Write, stash: &StashRef, pop: bool) -> Result<(), String> {
    let name = checked(write, stash)?;
    super::replaced::before_taking(write, stash.target.as_str())?;
    let command = if pop { "pop" } else { "apply" };
    match write.git(["stash", command, "--index", &name]) {
        Err(error) if error.contains("Try without --index.") => {
            write.git(["stash", command, &name])
        }
        done => done,
    }?;
    Ok(())
}

pub(super) fn drop(write: &mut Write, stash: &StashRef) -> Result<(), String> {
    let name = checked(write, stash)?;
    write.git(["stash", "drop", &name])?;
    Ok(())
}

/// `stash@{n}`, if it still is the entry that was meant.
fn checked(write: &Write, stash: &StashRef) -> Result<String, String> {
    let name = format!("stash@{{{}}}", stash.index);
    let out = write.ask(["rev-parse", "--verify", "--quiet", &name])?;
    if String::from_utf8_lossy(&out.stdout).trim() != stash.target.as_str() {
        return Err(format!(
            "The stashes have changed: {name} is no longer the one that was chosen. \
             Nothing was done."
        ));
    }
    Ok(name)
}
