//! The watcher: how External changes reach the Repo service (ADR 0004).
//!
//! notify reports every change under the open repository's worktree, and under git's own
//! directories: `.git/`, or, in a linked worktree or a submodule, wherever its `.git` file
//! points. Which of those files belong to this worktree and which it shares with others:
//! `docs/git-versions.md`.
//! Each event maps to the Slots it can change, and refreshes them at once. There is no
//! debounce timer: the Slot coalesces, because it holds at most one running and one
//! pending Read Job, so a burst costs at most two refreshes back to back.
//!
//! A change to a file git ignores and doesn't track, such as a build writing to `target/`,
//! refreshes nothing: see [`Filter`].
//!
//! Each OS reports different events: `docs/filesystem-events.md` lists them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

use crate::{Reads, Refresh, Touched, narrow};

/// Watches one open repository until dropped.
pub(crate) struct Watcher {
    // Kept for its Drop, which stops the watch.
    _inner: RecommendedWatcher,
}

/// Watches whichever repository the last Open named, from a thread of its own: an Open comes from
/// the UI thread, and this reads the index and asks a disk that may be slow to answer or gone.
#[derive(Clone, Default)]
pub(crate) struct Watching(Arc<Mutex<Watched>>);

#[derive(Default)]
struct Watched {
    /// Counts the Opens, so that one overtaken by the next leaves nothing behind.
    newest: u64,
    watcher: Option<Watcher>,
    /// The newest Open's repository couldn't be watched.
    failed: bool,
}

impl Watching {
    /// Watches the repository at `path` in place of the last one, then runs `read`, which
    /// starts its first reads, so that no change falls between the two. Neither happens once
    /// another call has come.
    pub(crate) fn start(
        &self,
        path: &Path,
        reads: &Arc<Reads>,
        read: impl FnOnce(&Reads) + Send + 'static,
    ) {
        let (turn, last) = self.next();
        let watched = self.0.clone();
        let (path, reads) = (path.to_path_buf(), Arc::downgrade(reads));
        let watch = move || {
            // Its late events are for a repository that is no longer open, which
            // `refresh_if_open` ignores.
            drop(last);
            let watcher = start(&path, reads.clone());
            {
                let mut watched = watched.lock().unwrap();
                if watched.newest != turn {
                    return;
                }
                watched.failed = watcher.is_none();
                watched.watcher = watcher;
            }
            if let Some(reads) = reads.upgrade() {
                read(&reads);
            }
        };
        std::thread::Builder::new()
            .name("cairn-open".into())
            .spawn(watch)
            .expect("spawn the thread that opens a repository");
    }

    /// Stops watching.
    pub(crate) fn stop(&self) {
        drop(self.next().1);
    }

    /// Whether changes go unseen, because the open repository couldn't be watched.
    pub(crate) fn failed(&self) -> bool {
        self.0.lock().unwrap().failed
    }

    fn next(&self) -> (u64, Option<Watcher>) {
        let mut watched = self.0.lock().unwrap();
        watched.newest += 1;
        watched.failed = false;
        (watched.newest, watched.watcher.take())
    }
}

