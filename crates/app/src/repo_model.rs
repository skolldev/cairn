//! What every panel needs to know of the open repository: its newest Refs, State, counts and
//! changed files.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use cairn_repo::{
    ChangeKind, ChangesSnapshot, Count, CountsSnapshot, FileChange, Generation, GraphSnapshot,
    Head, HeadMove, HeadMovesSnapshot, History, InProgress, Oid, RefEntry, RefName, Refs,
    RefsSnapshot, Remote, RepoPath, RepoState, StateSnapshot, Submodule, SubmodulesSnapshot,
    UntrackedSnapshot, Worktree,
};
use gpui::Context;

#[derive(Default)]
pub struct RepoModel {
    refs: Option<Arc<RefsSnapshot>>,
    state: Option<Arc<StateSnapshot>>,
    counts: Option<Arc<CountsSnapshot>>,
    staged: Option<Arc<ChangesSnapshot>>,
    unstaged: Option<Arc<ChangesSnapshot>>,
    untracked: Option<Arc<UntrackedSnapshot>>,
    graph: Option<Arc<GraphSnapshot>>,
    head_moves: Option<Arc<HeadMovesSnapshot>>,
    submodules: Option<Arc<SubmodulesSnapshot>>,
    /// Its refs have been read since the Open, so an error now is a failed refresh, not a
    /// failed Open.
    opened: bool,
}

/// How many files have uncommitted changes, of each kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicted: usize,
}

impl RepoModel {
    pub fn set_refs(&mut self, refs: Arc<RefsSnapshot>, cx: &mut Context<Self>) {
        self.opened |= refs.result.is_ok();
        self.refs = Some(refs);
        cx.notify();
    }

    pub fn set_state(&mut self, state: Arc<StateSnapshot>, cx: &mut Context<Self>) {
        self.state = Some(state);
        cx.notify();
    }

    pub fn set_counts(&mut self, counts: Arc<CountsSnapshot>, cx: &mut Context<Self>) {
        self.counts = Some(counts);
        cx.notify();
    }

    pub fn set_staged(&mut self, staged: Arc<ChangesSnapshot>, cx: &mut Context<Self>) {
        self.staged = Some(staged);
        cx.notify();
    }

    pub fn set_unstaged(&mut self, unstaged: Arc<ChangesSnapshot>, cx: &mut Context<Self>) {
        self.unstaged = Some(unstaged);
        cx.notify();
    }

    pub fn set_untracked(&mut self, untracked: Arc<UntrackedSnapshot>, cx: &mut Context<Self>) {
        self.untracked = Some(untracked);
        cx.notify();
    }

    pub fn set_head_moves(&mut self, moves: Arc<HeadMovesSnapshot>, cx: &mut Context<Self>) {
        self.head_moves = Some(moves);
        cx.notify();
    }

    pub fn set_submodules(&mut self, submodules: Arc<SubmodulesSnapshot>, cx: &mut Context<Self>) {
        self.submodules = Some(submodules);
        cx.notify();
    }

    /// Keeps the graph for [`history`](Self::history). It tells nobody, since it comes in many
    /// pieces and no panel but the graph's own shows it.
    pub fn set_graph(&mut self, graph: Arc<GraphSnapshot>) {
        self.graph = Some(graph);
    }

