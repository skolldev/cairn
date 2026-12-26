//! The commit graph: lanes, ref badges and the working tree on top.
//!
//! The view keeps its own scroll position ([`scroll`]) and lays out only the rows on screen
//! ([`rows`]), so a history of any length costs the same to show.

mod badges;
mod column;
mod commits;
pub mod date;
mod highlight;
mod lanes;
mod menu;
mod rows;
mod scroll;
mod search;
pub(crate) mod stone;
#[cfg(test)]
mod tests;
mod toolbar;

use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_graph::{Edge, EdgeKind, Layout};
use cairn_repo::{
    CommitsSnapshot, Generation, GraphSnapshot, Head, Intent, LocalWrite, Oid, SearchSnapshot,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, Focusable, Hsla, IntoElement,
    KeyDownEvent, ParentElement, Pixels, Point, Render, SharedString, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Icon, IconName, Sizable as _};

use crate::actions;
use crate::jobs::JobsView;
use crate::operations::Operations;
use crate::repo_model::RepoModel;
use crate::selection::{Compare, End, Reveal, Selected, Selection};
use crate::settings::Settings;
use crate::theme::ActivePalette;
use badges::Badges;
use column::LanesColumn;
use commits::Commits;
use highlight::Highlight;
use menu::OpenMenu;
use scroll::{ROW, Scroll};
use search::Search;
use stone::Stones;
use toolbar::Thumb;

pub use badges::Kind;
pub use rows::{Fill, badge_colors};

/// A history this long opens slowly without a commit-graph file.
const LARGE: usize = 50_000;
/// How long the scroll position stays put before the user counts as having arrived.
const SETTLED: Duration = Duration::from_millis(200);
/// Until then, words about reading the history would only flash by.
const SLOW: Duration = Duration::from_millis(500);