/// Starts watching the repository at `workdir`, refreshing `reads` while that repository
/// is still the open one. `None`, after logging why, if notify can't watch it.
fn start(workdir: &Path, reads: Weak<Reads>) -> Option<Watcher> {
    // notify reports resolved paths (on macOS a temp dir under /var arrives as
    // /private/var), so events are matched against the resolved root.
    let root = match workdir.canonicalize() {
        Ok(root) => root,
        Err(e) => {
            tracing::debug!(path = %workdir.display(), error = %e, "not watched");
            return None;
        }
    };
    let workdir = workdir.to_path_buf();
    let dirs = Arc::new(GitDirs::resolve(&workdir, &root));
    let filter = Filter::start(&workdir);
    let handler_root = root.clone();
    let handler_dirs = dirs.clone();
    let handler = move |event: notify::Result<Event>| {
        let Some(reads) = reads.upgrade() else {
            return;
        };
        let event = match event {
            Ok(event) => event,
            Err(e) => {
                // A lost event could hide any change, so read everything again.
                tracing::warn!(error = %e, "watcher error; refreshing everything");
                external_change(&reads, &workdir, Refresh::RefsAndStatus, &[]);
                return;
            }
        };
        // Not for reads: on Linux every read of the index or a `.gitignore`, the rebuild's
        // own included, reports an open, and each would start the next rebuild.
        if !matches!(event.kind, EventKind::Access(_))
            && event
                .paths
                .iter()
                .any(|path| changes_filter(path, &handler_root, &handler_dirs))
        {
            // Before classifying, so that this event is never skipped by the old matcher,
            // not even for a `.gitignore` that is itself ignored.
            filter.rebuild();
        }
        let skips = |relative: &Path| filter.skips(relative);
        if let Some((what, kept)) = classify(&event, &handler_root, &handler_dirs, skips) {
            external_change(&reads, &workdir, what, &kept);
        }
    };
    let mut inner = match notify::recommended_watcher(handler) {
        Ok(inner) => inner,
        Err(e) => {
            tracing::warn!(error = %e, "couldn't start the watcher");
            return None;
        }
    };
    // The worktree, then git's directories that lie outside it. A linked worktree's own
    // git dir lies inside the common dir, so watching the common dir covers both.
    let mut watched: Vec<&Path> = Vec::new();
    for dir in [root.as_path(), dirs.common.as_path(), dirs.own.as_path()] {
        if watched.iter().any(|w| dir.starts_with(w)) {
            continue;
        }
        // Watching only part of the repository would let the filter's index go stale
        // unnoticed, so a failure here watches nothing.
        if let Err(e) = inner.watch(dir, RecursiveMode::Recursive) {
            tracing::warn!(path = %dir.display(), error = %e, "couldn't watch the repository");
            return None;
        }
        watched.push(dir);
    }
    Some(Watcher { _inner: inner })
}

/// Where git keeps the open repository's files, resolved as notify reports paths.
struct GitDirs {
    /// HEAD, the index and the rest of what belongs to this worktree alone.
    own: PathBuf,
    /// Refs, config and the rest of what every worktree of the repository shares. The same
    /// as `own` except in a linked worktree, whose `own` lies inside it.
    common: PathBuf,
}

impl GitDirs {
    /// Asks gix, which follows a `.git` file as git does. If gix can't open the repository,
    /// no read can either, so `<root>/.git` is as good a guess as any.
    fn resolve(workdir: &Path, root: &Path) -> Self {
        let (own, common) = match cairn_read::Repo::open(workdir) {
            Ok(repo) => (repo.git_dir(), repo.common_dir()),
            Err(e) => {
                tracing::warn!(error = %e, "couldn't find the git dir; guessing `.git`");
                let guess = root.join(".git");
                (guess.clone(), guess)
            }
        };
        let resolved = |dir: PathBuf| dir.canonicalize().unwrap_or(dir);
        Self {
            own: resolved(own),
            common: resolved(common),
        }
    }

    /// Which of git's directories `path` lies in, and where in it. `None` outside both.
    fn locate<'p>(&self, path: &'p Path) -> Option<(Dir, &'p Path)> {
        // The own dir first: a linked worktree's lies inside the common dir, and outside
        // a linked worktree the two are the same.
        if let Ok(inside) = path.strip_prefix(&self.own) {
            return Some((Dir::Own, inside));
        }
        let inside = path.strip_prefix(&self.common).ok()?;
        Some((Dir::Common, inside))
    }
}

/// Which of [`GitDirs`] a path lies in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Own,
    /// A linked worktree's common dir, outside its own dir.
    Common,
}

/// `kept` are the event's paths that asked for `what`, as notify reported them: none for a
/// lost event. The span records them only when a subscriber is installed, so a test can tell
/// which change started which refresh.
fn external_change(reads: &Reads, workdir: &Path, what: Refresh, kept: &[&Path]) {
    let span = tracing::info_span!(
        "external_change",
        path = %workdir.display(),
        paths = ?kept,
        refresh = what.name(),
    );
    let _entered = span.enter();
    reads.refresh_if_open(workdir, what, &span);
}

