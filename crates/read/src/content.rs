//! A working tree file's content as git stores it, and what a commit has at a path.

use std::io::Read as _;

use cairn_core::{Oid, RepoPath};
use gix::bstr::ByteSlice as _;

use crate::{ReadError, err};

pub(crate) fn as_stored(
    repo: &gix::Repository,
    path: &RepoPath,
    content: &[u8],
) -> Result<Vec<u8>, ReadError> {
    let failed = |e: String| ReadError(e);
    let (mut pipeline, index) = repo
        .filter_pipeline(None)
        .map_err(|e| failed(e.to_string()))?;
    let relative = path
        .as_bytes()
        .to_path()
        .map_err(|e| failed(e.to_string()))?;
    let mut stored = Vec::new();
    pipeline
        .convert_to_git(content, relative, &index)
        .map_err(|e| failed(e.to_string()))?
        .read_to_end(&mut stored)
        .map_err(|e| failed(e.to_string()))?;
    Ok(stored)
}

pub(crate) fn mode_at(
    repo: &gix::Repository,
    commit: &Oid,
    path: &RepoPath,
) -> Result<Option<u32>, ReadError> {
    let id = gix::ObjectId::from_hex(commit.as_str().as_bytes()).map_err(err)?;
    let tree = repo.find_commit(id).map_err(err)?.tree().map_err(err)?;
    let entry = tree
        .lookup_entry(path.as_bytes().split(|&b| b == b'/'))
        .map_err(err)?;
    Ok(entry.map(|entry| entry.mode().value().into()))
}