pub struct GraphView {
    operations: Operations,
    selection: Entity<Selection>,
    /// Those of this window, for telling the user's own commit from any other.
    jobs: Entity<JobsView>,
    focus: FocusHandle,
    scroll: Scroll,
    graph: Option<Graph>,
    /// Why the graph couldn't be read, in git's words.
    error: Option<SharedString>,
    badges: Badges,
    /// The reading of the refs that `badges` and the row of HEAD come from.
    refs: Option<Generation>,
    commits: Commits,
    /// Why the commits on screen couldn't be read.
    commits_error: Option<SharedString>,
    /// What this view last knew to be selected: anything else was selected elsewhere.
    selected: Selected,
    highlight: Highlight,
    /// A commit the user has just made, coming to its place.
    stones: Stones,
    /// Behind the choice of what the graph shows.
    thumb: Thumb,
    /// Of two commits being compared, the one a third would be compared with.
    anchor: Option<Oid>,
    /// A commit to scroll to once its row has been read.
    awaited: Option<Oid>,
    lanes: LanesColumn,
    /// Where the scroll position last was, and what happens once it stays there.
    settled_at: f64,
    settling: Option<Task<()>>,
    /// Where the pointer is while it is over the rows, in the window.
    pointer: Option<Point<Pixels>>,
    search: Option<Search>,
    menu: Option<OpenMenu>,
    hint_dismissed: bool,
    /// Reading the history has taken long enough to say so.
    slow: bool,
    /// Sets `slow` in a moment.
    waiting: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

struct Graph {
    layout: Layout,
    complete: bool,
    commit_graph: bool,
    /// The row of the commit HEAD is at.
    head: Option<usize>,
    /// Where the dashed line down from the working tree ends, in half rows: at HEAD's commit, or
    /// where the line of another commit joins it on the way there.
    dashes: usize,
    /// The columns its widest row needs.
    width: usize,
}

impl Focusable for GraphView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl GraphView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        jobs: Entity<JobsView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let subscriptions = vec![
            cx.observe(&selection, |view, selection, cx| {
                let selected = selection.read(cx).selected().clone();
                if view.selected != selected {
                    view.set_selected(selected, cx);
                    view.reveal_selected();
                }
                cx.notify();
            }),
            cx.subscribe(&selection, |view, _, Reveal(commit), cx| {
                view.reveal(commit);
                cx.notify();
            }),
            cx.observe(operations.repo(), |view, repo, cx| {
                view.refs_changed(repo.read(cx));
                view.follow_current_branch(cx);
                cx.notify();
            }),
            // The selected row looks different in a graph that has the keyboard.
            cx.on_focus(&focus, window, |_, _, cx| cx.notify()),
            cx.on_blur(&focus, window, |_, _, cx| cx.notify()),
        ];
        // "5 min ago" doesn't stay true.
        cx.spawn(async move |view, cx| {
            loop {
                let minute = cx.background_executor().timer(Duration::from_secs(60));
                minute.await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut view = Self {
            operations,
            selection,
            jobs,
            focus,
            scroll: Scroll::default(),
            graph: None,
            error: None,
            badges: Badges::default(),
            refs: None,
            commits: Commits::default(),
            commits_error: None,
            selected: Selected::default(),
            highlight: Highlight::default(),
            stones: Stones::default(),
            thumb: Thumb::default(),
            anchor: None,
            awaited: None,
            lanes: LanesColumn::limited_to(Settings::get(cx).lanes_width),
            settled_at: 0.,
            settling: None,
            pointer: None,
            search: None,
            menu: None,
            hint_dismissed: false,
            slow: false,
            waiting: None,
            _subscriptions: subscriptions,
        };
        view.wait(cx);
        view
    }

    /// Another repository is opening.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        self.graph = None;
        self.error = None;
        self.badges = Badges::default();
        self.refs = None;
        self.commits = Commits::default();
        self.commits_error = None;
        self.selected = Selected::default();
        self.highlight = Highlight::default();
        self.stones = Stones::default();
        self.awaited = None;
        self.lanes = self.lanes.for_another_repository();
        self.search = None;
        self.menu = None;
        self.hint_dismissed = false;
        self.scroll.set_rows(0);
        self.wait(cx);
        cx.notify();
    }

    fn wait(&mut self, cx: &mut Context<Self>) {
        self.slow = false;
        self.waiting = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SLOW).await;
            let _ = view.update(cx, |view, cx| {
                view.slow = true;
                cx.notify();
            });
        }));
    }

    pub fn set_graph(&mut self, graph: Arc<GraphSnapshot>, cx: &mut Context<Self>) {
        cx.notify();
        let history = match &graph.result {
            Ok(history) => history,
            Err(error) => {
                self.error = Some(error.clone().into());
                return;
            }
        };
        self.error = None;
        let layout = history.layout.clone();
        // After a change of what the graph shows, its first rows come before the rest. They
        // can't take the place of rows further down that the user is looking at.
        if !history.complete
            && self.graph.as_ref().is_some_and(|graph| graph.complete)
            && self.scroll.visible().end > layout.len()
        {
            return;
        }
        let selected = self.selected_row();
        let seen = self.scroll.visible();
        let (mut added, mut same) = (None, false);
        if let Some(graph) = self.graph.as_ref().filter(|_| seen.start == 0) {
            same = stone::same(&graph.layout, &layout, seen.end);
            added = stone::added(&graph.layout, &layout, seen.end);
        }
        let top = self.held_top(&layout);
        self.scroll.set_rows(layout.len());
        if let Some(top) = top {
            self.scroll.set_top(top);
        }
        let now = cx.background_executor().now();
        self.stones.graph_changed(added, same, now);
        self.graph = Some(Graph {
            width: layout.width(0..layout.len()),
            layout,
            complete: history.complete,
            commit_graph: history.commit_graph,
            head: None,
            dashes: 0,
        });
        if self.selected_row() != selected {
            self.highlight.forget();
        }
        self.commits.graph_changed();
        self.refs = None;
        // Its column can be another one now. Out of sight, it has no say in what the lanes show.
        let in_view = |row: usize| self.scroll.shows(row);
        if self.selected_row().is_some_and(in_view) && !self.lanes.is_users() {
            self.follow_selected();
        }
        self.refs_changed(self.operations.repo().clone().read(cx));
        if let Some(commit) = self.awaited.take() {
            self.reveal(&commit);
        }
        self.search_graph_changed();
        self.ask_for_commits();
    }

    pub fn set_commits(&mut self, commits: Arc<CommitsSnapshot>, cx: &mut Context<Self>) {
        match &commits.result {
            Ok(commits) => {
                self.commits_error = None;
                self.commits.answer(commits);
            }
            Err(error) => {
                self.commits_error = Some(error.clone().into());
                self.commits.failed();
            }
        }
        cx.notify();
    }

    pub fn set_search(&mut self, search: Arc<SearchSnapshot>, cx: &mut Context<Self>) {
        self.search_answered(search, cx);
        cx.notify();
    }

    /// Where to scroll to in `new` so that the user goes on looking at the same commits. `None`
    /// when nobody has looked at any.
    fn held_top(&self, new: &Layout) -> Option<f64> {
        let old = &self.graph.as_ref()?.layout;
        let row = f64::from(ROW);
        let top = self.scroll.top();
        let held = |at: usize| {
            let moved = new.row_of_bytes(old.id_bytes(at))? as f64 - at as f64;
            Some(top + moved * row)
        };
        // The selected commit stays put if it was in view.
        let selected = self.selected_row().filter(|&at| self.scroll.shows(at));
        let selected = selected.and_then(|at| Some((at, held(at)?)));
        if self.scroll.is_at_top() {
            // At the top, new commits come into view, as long as they don't push the selected
            // one out of it.
            let height = f64::from(f32::from(self.scroll.viewport().size.height));
            return match selected {
                Some((at, held)) if held + (at + 1) as f64 * row > height + row => Some(held),
                _ => Some(0.),
            };
        }
        if let Some((_, held)) = selected {
            return Some(held);
        }
        // Row 0 is in every graph, and says nothing about where the user is.
        let seen = self.scroll.visible().filter(|&at| at > 0);
        seen.into_iter().find_map(held).or(Some(top))
    }

    /// Takes the newest refs. HEAD's commit can be so new that the graph doesn't have it yet:
    /// the badges stay as they are until it does, instead of vanishing for as long as that takes.
    fn refs_changed(&mut self, repo: &RepoModel) {
        let (Some(graph), Some(refs)) = (&mut self.graph, repo.refs()) else {
            return;
        };
        // A saved file changes the repository, and no ref.
        if self.refs == repo.refs_generation() {
            return;
        }
        let head = match &refs.head {
            Head::Branch { target: None, .. } => None,
            Head::Branch {
                target: Some(target),
                ..
            }
            | Head::Detached { target } => match graph.layout.row_of(target) {
                Some(row) => Some(row),
                None => return,
            },
        };
        graph.head = head;
        // Not looked for further down than anyone would follow the line.
        let above = head.map_or(0, |head| head.min(5000));
        let above = graph.layout.rows_capped(0..above, 1).into_iter();
        let joins = above.enumerate().find(|(_, lanes)| {
            let joins = |edge: &Edge| edge.to == 0 && edge.from != 0;
            let mut out = lanes.edges.iter().filter(|e| e.kind == EdgeKind::FromNode);
            out.any(joins)
        });
        graph.dashes = match joins {
            Some((row, _)) => 2 * (row + 1),
            None => head.map_or(0, |head| 2 * head + 1),
        };
        self.badges = Badges::new(refs);
        self.refs = repo.refs_generation();
    }

    fn row_of(&self, selected: &Selected) -> Option<usize> {
        match selected {
            Selected::WorkingTree => Some(0),
            Selected::Commit(commit) => self.graph.as_ref()?.layout.row_of(commit),
            Selected::Comparison(compare) => self.graph.as_ref()?.layout.row_of(&compare.to.id),
            Selected::Pull(_) | Selected::NewPull(_) => None,
        }
    }

    /// The older of two commits being compared.
    fn compared_row(&self) -> Option<usize> {
        match &self.selected {
            Selected::Comparison(compare) => self.graph.as_ref()?.layout.row_of(&compare.from.id),
            _ => None,
        }
    }

    /// What this commit's row says of it, while the graph still knows.
    pub fn subject(&mut self, commit: &Oid) -> Option<SharedString> {
        let text = self.commits.get(&commits::Key::of(commit))?;
        Some(text.subject.clone())
    }

    /// The colour of this commit's line, if the graph has it.
    pub fn line_of(&self, commit: &Oid, cx: &App) -> Option<Hsla> {
        let row = self.row_of(&Selected::Commit(commit.clone()))?;
        let layout = &self.graph.as_ref()?.layout;
        let color = layout.rows_capped(row..row + 1, 0).first()?.color;
        Some(cx.palette().lane(color))
    }

    /// Compares the selected commit with the one on this row. With either of two that are being
    /// compared already, the other is selected again.
    fn compare_with_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(graph) = self.graph.as_ref().filter(|graph| row < graph.layout.len()) else {
            return;
        };
        let (anchor, other) = match &self.selected {
            Selected::WorkingTree | Selected::Pull(_) | Selected::NewPull(_) => (None, None),
            Selected::Commit(commit) => (Some(commit.clone()), None),
            Selected::Comparison(Compare { from, to, .. }) => {
                if self.anchor.as_ref() == Some(&from.id) {
                    (Some(from.id.clone()), Some(to.id.clone()))
                } else {
                    (Some(to.id.clone()), Some(from.id.clone()))
                }
            }
        };
        let (Some(anchor), true) = (anchor, row > 0) else {
            self.select_row(row, cx);
            return;
        };
        let clicked = graph.layout.id(row);
        let selected = if clicked == anchor {
            let Some(other) = other else {
                return;
            };
            Selected::Commit(other)
        } else if other.as_ref() == Some(&clicked) {
            Selected::Commit(anchor)
        } else {
            let older = graph.layout.row_of(&anchor).is_none_or(|at| at > row);
            let ends = [anchor.clone(), clicked].map(End::commit);
            let [from, to] = if older {
                ends
            } else {
                let [anchor, clicked] = ends;
                [clicked, anchor]
            };
            self.anchor = Some(anchor);
            Selected::Comparison(Compare {
                from,
                to,
                since_diverged: false,
            })
        };
        self.awaited = None;
        self.scroll.reveal(row);
        self.set_selected(selected.clone(), cx);
        self.selection
            .update(cx, |selection, cx| selection.select(selected, cx));
        cx.notify();
    }

    fn set_selected(&mut self, selected: Selected, cx: &App) {
        if self.selected != selected {
            self.selected = selected;
            let now = cx.background_executor().now();
            self.highlight.selection_changed(now);
        }
    }

    fn selected_row(&self) -> Option<usize> {
        self.row_of(&self.selected)
    }

    /// Keeps the node of the selected commit in view, where there are more lanes than fit.
    fn follow_selected(&mut self) {
        if let Some(graph) = &self.graph
            && let Some(row) = self.selected_row()
            && let Some(lanes) = graph.layout.rows_capped(row..row + 1, 0).first()
        {
            self.lanes.show_column(lanes.node.into());
        }
    }

    /// Once the user stops scrolling, the lanes show where the commits now on screen are. In a
    /// history with hundreds of lanes they are rarely in the first few.
    fn settle_soon(&mut self, cx: &mut Context<Self>) {
        self.settling = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(SETTLED).await;
            let _ = view.update(cx, |view, cx| {
                let visible = view.scroll.visible();
                let selected = view.selected_row();
                if view.lanes.reach() == 0. || selected.is_some_and(|row| visible.contains(&row)) {
                    return;
                }
                if let Some(graph) = &view.graph {
                    let rows = graph.layout.rows_capped(visible, 0);
                    let nodes: Vec<usize> = rows.iter().map(|row| row.node.into()).collect();
                    view.lanes.settle(&nodes);
                    cx.notify();
                }
            });
        }));
    }

    fn reveal_selected(&mut self) {
        self.follow_selected();
        match self.selected.clone() {
            Selected::WorkingTree => self.scroll.reveal(0),
            Selected::Commit(commit) => self.reveal(&commit),
            Selected::Comparison(compare) => self.reveal(&compare.to.id),
            Selected::Pull(_) | Selected::NewPull(_) => {}
        }
    }

    /// Scrolls to `commit`, once its row has been read.
    fn reveal(&mut self, commit: &Oid) {
        let row = self.graph.as_ref().and_then(|g| g.layout.row_of(commit));
        match row {
            Some(row) => self.scroll.reveal(row),
            None if self.graph.as_ref().is_none_or(|graph| !graph.complete) => {
                self.awaited = Some(commit.clone());
            }
            None => {}
        }
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(graph) = &self.graph else {
            return;
        };
        let row = row.min(graph.layout.len().saturating_sub(1));
        let selected = match row {
            0 => Selected::WorkingTree,
            _ => Selected::Commit(graph.layout.id(row)),
        };
        self.awaited = None;
        self.scroll.reveal(row);
        self.set_selected(selected.clone(), cx);
        self.follow_selected();
        self.selection
            .update(cx, |selection, cx| selection.select(selected, cx));
        cx.notify();
    }

    /// Selects the row this many rows from the selected one, or from the first on screen if that
    /// one isn't in the graph.
    pub fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        let from = self
            .selected_row()
            .unwrap_or_else(|| self.scroll.visible().start);
        self.search_moved_on();
        self.select_row(from.saturating_add_signed(by), cx);
    }

    /// Goes to the commit HEAD is at.
    pub fn go_to_head(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_moved_on();
        window.focus(&self.focus, cx);
        if let Some(head) = self.graph.as_ref().and_then(|graph| graph.head) {
            self.select_row(head, cx);
        }
    }

    pub fn show_working_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_moved_on();
        window.focus(&self.focus, cx);
        self.select_row(0, cx);
    }

    /// Asks for what the rows on screen say, and those the user is about to scroll to.
    fn ask_for_commits(&mut self) {
        let Some(graph) = &self.graph else {
            return;
        };
        let mut visible = self.scroll.visible();
        if visible.is_empty() {
            // Nothing was drawn yet, so this is a guess, and saves the first frame's wait.
            visible = 0..40.min(graph.layout.len());
        }
        let down = self.scroll.went_down() || self.scroll.is_at_top();
        let want = self
            .commits
            .want(&graph.layout, visible, down, Instant::now());
        if let Some(ids) = want {
            self.operations.send(Intent::ShowCommits(ids));
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() || !self.focus.is_focused(window) {
            return;
        }
        let page = self.scroll.page() as isize;
        match keystroke.key.as_str() {
            "down" => self.move_selection(1, cx),
            "up" => self.move_selection(-1, cx),
            "pagedown" => self.move_selection(page, cx),
            "pageup" => self.move_selection(-page, cx),
            "home" => self.move_selection(isize::MIN, cx),
            "end" => self.move_selection(isize::MAX, cx),
            "enter" => match self.selected {
                Selected::WorkingTree => {
                    window.dispatch_action(Box::new(actions::FocusCommitMessage), cx);
                }
                _ => self.open_menu_of_selected(window, cx),
            },
            _ => return,
        }
        cx.stop_propagation();
    }

    /// What is said below the rows, when there is something to say.
    fn footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = cx.palette().clone();
        let bar = || {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(30.))
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(palette.border)
                .bg(palette.panel)
        };
        let graph = self.graph.as_ref()?;
        if let Some(error) = self.error.as_ref().or(self.commits_error.as_ref()) {
            let copied = error.clone();
            let bar = bar()
                .debug_selector(|| "graph-error".to_owned())
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(palette.danger),
                )
                .child(div().flex_1().min_w_0().line_clamp(3).child(error.clone()))
                .child(copy_button("copy-graph-error", copied));
            return Some(bar.into_any_element());
        }
        let long = graph.layout.len() > LARGE || (self.slow && !graph.complete);
        if long && !graph.commit_graph && !self.hint_dismissed {
            let bar = bar()
                .debug_selector(|| "commit-graph-hint".to_owned())
                .child(Icon::new(IconName::Info).small().text_color(palette.accent))
                .child(div().flex_1().min_w_0().child(
                    "This history would open much faster with a commit-graph, a file git keeps in \
                     the repository.",
                ))
                .child(
                    Button::new("write-commit-graph")
                        .small()
                        .label("Write commit-graph")
                        .tooltip("git commit-graph write --reachable")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.operations.write(LocalWrite::WriteCommitGraph);
                            view.hint_dismissed = true;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("dismiss-commit-graph")
                        .small()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Not now")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.hint_dismissed = true;
                            cx.notify();
                        })),
                );
            return Some(bar.into_any_element());
        }
        None
    }

    /// How far a history that takes long to read has come.
    fn progress(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let graph = self.graph.as_ref().filter(|graph| !graph.complete)?;
        let palette = cx.palette();
        // The first rows come long before the next ones, and a count that stands still looks stuck.
        let text = match graph.layout.len() {
            ..2000 => "Reading history…".to_owned(),
            rows => format!("Reading history… {} commits", grouped(rows)),
        };
        let pill = div()
            .debug_selector(|| "graph-progress".to_owned())
            .absolute()
            .bottom_2()
            .right(px(18.))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .bg(palette.raised)
            .text_color(palette.muted)
            .child(text);
        self.slow.then(|| pill.into_any_element())
    }

    /// In place of the rows, before there are any or when they can't be read.
    fn instead_of_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .text_color(palette.muted);
        let Some(error) = &self.error else {
            return page
                .debug_selector(|| "graph-loading".to_owned())
                .when(self.slow, |page| page.child("Reading history…"))
                .into_any_element();
        };
        page.debug_selector(|| "graph-error".to_owned())
            .child(
                div()
                    .text_color(palette.text)
                    .child("The history couldn't be read."),
            )
            .child(
                div()
                    .max_w(px(640.))
                    .p_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.panel)
                    .text_color(palette.text)
                    .child(error.clone()),
            )
            .child(copy_button("copy-graph-error", error.clone()))
            .into_any_element()
    }
}

/// A number with a space between its thousands.
fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push('\u{2009}');
        }
        text.push(digit);
    }
    text
}

fn copy_button(id: &'static str, text: SharedString) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(IconName::Copy)
        .label("Copy")
        .tooltip("Copy the error")
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        })
}

impl Render for GraphView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let body = if self.graph.is_some() {
            self.list(cx)
        } else {
            self.instead_of_rows(cx)
        };
        div()
            .id("graph")
            .debug_selector(|| "graph".to_owned())
            .key_context("Graph")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::show_context_menu))
            .on_action(cx.listener(Self::close_search_or_propagate))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(palette.background)
            .text_color(palette.text)
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(body)
                    .children(self.progress(cx)),
            )
            .children(self.footer(cx))
            .children(self.menu_layer())
    }
}
