//! What git writes over without a word: files it doesn't track, in the place of those it brings.
//!
//! `git reset --hard` does that to any of them. A switch, a merge, a rebase and the like refuse,
//! but not where git ignores the file: to git such a file can be made again. A `.env` can't, and
//! one that a colleague committed on another branch is enough. So a Job that can do this looks
//! first, and keeps a copy as a discard does, which it offers back.

use std::collections::HashSet;

use super::paths::{in_the_way, on_disk};
use super::{Write, kept};
use crate::Oid;

type Paths = Vec<Vec<u8>>;

const NAMES: [&str; 3] = ["-z", "--name-only", "--no-renames"];

/// Before a hard reset to `to`.
pub(super) fn before_reset(write: &mut Write, to: &Oid) -> Result<(), String> {
    let mut written = missing_here(write, to.as_str())?;
    // What the index has and the disk doesn't comes back too.
    written.extend(names(write, &["diff-files", "--diff-filter=D"])?);
    let lose = untracked_among(write, written)?;
    keep(write, &lose)
}

/// Before anything that brings the files of `tree`.
pub(crate) fn before_taking(write: &mut Write, tree: &str) -> Result<(), String> {
    // Where there is no such thing, git says so in its own words.
    let written = missing_here(write, tree).unwrap_or_default();
    before_writing(write, written)
}

/// Before a rebase onto `onto`: every commit on the way is checked out, or may be, and one can
/// have files that a later one deleted.
pub(super) fn before_rebasing(write: &mut Write, onto: Option<&str>) -> Result<(), String> {
    let range = match onto {
        Some(onto) => format!("{onto}..HEAD"),
        None => "HEAD".to_owned(),
    };
    let deleted = ["log", "--diff-filter=D", "--format=", &range];
    let mut written = names(write, &deleted).unwrap_or_default();
    if let Some(onto) = onto {
        written.extend(missing_here(write, onto).unwrap_or_default());
    }
    before_writing(write, written)
}

/// Before these commits are applied, or taken back.
pub(super) fn before_picking(
    write: &mut Write,
    commits: &[Oid],
    reverts: bool,
) -> Result<(), String> {
    let brings = if reverts {
        "--diff-filter=D"
    } else {
        "--diff-filter=A"
    };
    let mut written = Vec::new();
    for commit in commits {
        let args = [
            "show",
            "--first-parent",
            "--format=",
            brings,
            commit.as_str(),
        ];
        written.extend(names(write, &args).unwrap_or_default());
    }
    before_writing(write, written)
}

fn before_writing(write: &mut Write, mut written: Paths) -> Result<(), String> {
    written.sort();
    written.dedup();
    let mut lose = untracked_among(write, written)?;
    if lose.is_empty() {
        return Ok(());
    }
    // git refuses to write over any other.
    let args = ["ls-files", "-o", "-i", "--exclude-standard", "-z"];
    let ignored = write.list(&args, &slices(&lose))?;
    let ignored: HashSet<&[u8]> = ignored.iter().map(Vec::as_slice).collect();
    lose.retain(|path| ignored.contains(path.as_slice()));
    keep(write, &lose)
}

fn keep(write: &mut Write, lose: &Paths) -> Result<(), String> {
    kept::keep(write, &slices(lose))
}

fn slices(paths: &Paths) -> Vec<&[u8]> {
    paths.iter().map(Vec::as_slice).collect()
}

fn names(write: &Write, args: &[&str]) -> Result<Paths, String> {
    let (command, rest) = args.split_first().ok_or("no git command")?;
    let mut paths = write.list(&[&[*command], &NAMES[..], rest].concat(), &[])?;
    // `log` and `show` part one commit's from the next one's.
    for path in &mut paths {
        if path.starts_with(b"\n") {
            path.remove(0);
        }
    }
    paths.retain(|path| !path.is_empty());
    Ok(paths)
}

/// The files `tree` has and the index doesn't.
fn missing_here(write: &Write, tree: &str) -> Result<Paths, String> {
    names(write, &["diff-index", "--cached", "--diff-filter=D", tree])
}

/// What is on disk where git would write the files `written`, none of which the index has.
fn untracked_among(write: &Write, written: Paths) -> Result<Paths, String> {
    let mut lose = Vec::new();
    for path in written {
        match in_the_way(write.workdir, &path) {
            Some(way) if way.ends_with(b"/") => {
                for file in write.list(&["ls-files", "-o", "-z"], &[&way])? {
                    // git lists a repository inside this one as a directory.
                    if file.ends_with(b"/") {
                        return Err(format!(
                            "Nothing was changed, because git would delete the repository in {}.",
                            String::from_utf8_lossy(&file)
                        ));
                    }
                    lose.push(file);
                }
            }
            Some(way) => lose.push(way),
            None => {
                let at = on_disk(write.workdir, &path);
                if at.is_some_and(|at| at.symlink_metadata().is_ok_and(|meta| !meta.is_dir())) {
                    lose.push(path);
                }
            }
        }
    }
    lose.sort();
    lose.dedup();
    Ok(lose)
}
