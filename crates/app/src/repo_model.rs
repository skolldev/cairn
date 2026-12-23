//! What every panel needs to know of the open repository: its newest Refs and State.

use std::path::Path;
use std::sync::Arc;

use cairn_repo::{Head, Refs, RefsSnapshot, RepoState, StateSnapshot};
use gpui::Context;

#[derive(Default)]
pub struct RepoModel {
    refs: Option<Arc<RefsSnapshot>>,
    state: Option<Arc<StateSnapshot>>,
}

impl RepoModel {
    pub fn set_refs(&mut self, refs: Arc<RefsSnapshot>, cx: &mut Context<Self>) {
        self.refs = Some(refs);
        cx.notify();
    }

    pub fn set_state(&mut self, state: Arc<StateSnapshot>, cx: &mut Context<Self>) {
        self.state = Some(state);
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

    pub fn refs(&self) -> Option<&Refs> {
        self.refs.as_ref()?.result.as_ref().ok()
    }

    pub fn state(&self) -> Option<&RepoState> {
        self.state.as_ref()?.result.as_ref().ok()
    }

    /// The short name of the branch HEAD is on.
    pub fn branch(&self) -> Option<&str> {
        match &self.refs()?.head {
            Head::Branch { name, .. } => Some(name.short()),
            Head::Detached { .. } => None,
        }
    }
}
