//! What the user can do to a branch, a commit, a tag, a stash or a file: the dialogs that ask for
//! a name or a yes, the context menus, and the Intents they end in. Every panel that offers one
//! of these goes through here, so an operation asks the same question wherever it starts.

use std::sync::Arc;

use cairn_repo::{Intent, LocalWrite, Oid, RefName, RepoPath, RepoService, ResetMode, StashRef};
use gpui::{App, Entity, Window};
use gpui_component::menu::PopupMenu;

use crate::repo_model::RepoModel;

/// Cheap to clone: each panel holds its own.
#[derive(Clone)]
pub struct Operations {
    service: Arc<RepoService>,
    repo: Entity<RepoModel>,
}

impl Operations {
    pub fn new(service: Arc<RepoService>, repo: Entity<RepoModel>) -> Self {
        Self { service, repo }
    }

    pub fn repo(&self) -> &Entity<RepoModel> {
        &self.repo
    }

    pub fn send(&self, intent: Intent) {
        self.service.send(intent);
    }

    pub fn write(&self, write: LocalWrite) {
        self.send(Intent::Write(write));
    }

    /// Asks for a name, and creates a branch at `at`, or at HEAD.
    pub fn create_branch(&self, at: Option<String>, window: &mut Window, cx: &mut App) {
        let _ = (at, window, cx);
    }

    pub fn rename_branch(&self, name: &str, window: &mut Window, cx: &mut App) {
        let _ = (name, window, cx);
    }

    /// Asks first, and again to force it when the branch isn't merged.
    pub fn delete_branch(&self, name: &str, window: &mut Window, cx: &mut App) {
        let _ = (name, window, cx);
    }

    pub fn delete_remote_branch(&self, name: &RefName, window: &mut Window, cx: &mut App) {
        let _ = (name, window, cx);
    }

    pub fn create_tag(&self, at: Option<Oid>, window: &mut Window, cx: &mut App) {
        let _ = (at, window, cx);
    }

    pub fn delete_tag(&self, name: &str, window: &mut Window, cx: &mut App) {
        let _ = (name, window, cx);
    }

    /// Asks first when `mode` is hard.
    pub fn reset(&self, to: Oid, mode: ResetMode, window: &mut Window, cx: &mut App) {
        let _ = (to, mode, window, cx);
    }

    /// Asks first, then throws away these files' unstaged changes.
    pub fn discard(&self, paths: Vec<RepoPath>, window: &mut Window, cx: &mut App) {
        let _ = (paths, window, cx);
    }

    /// Asks for a message, and stashes everything.
    pub fn stash(&self, window: &mut Window, cx: &mut App) {
        let _ = (window, cx);
    }

    pub fn drop_stash(&self, stash: StashRef, window: &mut Window, cx: &mut App) {
        let _ = (stash, window, cx);
    }

    /// Pushes HEAD's branch, asking where when it has no upstream.
    pub fn push(&self, window: &mut Window, cx: &mut App) {
        let _ = (window, cx);
    }

    /// Pulls as the settings say.
    pub fn pull(&self, window: &mut Window, cx: &mut App) {
        let _ = (window, cx);
    }

    /// What the user can do to a commit, for its row's context menu.
    pub fn commit_menu(&self, menu: PopupMenu, commit: &Oid, cx: &App) -> PopupMenu {
        let _ = (commit, cx);
        menu
    }

    /// What the user can do to a local branch, a remote one or a tag.
    pub fn ref_menu(&self, menu: PopupMenu, name: &RefName, cx: &App) -> PopupMenu {
        let _ = (name, cx);
        menu
    }

    pub fn stash_menu(&self, menu: PopupMenu, stash: &StashRef, cx: &App) -> PopupMenu {
        let _ = (stash, cx);
        menu
    }
}
