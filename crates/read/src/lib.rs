//! gix queries: refs, revwalk, status, tree and blob diff, and what the watcher needs: where
//! git keeps its files, and the excludes it skips ignored files by.
//!
//! gix rules, from the plan. Keep them where the read code lives:
//! - Open with `permissions.config.git_binary = true`, so gix sees the same system config
//!   as the `git` binary.
//! - Never use `repo.status()` on the fast path: it rebuilds an index from `HEAD^{tree}`.
//! - Never call `Outcome::write_changes()`: it drops index extensions.
//! - Keep the default `FastEq` comparison. `HashEq` disagrees with git.
//!
//! What the pinned gix does that its signatures don't show: `docs/gix-notes.md`.
//!
//! Untracked files come from the directory walk alone. Staged and Unstaged are read by the
//! CLI (#13), so an index-vs-worktree pass here would only repeat their work.

mod commits;
mod config;
mod content;
mod discover;
mod excludes;
mod history;
mod index;
mod refs;
mod submodules;
mod untracked;
mod walk;

pub use discover::repository_around;
pub use excludes::Excludes;
pub use history::WalkOptions;
pub use index::{Index, IndexChanges};
pub use submodules::ModuleConfig;

use std::fmt;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub use cairn_core::{CommitSummary, Oid, RefName, Refs, RepoPath};

/// A gix error, as text. The Repo service can retry through git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError(String);

impl ReadError {
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ReadError {}

pub(crate) fn err(e: impl std::error::Error) -> ReadError {
    ReadError(e.to_string())
}

/// An open repository that can be shared across threads. Each read takes a thread-local
/// handle, so concurrent Read Jobs never contend on one.
#[derive(Clone)]
pub struct Repo(gix::ThreadSafeRepository);

impl Repo {
    /// Opens the repository at `path`, seeing the same system config as the `git` binary.
    pub fn open(path: &Path) -> Result<Self, ReadError> {
        let mut options = gix::open::Options::default();
        options.permissions.config.git_binary = true;
        gix::ThreadSafeRepository::open_opts(path, options)
            .map(Self)
            .map_err(err)
    }

    /// Whether gix opened this repository with restricted config permissions.
    pub fn reduced_trust(&self) -> bool {
        self.0.to_thread_local().git_dir_trust() == gix::sec::Trust::Reduced
    }

    /// Where git keeps this worktree's own files, such as HEAD and the index. Wherever a
    /// `.git` file points, in a linked worktree or a submodule.
    pub fn git_dir(&self) -> PathBuf {
        self.0.git_dir().to_path_buf()
    }

    /// Where git keeps what every worktree of the repository shares, such as refs and
    /// config. The same as [`git_dir`](Self::git_dir) except in a linked worktree.
    pub fn common_dir(&self) -> PathBuf {
        self.0.to_thread_local().common_dir().to_path_buf()
    }

    /// The value git uses for this key, such as `user.name`: the last one set.
    pub fn config(&self, key: &str) -> Option<String> {
        config::value(&self.0.to_thread_local(), key)
    }

    /// Whether this key is set to true.
    pub fn config_is_true(&self, key: &str) -> bool {
        config::is_true(&self.0.to_thread_local(), key)
    }

    /// The path at this key, such as `commit.template`, with a `~` in it resolved.
    pub fn config_path(&self, key: &str) -> Option<PathBuf> {
        config::path(&self.0.to_thread_local(), key)
    }

    /// Each remote with a URL, by name, and the first URL it has, which git fetches from.
    pub fn remotes(&self) -> Vec<(String, String)> {
        config::remotes(&self.0.to_thread_local())
    }

    /// The submodules `.gitmodules` in the worktree names, or the index's when it isn't there.
    pub fn submodules(&self) -> Result<Vec<ModuleConfig>, ReadError> {
        submodules::read(&self.0.to_thread_local())
    }

    /// Every ref Cairn shows: local and remote branches, tags, stashes and HEAD.
    pub fn refs(&self) -> Result<Refs, ReadError> {
        refs::read(&self.0.to_thread_local())
    }

    /// Untracked, unignored paths, sorted, as `git status` lists them. An all-untracked
    /// directory is one entry ending in `/` unless `status.showUntrackedFiles=all`.
    /// Setting `interrupt` ends the walk early with an error.
    pub fn untracked(&self, interrupt: &AtomicBool) -> Result<Vec<RepoPath>, ReadError> {
        self.untracked_in(&self.index()?, interrupt)
    }

    /// The index as it is now, or an empty one if there is no index file yet.
    pub fn index(&self) -> Result<Index, ReadError> {
        Index::load(&self.0.to_thread_local())
    }

    /// [`untracked`](Self::untracked), walked against `index`, a load of this repository's.
    pub fn untracked_in(
        &self,
        index: &Index,
        interrupt: &AtomicBool,
    ) -> Result<Vec<RepoPath>, ReadError> {
        untracked::read(&self.0.to_thread_local(), index, interrupt)
    }