    /// Another repository is opening.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        *self = Self::default();
        cx.notify();
    }

    /// The path the repository was opened by, once its refs have been read.
    pub fn workdir(&self) -> Option<&Path> {
        self.refs.as_deref().map(|refs| refs.workdir.as_path())
    }

    pub fn refs(&self) -> Option<&Refs> {
        self.refs.as_ref()?.result.as_ref().ok()
    }

    /// Which reading of the refs [`refs`](Self::refs) is.
    pub fn refs_generation(&self) -> Option<Generation> {
        self.refs.as_ref().map(|refs| refs.generation)
    }

    /// What moved HEAD lately, newest first, as far as it was read.
    pub fn head_moves(&self) -> &[HeadMove] {
        match self.head_moves.as_deref().map(|moves| &moves.result) {
            Some(Ok(moves)) => moves,
            _ => &[],
        }
    }

    /// The repositories checked out inside this one, by path, as far as they were read.
    pub fn submodules(&self) -> &[Submodule] {
        match self.submodules.as_deref().map(|list| &list.result) {
            Some(Ok(submodules)) => submodules,
            _ => &[],
        }
    }

    /// Every worktree of the repository, the main one first, or none when this is the only one.
    pub fn worktrees(&self) -> &[Worktree] {
        self.state().map_or(&[], |state| &state.worktrees)
    }

    /// The other worktree that has this local branch, by its short name. git lets no two have
    /// the same.
    pub fn elsewhere(&self, branch: &str) -> Option<&Worktree> {
        let name = RefName::new(format!("refs/heads/{branch}"));
        self.state()?.checked_out_elsewhere(&name)
    }

    pub fn state(&self) -> Option<&RepoState> {
        self.state.as_ref()?.result.as_ref().ok()
    }

    /// Why the repository didn't open. `None` once it has, whatever a later read says.
    pub fn open_error(&self) -> Option<&str> {
        let refs = self.refs.as_ref().filter(|_| !self.opened)?;
        refs.result.as_ref().err().map(String::as_str)
    }

    /// Whether the refs can't be read now, though the repository did open.
    pub fn is_lost(&self) -> bool {
        self.opened && self.refs.as_ref().is_some_and(|refs| refs.result.is_err())
    }

    /// The branch HEAD is on, unless it has no commits yet.
    pub fn head_entry(&self) -> Option<&RefEntry> {
        self.local(self.branch()?)
    }

    /// The short name of the branch HEAD is on.
    pub fn branch(&self) -> Option<&str> {
        match &self.refs()?.head {
            Head::Branch { name, .. } => Some(name.short()),
            Head::Detached { .. } => None,
        }
    }

    /// The history the graph shows.
    pub fn history(&self) -> Option<&History> {
        self.graph.as_ref()?.result.as_ref().ok()
    }

    /// The commit HEAD is at. `None` while its branch has none, and before refs were read.
    pub fn head(&self) -> Option<&Oid> {
        match &self.refs()?.head {
            Head::Branch { target, .. } => target.as_ref(),
            Head::Detached { target } => Some(target),
        }
    }

    /// What HEAD is, in words: its branch's name, or the commit it is detached at.
    pub fn head_name(&self) -> String {
        match self.refs().map(|refs| &refs.head) {
            Some(Head::Branch { name, .. }) => name.short().to_owned(),
            Some(Head::Detached { target }) => format!("HEAD ({})", target.short(7)),
            None => "HEAD".to_owned(),
        }
    }

    /// The ref with this full name.
    pub fn find(&self, name: &RefName) -> Option<&RefEntry> {
        let refs = self.refs()?;
        let list = if name.is_local_branch() {
            &refs.local
        } else if name.is_remote_branch() {
            &refs.remote
        } else {
            &refs.tags
        };
        list.iter().find(|entry| entry.name == *name)
    }

    /// The local branch with this short name.
    pub fn local(&self, name: &str) -> Option<&RefEntry> {
        self.find(&RefName::new(format!("refs/heads/{name}")))
    }

    /// How far a local branch and its upstream are apart, unless either has moved since they
    /// were counted. Only branches the sidebar shows are counted.
    pub fn count(&self, branch: &RefEntry) -> Option<&Count> {
        let upstream = branch.upstream.as_ref()?.target.as_ref()?;
        let counts = self.counts.as_ref()?.result.as_ref().ok()?;
        counts
            .branches
            .get(&branch.name)
            .filter(|count| count.local == branch.target && count.upstream == *upstream)
    }

    /// The names of the remotes: those configured, and until the config has been read, those
    /// with a remote-tracking branch.
    pub fn remotes(&self) -> Vec<String> {
        if let Some(state) = self.state()
            && !state.remotes.is_empty()
        {
            return state.remotes.iter().map(|r| r.name.clone()).collect();
        }
        let mut names: Vec<String> = Vec::new();
        for entry in self.refs().map_or(&[][..], |refs| &refs.remote) {
            if let Some((remote, _)) = entry.name.short().split_once('/')
                && names.last().is_none_or(|last| last != remote)
            {
                names.push(remote.to_owned());
            }
        }
        names
    }

    /// The remote a new branch would go to: `origin`, or the only one there is.
    pub fn default_remote(&self) -> Option<String> {
        let remotes = self.remotes();
        remotes
            .iter()
            .find(|name| *name == "origin")
            .or(remotes.first())
            .cloned()
    }

    pub fn remote(&self, name: &str) -> Option<&Remote> {
        let remotes = &self.state()?.remotes;
        remotes.iter().find(|remote| remote.name == name)
    }

    pub fn remote_url(&self, name: &str) -> Option<&str> {
        Some(&self.remote(name)?.url)
    }

    /// A remote-tracking branch as its remote and its name there. A remote can have a slash in
    /// its own name, so the configured ones decide where to cut.
    pub fn on_remote(&self, name: &RefName) -> Option<(String, String)> {
        let short = name.is_remote_branch().then(|| name.short())?;
        let configured = self.remotes().into_iter().filter_map(|remote| {
            let branch = short.strip_prefix(&remote)?.strip_prefix('/')?.to_owned();
            Some((remote, branch))
        });
        configured
            .max_by_key(|(remote, _)| remote.len())
            .or_else(|| {
                let (remote, branch) = short.split_once('/')?;
                Some((remote.to_owned(), branch.to_owned()))
            })
    }

    /// Whether `branch` is the one `remote` offers by default, as far as anyone can tell from
    /// here: its symbolic HEAD says so, or without one, its name does.
    pub fn is_default_branch(&self, remote: &str, branch: &str) -> bool {
        let head = self.find(&RefName::new(format!("refs/remotes/{remote}/HEAD")));
        match head.and_then(|head| head.symref.as_ref()) {
            Some(default) => default.as_str() == format!("refs/remotes/{remote}/{branch}"),
            None => matches!(branch, "main" | "master"),
        }
    }

    /// What git stopped in the middle of.
    pub fn in_progress(&self) -> Option<&InProgress> {
        self.state()?.in_progress.as_ref()
    }

    /// The branch being rebased. HEAD is detached until git is done with it.
    pub fn rebasing(&self) -> Option<&str> {
        match self.in_progress()? {
            InProgress::Rebase { branch, .. } => branch.as_deref(),
            _ => None,
        }
    }

    /// What is uncommitted. `None` until the staged and the unstaged files were read.
    pub fn changes(&self) -> Option<Changes> {
        let staged = self.staged.as_ref()?.result.as_ref().ok()?;
        let unstaged = self.unstaged.as_ref()?.result.as_ref().ok()?;
        let conflicts = |files: &[FileChange]| {
            let unmerged = files.iter().filter(|f| f.kind == ChangeKind::Unmerged);
            unmerged.count()
        };
        let (ours, theirs) = (conflicts(staged), conflicts(unstaged));
        Some(Changes {
            staged: staged.len() - ours,
            unstaged: unstaged.len() - theirs,
            untracked: self.untracked().len(),
            // A file in conflict can be listed on both sides.
            conflicted: ours.max(theirs),
        })
    }

    /// Whether this file waits for its conflict to be resolved.
    pub fn is_conflicted(&self, path: &RepoPath) -> bool {
        let unstaged = self.unstaged.as_ref().and_then(|s| s.result.as_ref().ok());
        unstaged.is_some_and(|files| {
            let mut own = files.iter().filter(|file| file.path == *path);
            own.any(|file| file.kind == ChangeKind::Unmerged)
        })
    }

    /// Files whose conflicts wait to be resolved.
    pub fn conflicts(&self) -> usize {
        self.changes().map_or(0, |changes| changes.conflicted)
    }

    /// Whether anything tracked differs from HEAD.
    pub fn has_changes(&self) -> bool {
        self.changes()
            .is_some_and(|c| c.staged + c.unstaged + c.conflicted > 0)
    }

    /// The tracked files with uncommitted changes, staged or not. `None` until they were read.
    pub fn uncommitted(&self) -> Option<Vec<&RepoPath>> {
        let staged = self.staged.as_ref()?.result.as_ref().ok()?;
        let unstaged = self.unstaged.as_ref()?.result.as_ref().ok()?;
        let mut paths: Vec<&RepoPath> = Vec::new();
        let mut seen = HashSet::new();
        for change in staged.iter().chain(unstaged) {
            if seen.insert(&change.path) {
                paths.push(&change.path);
            }
        }
        Some(paths)
    }

    /// Whether git doesn't track this path: it is listed as such, or in a directory that is.
    pub fn is_untracked(&self, path: &RepoPath) -> bool {
        let listed = self.untracked();
        listed.contains(path)
            || listed.iter().any(|dir| {
                let dir = dir.as_bytes();
                dir.ends_with(b"/") && path.as_bytes().starts_with(dir)
            })
    }

    pub fn untracked(&self) -> &[RepoPath] {
        let untracked = self.untracked.as_deref().map(|files| &files.result);
        match untracked {
            Some(Ok(paths)) => paths,
            _ => &[],
        }
    }
}
