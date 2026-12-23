//! Staging, unstaging and discarding.

use super::Write;
use cairn_diff::Selection;

use crate::{DiffRequest, FileDiff, PatchTarget, RepoPath};

pub(super) fn stage(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    let _ = (write, paths);
    Err("not built yet".to_owned())
}

pub(super) fn stage_all(write: &mut Write) -> Result<(), String> {
    let _ = write;
    Err("not built yet".to_owned())
}

pub(super) fn unstage(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    let _ = (write, paths);
    Err("not built yet".to_owned())
}

pub(super) fn unstage_all(write: &mut Write) -> Result<(), String> {
    let _ = write;
    Err("not built yet".to_owned())
}

pub(super) fn apply_part(
    write: &mut Write,
    request: &DiffRequest,
    saw: &FileDiff,
    part: &Selection,
    to: PatchTarget,
) -> Result<(), String> {
    let _ = (write, request, saw, part, to);
    Err("not built yet".to_owned())
}

pub(super) fn discard(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    let _ = (write, paths);
    Err("not built yet".to_owned())
}
