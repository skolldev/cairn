//! The worktrees of a repository, as `git worktree list` knows them.

use std::path::{Path, PathBuf};

use crate::state::Ask;
use crate::status::os;
use crate::{Oid, RefName, Worktree};

/// Every worktree, the main one first, or none when it is the only one: no git runs then, as it
/// doesn't in most repositories. `common_dir` is where git keeps what they share.
pub(crate) fn read(workdir: &Path, common_dir: &Path, ask: Ask) -> Result<Vec<Worktree>, String> {
    let linked = std::fs::read_dir(common_dir.join("worktrees"));
    if linked.map_or(true, |mut linked| linked.next().is_none()) {
        return Ok(Vec::new());
    }
    let out = ask(&["worktree", "list", "--porcelain", "-z"])?
        .success()
        .map_err(|e| e.to_string())?;
    let here = workdir.canonicalize().ok();
    let mut worktrees: Vec<Worktree> = Vec::new();
    // A line for each thing it says, and an empty one after each worktree.
    for line in out.stdout.split(|&b| b == 0) {
        let (key, value) = match line.iter().position(|&b| b == b' ') {
            Some(at) => (&line[..at], &line[at + 1..]),
            None => (line, &b""[..]),
        };
        let text = || String::from_utf8_lossy(value).into_owned();
        if key == b"worktree" {
            let path = PathBuf::from(os(value.to_vec()).ok_or("a worktree's path isn't UTF-8")?);
            // git writes slashes on Windows, where everything else has backslashes.
            let path: PathBuf = path.components().collect();
            worktrees.push(Worktree {
                is_main: worktrees.is_empty(),
                is_current: here.is_some() && path.canonicalize().ok() == here,
                path,
                head: None,
                branch: None,
                is_bare: false,
                locked: None,
                prunable: None,
            });
            continue;
        }
        let Some(worktree) = worktrees.last_mut() else {
            continue;
        };
        match key {
            // All zeros before the first commit.
            b"HEAD" => {
                worktree.head = value
                    .iter()
                    .any(|&b| b != b'0')
                    .then(|| Oid::from_hex(text()));
            }
            b"branch" => worktree.branch = Some(RefName::new(text())),
            b"bare" => worktree.is_bare = true,
            b"locked" => worktree.locked = Some(text()),
            b"prunable" => worktree.prunable = Some(text()),
            _ => {}
        }
    }
    Ok(worktrees)
}
