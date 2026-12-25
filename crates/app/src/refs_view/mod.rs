//! The sidebar: the Refs Snapshot as Local, Remotes, Tags and Stashes, and the worktrees and
//! submodules of a repository that has some, with remote groups, folders for `/` in names, and a filter box on top. Only the visible rows are laid out, so
//! a repository with thousands of tags stays responsive with every section open.
//!
//! One row has the cursor, and going to a row takes the graph to its commit. Several branches
//! can be selected at once, to act on together.

mod keys;
mod moves;
mod places;
mod row;
mod rows;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use cairn_repo::{CountsSnapshot, Generation, Head, RefName, RefsSnapshot, Submodule, Worktree};
use gpui::{
    Anchor, AnyElement, Context, DismissEvent, Entity, EventEmitter, FocusHandle, FontWeight,
    IntoElement, ParentElement, Pixels, Point, Render, ScrollStrategy, SharedString, Styled,
    Subscription, UniformListScrollHandle, Window, anchored, canvas, deferred, div, fill,
    prelude::*, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState, MoveDown};
use gpui_component::menu::PopupMenu;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _, h_flex};

use crate::icons::IconName;
use crate::operations::Operations;
use crate::repo_model::RepoModel;
use crate::selection::Selection;
use crate::settings::Settings;
use crate::theme::ActivePalette;
use moves::{Fold, Mark};
use row::icon;

pub use keys::{Activate, Delete, Rename, bind_keys};
pub use rows::Section;
use rows::{Row, Tree};

const ROW_HEIGHT: f32 = 24.;

/// From the panel's edge to the highlight of a row, and to everything else in the panel that has
/// an edge of its own.
const INSET: f32 = 6.;

/// A section of refs with more than this many starts closed: it would push those under it out
/// of reach.
const OPEN_UP_TO: usize = 200;

/// The user asked to switch to this local branch, by its short name.
pub struct SwitchTo(pub String);

/// The user asked to switch to this remote-tracking branch, by its full name: to the local
/// branch that tracks it, or to a new one.
pub struct SwitchToRemote(pub RefName);

/// The local branches whose rows are on screen changed: these want ahead/behind counts.
pub struct ShowCounts(pub Vec<RefName>);

/// A menu the sidebar opened, and where.
struct OpenMenu {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    _dismissed: Subscription,
}

pub struct RefsView {
    operations: Operations,
    selection: Entity<Selection>,
    snapshot: Option<Arc<RefsSnapshot>>,
    shown: Option<Generation>,
    /// The repository open since its Refs last read, until the next Open: an error then is a
    /// failed refresh of a repository already open, not a failed Open.
    opened: Option<PathBuf>,
    /// The Snapshot's refs as a tree, or `None` while there are none to show.
    tree: Option<Tree>,
    /// The remotes, worktrees and submodules the tree was built with.
    remotes: Vec<String>,
    worktrees: Vec<Worktree>,
    submodules: Vec<Submodule>,
    /// The ids of the sections and folders the user closed. The filter leaves it alone, so
    /// clearing the filter brings back the state from before.
    closed: HashSet<String>,
    /// The same for the repositories open before this one, to come back to.
    closed_elsewhere: HashMap<PathBuf, HashSet<String>>,
    /// The repository `closed` is about.
    showing: Option<PathBuf>,
    filter: Entity<InputState>,
    rows: Vec<Row>,
    /// The id of the row the keyboard acts on.
    cursor: Option<String>,
    /// The ids of the selected rows, the cursor's among them.
    selected: HashSet<String>,
    /// Where a selection extended with Shift began.
    anchor: Option<String>,
    /// The newest counts, shown only for a branch whose oids they still match.
    counts: Option<Arc<CountsSnapshot>>,
    /// The local branches on screen, as last reported with [`ShowCounts`].
    visible: Vec<RefName>,
    /// The rows the list last asked for. To measure a row it first asks for row 0 alone, on
    /// every layout, and only then for the rows it draws.
    drawn: std::ops::Range<usize>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    menu: Option<OpenMenu>,
    /// The folder the user just opened or closed, and the mark of the current branch after a
    /// switch, while they still move.
    fold: Option<Fold>,
    mark: Option<Mark>,
    _subscriptions: Vec<Subscription>,
}

