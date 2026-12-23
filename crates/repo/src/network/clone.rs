//! Making a repository: a clone, or an empty one.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Ended, Transfer};
use crate::writes::Write;

/// `git clone --progress` of `url` into the directory `into`, which git makes unless it is there
/// already and empty.
///
/// Submodules aren't cloned, as `git clone` doesn't by itself: one the user can't reach would fail
/// a clone that worked, and each runs whatever the repository names.
///
/// A clone that git ends by itself, git tidies up too, and one whose files couldn't be checked out
/// it keeps on purpose, saying so. A stopped git can't, at least on Windows, where stopping kills it
/// outright. So after a stop Cairn removes what git had written, and in both cases the directories
/// Cairn made. Nothing that was there before is touched.
pub(crate) fn clone(transfer: &mut Transfer, url: &str, into: &Path) -> Result<(), Ended> {
    let into = std::path::absolute(into).map_err(|e| cant_use(into, &e))?;
    let made = make_directory(&into);
    // Only then is everything found in it after a stop git's. git itself refuses any other.
    let was_empty = is_empty_directory(&into);
    let target = into.clone().into_os_string();
    let ended = transfer.git_to(
        url,
        [
            "clone".into(),
            "--progress".into(),
            "--".into(),
            url.into(),
            target,
        ],
    );
    if matches!(ended, Err(Ended::Stopped))
        && was_empty
        && let Err(e) = empty(&into)
    {
        let left = format!("Couldn't remove all of {}: {e}\n", into.display());
        (transfer.output)(left.as_bytes());
    }
    if ended.is_err() {
        for directory in made.iter().rev() {
            // Refuses a directory with anything in it.
            if std::fs::remove_dir(directory).is_err() {
                break;
            }
        }
    }
    ended
}

/// `git init`, whose first branch is the user's `init.defaultBranch`. On a repository that is
/// already there it changes nothing.
pub(crate) fn init(write: &mut Write, path: &Path) -> Result<(), String> {
    let path = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
    write
        .git(["init".into(), "--".into(), path.into_os_string()])
        .map(drop)
}

fn cant_use(path: &Path, e: &io::Error) -> Ended {
    Ended::Failed(format!("{}: {e}", path.display()))
}

/// The nearest directory above `path` that exists: where git can run before `path` is there.
pub(crate) fn existing_parent(path: &Path) -> PathBuf {
    std::path::absolute(path)
        .ok()
        .and_then(|path| {
            path.ancestors()
                .skip(1)
                .find(|parent| parent.is_dir())
                .map(Path::to_owned)
        })
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Makes `path` and the directories above it, and returns those that weren't there, outermost
/// first. Where one can't be made, git says why.
fn make_directory(path: &Path) -> Vec<PathBuf> {
    let missing: Vec<&Path> = path.ancestors().take_while(|p| !p.exists()).collect();
    missing
        .into_iter()
        .rev()
        // Fails if someone else made it meanwhile, and then it isn't Cairn's.
        .take_while(|directory| std::fs::create_dir(directory).is_ok())
        .map(Path::to_owned)
        .collect()
}

fn is_empty_directory(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

/// Removes everything in `directory`. Windows can keep a killed process's files open for a moment,
/// so this tries for a few seconds.
fn empty(directory: &Path) -> io::Result<()> {
    let once = || -> io::Result<()> {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(entry.path())?;
            } else {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    };
    for _ in 0..50 {
        if once().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    once()
}
