//! The selected commit: its message, author, parents and changed files.

use std::sync::Arc;

use cairn_repo::CommitSnapshot;
use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*};

use crate::operations::Operations;
use crate::selection::Selection;
use crate::theme::ActivePalette;

pub struct DetailsPanel {
    commit: Option<Arc<CommitSnapshot>>,
    _operations: Operations,
    _selection: Entity<Selection>,
}

impl DetailsPanel {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        Self {
            commit: None,
            _operations: operations,
            _selection: selection,
        }
    }

    pub fn set_commit(&mut self, commit: Arc<CommitSnapshot>, cx: &mut Context<Self>) {
        self.commit = Some(commit);
        cx.notify();
    }
}

impl Render for DetailsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("details")
            .debug_selector(|| "details".to_owned())
            .size_full()
            .p_3()
            .text_color(cx.palette().muted)
            .child("The commit goes here.")
    }
}