impl RefsView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter")
                .clean_on_escape()
        });
        let subscriptions = vec![
            cx.subscribe_in(&filter, window, |view, _, event, window, cx| match event {
                InputEvent::Change => {
                    view.update_rows(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => view.go_to_first_match(window, cx),
                _ => {}
            }),
            cx.observe(operations.repo(), |view, repo, cx| {
                view.repo_changed(&repo, cx);
            }),
        ];
        Self {
            operations,
            selection,
            snapshot: None,
            shown: None,
            opened: None,
            tree: None,
            remotes: Vec::new(),
            worktrees: Vec::new(),
            submodules: Vec::new(),
            closed: HashSet::new(),
            closed_elsewhere: HashMap::new(),
            showing: None,
            filter,
            rows: Vec::new(),
            cursor: None,
            selected: HashSet::new(),
            anchor: None,
            counts: None,
            visible: Vec::new(),
            drawn: 0..0,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            menu: None,
            fold: None,
            mark: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_snapshot(&mut self, snapshot: Arc<RefsSnapshot>, cx: &mut Context<Self>) {
        if let Ok(refs) = &snapshot.result {
            self.opened = Some(snapshot.workdir.clone());
            if self.showing.as_ref() != Some(&snapshot.workdir) {
                self.show_repository(snapshot.workdir.clone(), refs, cx);
            }
        }
        self.snapshot = Some(snapshot);
        self.build_tree(cx);
    }

    /// Takes up the sidebar's state for another repository, as it was left.
    fn show_repository(
        &mut self,
        workdir: PathBuf,
        refs: &cairn_repo::Refs,
        cx: &mut Context<Self>,
    ) {
        let first_seen = || {
            let long = [
                (Section::Remotes, refs.remote.len()),
                (Section::Tags, refs.tags.len()),
            ];
            long.into_iter()
                .filter(|(_, count)| *count > OPEN_UP_TO)
                .map(|(section, _)| section.id())
                .collect()
        };
        let closed = self
            .closed_elsewhere
            .remove(&workdir)
            .unwrap_or_else(first_seen);
        let left = std::mem::replace(&mut self.closed, closed);
        if let Some(before) = self.showing.replace(workdir) {
            self.closed_elsewhere.insert(before, left);
            // Those refs are the last repository's.
            if !Settings::get(cx).graph.only.is_empty() {
                let operations = self.operations.clone();
                cx.defer(move |cx| operations.show_only(Vec::new(), cx));
            }
        }
        self.clear_selection();
        // Its current branch isn't the next one after the last repository's.
        self.tree = None;
        self.mark = None;
    }

    fn build_tree(&mut self, cx: &mut Context<Self>) {
        let repo = self.operations.repo().read(cx);
        self.remotes = repo.remotes();
        self.worktrees = repo.worktrees().to_vec();
        self.submodules = repo.submodules().to_vec();
        let before = self.tree.as_ref().and_then(Tree::current).cloned();
        let refs = self.snapshot.as_ref().map(|snapshot| &snapshot.result);
        self.tree = match refs {
            Some(Ok(refs)) => Some(Tree::new(
                refs,
                &self.remotes,
                &self.worktrees,
                &self.submodules,
            )),
            _ => None,
        };
        let at = self.cursor.as_deref().and_then(|id| self.row_of(id));
        self.update_rows(cx);
        if let Some(before) = before {
            self.move_mark(&before, cx);
        }
        self.selected
            .retain(|id| self.rows.iter().any(|row| row.id() == *id));
        // When its row is gone, as after a deletion, the cursor takes the one now in its place.
        if let (Some(at), Some(id)) = (at, &self.cursor)
            && self.row_of(id).is_none()
            && !self.rows.is_empty()
        {
            let next = self.rows[at.min(self.rows.len() - 1)].id();
            self.selected = HashSet::from([next.clone()]);
            self.anchor = Some(next.clone());
            self.cursor = Some(next);
        }
    }

    /// A remote, a worktree or a submodule can come or go without a ref changing.
    fn repo_changed(&mut self, repo: &Entity<RepoModel>, cx: &mut Context<Self>) {
        let now = repo.read(cx);
        let same = now.remotes() == self.remotes
            && now.worktrees() == self.worktrees
            && now.submodules() == self.submodules;
        if self.tree.is_some() && !same {
            self.build_tree(cx);
            cx.notify();
        }
    }

    /// An Open was sent: until its Refs read, an error is a failed Open, even of the same
    /// repository again.
    pub fn opening(&mut self) {
        self.opened = None;
    }

    pub fn set_counts(&mut self, counts: Arc<CountsSnapshot>) {
        self.counts = Some(counts);
    }

    /// The counts Snapshot shown last.
    #[cfg(test)]
    pub fn counts(&self) -> Option<&Arc<CountsSnapshot>> {
        self.counts.as_ref()
    }

    /// Puts the caret in the filter box, with what is in it selected.
    pub fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| {
            filter.focus(window, cx);
            filter.select_all(window, cx);
        });
    }

    /// Reports the local branches among the rows the list drew, when they differ from those
    /// reported last. It runs once the frame is drawn, so the row the list asked for only to
    /// measure it is never reported: the count of a branch on screen would be Superseded, and
    /// start over, on every frame.
    fn report_visible(&mut self, cx: &mut Context<Self>) {
        let range = &self.drawn;
        let visible: Vec<RefName> = self.rows
            [range.start.min(self.rows.len())..range.end.min(self.rows.len())]
            .iter()
            .filter_map(|row| row.name().filter(|name| name.is_local_branch()).cloned())
            .collect();
        if visible != self.visible {
            self.visible = visible.clone();
            cx.emit(ShowCounts(visible));
        }
    }

    /// The Refs Snapshot shown last.
    #[cfg(test)]
    pub fn snapshot(&self) -> Option<&Arc<RefsSnapshot>> {
        self.snapshot.as_ref()
    }

    fn update_rows(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value();
        self.rows = match &self.tree {
            Some(tree) => tree.rows(&self.closed, filter.trim()),
            None => Vec::new(),
        };
    }

    fn filtering(&self, cx: &Context<Self>) -> bool {
        !self.filter.read(cx).value().trim().is_empty()
    }

    /// Opens or closes the section or folder `id`. While the filter is set, everything
    /// leading to a match is open, and a click changes nothing.
    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.filtering(cx) {
            return;
        }
        let opens = self.closed.remove(id);
        if !opens {
            self.closed.insert(id.to_owned());
        }
        let before = self.rows.len();
        self.update_rows(cx);
        if !cx.reduce_motion() {
            let shifts = self.rows.len() != before;
            let now = cx.background_executor().now();
            self.fold = Some(Fold::turn(self.fold.take(), id, opens, shifts, now));
        }
        cx.notify();
    }

    /// Asks to switch to the local branch `branch`, unless it is already the current one. A
    /// double-click on its row lands here, and so does the Budget harness's switch.
    pub fn switch_to(&mut self, branch: String, cx: &mut Context<Self>) {
        let current = self
            .tree
            .as_ref()
            .and_then(Tree::current)
            .is_some_and(|current| current.short() == branch);
        if !current {
            cx.emit(SwitchTo(branch));
        }
    }

    /// What a double-click or Enter does: switches to a branch, asks about a tag, and opens or
    /// closes a folder.
    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        if self.activate_place(&row, window, cx) {
            return;
        }
        if row.toggles() {
            let id = row.id();
            self.toggle(&id, cx);
        } else if let Some(branch) = row.local_branch() {
            self.switch_to(branch, cx);
        } else if let Some(remote) = row.remote_branch() {
            cx.emit(SwitchToRemote(remote));
        } else if let Some(tag) = row.name() {
            let (operations, tag) = (self.operations.clone(), tag.clone());
            operations.check_out(&tag, window, cx);
        }
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|row| row.id() == id)
    }

    fn clear_selection(&mut self) {
        self.cursor = None;
        self.anchor = None;
        self.selected.clear();
    }

    /// Puts the cursor on a row, selects it alone, and takes the graph to its commit.
    fn go_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else {
            return;
        };
        let id = row.id();
        let commit = row.commit().cloned();
        self.anchor = Some(id.clone());
        self.selected = HashSet::from([id.clone()]);
        self.cursor = Some(id);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        if let Some(commit) = commit {
            self.selection
                .update(cx, |selection, cx| selection.reveal(commit, cx));
        }
        cx.notify();
    }

    /// Selects the refs from where the selection began to this row.
    fn extend_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else {
            return;
        };
        let id = row.id();
        let from = self.anchor.as_deref().and_then(|id| self.row_of(id));
        let from = from.unwrap_or(ix);
        self.selected = self.rows[from.min(ix)..=from.max(ix)]
            .iter()
            .filter(|row| !row.toggles())
            .map(Row::id)
            .collect();
        self.selected.insert(id.clone());
        if self.anchor.is_none() {
            self.anchor = Some(id.clone());
        }
        self.cursor = Some(id);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Adds a row to the selection, or takes it out.
    fn toggle_selected(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).filter(|row| !row.toggles()) else {
            return;
        };
        let id = row.id();
        if !self.selected.remove(&id) {
            self.selected.insert(id.clone());
        }
        // A folder that only had the cursor isn't part of what the user is picking.
        let picked: HashSet<String> = (self.rows.iter())
            .filter(|row| !row.toggles())
            .map(Row::id)
            .filter(|id| self.selected.contains(id))
            .collect();
        self.selected = picked;
        self.anchor = Some(id.clone());
        self.cursor = Some(id);
        cx.notify();
    }

    /// The short names of the selected local branches, in the sidebar's order.
    fn selected_branches(&self) -> Vec<String> {
        (self.rows.iter())
            .filter(|row| self.selected.contains(&row.id()))
            .filter_map(Row::local_branch)
            .collect()
    }

    fn go_to_first_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.rows.iter().position(|row| !row.toggles()) {
            window.focus(&self.focus, cx);
            self.go_to(ix, cx);
        }
    }

    /// The remote whose group a row is.
    fn remote_of(&self, row: &Row) -> Option<String> {
        let remote = row.remote_prefix()?;
        self.remotes.iter().find(|name| *name == remote).cloned()
    }

    /// Opens the menu of a row at `at`: of all the selected branches when it is one of them.
    fn open_row_menu(
        &mut self,
        ix: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        let id = row.id();
        if !self.selected.contains(&id) {
            self.anchor = Some(id.clone());
            self.selected = HashSet::from([id.clone()]);
        }
        self.cursor = Some(id);
        let branches = self.selected_branches();
        let remote = self.remote_of(&row);
        let folder = match &row {
            Row::Folder { prefix, .. } if prefix.starts_with("refs/heads/") => {
                Some(self.branches_under(prefix, cx))
            }
            _ => None,
        };
        let operations = self.operations.clone();
        self.open_menu(at, window, cx, move |menu, _, cx| {
            if branches.len() > 1 && row.local_branch().is_some() {
                return operations.branches_menu(menu, &branches, cx);
            }
            if let Some(name) = row.name() {
                return operations.ref_menu(menu, name, cx);
            }
            if let Some(stash) = row.stash() {
                return operations.stash_menu(menu, &stash, cx);
            }
            match &row {
                Row::Worktree(worktree) => return operations.worktree_menu(menu, worktree),
                Row::Submodule(submodule) => {
                    return operations.submodule_menu(menu, submodule, cx);
                }
                _ => {}
            }
            if let Row::Section { section, .. } = &row {
                return operations.section_menu(menu, *section, cx);
            }
            match (remote, folder) {
                (Some(remote), _) => operations.remote_menu(menu, &remote, cx),
                (_, Some(branches)) => operations.branches_menu(menu, &branches, cx),
                _ => menu,
            }
        });
    }

    fn branches_under(&self, prefix: &str, cx: &Context<Self>) -> Vec<String> {
        let refs = self.operations.repo().read(cx).refs();
        refs.map_or(&[][..], |refs| &refs.local)
            .iter()
            .filter(|entry| entry.name.as_str().starts_with(prefix))
            .map(|entry| entry.name.short().to_owned())
            .collect()
    }

    fn open_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
    ) {
        window.focus(&self.focus, cx);
        let focus = self.focus.clone();
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| {
            // Its items show the keys that work in the sidebar, and it gives focus back there.
            // All of it, as long as the window has the room.
            let most = window.viewport_size().height - px(16.);
            build(menu.action_context(focus).max_h(most), window, cx)
        });
        if menu.read(cx).is_empty() {
            return;
        }
        window.focus(&gpui::Focusable::focus_handle(menu.read(cx), cx), cx);
        let dismissed = cx.subscribe(&menu, |view, menu, _: &DismissEvent, cx| {
            if view.menu.as_ref().is_some_and(|open| open.menu == menu) {
                view.menu = None;
                cx.notify();
            }
        });
        self.menu = Some(OpenMenu {
            menu,
            at,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    /// Tells the Budget harness what this view shows.
    #[cfg(feature = "measure")]
    pub fn report_to(&self, frame: &mut cairn_budget::probe::Frame) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        frame.refs = snapshot.generation.get();
        if let Ok(cairn_repo::Refs {
            head: Head::Branch { name, .. },
            ..
        }) = &snapshot.result
        {
            frame.head = Some(name.short().to_owned());
        }
    }
}

