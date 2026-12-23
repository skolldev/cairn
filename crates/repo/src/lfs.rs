//! Whether a repository uses Git LFS, and whether git can run it here.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Lfs;
use crate::state::Ask;

/// `common_dir` is where git keeps what every worktree shares.
pub(crate) fn is_used(workdir: &Path, common_dir: &Path) -> bool {
    let attributes = [
        workdir.join(".gitattributes"),
        common_dir.join("info/attributes"),
    ];
    let names_it = |file: &Path| {
        let text = std::fs::read(file).unwrap_or_default();
        String::from_utf8_lossy(&text)
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .any(|line| line.split_whitespace().any(|word| word == "filter=lfs"))
    };
    attributes.iter().any(|file| names_it(file)) || common_dir.join("lfs/objects").is_dir()
}

pub(crate) fn read(ask: Ask) -> Result<Lfs, String> {
    // Found once, it stays. Until then it is looked for again, since the user may install it.
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if !INSTALLED.load(Ordering::Relaxed) {
        if !ask(&["lfs", "version"])?.status.success() {
            return Ok(Lfs::Missing);
        }
        INSTALLED.store(true, Ordering::Relaxed);
    }
    let filter = ask(&["config", "--get-regexp", r"^filter\.lfs\.(process|clean)$"])?;
    Ok(match filter.status.success() {
        true => Lfs::Ready,
        false => Lfs::NotSetUp,
    })
}
