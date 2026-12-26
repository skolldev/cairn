//! What the user can do to a branch, a commit, a tag, a stash or a file: the dialogs that ask for
//! a name or a yes, the context menus, and the Intents they end in. Every panel that offers one
//! of these goes through here, so an operation asks the same question wherever it starts.

mod check_out;
mod command;
mod dialogs;
mod files;
mod follow_up;
mod history;
mod menus;
mod names;
mod pulls;
mod refs;
mod remotes;
mod stashes;
mod submodules;
mod sync;
#[cfg(test)]
mod tests;
mod undo;
mod web;
mod worktrees;
#[cfg(test)]
mod worktrees_tests;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use cairn_forge::PullId;
use cairn_repo::{Head, Intent, LocalWrite, Oid, PatchTarget, PushRequest, RepoService, Seen};
use gpui::{App, Entity, SharedString, WeakEntity, Window};
use gpui_component::WindowExt as _;
use gpui_component::notification::Notification;

use crate::rebase_view::Asked;
use crate::repo_model::RepoModel;
use crate::selection::{Selected, Selection};
use crate::tabs::Tabs;
use follow_up::FollowUps;

pub use dialogs::{Answers, Form, Opening, Verdict, answer, answers, field, input, title};
pub use pulls::Way;
pub use submodules::standing;
pub use worktrees::checked_out;

/// Cheap to clone: each panel holds its own.
#[derive(Clone)]
pub struct Operations {
    service: Arc<RepoService>,
    repo: Entity<RepoModel>,
    selection: Entity<Selection>,
    /// Where another repository opens, such as a worktree of this one.
    tabs: WeakEntity<Tabs>,
    follow_ups: Rc<RefCell<FollowUps>>,
    rebase_asked: Rc<RefCell<Option<Asked>>>,
    planning: Rc<Cell<bool>>,
    /// How many writes were sent that change what is staged.
    staging: Rc<Cell<usize>>,
}

/// Whether this write changes what the next commit has in it.
pub fn stages(write: &LocalWrite) -> bool {
    matches!(
        write,
        LocalWrite::Stage(_)
            | LocalWrite::StageAll
            | LocalWrite::Unstage(_)
            | LocalWrite::UnstageAll
            | LocalWrite::ApplyPart {
                to: PatchTarget::Stage | PatchTarget::Unstage,
                ..
            }
            | LocalWrite::MarkResolved(_)
            | LocalWrite::TakeSide { .. }
            | LocalWrite::ResolveConflict(_)
    )
}

impl Operations {
    pub fn new(
        service: Arc<RepoService>,
        repo: Entity<RepoModel>,
        selection: Entity<Selection>,
        tabs: WeakEntity<Tabs>,
    ) -> Self {
        Self {
            service,
            repo,
            selection,
            tabs,
            follow_ups: Rc::default(),
            rebase_asked: Rc::default(),
            planning: Rc::default(),
            staging: Rc::default(),
        }
    }

    pub fn repo(&self) -> &Entity<RepoModel> {
        &self.repo
    }

    /// What the commits of a rebase that are being read are for.
    pub fn rebase_asked(&self) -> &Rc<RefCell<Option<Asked>>> {
        &self.rebase_asked
    }

    /// Whether the plan of a rebase is open. Nothing else may rewrite its commits meanwhile.
    pub fn planning(&self) -> bool {
        self.planning.get()
    }

    pub fn set_planning(&self, planning: bool) {
        self.planning.set(planning);
    }

    /// How many writes that [stage](stages) were ever sent from here. One whose Job hasn't been
    /// heard of yet counts too, which can take a moment.
    pub fn staging_sent(&self) -> usize {
        self.staging.get()
    }

    pub fn send(&self, intent: Intent) {
        if let Intent::Write(write) | Intent::WriteIfStill { write, .. } = &intent
            && stages(write)
        {
            self.staging.set(self.staging.get() + 1);
        }
        self.service.send(intent);
    }

    pub fn write(&self, write: LocalWrite) {
        self.send(Intent::Write(write));
    }

    /// Opens the page that makes a pull request of this local branch, by its short name.
    pub fn new_pull(&self, branch: String, cx: &mut App) {
        self.selection.update(cx, |selection, cx| {
            selection.select(Selected::NewPull(branch), cx);
        });
    }

    /// Opens the review of a pull request of this repository.
    pub fn show_pull(&self, pull: PullId, cx: &mut App) {
        self.selection.update(cx, |selection, cx| {
            selection.select(Selected::Pull(pull), cx);
        });
    }

    /// Shows a commit, in the graph if a branch has it.
    pub fn show_commit(&self, commit: Oid, cx: &mut App) {
        self.selection
            .update(cx, |selection, cx| selection.reveal(commit, cx));
    }

    /// Opens the repository in this folder in the tab that has it, or in a new one.
    pub fn open_in_tab(&self, path: &Path, window: &mut Window, cx: &mut App) {
        let path = path.to_owned();
        let tabs = self.tabs.clone();
        // Deferred, because the tabs look at the workspace this is called from.
        window.defer(cx, move |window, cx| {
            let _ = tabs.update(cx, |tabs, cx| tabs.open(path, window, cx));
        });
    }

    /// The write, unless what the user decided it on has moved since.
    pub fn write_if_still(&self, seen: Vec<Seen>, write: LocalWrite) {
        self.send(Intent::WriteIfStill { seen, write });
    }

    /// HEAD as the window shows it, for a write that would lose something else from anywhere
    /// but there.
    pub fn head_seen(&self, cx: &App) -> Vec<Seen> {
        let refs = self.repo.read(cx).refs();
        refs.map(|refs| Seen::Head(refs.head.clone()))
            .into_iter()
            .collect()
    }

    /// The branch HEAD is on as the window shows it, for a write that goes to that one.
    fn branch_seen(&self, cx: &App) -> Vec<Seen> {
        let refs = self.repo.read(cx).refs();
        refs.map(|refs| match &refs.head {
            Head::Branch { name, .. } => Seen::OnBranch(Some(name.clone())),
            Head::Detached { .. } => Seen::OnBranch(None),
        })
        .into_iter()
        .collect()
    }

    fn push_now(&self, push: PushRequest) {
        self.send(Intent::Push(push));
    }

    /// Says why something the user asked for can't happen, when no dialog is open to say it.
    pub fn tell(&self, message: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
        struct Told;
        window.push_notification(Notification::info(message).id::<Told>(), cx);
    }

    /// Why nothing that moves HEAD can start: git is in the middle of something else.
    pub fn busy(&self, cx: &App) -> Option<String> {
        let in_progress = self.repo.read(cx).in_progress()?;
        Some(format!(
            "Finish or abort the {} in progress first",
            in_progress.command()
        ))
    }
}

/// "1 commit", "2 commits".
pub fn count(n: usize, thing: &str) -> String {
    if n == 1 {
        return format!("1 {thing}");
    }
    match thing.strip_suffix("ch") {
        Some(stem) => format!("{n} {stem}ches"),
        None => format!("{n} {thing}s"),
    }
}

/// What a commit-ish is called: a ref by its short name, a full commit id shortened, and
/// anything else as it is.
pub fn shown(name: &str) -> &str {
    if let Some(short) = ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
    {
        return short;
    }
    let id = name.len() >= 40 && name.bytes().all(|b| b.is_ascii_hexdigit());
    if id { &name[..7] } else { name }
}
