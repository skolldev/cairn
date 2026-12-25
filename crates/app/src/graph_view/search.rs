//! Finding commits: by message, author or the start of an id. Hits stay in their place in the
//! graph, and the user goes from one to the next.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{Intent, SearchQuery, SearchSnapshot};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Subscription,
    Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _};

use super::commits::Key;
use super::scroll::ROW;
use super::{GraphView, grouped};
use crate::actions::CloseFile;
use crate::jobs::signs;
use crate::selection::Selected;
use crate::theme::ActivePalette;

/// How long the user stops typing before a search starts: each reads the whole history.
const TYPING: Duration = Duration::from_millis(120);
/// The shortest text taken for the start of an id, as short as git takes one.
const SHORTEST_ID: usize = 4;

pub struct Search {
    input: Entity<InputState>,
    query: SharedString,
    /// The rows of the hits so far, from the top down.
    hits: Vec<usize>,
    /// The newest answer to `query`, and how many of its hits are in `hits`.
    answer: Option<Arc<SearchSnapshot>>,
    taken: usize,
    error: Option<SharedString>,
    /// The history changed since it was searched, and is searched again: until that is done, the
    /// hits stay as they are.
    again: bool,
    /// Where the user was, for Escape to go back to. `None` once they went on from there.
    origin: Option<Origin>,
    /// Waits until the user stops typing.
    asking: Option<Task<()>>,
    _changed: Subscription,
}

struct Origin {
    selected: Selected,
    /// The commit at the top of the viewport, and how far it was above it.
    top: Option<Key>,
    above: f64,
}

impl Search {
    pub fn is_hit(&self, row: usize) -> bool {
        self.hits.binary_search(&row).is_ok()
    }

    pub fn hits(&self) -> &[usize] {
        &self.hits
    }

    /// The text to mark in the rows, once there is any.
    pub fn text(&self) -> Option<&str> {
        (!self.query.is_empty()).then_some(self.query.as_ref())
    }

    fn searching(&self) -> bool {
        let done = |answer: &Arc<SearchSnapshot>| match &answer.result {
            Ok(results) => results.complete,
            Err(_) => true,
        };
        !self.query.is_empty() && !self.answer.as_ref().is_some_and(done)
    }
}

/// Where `query` is in `text`, whatever the case of either.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut found: Vec<Range<usize>> = Vec::new();
    if query.is_empty() {
        return found;
    }
    for (start, _) in text.char_indices() {
        if found.last().is_some_and(|last| start < last.end) {
            continue;
        }
        let mut left = query.as_slice();
        for (at, c) in text[start..].char_indices() {
            let mut lower = c.to_lowercase();
            while let (Some(&next), Some(c)) = (left.first(), lower.next()) {
                if next != c {
                    left = &[];
                    break;
                }
                left = &left[1..];
                if left.is_empty() {
                    let end =
                        start + at + text[start + at..].chars().next().map_or(0, char::len_utf8);
                    found.push(start..end);
                }
            }
            if left.is_empty() {
                break;
            }
        }
    }
    found
}

