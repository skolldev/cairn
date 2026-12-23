//! Finding the repository a folder is in.

use std::path::{Path, PathBuf};

/// The repository that `path` is in, as git itself would find it from there: its worktree's
/// root, or the repository's own folder when it is bare. `None` outside any repository.
pub fn repository_around(path: &Path) -> Option<PathBuf> {
    let repo = gix::ThreadSafeRepository::discover(path).ok()?;
    let root = repo.work_dir().unwrap_or(repo.git_dir());
    std::path::absolute(root).ok()
}
