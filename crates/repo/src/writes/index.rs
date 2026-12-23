//! Staging and unstaging, and doing either to part of a file, or discarding that part.

use super::Write;
use super::kept;
use super::paths::on_disk;
use crate::diff::{Under, file_diff};
use crate::{DiffRequest, DiffSource, FileDiff, PatchTarget, RepoPath};
use cairn_diff::{Direction, Selection};

/// The mode git gives a submodule.
pub(super) const SUBMODULE: &[u8] = b"160000";

/// `git add` of exactly these paths.
pub(super) fn stage(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    let (replaced, named): (Vec<&[u8]>, Vec<&[u8]>) = paths
        .iter()
        .map(RepoPath::as_bytes)
        .partition(|path| is_plain_directory(write, path));
    let (submodules, replaced) = submodules(write, replaced)?;
    // A directory took the place of these files. `git add` would add what is in it too, which
    // nobody named, so only the deletion is staged.
    if !replaced.is_empty() {
        let stdin = [replaced.join(&0), vec![0]].concat();
        write.git_with_stdin(["update-index", "--force-remove", "-z", "--stdin"], stdin)?;
    }
    if named.is_empty() && submodules.is_empty() {
        return Ok(());
    }
    write
        .git_on(&["add"], named.into_iter().chain(submodules))
        .map(drop)
}

/// Whether `path`, named as a file, is a directory that is no repository of its own.
fn is_plain_directory(write: &Write, path: &[u8]) -> bool {
    !path.ends_with(b"/")
        && on_disk(write.workdir, path).is_some_and(|path| {
            path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) && !path.join(".git").exists()
        })
}

type Paths<'p> = Vec<&'p [u8]>;

/// Splits off the paths the index has as submodules.
fn submodules<'p>(write: &Write, paths: Paths<'p>) -> Result<(Paths<'p>, Paths<'p>), String> {
    if paths.is_empty() {
        return Ok((Vec::new(), paths));
    }
    let entries = write.list(&["ls-files", "-s", "-z"], &paths)?;
    let is_submodule = |path: &&[u8]| {
        entries
            .iter()
            .filter_map(|entry| Entry::parse(entry))
            .any(|entry| entry.path == *path && entry.mode == SUBMODULE)
    };
    Ok(paths.into_iter().partition(is_submodule))
}

/// One record of `git ls-files -s -z`.
pub(super) struct Entry<'e> {
    pub(super) mode: &'e [u8],
    pub(super) id: &'e [u8],
    pub(super) path: &'e [u8],
}

impl<'e> Entry<'e> {
    /// `<mode> <id> <stage>\t<path>`.
    pub(super) fn parse(record: &'e [u8]) -> Option<Self> {
        let tab = record.iter().position(|&b| b == b'\t')?;
        let mut fields = record[..tab].split(|&b| b == b' ');
        Some(Self {
            mode: fields.next()?,
            id: fields.next()?,
            path: &record[tab + 1..],
        })
    }
}

pub(super) fn stage_all(write: &mut Write) -> Result<(), String> {
    write.git(["add", "-A"]).map(drop)
}

/// `git reset` of these paths, which also works before the first commit, where `git restore
/// --staged` has no HEAD to read.
///
/// `--no-refresh`, because reset otherwise looks at every file in the worktree. The entries it
/// writes have no stat info then, but they differ from their files anyway, or they wouldn't have
/// been staged, so the Unstaged read compares their content either way.
pub(super) fn unstage(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    write
        .git_on(
            &["reset", "-q", "--no-refresh"],
            paths.iter().map(RepoPath::as_bytes),
        )
        .map(drop)
}

/// `git reset` of every path but the conflicted ones. Those would lose their conflict and look
/// like ordinary changes with the markers still in them. With a pathspec, reset stays out of a
/// merge in progress, where a bare `git reset` would end it.
pub(super) fn unstage_all(write: &mut Write) -> Result<(), String> {
    let mut stdin = b":/\0".to_vec();
    let mut last = Vec::new();
    for record in write.list(&["ls-files", "-u", "-z"], &[])? {
        let Some(entry) = Entry::parse(&record) else {
            continue;
        };
        // One record for each side of the conflict.
        if entry.path != last {
            last = entry.path.to_vec();
            stdin.extend_from_slice(b":(top,exclude,literal)");
            stdin.extend_from_slice(entry.path);
            stdin.push(0);
        }
    }
    write
        .git_with_stdin(
            [
                "reset",
                "-q",
                "--no-refresh",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            stdin,
        )
        .map(drop)
}

/// `git apply` of a patch cut from the diff the user saw, if it still is the file's diff.
pub(super) fn apply_part(
    write: &mut Write,
    request: &DiffRequest,
    saw: &FileDiff,
    part: &Selection,
    to: PatchTarget,
) -> Result<(), String> {
    let direction = match (&request.source, to) {
        (DiffSource::Unstaged | DiffSource::Untracked, PatchTarget::Stage) => Direction::Stage,
        (DiffSource::Staged, PatchTarget::Unstage) => Direction::Unstage,
        (DiffSource::Unstaged | DiffSource::Untracked, PatchTarget::Discard) => Direction::Discard,
        _ => return Err("This diff has no such part to stage, unstage or discard.".to_owned()),
    };
    if request.ignore_whitespace {
        return Err(
            "This diff ignores whitespace, so its lines aren't the file's. Show whitespace \
             changes to stage, unstage or discard a part of it."
                .to_owned(),
        );
    }
    let now = file_diff(write.workdir, request, &Under::Write(write.gate))?;
    let Some(diff) = now.filter(|now| is_same(now, saw)) else {
        return Err(format!(
            "{} has changed since this diff was shown, so nothing was done. Look at it again.",
            request.path
        ));
    };
    let patch = cairn_diff::patch(&diff, part, direction).ok_or(
        "Nothing here can be done in part. Select a changed line, or take the whole file.",
    )?;
    let apply = |write: &mut Write| {
        write
            .git_with_stdin(direction.apply_args(), patch)
            .map(drop)
    };
    match to {
        PatchTarget::Stage | PatchTarget::Unstage => apply(write),
        PatchTarget::Discard => kept::keep_around(write, request.path.as_bytes(), apply),
    }
}

/// Whether two diffs of one file are the same change. Colours and marked words aren't part of it.
fn is_same(a: &FileDiff, b: &FileDiff) -> bool {
    let file = |diff: &FileDiff| {
        (
            diff.old_path.clone(),
            diff.new_path.clone(),
            diff.old_mode.clone(),
            diff.new_mode.clone(),
            std::mem::discriminant(&diff.body),
        )
    };
    file(a) == file(b) && cairn_diff::print(a) == cairn_diff::print(b)
}
