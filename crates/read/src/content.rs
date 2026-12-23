//! A working tree file's content as git stores it.

use std::io::Read as _;

use cairn_core::RepoPath;
use gix::bstr::ByteSlice as _;

use crate::ReadError;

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
