//! Discarding files' unstaged changes, and nothing else.

use std::collections::{BTreeMap, HashSet};

use super::index::{Entry, SUBMODULE};
use super::paths::{above, in_the_way, on_disk};
use super::{Write, kept};
use crate::{Oid, RepoPath};

const NESTED: &str = "a git repository of its own";
const CHANGED_SUBMODULE: &str = "a submodule, whose changes belong to its own repository";
const IGNORED: &str = "git ignores it";
const ELSEWHERE: &str = "a link leads to it, and it is not in this repository";

/// `git restore` of the tracked files among `paths` and `git clean` of the untracked ones, after
/// [keeping](kept::keep) what they held.
///
/// Both git commands can take more with them than they are told to: restoring a file removes a
/// directory that took its place, whatever is in it. So each path is looked at first, and one
/// that can't be discarded without that is left as it is. The Job then fails, and says which.
pub(super) fn discard(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut left = BTreeMap::new();
    let named = Named(paths.iter().map(RepoPath::as_bytes).collect());
    let all: Vec<&[u8]> = named.0.iter().copied().collect();

    let records = write.list(&["ls-files", "-s", "-z"], &all)?;
    let mut tracked: Vec<Entry> = records.iter().filter_map(|r| Entry::parse(r)).collect();
    tracked.retain(|entry| named.0.contains(entry.path));
    tracked.dedup_by_key(|entry| entry.path);
    let mut rest = named.0.clone();
    for entry in &tracked {
        rest.remove(entry.path);
    }
    let added = intended(write, &tracked)?;
    let mut restore = Vec::new();
    let mut blocked = Vec::new();
    for entry in &tracked {
        if entry.mode == SUBMODULE {
            left.insert(entry.path.to_vec(), CHANGED_SUBMODULE.to_owned());
        } else if added.contains(entry.path) {
        } else if in_the_way(write.workdir, entry.path).is_some() {
            blocked.push(entry.path);
        } else {
            restore.push(entry.path);
        }
    }

    let untracked = match rest.is_empty() {
        true => Vec::new(),
        false => {
            let rest: Vec<&[u8]> = rest.iter().copied().collect();
            write.list(&["ls-files", "-o", "--exclude-standard", "-z"], &rest)?
        }
    };
    let mut clean: HashSet<&[u8]> = HashSet::new();
    let mut lose: Vec<&[u8]> = restore.clone();
    let is_link = |dir: &[u8]| {
        let meta = on_disk(write.workdir, dir).and_then(|at| at.symlink_metadata().ok());
        meta.is_some_and(|meta| meta.is_symlink())
    };
    for path in &untracked {
        // On Windows git looks into a junction as into any directory. One that is named goes
        // alone, and what it leads to stays.
        if let Some(link) = above(path).find(|dir| named.0.contains(dir) && is_link(dir)) {
            clean.insert(named.0.get(link).copied().unwrap_or_default());
            rest.remove(link);
            continue;
        }
        let Some(by) = named.covering(path) else {
            continue;
        };
        if above(by).any(is_link) {
            left.insert(by.to_vec(), ELSEWHERE.to_owned());
            rest.remove(by);
            continue;
        }
        // git lists a repository inside this one as a directory, and never deletes it.
        if path.ends_with(b"/") {
            left.insert(path.clone(), NESTED.to_owned());
        } else {
            // `git clean` skips a directory with the name of a tracked file, but not what is in it.
            let replaces = by
                .strip_suffix(b"/")
                .is_some_and(|file| tracked.iter().any(|entry| entry.path == file));
            clean.insert(if replaces { path } else { by });
            lose.push(path);
        }
        rest.remove(by);
    }
    for path in rest {
        if on_disk(write.workdir, path).is_some_and(|path| path.symlink_metadata().is_ok()) {
            left.insert(path.to_vec(), IGNORED.to_owned());
        }
    }
    lose.extend(added.iter().map(Vec::as_slice));

    kept::keep(write, &lose)?;
    // First, because git refuses all of it if one file has conflicts.
    if !restore.is_empty() {
        write.git_on(&["restore"], restore)?;
    }
    if !added.is_empty() {
        write.git_on(
            &["reset", "-q", "--no-refresh"],
            added.iter().map(Vec::as_slice),
        )?;
        clean.extend(added.iter().map(Vec::as_slice));
    }
    let clean: Vec<&[u8]> = clean.into_iter().collect();
    write.git_on_each_batch(&["clean", "-f", "-d", "-q"], &clean)?;
    for path in &added {
        if on_disk(write.workdir, path).is_some_and(|path| path.symlink_metadata().is_ok()) {
            left.insert(path.clone(), IGNORED.to_owned());
        }
    }
    // What was in the way may have been named too, and be gone now.
    let mut free = Vec::new();
    for path in blocked {
        match in_the_way(write.workdir, path) {
            None => free.push(path),
            Some(way) => {
                let way = String::from_utf8_lossy(&way).into_owned();
                left.insert(path.to_vec(), format!("{way} is in its place"));
            }
        }
    }
    if !free.is_empty() {
        write.git_on(&["restore"], free)?;
    }
    if left.is_empty() {
        return Ok(());
    }
    let mut said = "Left as they are:\n".to_owned();
    for (path, why) in left {
        said += &format!("  {}: {why}\n", String::from_utf8_lossy(&path));
    }
    Err(said)
}

/// Writes `path` as it was in the commit `from`, after keeping what is there now.
pub(super) fn restore_from(write: &mut Write, path: &RepoPath, from: &Oid) -> Result<(), String> {
    let path = path.as_bytes();
    if let Some(way) = in_the_way(write.workdir, path) {
        let way = String::from_utf8_lossy(&way).into_owned();
        return Err(format!(
            "{} wasn't restored: {way} is in its place\n",
            String::from_utf8_lossy(path)
        ));
    }
    // Around it, because the file will be neither as it was nor as the index has it.
    kept::keep_around(write, path, |write| {
        let source = format!("--source={from}");
        write
            .git_on(&["restore", &source, "--worktree"], [path])
            .map(drop)
    })
}

/// The files among `tracked` that `git add --intent-to-add` put in the index with no content.
/// To git, restoring one means emptying it. Discarding a file that was only added means
/// deleting it.
fn intended(write: &Write, tracked: &[Entry]) -> Result<HashSet<Vec<u8>>, String> {
    // Such an entry looks like an empty file's, which git tells apart but doesn't list.
    let empty: Vec<&[u8]> = tracked
        .iter()
        .filter(|entry| entry.id.starts_with(b"e69de29bb") || entry.id.starts_with(b"473a0f4c3"))
        .map(|entry| entry.path)
        .collect();
    if empty.is_empty() {
        return Ok(HashSet::new());
    }
    let added = write.list(
        &["diff-files", "-z", "--name-only", "--diff-filter=A"],
        &empty,
    )?;
    Ok(added
        .into_iter()
        .filter(|path| empty.contains(&path.as_slice()))
        .collect())
}

/// The paths to discard. One ending in `/` stands for the untracked files in that directory.
struct Named<'p>(HashSet<&'p [u8]>);

impl<'p> Named<'p> {
    /// The named path that `path` is, or that it is inside.
    fn covering(&self, path: &[u8]) -> Option<&'p [u8]> {
        self.0.get(path).copied().or_else(|| {
            above(path).find_map(|dir| self.0.get([dir, b"/"].concat().as_slice()).copied())
        })
    }
}