    /// The untracked, unignored files in the directory `dir` one by one, sorted, whatever
    /// `status.showUntrackedFiles` says, and whether there are more than the `most` given. `None`
    /// when `dir` is a repository of its own.
    pub fn untracked_files_in(
        &self,
        dir: &RepoPath,
        most: usize,
        interrupt: &AtomicBool,
    ) -> Result<Option<(Vec<RepoPath>, bool)>, ReadError> {
        let index = self.index()?;
        untracked::read_in(
            &self.0.to_thread_local(),
            &index,
            dir.as_bytes(),
            most,
            interrupt,
        )
    }

    /// [`untracked_in`](Self::untracked_in) again after the worktree changed only at
    /// `changed`, relative paths with `/` separators, starting from `last`, the list it gave
    /// against the index `before`. `changed` must include every path tracked in only one of
    /// `before` and `index` ([`IndexChanges::tracked`]). Only right if the excludes are as
    /// they were when `last` was read.
    pub fn untracked_within(
        &self,
        interrupt: &AtomicBool,
        index: &Index,
        before: &Index,
        last: &[RepoPath],
        changed: &[&[u8]],
    ) -> Result<Vec<RepoPath>, ReadError> {
        untracked::read_within(
            &self.0.to_thread_local(),
            interrupt,
            index,
            before,
            last,
            changed,
        )
    }

    /// Whether [`walk`](Self::walk) can use a commit-graph, as git would. Only then does gix
    /// walk history: without one, `git rev-list` is the engine that passed (#13).
    pub fn has_commit_graph(&self) -> Result<bool, ReadError> {
        walk::has_commit_graph(&self.0.to_thread_local())
    }

    /// History from all refs and HEAD, in the order of `git rev-list --topo-order
    /// --date-order --all`, except that commits of equal date may swap places. Setting
    /// `interrupt` ends the walk early with an error.
    pub fn walk(&self, interrupt: &AtomicBool) -> Result<Vec<Oid>, ReadError> {
        walk::read(&self.0.to_thread_local(), interrupt)
    }

    /// The commits `options` reaches, each with its parents, as raw id bytes and in the order
    /// of `git rev-list --topo-order --date-order`. Everything is reached before the first one
    /// is given, so [`first_page`](Self::first_page) has rows to show sooner. `each` can end
    /// the walk early. So does setting `interrupt`, with an error.
    ///
    /// Works with and without a commit-graph, but without one every commit is read from the
    /// object database. A stash comes with only its first parent. Fails on a repository with
    /// grafts, which gix doesn't know.
    pub fn walk_commits(
        &self,
        options: &WalkOptions,
        interrupt: &AtomicBool,
        each: impl FnMut(&[u8], &[&[u8]]) -> ControlFlow<()>,
    ) -> Result<(), ReadError> {
        history::walk(&self.0.to_thread_local(), options, interrupt, each)
    }

    /// The first `rows` commits of [`walk_commits`](Self::walk_commits), reading little more
    /// than those. They are the same commits in the same order, unless a clock was so wrong
    /// that a commit has a child dated hundreds of commits before it: the page can't know of
    /// that child. The kernel has one 2,700 rows down. Even then no parent comes before a
    /// child that is given, so the page can be laid out.
    pub fn first_page(
        &self,
        options: &WalkOptions,
        rows: usize,
        interrupt: &AtomicBool,
        each: impl FnMut(&[u8], &[&[u8]]) -> ControlFlow<()>,
    ) -> Result<(), ReadError> {
        history::first_page(&self.0.to_thread_local(), options, rows, interrupt, each)
    }

    /// What the graph's rows show of these commits, in the same order. `None` for an id that
    /// names no commit, such as the working tree's row. Setting `interrupt` ends the read early
    /// with an error.
    pub fn commits(
        &self,
        ids: &[Oid],
        interrupt: &AtomicBool,
    ) -> Result<Vec<Option<CommitSummary>>, ReadError> {
        commits::summaries(&self.0.to_thread_local(), ids, interrupt)
    }

    /// The whole message of a commit, as `git log --format=%B` prints it.
    pub fn commit_message(&self, id: &Oid) -> Result<String, ReadError> {
        commits::message(&self.0.to_thread_local(), id)
    }

    /// Searches the commits `ids` gives, as raw bytes: `on_hit` gets the position in `ids` and
    /// the id of each one whose message, author name, author email or `Name <email>` contains
    /// `query`, or whose id starts with it. In the order of `ids`, as they are found, and until
    /// `on_hit` breaks. Letter case and line breaks make no difference. Nothing matches a blank
    /// query, and ids that name no commit are passed over.
    ///
    /// Reads on a few threads of its own. Setting `interrupt` ends the search early with an
    /// error.
    pub fn search_commits<Id: AsRef<[u8]>>(
        &self,
        ids: impl Iterator<Item = Id> + Send,
        query: &str,
        interrupt: &AtomicBool,
        on_hit: impl FnMut(usize, &[u8]) -> ControlFlow<()>,
    ) -> Result<(), ReadError> {
        commits::search(self, ids, query, interrupt, on_hit)
    }
}

impl Repo {
    /// `content`, a file's bytes in the working tree at `path`, as `git add` would store them:
    /// with line endings converted and clean filters run, as config and `.gitattributes` say.
    pub fn as_stored(&self, path: &RepoPath, content: &[u8]) -> Result<Vec<u8>, ReadError> {
        content::as_stored(&self.0.to_thread_local(), path, content)
    }
}
