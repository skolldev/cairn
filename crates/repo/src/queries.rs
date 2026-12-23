//! What the refs, status and history Read Jobs run, through gix or the CLI fallback.

use std::path::Path;

use cairn_write::Stop;

use crate::scheduler::JobContext;
use crate::{FileChange, Oid, Refs, RepoPath, UntrackedDirectory, fallback, narrow, status};

/// Reads refs with gix or the CLI fallback.
pub(crate) fn read_refs(
    path: &Path,
    job: &JobContext,
    mode: &fallback::ReadMode,
) -> Result<Refs, String> {
    mode.read(path, job, fallback::refs, || {
        cairn_read::Repo::open(path)
            .and_then(|repo| repo.refs())
            .map_err(|e| e.message().to_owned())
    })
}

/// Walks history with the engine that passed for this repository (#13). No commit-graph
/// means `git rev-list`, which is not a gix failure. A gix error, a broken commit-graph's
/// included, retries through git like any other read.
pub(crate) fn read_history(
    path: &Path,
    job: &JobContext,
    mode: &fallback::ReadMode,
) -> Result<Vec<Oid>, String> {
    let message = |e: cairn_read::ReadError| e.message().to_owned();
    let opened = cairn_read::Repo::open(path)
        .and_then(|repo| repo.has_commit_graph().map(|graph| (repo, graph)))
        .map_err(message);
    if let Ok((_, false)) = opened {
        return fallback::walk(path, job.cli_stop());
    }
    mode.read(path, job, fallback::walk, || {
        opened?.0.walk(job.gix_interrupt()).map_err(message)
    })
}

/// Reads untracked files with gix or the CLI fallback, stopping once Superseded. gix reads
/// only what changed when it can; the fallback reads everything.
pub(crate) fn read_untracked(
    path: &Path,
    job: &JobContext,
    mode: &fallback::ReadMode,
    narrowed: &narrow::Narrowed<RepoPath>,
) -> Result<Vec<RepoPath>, String> {
    let (scope, reading) = narrowed.begin(path);
    let within = match scope {
        narrow::Scope::Unchanged { last, index } => {
            record_scope(Some(0));
            record_index(IndexUse::Kept);
            let result = Ok(last);
            reading.finish(&result, Some(index));
            return result;
        }
        narrow::Scope::Everything => None,
        // The walk needs a load of the index whether or not it changed.
        narrow::Scope::Paths {
            last,
            before,
            paths,
            ..
        } => Some((last, before, paths)),
    };
    let mut changed_only = None;
    let mut read_against = None;
    let result = mode.read(path, job, fallback::untracked, || {
        let message = |e: cairn_read::ReadError| e.message().to_owned();
        let repo = cairn_read::Repo::open(path).map_err(message)?;
        // Loaded after the read took its changes: an index write after this lands in the next
        // read's changes. The walk reads against this same load.
        let index = repo.index().map_err(message)?;
        record_index(IndexUse::Loaded);
        let narrowed_to = within.and_then(|(last, before, paths)| {
            let tracked = index.changes_since(&before).tracked;
            narrow::paths_with(paths, tracked).map(|paths| (last, before, paths))
        });
        let read = match &narrowed_to {
            None => repo.untracked_in(&index, job.gix_interrupt()),
            Some((last, before, paths)) => {
                let changed: Vec<&[u8]> = paths.iter().map(Vec::as_slice).collect();
                let read =
                    repo.untracked_within(job.gix_interrupt(), &index, before, last, &changed);
                // Only gix narrows: the fallback, after a failure here too, reads everything.
                changed_only = read.is_ok().then_some(paths.len());
                read
            }
        };
        if read.is_ok() {
            read_against = Some(index);
        }
        read.map_err(message)
    });
    record_scope(changed_only);
    reading.finish(&result, read_against);
    result
}

/// More files than this in one directory aren't listed: nobody picks one out of so many by eye,
/// and a directory of build output holds hundreds of thousands.
const MOST_IN_A_DIRECTORY: usize = 5000;

