//! What the window shows: the row selected in the graph, and the file whose diff is open. Every
//! panel reads it and observes it, and changing it asks the Repo service for what it needs.

use std::sync::Arc;

use cairn_repo::{DiffRequest, DiffSource, Intent, Oid, RepoPath, RepoService};
use gpui::{Context, EventEmitter};

use crate::settings::Settings;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selected {
    /// The working tree, whose panel stages and commits.
    #[default]
    WorkingTree,
    Commit(Oid),
}

/// The user went to a commit from outside the graph, as by clicking a branch in the sidebar: the
/// graph scrolls to its row.
pub struct Reveal(pub Oid);

impl EventEmitter<Reveal> for Selection {}

/// The user asked from its list to work on the open file: its view takes the keyboard.
pub struct WorkOnFile;

impl EventEmitter<WorkOnFile> for Selection {}

/// A command from outside is about to act on the open file on disk: its view saves it first.
pub struct SaveFile;

impl EventEmitter<SaveFile> for Selection {}

pub struct Selection {
    service: Arc<RepoService>,
    selected: Selected,
    file: Option<DiffRequest>,
}

impl Selection {
    pub fn new(service: Arc<RepoService>) -> Self {
        Self {
            service,
            selected: Selected::default(),
            file: None,
        }
    }

    pub fn selected(&self) -> &Selected {
        &self.selected
    }

    /// The file whose diff is open in place of the graph, if one is.
    pub fn file(&self) -> Option<&DiffRequest> {
        self.file.as_ref()
    }

    /// Selects a row of the graph, and closes the file open from the one before.
    pub fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        if self.selected == selected {
            return;
        }
        if let Selected::Commit(id) = &selected {
            self.service.send(Intent::ShowCommit(id.clone()));
        }
        self.selected = selected;
        self.close_file(cx);
        cx.notify();
    }

    /// Selects a commit and has the graph scroll to it, though it was selected already.
    pub fn reveal(&mut self, commit: Oid, cx: &mut Context<Self>) {
        self.select(Selected::Commit(commit.clone()), cx);
        self.close_file(cx);
        cx.emit(Reveal(commit));
    }

    /// Opens a file's diff, as the settings say to show it.
    pub fn open_file(
        &mut self,
        source: DiffSource,
        path: RepoPath,
        from: Option<RepoPath>,
        cx: &mut Context<Self>,
    ) {
        let request = DiffRequest {
            source,
            path,
            from,
            context: 3,
            ignore_whitespace: Settings::get(cx).ignore_whitespace,
        };
        self.request(request, cx);
    }

    /// Shows this diff, such as the open file's with more context.
    pub fn request(&mut self, request: DiffRequest, cx: &mut Context<Self>) {
        if self.file.as_ref() != Some(&request) {
            self.service.send(Intent::ShowDiff(Some(request.clone())));
            self.file = Some(request);
            cx.notify();
        }
    }

    pub fn close_file(&mut self, cx: &mut Context<Self>) {
        if self.file.take().is_some() {
            self.service.send(Intent::ShowDiff(None));
            cx.notify();
        }
    }

    /// Another repository is opening: nothing of the last one stays selected.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        self.selected = Selected::default();
        self.file = None;
        cx.notify();
    }
}
