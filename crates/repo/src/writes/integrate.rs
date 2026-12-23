//! Merge, rebase, cherry-pick, revert and reset, and what follows when git stops in one.

use super::Write;
use crate::{MergeMode, Oid, PullMode, RepoPath, ResetMode, Side};

pub(super) fn merge(write: &mut Write, what: &str, mode: MergeMode) -> Result<(), String> {
    let _ = (write, what, mode);
    Err("not built yet".to_owned())
}

pub(super) fn rebase(write: &mut Write, onto: &str) -> Result<(), String> {
    let _ = (write, onto);
    Err("not built yet".to_owned())
}

pub(super) fn cherry_pick(write: &mut Write, commits: &[Oid]) -> Result<(), String> {
    let _ = (write, commits);
    Err("not built yet".to_owned())
}

pub(super) fn revert(write: &mut Write, commits: &[Oid]) -> Result<(), String> {
    let _ = (write, commits);
    Err("not built yet".to_owned())
}

pub(super) fn reset(write: &mut Write, to: &Oid, mode: ResetMode) -> Result<(), String> {
    let _ = (write, to, mode);
    Err("not built yet".to_owned())
}

pub(super) fn upstream(write: &mut Write, mode: PullMode) -> Result<(), String> {
    let _ = (write, mode);
    Err("not built yet".to_owned())
}

pub(super) fn go_on(write: &mut Write, message: Option<&str>) -> Result<(), String> {
    let _ = (write, message);
    Err("not built yet".to_owned())
}

pub(super) fn skip(write: &mut Write) -> Result<(), String> {
    let _ = write;
    Err("not built yet".to_owned())
}

pub(super) fn abort(write: &mut Write) -> Result<(), String> {
    let _ = write;
    Err("not built yet".to_owned())
}

pub(super) fn mark_resolved(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    let _ = (write, paths);
    Err("not built yet".to_owned())
}

pub(super) fn take_side(write: &mut Write, paths: &[RepoPath], side: Side) -> Result<(), String> {
    let _ = (write, paths, side);
    Err("not built yet".to_owned())
}

pub(super) fn mergetool(write: &mut Write, path: &RepoPath) -> Result<(), String> {
    let _ = (write, path);
    Err("not built yet".to_owned())
}
