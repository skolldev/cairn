//! Untracked files through gix's directory walk, as `git status` lists them.
//!
//! The walk alone, with no index-vs-worktree pass: Staged and Unstaged come from the CLI
//! (#13), so the only part of full status gix adds is the files git doesn't track.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

use cairn_core::RepoPath;
use gix::bstr::ByteSlice as _;
use gix::dir::entry::{Kind, Status};
use gix::dir::walk::{EmissionMode, delegate::Collect};
use gix::status::UntrackedFiles;

use crate::{Index, ReadError, err};

pub(crate) fn read(
    repo: &gix::Repository,
    index: &Index,
    interrupt: &AtomicBool,
) -> Result<Vec<RepoPath>, ReadError> {
    let Some(mode) = emission_mode(repo)? else {
        return Ok(Vec::new());
    };
    walk(repo, index.state(), mode, None::<&[Vec<u8>]>, interrupt)
}

/// The list `last` was, read against the index `before`, after the worktree changed at
/// `changed` and the index became `index`, given that the excludes haven't changed since.
/// `changed` must hold every path tracked in only one of `before` and `index`.
///
/// Only what a change can affect is walked again. Whether a directory collapses into one
/// `dir/` entry depends on whether it holds any tracked file, so a change at `a/b/c` can only
/// change entries under the child of its deepest ancestor that holds one in both indexes:
/// with `a/` tracked and `a/b/` not, that is `a/b`, which may appear, vanish or collapse.
/// Every directory above keeps its tracked files, so nothing outside the child changes. A
/// file tracked in both is never listed, so a change to one walks nothing.
pub(crate) fn read_within(
    repo: &gix::Repository,
    interrupt: &AtomicBool,
    index: &Index,
    before: &Index,
    last: &[RepoPath],
    changed: &[&[u8]],
) -> Result<Vec<RepoPath>, ReadError> {
    let Some(mode) = emission_mode(repo)? else {
        return Ok(Vec::new());
    };
    // A directory in a tracked file's place holds untracked files, which are listed one by one in
    // this mode, and it can come and go as a whole with only itself named.
    let replaced = |path: &[u8]| {
        mode == EmissionMode::Matching
            && (last
                .iter()
                .any(|entry| entry.as_bytes() != path && covers(path, entry.as_bytes(), false))
                || is_directory(repo, path))
    };
    let regions = regions(before.state(), index.state(), changed, replaced);
    if regions.is_empty() {
        return Ok(last.to_vec());
    }
    let ignore_case = repo.filesystem_options().map_err(err)?.ignore_case;
    let walked = walk(repo, index.state(), mode, Some(&regions), interrupt)?;
    let mut paths: Vec<RepoPath> = last
        .iter()
        .filter(|p| !regions.iter().any(|r| covers(r, p.as_bytes(), ignore_case)))
        .cloned()
        .chain(walked)
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The smallest parts of the worktree whose entries a change at each of `changed` can affect,
/// none inside another, when the index went from `before` to `index`. See [`read_within`].
/// `replaced` says whether a path tracked in both is, or was, a directory all the same.
fn regions(
    before: &gix::index::State,
    index: &gix::index::State,
    changed: &[&[u8]],
    replaced: impl Fn(&[u8]) -> bool,
) -> Vec<Vec<u8>> {
    let mut regions: Vec<Vec<u8>> = Vec::new();
    for &path in changed {
        let path = path.strip_suffix(b"/").unwrap_or(path);
        if path.is_empty() {
            continue;
        }
        // The deepest proper ancestor holding a tracked file in both indexes; the worktree
        // root always counts.
        let slashes: Vec<usize> = path
            .iter()
            .enumerate()
            .filter(|&(_, &b)| b == b'/')
            .map(|(i, _)| i)
            .collect();
        let end = slashes
            .iter()
            .rev()
            .find(|&&i| {
                let dir = path[..i].as_bstr();
                before.path_is_directory(dir) && index.path_is_directory(dir)
            })
            .map_or(0, |&i| i + 1);
        let child_end = path[end..]
            .iter()
            .position(|&b| b == b'/')
            .map_or(path.len(), |i| end + i);
        let child = &path[..child_end];
        let tracked_file = child.len() == path.len()
            && before.entry_by_path(path.as_bstr()).is_some()
            && index.entry_by_path(path.as_bstr()).is_some();
        if !tracked_file || replaced(path) {
            regions.push(child.to_vec());
        }
    }
    regions.sort();
    regions.dedup();
    // Drop a region inside another, whose walk already covers it.
    let all = regions.clone();
    regions.retain(|r| {
        !all.iter()
            .any(|outer| outer != r && covers(outer, r, false))
    });
    regions
}

/// Whether `entry`, a listed path that may end in `/`, lies at or under `region`.
fn covers(region: &[u8], entry: &[u8], ignore_case: bool) -> bool {
    let entry = entry.strip_suffix(b"/").unwrap_or(entry);
    let Some(head) = entry.get(..region.len()) else {
        return false;
    };
    let same = if ignore_case {
        head.eq_ignore_ascii_case(region)
    } else {
        head == region
    };
    same && (entry.len() == region.len() || entry[region.len()] == b'/')
}

fn is_directory(repo: &gix::Repository, path: &[u8]) -> bool {
    let (Some(workdir), Ok(path)) = (repo.workdir(), gix::path::from_byte_slice(path)) else {
        return false;
    };
    let at = workdir.join(path);
    at.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

/// How `status.showUntrackedFiles` says to list untracked files, or `None` for not at all.
fn emission_mode(repo: &gix::Repository) -> Result<Option<EmissionMode>, ReadError> {
    Ok(match show_untracked_files(repo)? {
        UntrackedFiles::None => None,
        UntrackedFiles::Collapsed => Some(EmissionMode::CollapseDirectory),
        UntrackedFiles::Files => Some(EmissionMode::Matching),
    })
}

/// Lists the untracked files of the worktree, or only those `within` it: literal paths, each a
/// file or a directory.
///
/// gix's walk differs from `git status` where a directory took a tracked file's place, and in which
/// directories it lists as one, so both are put right here (`docs/gix-notes.md`).
fn walk(
    repo: &gix::Repository,
    index: &gix::index::State,
    mode: EmissionMode,
    within: Option<&[impl AsRef<[u8]>]>,
    interrupt: &AtomicBool,
) -> Result<Vec<RepoPath>, ReadError> {
    let mut paths = BTreeSet::new();
    // Made only for the few entries that need it: folding a large index takes milliseconds.
    let mut tracked = None;
    // The last parent found to hold a tracked file, which the next entry likely shares.
    let mut in_tracked: Vec<u8> = Vec::new();
    for (path, kind) in entries(repo, index, mode, within, interrupt)? {
        let parent = path.rfind_byte(b'/').map_or(&b""[..], |i| &path[..i]);
        let is_outermost =
            parent.is_empty() || parent == in_tracked || index.path_is_directory(parent.as_bstr());
        let holds_tracked = || index.path_is_directory(path.as_bstr());
        let as_git_has_it = match kind {
            Some(Kind::Repository) => false,
            Some(Kind::Directory) => is_outermost && !holds_tracked(),
            _ => is_outermost,
        };
        if is_outermost && parent != in_tracked {
            in_tracked = parent.to_vec();
        }
        if mode != EmissionMode::CollapseDirectory || as_git_has_it {
            paths.insert(with_slash(path, kind));
            continue;
        }
        let tracked = match &tracked {
            Some(tracked) => tracked,
            None => tracked.insert(Tracked::new(repo, index)?),
        };
        if is_a_directory(kind) && tracked.is_directory(&path) {
            // git goes into a directory with tracked files whatever it holds now.
            let files = entries(
                repo,
                index,
                EmissionMode::Matching,
                Some(&[&path]),
                interrupt,
            )?;
            for (file, kind) in files {
                paths.insert(tracked.collapse(file, kind));
            }
        } else {
            paths.insert(tracked.collapse(path, kind));
        }
    }
    // git leaves out a directory that took the place of a tracked file.
    let replaces = |path: &[u8]| {
        path.strip_suffix(b"/")
            .is_some_and(|path| index.entry_by_path(path.as_bstr()).is_some())
    };
    // A directory that git lists as one takes in what gix listed inside it.
    let mut kept: Vec<RepoPath> = Vec::new();
    for path in paths {
        let covered = kept.last().is_some_and(|last| {
            last.as_bytes().ends_with(b"/") && path.starts_with(last.as_bytes())
        });
        if !covered && !replaces(&path) {
            kept.push(RepoPath::new(path));
        }
    }
    // Sorted with the slash, as git sorts them.
    Ok(kept)
}

/// The untracked files in the directory `dir`, one by one, sorted, and at most `most` of them.
///
/// `None` when `dir` is a repository of its own, whose files are not this one's.
pub(crate) fn read_in(
    repo: &gix::Repository,
    index: &Index,
    dir: &[u8],
    most: usize,
    interrupt: &AtomicBool,
) -> Result<Option<(Vec<RepoPath>, bool)>, ReadError> {
    let dir = dir.strip_suffix(b"/").unwrap_or(dir);
    let mut first = First {
        found: Vec::new(),
        most,
        more: false,
    };
    let options = options(repo, EmissionMode::Matching)?;
    let outcome = repo
        .dirwalk(
            index.state(),
            patterns(&[dir]),
            interrupt,
            options,
            &mut first,
        )
        .map_err(err)?;
    all_read(&outcome)?;
    if let [(path, Some(Kind::Repository))] = &first.found[..]
        && path == dir
    {
        return Ok(None);
    }
    let mut files: Vec<RepoPath> = first
        .found
        .into_iter()
        .map(|(path, kind)| RepoPath::new(with_slash(path, kind)))
        .collect();
    files.sort();
    Ok(Some((files, first.more)))
}

/// Keeps the first untracked entries of a walk, and ends it at one more.
struct First {
    found: Vec<Found>,
    most: usize,
    more: bool,
}

impl gix::dir::walk::Delegate for First {
    fn emit(
        &mut self,
        entry: gix::dir::EntryRef<'_>,
        _: Option<Status>,
    ) -> std::ops::ControlFlow<()> {
        if entry.status != Status::Untracked {
            return std::ops::ControlFlow::Continue(());
        }
        if self.found.len() == self.most {
            self.more = true;
            return std::ops::ControlFlow::Break(());
        }
        let path = Vec::from(entry.rela_path.into_owned());
        self.found.push((path, entry.disk_kind));
        std::ops::ControlFlow::Continue(())
    }
}

/// The directories of the index, with their case or without it as `core.ignoreCase` says.
struct Tracked<'i> {
    index: &'i gix::index::State,
    folded: Option<gix::index::AccelerateLookup<'i>>,
}

impl<'i> Tracked<'i> {
    fn new(repo: &gix::Repository, index: &'i gix::index::State) -> Result<Self, ReadError> {
        let ignore_case = repo.filesystem_options().map_err(err)?.ignore_case;
        Ok(Self {
            index,
            folded: ignore_case.then(|| index.prepare_icase_backing()),
        })
    }

    fn is_directory(&self, path: &[u8]) -> bool {
        let path = path.as_bstr();
        match &self.folded {
            Some(folded) => self.index.path_is_directory_icase(path, true, folded),
            None => self.index.path_is_directory(path),
        }
    }

    /// The outermost directory around the untracked `path` with nothing tracked in it, which is
    /// what `git status` lists, or else `path` itself.
    fn collapse(&self, path: Vec<u8>, kind: Option<Kind>) -> Vec<u8> {
        let mut slashes = path.iter().enumerate().filter(|&(_, &b)| b == b'/');
        match slashes.find(|&(i, _)| !self.is_directory(&path[..i])) {
            Some((end, _)) => path[..=end].to_vec(),
            None => with_slash(path, kind),
        }
    }
}

fn is_a_directory(kind: Option<Kind>) -> bool {
    matches!(kind, Some(Kind::Directory | Kind::Repository))
}

/// git marks a collapsed directory, and a repository, with a slash.
fn with_slash(mut path: Vec<u8>, kind: Option<Kind>) -> Vec<u8> {
    if is_a_directory(kind) {
        path.push(b'/');
    }
    path
}

/// A path without a slash at its end, and what is there.
type Found = (Vec<u8>, Option<Kind>);

/// What gix's walk emits as untracked.
fn entries(
    repo: &gix::Repository,
    index: &gix::index::State,
    mode: EmissionMode,
    within: Option<&[impl AsRef<[u8]>]>,
    interrupt: &AtomicBool,
) -> Result<Vec<Found>, ReadError> {
    let mut collect = Collect::default();
    let patterns = patterns(within.unwrap_or_default());
    let options = options(repo, mode)?;
    let outcome = repo
        .dirwalk(index, &patterns, interrupt, options, &mut collect)
        .map_err(err)?;
    all_read(&outcome)?;
    Ok(collect
        .into_entries_by_path()
        .into_iter()
        .filter(|(entry, _)| entry.status == Status::Untracked)
        .map(|(entry, _)| (Vec::from(entry.rela_path), entry.disk_kind))
        .collect())
}

fn patterns(within: &[impl AsRef<[u8]>]) -> Vec<gix::bstr::BString> {
    let each = within.iter().map(|path| {
        // `top`: gix otherwise reads a pattern as relative to the process's current directory
        // when that lies inside the worktree.
        let mut pattern = gix::bstr::BString::from(":(top,literal)");
        pattern.extend_from_slice(path.as_ref());
        pattern
    });
    each.collect()
}

fn options(repo: &gix::Repository, mode: EmissionMode) -> Result<gix::dirwalk::Options, ReadError> {
    Ok(repo
        .dirwalk_options()
        .map_err(err)?
        .emit_untracked(mode)
        .emit_ignored(None)
        .emit_tracked(false)
        .emit_pruned(false)
        .emit_empty_directories(false)
        .recurse_repositories(false))
}

/// gix skips a directory it can't read, and lists its parents' files one by one where git
/// collapses them. An error instead has the Repo service ask git.
fn all_read(outcome: &gix::dirwalk::Outcome<'_>) -> Result<(), ReadError> {
    match outcome.dirwalk.read_dir_errors {
        0 => Ok(()),
        unread => Err(ReadError(format!("{unread} directories couldn't be read"))),
    }
}

/// `status.showUntrackedFiles`, read as `git status` reads it.
fn show_untracked_files(repo: &gix::Repository) -> Result<UntrackedFiles, ReadError> {
    const KEY: &gix::config::tree::status::ShowUntrackedFiles =
        &gix::config::tree::Status::SHOW_UNTRACKED_FILES;
    let config = repo.config_snapshot();
    match config.string(KEY) {
        Some(value) => KEY
            .try_into_show_untracked_files(value.as_bstr())
            .map_err(err),
        None => Ok(UntrackedFiles::default()),
    }
}