/// The Slots one event can change, and the event's paths that can change them, or `None` for
/// an event that changes nothing Cairn shows. `skips` says whether a change at a worktree
/// path, relative to `root`, can't change status.
fn classify<'e>(
    event: &'e Event,
    root: &Path,
    dirs: &GitDirs,
    mut skips: impl FnMut(&Path) -> bool,
) -> Option<(Refresh, Vec<&'e Path>)> {
    // Reads open files too. Seeing them would make every refresh trigger the next.
    if matches!(event.kind, EventKind::Access(_)) {
        return None;
    }
    if event.need_rescan() {
        return Some((Refresh::RefsAndStatus, Vec::new()));
    }
    // A directory's own changes, such as the timestamps Windows reports when a read walks
    // it, mean nothing to git: a file added, removed or changed inside reports its own
    // event. A removed directory no longer exists, so its event still counts.
    let directory_only = matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Any | ModifyKind::Metadata(_))
    );
    let mut kept = Vec::new();
    let what = event
        .paths
        .iter()
        .filter(|path| !(directory_only && path.is_dir()))
        .filter_map(|path| {
            let what = classify_path(path, root, dirs, &mut skips)?;
            kept.push(path.as_path());
            Some(what)
        })
        .reduce(Refresh::union)?;
    Some((what, kept))
}

fn classify_path(
    path: &Path,
    root: &Path,
    dirs: &GitDirs,
    skips: &mut impl FnMut(&Path) -> bool,
) -> Option<Refresh> {
    let Some((dir, inside)) = dirs.locate(path) else {
        // Anything else under the worktree is a file git may track or list as untracked,
        // unless it is ignored and untracked. Only that file is read again (#40).
        let relative = path.strip_prefix(root).ok()?;
        if skips(relative) {
            return None;
        }
        return Some(match narrow::git_path(relative) {
            Some(path) => Refresh::Worktree(Touched {
                excludes: relative.file_name().is_some_and(|n| n == ".gitignore"),
                paths: [path].into(),
            }),
            None => Refresh::Status,
        });
    };
    // git writes `<file>.lock` and renames it over `<file>`; the rename reports `<file>`.
    if inside.extension().is_some_and(|e| e == "lock") {
        return None;
    }
    if inside.starts_with("modules") {
        // A submodule's own git dir. Its HEAD moving is a change here, though none of its files
        // may have changed: every move is logged, and a commit on a branch leaves HEAD itself.
        // The common dir's are the main worktree's submodules.
        let moved = inside.ends_with("logs/HEAD") || inside.ends_with("reftable/tables.list");
        return (moved && dir == Dir::Own).then_some(Refresh::Status);
    }
    if let Ok(linked) = inside.strip_prefix("worktrees") {
        return classify_linked(linked);
    }
    let mut parts = inside.components().map(|c| c.as_os_str());
    match (parts.next()?.to_str()?, parts.next()) {
        // In a linked worktree's common dir these belong to the main worktree, whose branch is
        // marked as checked out there.
        ("HEAD", None) if dir == Dir::Common => Some(Refresh::State),
        ("index" | "FETCH_HEAD", None) if dir == Dir::Common => None,
        // HEAD moving changes what the index is compared with. Unstaged and Untracked read only
        // what the index changed, if anything (#54).
        ("HEAD", None) => Some(Refresh::RefsAndIndex(Touched::default())),
        ("index", None) => Some(Refresh::Index(Touched::default())),
        ("packed-refs" | "FETCH_HEAD", None) => Some(Refresh::Refs),
        // Stashes are listed from the stash reflog, which `git stash drop` rewrites alone.
        ("logs", Some(refs)) if refs == "refs" && parts.next().is_some_and(|p| p == "stash") => {
            Some(Refresh::Refs)
        }
        // What git is in the middle of, and the message it prepared. In the common dir of a
        // linked worktree they are the main worktree's.
        (
            "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD" | "MERGE_MSG" | "SQUASH_MSG"
            | "BISECT_LOG",
            None,
        )
        | ("rebase-merge" | "rebase-apply" | "sequencer", _)
            if dir == Dir::Own =>
        {
            Some(Refresh::State)
        }
        // This worktree's own config, such as its `user.email`.
        ("config.worktree", None) if dir == Dir::Own => Some(Refresh::State),
        // Excludes and `status.showUntrackedFiles` change Untracked; config can also rename
        // a remote.
        ("info", Some(exclude)) if exclude == "exclude" => Some(Refresh::Status),
        ("config", None) => Some(Refresh::RefsAndStatus),
        // A local branch may be the one HEAD names, as after `git reset --soft`.
        ("refs", Some(kind)) if kind == "heads" => Some(Refresh::RefsAndIndex(Touched::default())),
        ("refs", Some(_)) => Some(Refresh::Refs),
        // `extensions.refStorage=reftable` keeps every ref and reflog here, HEAD, the stash and
        // CHERRY_PICK_HEAD among them: a linked worktree's in its own dir, and the shared ones in
        // the common dir. Each change to any of them writes the list of tables again.
        ("reftable", Some(list)) if list == "tables.list" => {
            Some(Refresh::RefsAndIndex(Touched::default()))
        }
        // objects/, the other logs, hooks/ and the rest change nothing shown.
        _ => None,
    }
}