impl GraphView {
    /// Opens the search bar, or goes back to it.
    pub fn find_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.graph.is_none() {
            return;
        }
        if self.search.is_none() {
            let input = cx
                .new(|cx| InputState::new(window, cx).placeholder("Message, author or commit id"));
            let changed =
                cx.subscribe_in(&input, window, |view, input, event, _, cx| match event {
                    InputEvent::Change => {
                        let text = input.read(cx).value();
                        view.search_for(text.trim().to_owned().into(), cx);
                    }
                    InputEvent::PressEnter { shift, .. } => view.next_hit(!shift, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                });
            self.search = Some(Search {
                input,
                query: SharedString::default(),
                hits: Vec::new(),
                answer: None,
                taken: 0,
                error: None,
                again: false,
                origin: self.origin(),
                asking: None,
                _changed: changed,
            });
        } else if self.search.as_ref().is_some_and(|s| s.origin.is_none()) {
            let origin = self.origin();
            if let Some(search) = &mut self.search {
                search.origin = origin;
            }
        }
        if let Some(search) = &self.search {
            search.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn origin(&self) -> Option<Origin> {
        let layout = &self.graph.as_ref()?.layout;
        let top = self.scroll.visible().start;
        Some(Origin {
            selected: self.selected.clone(),
            top: (top > 0).then(|| Key::new(layout.id_bytes(top))),
            above: -f64::from(self.scroll.row_top(top)),
        })
    }

    /// The user went somewhere in the graph on their own: closing the search leaves them there.
    pub(super) fn search_moved_on(&mut self) {
        if let Some(search) = &mut self.search {
            search.origin = None;
        }
    }

    fn search_for(&mut self, query: SharedString, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        if search.query == query {
            return;
        }
        search.query = query.clone();
        search.hits.clear();
        search.answer = None;
        search.taken = 0;
        search.error = None;
        search.again = false;
        search.asking = None;
        cx.notify();
        if query.is_empty() {
            self.operations.send(Intent::Search(None));
            return;
        }
        // The rows know every id, so the start of one needs no search.
        let graph = self.graph.as_ref();
        if query.len() >= SHORTEST_ID
            && let Some(graph) = graph
        {
            search.hits = graph.layout.find_prefix(&query, 1000);
            search.hits.retain(|row| *row > 0);
        }
        let operations = self.operations.clone();
        search.asking = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(TYPING).await;
            let text = query.to_string();
            operations.send(Intent::Search(Some(SearchQuery { text })));
        }));
        if let Some(&first) = self.search.as_ref().and_then(|search| search.hits.first()) {
            self.show_hit(first, cx);
        }
    }

    pub(super) fn search_answered(&mut self, answer: Arc<SearchSnapshot>, cx: &mut Context<Self>) {
        let (Some(search), Some(graph)) = (&mut self.search, &self.graph) else {
            return;
        };
        let results = match &answer.result {
            Ok(results) => results,
            Err(error) => {
                search.error = Some(error.clone().into());
                search.answer = Some(answer);
                return;
            }
        };
        if results.query.text != *search.query {
            return;
        }
        if search.again {
            if !results.complete {
                return;
            }
            search.again = false;
            search.taken = 0;
        }
        let had_none = search.hits.is_empty();
        // Hits are added at the end, so only the new ones need finding.
        if results.hits.len() < search.taken {
            search.taken = 0;
        }
        if search.taken == 0 {
            // The answer has the ids that start with the text too.
            search.hits.clear();
        }
        let new = &results.hits[search.taken..];
        let rows = new.iter().filter_map(|id| graph.layout.row_of(id));
        search.hits.extend(rows);
        if !search.hits.is_sorted() {
            search.hits.sort_unstable();
        }
        search.taken = results.hits.len();
        search.answer = Some(answer);
        if had_none && let Some(&first) = search.hits.first() {
            self.show_hit(first, cx);
        }
    }

    /// The hits are where they are in another graph now.
    pub(super) fn search_graph_changed(&mut self) {
        let (Some(search), Some(graph)) = (&mut self.search, &self.graph) else {
            return;
        };
        let Some(Ok(results)) = search.answer.as_ref().map(|answer| &answer.result) else {
            return;
        };
        let rows = results.hits.iter().filter_map(|id| graph.layout.row_of(id));
        search.hits = rows.collect();
        search.hits.sort_unstable();
        search.taken = results.hits.len();
        if results.complete && graph.complete {
            search.again = true;
            let query = results.query.clone();
            self.operations.send(Intent::Search(Some(query)));
        }
    }

    fn show_hit(&mut self, row: usize, cx: &mut Context<Self>) {
        if !self.scroll.shows(row) {
            self.scroll.center(row);
        }
        self.select_row(row, cx);
    }

    /// Goes to the hit after the selected row, or before it, and round from the last to the first.
    pub(super) fn next_hit(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(search) = &self.search else {
            return;
        };
        let hits = &search.hits;
        let from = self.selected_row().unwrap_or_default();
        let next = if forward {
            let after = hits.partition_point(|&row| row <= from);
            hits.get(after).or(hits.first())
        } else {
            let before = hits.partition_point(|&row| row < from);
            before.checked_sub(1).map(|at| &hits[at]).or(hits.last())
        };
        if let Some(&row) = next {
            self.show_hit(row, cx);
        }
    }

    /// Closes the search, and goes back to where the user was before it.
    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = self.search.take() else {
            return;
        };
        self.operations.send(Intent::Search(None));
        window.focus(&self.focus, cx);
        if let Some(origin) = search.origin
            && let Some(graph) = &self.graph
        {
            let top = match origin.top {
                None => Some(0),
                Some(key) => {
                    let len = graph.layout.id_bytes(0).len();
                    graph.layout.row_of_bytes(&key.bytes()[..len])
                }
            };
            if let Some(row) = self.row_of(&origin.selected) {
                self.select_row(row, cx);
            }
            if let Some(top) = top {
                self.scroll
                    .set_top(top as f64 * f64::from(ROW) + origin.above);
            }
        }
        cx.notify();
    }

    /// Escape closes an open diff wherever the focus is, but this search first.
    pub(super) fn close_search_or_propagate(
        &mut self,
        _: &CloseFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.is_some() {
            self.close_search(window, cx);
        } else {
            cx.propagate();
        }
    }

    /// The part of the toolbar the user searches with.
    pub(super) fn search_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let search = self.search.as_ref()?;
        let palette = cx.palette().clone();
        let count = search.hits.len();
        let searching = search.searching();
        let at = self.selected_row();
        let at = at.and_then(|row| search.hits.binary_search(&row).ok());
        let status: SharedString = match (&search.error, count, at) {
            (Some(_), ..) => "Search failed".into(),
            _ if search.query.is_empty() => "".into(),
            (_, 0, _) if searching => "Searching…".into(),
            (_, 0, _) => "No commits found".into(),
            (_, count, None) => format!("{} found", grouped(count)).into(),
            (_, count, Some(at)) => format!("{} of {}", grouped(at + 1), grouped(count)).into(),
        };
        let step = |id: &'static str, icon, tooltip: &'static str, forward| {
            Button::new(id)
                .xsmall()
                .ghost()
                .icon(icon)
                .tooltip(tooltip)
                .disabled(count == 0)
                .on_click(cx.listener(move |view, _, _, cx| view.next_hit(forward, cx)))
        };
        let bar = div()
            .id("graph-search")
            .debug_selector(|| "graph-search".to_owned())
            .flex_1()
            .min_w_0()
            .max_w(px(460.))
            .h(px(24.))
            .flex()
            .items_center()
            .gap_1()
            .pl_2()
            .rounded(px(4.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.background)
            .child(
                Icon::new(IconName::Search)
                    .small()
                    .flex_none()
                    .text_color(palette.muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(80.))
                    .child(Input::new(&search.input).small().appearance(false)),
            )
            .when(searching, |bar| {
                bar.child(signs::running(px(12.), palette.accent))
            })
            .child(
                div()
                    .id("graph-search-status")
                    .when_some(search.error.clone(), |status, error| {
                        status.tooltip(move |window, cx| {
                            Tooltip::new(error.clone()).build(window, cx)
                        })
                    })
                    .debug_selector(|| format!("graph-search:{status}"))
                    .flex_none()
                    .px_1()
                    .text_color(match (&search.error, count) {
                        (Some(_), _) => palette.danger,
                        _ => palette.muted,
                    })
                    .child(status),
            )
            .child(step(
                "previous-hit",
                IconName::ChevronUp,
                "Previous (Shift+Enter)",
                false,
            ))
            .child(step(
                "next-hit",
                IconName::ChevronDown,
                "Next (Enter)",
                true,
            ))
            .child(
                Button::new("close-search")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip("Close (Escape)")
                    .on_click(cx.listener(|view, _, window, cx| view.close_search(window, cx))),
            );
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_found_whatever_its_case_and_length() {
        let found = |text: &str, query: &str| -> Vec<(usize, usize)> {
            let found = matches(text, query).into_iter();
            found.map(|range| (range.start, range.end)).collect()
        };
        assert_eq!(found("Fix the fixture", "FIX"), [(0, 3), (8, 11)]);
        assert_eq!(found("aaaa", "aa"), [(0, 2), (2, 4)]);
        assert!(found("nothing here", "x").is_empty());
        assert!(found("anything", "").is_empty());
        assert!(found("half a match, hal", "half a z").is_empty());
        // Two bytes in either case, and a letter that is two in lower case.
        assert_eq!(found("Ändere Öl", "öl"), [(8, 11)]);
        assert_eq!(found("\u{130}x", "i"), [(0, 2)]);
    }
}