impl EventEmitter<SwitchTo> for RefsView {}
impl EventEmitter<SwitchToRemote> for RefsView {}
impl EventEmitter<ShowCounts> for RefsView {}

impl Render for RefsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let filter = Input::new(&self.filter).small().cleanable(true).prefix(
            Icon::new(IconName::Search)
                .small()
                .text_color(palette.muted),
        );
        let sidebar = div().size_full().flex().flex_col().bg(palette.panel).child(
            div()
                .debug_selector(|| "sidebar:filter".to_owned())
                .px(px(INSET))
                .pt_2()
                .pb_1()
                .capture_action(cx.listener(|view, _: &MoveDown, window, cx| {
                    view.go_to_first_match(window, cx);
                    cx.stop_propagation();
                }))
                .child(filter),
        );
        let Some(snapshot) = self.snapshot.clone() else {
            // The refs come within a few frames, so there is nothing to say yet.
            return sidebar;
        };
        if self.shown != Some(snapshot.generation) {
            self.shown = Some(snapshot.generation);
            tracing::info!(parent: &snapshot.span, generation = snapshot.generation.get(), "snapshot shown");
        }
        let refs = match &snapshot.result {
            Ok(refs) => refs,
            Err(error) => return sidebar.child(self.render_error(&snapshot, error, cx)),
        };
        let head = self.render_head(&refs.head, cx);
        let nothing = (self.rows.is_empty() && self.filtering(cx)).then(|| {
            let filter = self.filter.read(cx).value();
            div()
                .debug_selector(|| "sidebar:nothing".to_owned())
                .px_3()
                .pt(px(48.))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .text_center()
                .text_color(palette.muted)
                .child(format!("Nothing here has “{}” in its name", filter.trim()))
                .child(div().text_xs().child("Esc clears the filter."))
        });
        let moves = self.moves(window, cx);
        // What the filter looks for, for the rows to mark.
        let needle = self.filter.read(cx).value().trim().to_owned();
        let list = uniform_list(
            "sidebar-rows",
            self.rows.len(),
            cx.processor(move |view, range: std::ops::Range<usize>, window, cx| {
                view.drawn = range.clone();
                cx.defer_in(window, |view, _, cx| view.report_visible(cx));
                range
                    .map(|ix| view.render_row(ix, &needle, moves, window, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        // A line where rows go under the filter. It is painted, because a key scrolls the list only
        // after this view has rendered.
        let scroll = self.scroll.0.borrow().base_handle.clone();
        let edge = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                if scroll.offset().y < px(0.) {
                    window.paint_quad(fill(bounds, cx.palette().border));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(1.));
        let menu = self.menu.as_ref().map(|open| {
            deferred(
                anchored()
                    .position(open.at)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(open.menu.clone()),
            )
            .with_priority(1)
        });
        sidebar
            .children(head)
            .children(self.render_graph_filter(cx))
            .children(nothing)
            .child(
                self.on_keys(div().id("sidebar-list"), cx)
                    .flex_1()
                    .min_h_0()
                    .pb_2()
                    .relative()
                    .child(list)
                    .child(edge),
            )
            .children(menu)
    }
}

impl RefsView {
    fn render_error(
        &self,
        snapshot: &RefsSnapshot,
        error: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette();
        let (selector, failed) = if self.opened.as_ref() == Some(&snapshot.workdir) {
            (
                "sidebar:error:Couldn't read refs",
                "Couldn't read refs".to_owned(),
            )
        } else {
            (
                "sidebar:error:Couldn't open",
                format!("Couldn't open {}", snapshot.workdir.display()),
            )
        };
        div()
            .debug_selector(|| selector.to_owned())
            .px_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_color(palette.danger).child(failed))
            .child(
                gpui_component::text::TextView::markdown(
                    "refs-error",
                    // As a code block, so that git's words are neither changed nor marked up.
                    format!("````\n{}\n````", error.trim_end()),
                )
                .selectable(true),
            )
            .into_any_element()
    }

    /// What stands in for the current branch when there is none: a detached HEAD, or a branch
    /// without commits, which has no ref to list.
    fn render_head(&self, head: &Head, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = cx.palette().clone();
        let row = |text: String| {
            h_flex()
                .id("sidebar-head")
                .h(px(ROW_HEIGHT))
                .mx(px(INSET))
                .px_1()
                .gap(px(6.))
                .rounded(px(6.))
                .text_color(palette.accent)
                .font_weight(FontWeight::SEMIBOLD)
                .child(icon(IconName::CircleDot, palette.accent))
                .child(div().min_w_0().truncate().child(text))
        };
        match head {
            Head::Detached { target } => {
                let short = target.short(10).to_owned();
                let commit = target.clone();
                let inner = short.clone();
                let said = match self.operations.repo().read(cx).rebasing() {
                    Some(branch) => format!("Rebasing {branch}, at {short}"),
                    None => format!("HEAD detached at {short}"),
                };
                Some(
                    div()
                        .debug_selector(|| "sidebar:detached".to_owned())
                        .child(
                            row(said)
                                .debug_selector(move || format!("sidebar:detached:{inner}"))
                                .cursor_pointer()
                                .hover(|row| row.bg(palette.row_hover))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let commit = commit.clone();
                                    view.selection
                                        .update(cx, |selection, cx| selection.reveal(commit, cx));
                                })),
                        )
                        .into_any_element(),
                )
            }
            Head::Branch { name, target: None } => Some(
                row(format!("{} has no commits yet", name.short()))
                    .debug_selector(|| "sidebar:unborn".to_owned())
                    .into_any_element(),
            ),
            Head::Branch { .. } => None,
        }
    }

    /// Says the graph is showing only some refs, since what is missing there can't say so.
    fn render_graph_filter(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let only = &Settings::get(cx).graph.only;
        let first = only.first()?;
        let what = match only.len() {
            1 => first.short().to_owned(),
            n => format!("{n} refs"),
        };
        let palette = cx.palette().clone();
        let operations = self.operations.clone();
        Some(
            h_flex()
                .id("graph-only")
                .debug_selector(|| "sidebar:graph-only".to_owned())
                .mx(px(INSET))
                .my_1()
                .h(px(ROW_HEIGHT))
                .px_1()
                .gap(px(6.))
                .rounded(px(6.))
                .bg(palette.row_selected)
                .tooltip({
                    let names: Vec<&str> = only.iter().map(RefName::short).collect();
                    let text = format!("The graph shows only {} and HEAD", names.join(", "));
                    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
                })
                .child(icon(IconName::ListFilter, palette.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(SharedString::from(format!("Graph: {what}"))),
                )
                .child(
                    div()
                        .id("graph-show-all")
                        .debug_selector(|| "sidebar:graph-all".to_owned())
                        .px_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(palette.accent)
                        .hover(|all| all.bg(palette.row_hover))
                        .on_click(move |_, _, cx| operations.show_only(Vec::new(), cx))
                        .child("Show all"),
                )
                .into_any_element(),
        )
    }
}
