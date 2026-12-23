//! The open file's diff, unified or side by side, with staging by hunk and by line.

use std::sync::Arc;

use cairn_repo::DiffSnapshot;
use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*};

use crate::operations::Operations;
use crate::selection::Selection;
use crate::theme::ActivePalette;

pub struct DiffView {
    diff: Option<Arc<DiffSnapshot>>,
    _operations: Operations,
    _selection: Entity<Selection>,
}

impl DiffView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        Self {
            diff: None,
            _operations: operations,
            _selection: selection,
        }
    }

    pub fn set_diff(&mut self, diff: Arc<DiffSnapshot>, cx: &mut Context<Self>) {
        self.diff = Some(diff);
        cx.notify();
    }
}

impl Render for DiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("diff")
            .debug_selector(|| "diff".to_owned())
            .size_full()
            .p_3()
            .text_color(cx.palette().muted)
            .child("The diff goes here.")
    }
}
