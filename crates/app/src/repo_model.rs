//! What every panel needs to know of the open repository: its newest Refs, State and counts.

use std::path::Path;
use std::sync::Arc;

use cairn_repo::{
    ChangeKind, ChangesSnapshot, Count, CountsSnapshot, FileChange, Head, InProgress, RefEntry,
    Refs, RefsSnapshot, RepoState, StateSnapshot,
};
use gpui::Context;

#[derive(Default)]
pub struct RepoModel {
    refs: Option<Arc<RefsSnapshot>>,
    state: Option<Arc<StateSnapshot>>,
    counts: Option<Arc<CountsSnapshot>>,
    staged: Option<Arc<ChangesSnapshot>>,
    unstaged: Option<Arc<ChangesSnapshot>>,
    /// Its refs have been read since the Open, so an error now is a failed refresh, not a
    /// failed Open.
    opened: bool,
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

    /// Another repository is opening.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        *self = Self::default();
        cx.notify();
    }

    /// The path the repository was opened by, once its refs have been read.
    pub fn workdir(&self) -> Option<&Path> {
        self.refs.as_deref().map(|refs| refs.workdir.as_path())
    }

    #[cfg(test)]
    pub fn generation(&self) -> Option<cairn_repo::Generation> {
        self.refs.as_ref().map(|refs| refs.generation)
    }

    pub fn refs(&self) -> Option<&Refs> {
        self.refs.as_ref()?.result.as_ref().ok()
    }

    pub fn state(&self) -> Option<&RepoState> {
        self.state.as_ref()?.result.as_ref().ok()
    }

    /// Why the repository didn't open. `None` once it has, whatever a later read says.
    pub fn open_error(&self) -> Option<&str> {
        let refs = self.refs.as_ref().filter(|_| !self.opened)?;
        refs.result.as_ref().err().map(String::as_str)
    }

    /// The short name of the branch HEAD is on.
    pub fn branch(&self) -> Option<&str> {
        match &self.refs()?.head {
            Head::Branch { name, .. } => Some(name.short()),
            Head::Detached { .. } => None,
        }
    }

    /// The branch HEAD is on, unless it has no commits yet.
    pub fn head_entry(&self) -> Option<&RefEntry> {
        let refs = self.refs()?;
        let Head::Branch { name, .. } = &refs.head else {
            return None;
        };
        refs.local.iter().find(|entry| entry.name == *name)
    }

    /// How far a local branch and its upstream are apart, unless either has moved since they
    /// were counted.
    pub fn count(&self, branch: &RefEntry) -> Option<&Count> {
        let upstream = branch.upstream.as_ref()?.target.as_ref()?;
        let counts = self.counts.as_ref()?.result.as_ref().ok()?;
        counts
            .branches
            .get(&branch.name)
            .filter(|count| count.local == branch.target && count.upstream == *upstream)
    }

    /// What git stopped in the middle of.
    pub fn in_progress(&self) -> Option<&InProgress> {
        self.state()?.in_progress.as_ref()
    }

    /// Files whose conflicts wait to be resolved.
    pub fn conflicts(&self) -> usize {
        changes(&self.unstaged)
            .iter()
            .filter(|change| change.kind == ChangeKind::Unmerged)
            .count()
    }

    /// Whether anything tracked differs from HEAD.
    pub fn has_changes(&self) -> bool {
        !changes(&self.staged).is_empty() || !changes(&self.unstaged).is_empty()
    }
}

fn changes(snapshot: &Option<Arc<ChangesSnapshot>>) -> &[FileChange] {
    match snapshot.as_deref().map(|snapshot| &snapshot.result) {
        Some(Ok(changes)) => changes,
        _ => &[],
    }
}