/// Reads the untracked files in each of `directories` with gix or the CLI fallback.
pub(crate) fn read_untracked_in(
    path: &Path,
    job: &JobContext,
    mode: &fallback::ReadMode,
    directories: &[RepoPath],
) -> Result<Vec<UntrackedDirectory>, String> {
    let read = |dir: &RepoPath| {
        let by_git =
            |path: &Path, stop: &Stop| fallback::untracked_in(path, stop, dir, MOST_IN_A_DIRECTORY);
        mode.read(path, job, by_git, || {
            let (files, more, is_repository) = cairn_read::Repo::open(path)
                .and_then(|repo| {
                    repo.untracked_files_in(dir, MOST_IN_A_DIRECTORY, job.gix_interrupt())
                })
                .map_err(|e| e.message().to_owned())?
                .map_or((Vec::new(), false, true), |(files, more)| {
                    (files, more, false)
                });
            Ok(UntrackedDirectory {
                path: dir.clone(),
                files,
                more,
                is_repository,
            })
        })
    };
    directories.iter().map(read).collect()
}

pub(crate) fn read_staged(path: &Path, job: &JobContext) -> Result<Vec<FileChange>, String> {
    status::staged(path, job.cli_stop())
}

pub(crate) fn read_unstaged(
    path: &Path,
    job: &JobContext,
    narrowed: &narrow::Narrowed<FileChange>,
) -> Result<Vec<FileChange>, String> {
    let (scope, reading) = narrowed.begin(path);
    // Loaded after the read took its changes and before `diff-files` reads the index, so an
    // index write after this always lands in the next read's changes. Without it the next
    // read reads everything.
    let load = || {
        let index = cairn_read::Repo::open(path)
            .and_then(|repo| repo.index())
            .inspect_err(|e| tracing::debug!(error = %e, "couldn't load the index"))
            .ok();
        if index.is_some() {
            record_index(IndexUse::Loaded);
        }
        index
    };
    let (index, narrowed_to) = match scope {
        narrow::Scope::Unchanged { last, index } => {
            record_scope(Some(0));
            record_index(IndexUse::Kept);
            let result = Ok(last);
            reading.finish(&result, Some(index));
            return result;
        }
        // Nothing flagged the index since the last read took its changes, as when a file was
        // saved, so that read's index stands for it and loading it again, about 10 ms on the
        // kernel, is skipped (#78). An index write whose event hasn't arrived yet flags the
        // next read, which compares with this older index and so still reads its entries.
        narrow::Scope::Paths {
            last,
            before,
            paths,
            index_changed: false,
        } => {
            record_index(IndexUse::Kept);
            (Some(before), Some((last, paths)))
        }
        narrow::Scope::Paths {
            last,
            before,
            paths,
            index_changed: true,
        } => {
            let index = load();
            let narrowed_to = index.as_ref().and_then(|index| {
                narrow::paths_with(paths, index.changes_since(&before).entries)
                    .map(|paths| (last, paths))
            });
            (index, narrowed_to)
        }
        narrow::Scope::Everything => (load(), None),
    };
    let result = match narrowed_to {
        None => {
            record_scope(None);
            status::unstaged(path, job.cli_stop())
        }
        // The index changed no entry, as when HEAD moved alone, and no worktree path changed.
        Some((last, paths)) if paths.is_empty() => {
            record_scope(Some(0));
            Ok(last)
        }
        Some((last, paths)) => {
            record_scope(Some(paths.len()));
            let paths: Vec<&[u8]> = paths.iter().map(Vec::as_slice).collect();
            status::unstaged_within(path, job.cli_stop(), &last, &paths)
        }
    };
    reading.finish(&result, index);
    result
}

/// Says in the running `read_job` span whether this read was narrowed to the paths an
/// External change touched, and to how many, or read everything.
pub(crate) fn record_scope(changed_only: Option<usize>) {
    let span = tracing::Span::current();
    match changed_only {
        Some(paths) => {
            span.record("scope", "paths");
            span.record("paths", paths);
        }
        None => {
            span.record("scope", "full");
        }
    }
}

/// Whether a narrowed Slot's read loaded the index, or kept the one its last read kept.
pub(crate) enum IndexUse {
    Loaded,
    Kept,
}

/// Says in the running `read_job` span whether this read loaded the index (#78).
pub(crate) fn record_index(index: IndexUse) {
    let index = match index {
        IndexUse::Loaded => "loaded",
        IndexUse::Kept => "kept",
    };
    tracing::Span::current().record("index", index);
}