/// Another worktree's own dir, `<name>/...`, seen from this one: which branch it has checked out and
/// whether it is there and locked show, and nothing else of it does.
fn classify_linked(inside: &Path) -> Option<Refresh> {
    let mut parts = inside.components().skip(1).map(|c| c.as_os_str());
    let shows = match (parts.next(), parts.next()) {
        // It comes and goes as a whole.
        (None, _) => true,
        (Some(file), None) => ["HEAD", "locked", "gitdir"].iter().any(|f| file == *f),
        (Some(dir), Some(list)) => dir == "reftable" && list == "tables.list",
    };
    shows.then_some(Refresh::State)
}

/// Whether a change at `path` can change what the [`Filter`] answers: the index, the
/// excludes and config git reads, or any `.gitignore`.
fn changes_filter(path: &Path, root: &Path, dirs: &GitDirs) -> bool {
    match dirs.locate(path) {
        Some((dir, inside)) => {
            (inside == Path::new("index") && dir == Dir::Own)
                || inside == Path::new("config")
                || inside == Path::new("info/exclude")
        }
        None => path.starts_with(root) && path.file_name().is_some_and(|n| n == ".gitignore"),
    }
}

/// Skips worktree paths git ignores and doesn't track (ADR 0004: a refresh storm is fixed in
/// how events map to Slots). Shared by notify's thread, which asks, and the thread that
/// rebuilds the matcher, which never holds the lock while it reads the index.
struct Filter {
    workdir: PathBuf,
    state: Mutex<FilterState>,
}

#[derive(Default)]
struct FilterState {
    /// `None` while a rebuild runs, or after one failed: then nothing is skipped.
    matcher: Option<cairn_read::Excludes>,
    rebuilding: bool,
    /// A change the running rebuild may have missed arrived while it ran.
    rerun: bool,
}

impl Filter {
    /// Builds the matcher here, once per Open, before any event is seen.
    fn start(workdir: &Path) -> Arc<Self> {
        Arc::new(Self {
            workdir: workdir.to_path_buf(),
            state: Mutex::new(FilterState {
                matcher: Self::build(workdir),
                ..FilterState::default()
            }),
        })
    }

    fn build(workdir: &Path) -> Option<cairn_read::Excludes> {
        cairn_read::Excludes::build(workdir)
            .inspect_err(|e| {
                tracing::warn!(error = %e, "couldn't read excludes; every change refreshes");
            })
            .ok()
    }

    fn skips(&self, relative: &Path) -> bool {
        let mut state = self.state.lock().unwrap();
        state.matcher.as_mut().is_some_and(|m| m.skips(relative))
    }

    /// Drops the matcher, which may now be wrong, and builds a new one on its own thread.
    fn rebuild(self: &Arc<Self>) {
        let mut state = self.state.lock().unwrap();
        state.matcher = None;
        if state.rebuilding {
            state.rerun = true;
            return;
        }
        state.rebuilding = true;
        drop(state);
        let filter = self.clone();
        let spawned = std::thread::Builder::new()
            .name("excludes".into())
            .spawn(move || {
                loop {
                    let matcher = Self::build(&filter.workdir);
                    let mut state = filter.state.lock().unwrap();
                    if std::mem::take(&mut state.rerun) {
                        continue;
                    }
                    state.matcher = matcher;
                    state.rebuilding = false;
                    return;
                }
            });
        if let Err(e) = spawned {
            // With no matcher, nothing is skipped: correct, only slower.
            tracing::warn!(error = %e, "couldn't start a rebuild of the excludes");
            self.state.lock().unwrap().rebuilding = false;
        }
    }
}
