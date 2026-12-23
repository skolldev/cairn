//! The commit graph: lanes, ref badges and the working tree on top.

use std::sync::Arc;

use cairn_repo::{CommitsSnapshot, GraphSnapshot, SearchSnapshot};
use gpui::{Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*};

use crate::operations::Operations;
use crate::selection::Selection;
use crate::theme::ActivePalette;

pub struct GraphView {
    graph: Option<Arc<GraphSnapshot>>,
    _operations: Operations,
    _selection: Entity<Selection>,
}

impl GraphView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        Self {
            graph: None,
            _operations: operations,
            _selection: selection,
        }
    }

    /// Another repository is opening.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        self.graph = None;
        cx.notify();
    }

    pub fn set_graph(&mut self, graph: Arc<GraphSnapshot>, cx: &mut Context<Self>) {
        self.graph = Some(graph);
        cx.notify();
    }

    pub fn set_commits(&mut self, _commits: Arc<CommitsSnapshot>, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn set_search(&mut self, _search: Arc<SearchSnapshot>, cx: &mut Context<Self>) {
        cx.notify();
    }
}

impl Render for GraphView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("graph")
            .debug_selector(|| "graph".to_owned())
            .size_full()
            .p_3()
            .text_color(cx.palette().muted)
            .child("The commit graph goes here.")
    }
}
