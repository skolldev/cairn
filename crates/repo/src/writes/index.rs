//! Staging, unstaging and discarding.

use super::Write;
use crate::{PatchTarget, RepoPath};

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

pub(super) fn apply(write: &mut Write, patch: &[u8], to: PatchTarget) -> Result<(), String> {
    let _ = (write, patch, to);
    Err("not built yet".to_owned())
}

pub(super) fn discard(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    let _ = (write, paths);
    Err("not built yet".to_owned())
}
