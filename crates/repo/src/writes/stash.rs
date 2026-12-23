//! Stashes.

use super::Write;
use crate::{RepoPath, StashRef};

pub(super) fn push(
    write: &mut Write,
    message: Option<&str>,
    untracked: bool,
    paths: &[RepoPath],
) -> Result<(), String> {
    let _ = (write, message, untracked, paths);
    Err("not built yet".to_owned())
}

pub(super) fn apply(write: &mut Write, stash: &StashRef, pop: bool) -> Result<(), String> {
    let _ = (write, stash, pop);
    Err("not built yet".to_owned())
}

pub(super) fn drop(write: &mut Write, stash: &StashRef) -> Result<(), String> {
    let _ = (write, stash);
    Err("not built yet".to_owned())
}
