//! A list of changed files, as the commit panel and the details panel show them: flat or under
//! their folders, with a selection of one or many that the mouse and the keyboard move. Only the
//! rows on screen are laid out, so ten thousand files scroll like ten.
//!
//! The list knows nothing of git. It says what the user did with [`FileListEvent`], and its panel
//! decides what that means.

mod rows;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use cairn_repo::{CommitFile, FileChange, LineStats, RepoPath};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, Hsla, IntoElement, KeyContext, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Render, RenderOnce, ScrollStrategy, SharedString,
    Stateful, Styled, Task, UniformListScrollHandle, Window, div, prelude::*, px, rems,
    uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, IconName, Selectable, Sizable, h_flex};

use crate::actions;
use crate::motion::TRACE;
use crate::settings::Settings;
use crate::theme;
use crate::theme::{ActivePalette, Palette};
use rows::{Directories, Key, Row};

pub const ROW_HEIGHT: Pixels = px(24.);
const INDENT: f32 = 16.;
/// How far a row's highlight stays from the panel's edges, and its content from the highlight's.
/// Together they are the panel's margin, so that a row lines up with what is around the list.
const INSET: f32 = 6.;
/// The status letter's mark. A folder's chevron takes the same room, so that names line up.
const MARK: f32 = 16.;
const GAP: f32 = 8.;
const RADIUS: f32 = 6.;

/// When more files than this come at once, tinting them says nothing.
const FEW: usize = 20;
/// Files sent here that aren't there by then have become something else.
const AWAITED: Duration = Duration::from_secs(5);

/// One file of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileItem {
    pub path: RepoPath,
    /// Where it was, when it was renamed.
    pub from: Option<RepoPath>,
    /// git's letter for the change, or `?` for a file git doesn't track.
    pub letter: char,
    pub lines: Lines,
}

/// How many lines of a file changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lines {
    /// Not counted, so the list says nothing.
    #[default]
    Unknown,
    Binary,
    Counted(LineStats),
}

impl FileItem {
    pub fn untracked(path: RepoPath) -> Self {
        Self {
            path,
            from: None,
            letter: '?',
            lines: Lines::Unknown,
        }
    }

    pub fn is_untracked(&self) -> bool {
        self.letter == '?'
    }

    /// git shows a directory with nothing tracked in it as one entry, ending in `/`.
    pub fn is_directory(&self) -> bool {
        self.path.as_bytes().ends_with(b"/")
    }

    /// The change in words, for a tooltip.
    fn change(&self) -> String {
        match self.letter {
            'A' => "Added".to_owned(),
            'D' => "Deleted".to_owned(),
            'M' => "Modified".to_owned(),
            'T' => "Changed type".to_owned(),
            'U' => "In conflict".to_owned(),
            '?' => "Not tracked by git yet".to_owned(),
            _ => match &self.from {
                Some(from) => format!("Renamed from {from}"),
                None => String::new(),
            },
        }
    }
}

impl From<&FileChange> for FileItem {
    fn from(change: &FileChange) -> Self {
        Self {
            path: change.path.clone(),
            from: match &change.kind {
                cairn_repo::ChangeKind::Renamed { from, .. } => Some(from.clone()),
                _ => None,
            },
            letter: change.kind.letter(),
            lines: Lines::Unknown,
        }
    }
}

impl From<&CommitFile> for FileItem {
    fn from(file: &CommitFile) -> Self {
        Self {
            lines: file.lines.map_or(Lines::Binary, Lines::Counted),
            ..Self::from(&file.change)
        }
    }
}

/// What the user did in the list.
pub enum FileListEvent {
    /// Came to rest on this one file, which wants its diff open.
    Show(FileItem),
    /// Selected a folder or several files.
    Selected,
    /// Pressed Space or Enter, a row's button, or double-clicked: do to these files what the
    /// list is for.
    Act(Vec<RepoPath>),
    /// Dropped these files here from another list.
    Dropped(Vec<RepoPath>),
    /// Opened this untracked directory to see its files, or closed it.
    Expand { directory: RepoPath, open: bool },
}

type Menu = Rc<dyn Fn(PopupMenu, &[FileItem], &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;
type Below = Rc<dyn Fn(&FileItem, Pixels, &mut Window, &mut App) -> AnyElement>;

/// What a dragged row carries to the list it is dropped on.
struct Dragged {
    list: Entity<FileList>,
    path: RepoPath,
}

/// The button each row shows under the pointer.
#[derive(Clone)]
struct RowButton {
    icon: IconName,
    tooltip: &'static str,
}

pub struct FileList {
    id: &'static str,
    button: Option<RowButton>,
    menu: Option<Menu>,
    /// A second line for each row, and the height of both.
    below: Option<(Pixels, Below)>,
    takes_drops: bool,
    items: Vec<FileItem>,
    rows: Vec<Row>,
    as_tree: bool,
    /// The folders the user closed.
    closed: HashSet<RepoPath>,
    /// Untracked directories open and close, and those that are open.
    expands: bool,
    directories: Directories,
    selected: HashSet<RepoPath>,
    /// The row the keyboard moves from, and the one a Shift-selection starts at.
    cursor: Option<usize>,
    anchor: Option<usize>,
    /// The file whose diff is open.
    open: Option<RepoPath>,
    /// Files on their way out of the list. They are drawn dimmed, and nothing selects them.
    leaving: HashSet<RepoPath>,
    /// Files the user sent here from another list, which git has yet to move.
    awaited: Vec<(RepoPath, Instant)>,
    /// Those that came, and when: their rows are tinted for a moment.
    arrived: HashMap<RepoPath, Instant>,
    /// How many characters the longest numbers of added and of removed lines have.
    widest: [usize; 2],
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

/// Whether a row and the ones above and below it are selected. Neighbours share one highlight.
#[derive(Clone, Copy)]
struct Highlight {
    above: bool,
    here: bool,
    below: bool,
}

impl EventEmitter<FileListEvent> for FileList {}

impl Focusable for FileList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FileList {
    /// `id` names the list among those of the window, and in `debug_selector`s.
    pub fn new(id: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            button: None,
            menu: None,
            below: None,
            takes_drops: false,
            items: Vec::new(),
            rows: Vec::new(),
            as_tree: false,
            closed: HashSet::new(),
            expands: false,
            directories: HashMap::new(),
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            open: None,
            leaving: HashSet::new(),
            awaited: Vec::new(),
            arrived: HashMap::new(),
            widest: [0, 0],
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Gives each row a button that acts on it: [`FileListEvent::Act`].
    pub fn button(mut self, icon: IconName, tooltip: &'static str) -> Self {
        self.button = Some(RowButton { icon, tooltip });
        self
    }

    /// Builds the context menu for the files selected.
    pub fn menu(
        mut self,
        build: impl Fn(PopupMenu, &[FileItem], &mut Window, &mut Context<PopupMenu>) -> PopupMenu
        + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(build));
        self
    }

    /// Gives each row a second line, and both `height`. The line is told how wide the list is.
    pub fn below(
        mut self,
        height: Pixels,
        build: impl Fn(&FileItem, Pixels, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.below = Some((height, Rc::new(build)));
        self
    }

    /// Takes files dragged from another list: [`FileListEvent::Dropped`].
    pub fn takes_drops(mut self) -> Self {
        self.takes_drops = true;
        self
    }

    /// Lets untracked directories be opened: [`FileListEvent::Expand`]. Its panel then adds their
    /// files to the items.
    pub fn expands(mut self) -> Self {
        self.expands = true;
        self
    }

    /// The untracked directories among the items that are open, each with a line to say under its
    /// files.
    pub fn set_directories(
        &mut self,
        directories: HashMap<RepoPath, Option<SharedString>>,
        cx: &mut Context<Self>,
    ) {
        if self.directories != directories {
            let kept = self.kept();
            self.directories = directories;
            self.rebuild(kept);
            cx.notify();
        }
    }

    /// How many files there are to see: an open directory counts as those listed in it.
    pub fn count(&self) -> usize {
        let items = &self.items;
        let listed = |(at, item): &(usize, &FileItem)| {
            let next = items.get(at + 1);
            item.is_directory()
                && next.is_some_and(|next| next.path.as_bytes().starts_with(item.path.as_bytes()))
        };
        items.len() - items.iter().enumerate().filter(listed).count()
    }

    pub fn row_height(&self) -> Pixels {
        self.below
            .as_ref()
            .map_or(ROW_HEIGHT, |(height, _)| *height)
    }

    /// Shows `items`, sorted by path. What was selected stays selected, and a cursor whose file
    /// is gone moves to the one that took its place.
    pub fn set_items(&mut self, items: Vec<FileItem>, cx: &mut Context<Self>) {
        if items == self.items {
            return;
        }
        let kept = self.kept();
        self.items = items;
        self.widest = widest(&self.items);
        self.rebuild(kept);
        let present: HashSet<&RepoPath> = self.items.iter().map(|item| &item.path).collect();
        self.selected.retain(|path| present.contains(path));
        self.leaving.retain(|path| present.contains(path));
        if self.selected.is_empty()
            && let Some(cursor) = self.cursor
        {
            self.anchor = Some(cursor);
            self.select_row(cursor);
        }
        self.land(cx);
        cx.notify();
    }

    /// Shows the files of something else: nothing is selected, and the list is at its top.
    pub fn replace_items(&mut self, items: Vec<FileItem>, cx: &mut Context<Self>) {
        self.clear_selection(cx);
        self.leaving.clear();
        self.forget();
        self.items.clear();
        self.set_items(items, cx);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        // An empty list isn't news to `set_items`, but its rows are gone.
        self.rebuild([None, None]);
        cx.notify();
    }

    pub fn items(&self) -> &[FileItem] {
        &self.items
    }

    /// Whether this file is in the list, or in a directory that is.
    pub fn contains(&self, path: &RepoPath) -> bool {
        self.items.iter().any(|item| {
            item.path == *path
                || item.is_directory() && path.as_bytes().starts_with(item.path.as_bytes())
        })
    }

    pub fn item(&self, path: &RepoPath) -> Option<&FileItem> {
        self.items.iter().find(|item| item.path == *path)
    }

    /// These files' paths, and where each renamed one came from.
    pub fn with_origins(&self, paths: &[RepoPath]) -> Vec<RepoPath> {
        let paths: HashSet<_> = paths.iter().collect();
        with_origins(self.items.iter().filter(|item| paths.contains(&item.path)))
    }

    /// The file under the cursor, unless that is a folder.
    pub fn current(&self) -> Option<&FileItem> {
        match self.rows.get(self.cursor?)? {
            Row::File { item, .. } => Some(&self.items[*item]),
            Row::Folder { .. } | Row::Note { .. } => None,
        }
    }

    /// The files selected, in the list's order. A directory stands for all that is in it.
    pub fn selected(&self) -> Vec<FileItem> {
        let selected = self.items.iter().filter(|item| {
            self.selected.contains(&item.path) && !self.leaving.contains(&item.path)
        });
        outermost(selected).cloned().collect()
    }

    pub fn set_open(&mut self, open: Option<RepoPath>, cx: &mut Context<Self>) {
        if self.open != open {
            self.open = open;
            cx.notify();
        }
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selected.is_empty() || self.cursor.is_some() {
            self.selected.clear();
            self.cursor = None;
            self.anchor = None;
            cx.notify();
        }
    }

    /// Selects this file alone and scrolls to it, without saying so.
    pub fn select(&mut self, path: &RepoPath, cx: &mut Context<Self>) {
        if let Some(row) = self.row_of(&Key::File(path.clone())) {
            self.go_to(row, cx);
        }
    }

    /// Dims `paths` until the list loses them or [`stay`](Self::stay) is called, and moves a
    /// cursor that was on one of them to the next file that isn't leaving. Returns whether it
    /// moved.
    pub fn leave(&mut self, paths: &[RepoPath], cx: &mut Context<Self>) -> bool {
        self.leaving.extend(paths.iter().cloned());
        self.selected.retain(|path| !self.leaving.contains(path));
        cx.notify();
        let Some(cursor) = self.cursor else {
            return false;
        };
        if !self.is_leaving(cursor) {
            return false;
        }
        let stays = |row: &usize| !self.is_leaving(*row);
        let next = (cursor..self.rows.len())
            .find(stays)
            .or_else(|| (0..cursor).rev().find(stays));
        match next {
            Some(row) => self.go_to(row, cx),
            None => {
                self.cursor = None;
                self.anchor = None;
            }
        }
        true
    }

    /// Takes back what [`leave`](Self::leave) said of these files.
    pub fn stay(&mut self, stays: impl Fn(&RepoPath) -> bool, cx: &mut Context<Self>) {
        self.leaving.retain(|path| !stays(path));
        cx.notify();
    }

    /// The user sent these files here from another list. A few of them are tinted when they come,
    /// to show where they went.
    pub fn expect(&mut self, paths: Vec<RepoPath>, cx: &App) {
        if paths.len() <= FEW {
            let now = cx.background_executor().now();
            self.awaited
                .extend(paths.into_iter().map(|path| (path, now)));
        }
    }

    /// The files expected here don't come.
    pub fn forget(&mut self) {
        self.awaited.clear();
    }

    /// Tints the files that were expected and are here now.
    pub fn land(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.awaited.retain(|(_, since)| now - *since < AWAITED);
        self.arrived.retain(|_, since| now - *since < TRACE);
        let items = &self.items;
        let mut came = Vec::new();
        self.awaited.retain(|(path, _)| {
            let at = rows::places(items, path);
            came.extend(items[at.clone()].iter().map(|item| item.path.clone()));
            at.is_empty()
        });
        if !came.is_empty() && came.len() <= FEW && !cx.reduce_motion() {
            self.arrived
                .extend(came.into_iter().map(|path| (path, now)));
            cx.notify();
        }
    }

    /// How strong the tint of this row still is, if it has one.
    fn tint(&self, row: usize, now: Instant) -> Option<f32> {
        if self.arrived.is_empty() {
            return None;
        }
        let Row::File { item, .. } = self.rows.get(row)? else {
            return None;
        };
        let since = self.arrived.get(&self.items[*item].path)?;
        let left = 1. - (now - *since).as_secs_f32() / TRACE.as_secs_f32();
        // It is a trace, not a move: on the shared curve most of it would be gone before the eye
        // is there.
        (left > 0.).then_some(left * left)
    }

    /// Whether everything in this row is leaving.
    fn is_leaving(&self, row: usize) -> bool {
        let leaves = |item: usize| self.leaving.contains(&self.items[item].path);
        match &self.rows[row] {
            _ if self.leaving.is_empty() => false,
            // What is in a directory leaves with it.
            Row::File { item, under, .. } => leaves(*item) || under.is_some_and(leaves),
            Row::Folder { items, .. } => items.clone().all(leaves),
            Row::Note { directory, .. } => leaves(*directory),
        }
    }

    fn go_to(&mut self, row: usize, cx: &mut Context<Self>) {
        self.cursor = Some(row);
        self.anchor = Some(row);
        self.select_row(row);
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The cursor and the anchor as rows that survive a rebuild, with where they are now.
    fn kept(&self) -> [Option<(usize, Key)>; 2] {
        [self.cursor, self.anchor].map(|row| row.map(|row| (row, self.rows[row].key(&self.items))))
    }

    fn rebuild(&mut self, kept: [Option<(usize, Key)>; 2]) {
        self.rows = if self.as_tree {
            rows::tree(&self.items, &self.closed, &self.directories)
        } else {
            rows::flat(&self.items, &self.directories)
        };
        [self.cursor, self.anchor] = kept.map(|kept| {
            let (at, key) = kept?;
            // It is usually still there, or a little higher.
            let found = self.rows.iter().position(|row| row.is(&key, &self.items));
            found.or_else(|| self.rows.len().checked_sub(1).map(|last| at.min(last)))
        });
    }

    fn set_as_tree(&mut self, as_tree: bool) {
        if self.as_tree != as_tree {
            let kept = self.kept();
            self.as_tree = as_tree;
            self.rebuild(kept);
        }
    }

    /// The untracked directory in this row, if it opens, and whether it is open.
    fn directory(&self, row: usize) -> Option<(&RepoPath, bool)> {
        let Row::File {
            item, under: None, ..
        } = &self.rows[row]
        else {
            return None;
        };
        let item = &self.items[*item];
        (self.expands && item.is_directory())
            .then(|| (&item.path, self.directories.contains_key(&item.path)))
    }

    /// Opens or closes the folder in this row.
    fn toggle_folder(&mut self, row: usize, open: Option<bool>, cx: &mut Context<Self>) {
        if let Some((directory, is_open)) = self.directory(row) {
            if open != Some(is_open) {
                let directory = directory.clone();
                cx.emit(FileListEvent::Expand {
                    directory,
                    open: !is_open,
                });
            }
            return;
        }
        let Row::Folder {
            path,
            open: is_open,
            ..
        } = &self.rows[row]
        else {
            return;
        };
        if open == Some(*is_open) {
            return;
        }
        let path = path.clone();
        if *is_open {
            self.closed.insert(path);
        } else {
            self.closed.remove(&path);
        }
        let kept = self.kept();
        self.rebuild(kept);
        cx.notify();
    }

    fn paths_in(&self, row: usize) -> Vec<RepoPath> {
        self.rows[row]
            .items()
            .map(|item| self.items[item].path.clone())
            .collect()
    }

    /// Where the row that was drawn as `key` is now. A click lands on what the last frame showed,
    /// and the list can be another one since.
    fn row_of(&self, key: &Key) -> Option<usize> {
        self.rows.iter().position(|row| row.is(key, &self.items))
    }

    fn select_row(&mut self, row: usize) {
        self.selected = self.paths_in(row).into_iter().collect();
    }

    /// Puts the cursor on `row` and selects it alone, or with everything from the anchor on.
    fn move_to(&mut self, row: usize, extend: bool, cx: &mut Context<Self>) {
        if extend && let Some(anchor) = self.anchor {
            self.cursor = Some(row);
            self.selected = (anchor.min(row)..=anchor.max(row))
                .flat_map(|row| self.paths_in(row))
                .collect();
        } else {
            self.go_to(row, cx);
        }
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        self.say(cx);
    }

    /// Reports the selection: one file to show, or something else.
    fn say(&mut self, cx: &mut Context<Self>) {
        match self.current() {
            Some(item) if self.selected.len() == 1 && self.selected.contains(&item.path) => {
                let item = item.clone();
                cx.emit(FileListEvent::Show(item));
            }
            _ => cx.emit(FileListEvent::Selected),
        }
        cx.notify();
    }

    /// Moves the cursor by `rows`, stopping at the ends.
    fn step(&mut self, rows: isize, extend: bool, cx: &mut Context<Self>) {
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        let to = match self.cursor {
            Some(cursor) => cursor.saturating_add_signed(rows).min(last),
            None if rows < 0 => last,
            None => 0,
        };
        // A note is only there to be read.
        let is_note = |row: usize| matches!(self.rows.get(row), Some(Row::Note { .. }));
        let to = match to {
            to if !is_note(to) => to,
            to if rows > 0 && to < last => to + 1,
            to => to.saturating_sub(1),
        };
        self.move_to(to, extend, cx);
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        self.selected = self.items.iter().map(|item| item.path.clone()).collect();
        self.anchor = Some(0);
        self.cursor.get_or_insert(0);
        self.say(cx);
    }

    fn act(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<_> = self.selected().into_iter().map(|item| item.path).collect();
        if !paths.is_empty() {
            cx.emit(FileListEvent::Act(paths));
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.secondary(cx) && !modifiers.shift && !modifiers.alt && keystroke.key == "a" {
            self.select_all(cx);
            cx.stop_propagation();
            return;
        }
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let extend = modifiers.shift;
        let page = (self.list_height(window) / self.row_height()).max(2.) as isize - 1;
        match keystroke.key.as_str() {
            "up" => self.step(-1, extend, cx),
            "down" => self.step(1, extend, cx),
            "pageup" => self.step(-page, extend, cx),
            "pagedown" => self.step(page, extend, cx),
            "home" => self.step(-(self.rows.len() as isize), extend, cx),
            "end" => self.step(self.rows.len() as isize, extend, cx),
            "left" => self.close_or_go_up(cx),
            "right" => {
                if let Some(cursor) = self.cursor {
                    self.toggle_folder(cursor, Some(true), cx);
                }
            }
            "space" | "enter" if !event.is_held => self.act(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Left, in a tree: closes the open folder under the cursor, or goes to the one around it.
    fn close_or_go_up(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.cursor else { return };
        let directory = self.directory(cursor).is_some_and(|(_, open)| open);
        if directory || matches!(self.rows[cursor], Row::Folder { open: true, .. }) {
            self.toggle_folder(cursor, Some(false), cx);
            return;
        }
        let depth = self.rows[cursor].depth();
        if let Some(parent) = (0..cursor)
            .rev()
            .find(|row| self.rows[*row].depth() < depth)
        {
            self.move_to(parent, false, cx);
        }
    }

    fn list_height(&self, window: &Window) -> Pixels {
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        height.min(window.viewport_size().height)
    }

    fn mouse_down(&mut self, row: usize, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let paths = self.paths_in(row);
        let selected = paths.iter().all(|path| self.selected.contains(path));
        match event.button {
            MouseButton::Left if event.modifiers.shift => self.move_to(row, true, cx),
            MouseButton::Left if event.modifiers.secondary(cx) => {
                self.cursor = Some(row);
                self.anchor = Some(row);
                for path in paths {
                    if selected {
                        self.selected.remove(&path);
                    } else {
                        self.selected.insert(path);
                    }
                }
                self.say(cx);
            }
            // A press on a selected row can be the start of dragging all of them, so only the
            // click that ends without one selects it alone.
            _ if selected => self.cursor = Some(row),
            _ => self.move_to(row, false, cx),
        }
    }

    fn click(&mut self, row: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        let modifiers = event.modifiers();
        if modifiers.shift || modifiers.secondary(cx) {
            return;
        }
        if matches!(self.rows[row], Row::Folder { .. }) || self.directory(row).is_some() {
            self.move_to(row, false, cx);
            self.toggle_folder(row, None, cx);
        } else if event.click_count() == 2 {
            self.act(cx);
        } else {
            self.move_to(row, false, cx);
        }
    }

    fn is_selected(&self, row: usize) -> bool {
        let Some(row) = self.rows.get(row) else {
            return false;
        };
        let items = row.items();
        !items.is_empty()
            && items.len() <= self.selected.len()
            && items
                .into_iter()
                .all(|item| self.selected.contains(&self.items[item].path))
    }

    /// The rows on screen.
    fn rows(
        &self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = cx.palette().clone();
        let now = cx.background_executor().now();
        if range.clone().any(|ix| self.tint(ix, now).is_some()) {
            window.request_animation_frame();
        }
        let mut above = range.start > 0 && self.is_selected(range.start - 1);
        let mut here = self.is_selected(range.start);
        range
            .map(|ix| {
                let below = self.is_selected(ix + 1);
                let highlight = Highlight { above, here, below };
                (above, here) = (here, below);
                self.row(ix, highlight, &palette, window, cx)
            })
            .collect()
    }

    fn row(
        &self,
        ix: usize,
        highlight: Highlight,
        palette: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[ix];
        if let Row::Note { depth, text, .. } = row {
            return div()
                .debug_selector(|| format!("{}:note:{}", self.id, self.name(ix)))
                .h(self.row_height())
                .flex()
                .items_center()
                .pl(px(2. * INSET + MARK + GAP + INDENT * *depth as f32))
                .pr(px(2. * INSET))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .text_color(palette.muted)
                .when(self.is_leaving(ix), |row| row.opacity(0.45))
                .child(text.clone())
                .into_any_element();
        }
        let focused = self.focus.is_focused(window);
        let group = SharedString::from(format!("{}-{ix}", self.id));
        let line = h_flex()
            .h(ROW_HEIGHT)
            .w_full()
            .pr(px(INSET))
            .pl(px(INSET + INDENT * row.depth() as f32))
            .gap(px(GAP));
        let line = match row {
            Row::File { item, under, .. } => {
                let within = under.map_or(0, |under| self.items[under].path.as_bytes().len());
                let open = self.directory(ix).map(|(_, open)| open);
                self.file(line, &self.items[*item], within, open, palette)
            }
            Row::Note { .. } => line,
            Row::Folder {
                label, items, open, ..
            } => line
                .child(
                    div()
                        .w(px(MARK))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(chevron(*open, palette)),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .child(label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .font_features(theme::figures())
                        .text_color(palette.muted)
                        .child(items.len().to_string()),
                ),
        };
        let key = row.key(&self.items);
        let line = line.children(self.button.clone().map(|button| {
            div()
                .flex_none()
                .invisible()
                .group_hover(group.clone(), |style| style.visible())
                .when(focused && self.cursor == Some(ix), |button| {
                    button.visible()
                })
                // Neither the press nor the click is the row's.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new(SharedString::from(format!("act:{}", self.name(ix))))
                        .debug_selector(|| format!("{}:act:{}", self.id, self.name(ix)))
                        .ghost()
                        .xsmall()
                        .tab_stop(false)
                        .icon(button.icon)
                        .tooltip(button.tooltip)
                        .on_click(cx.listener(move |list, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(row) = list.row_of(&key) {
                                let paths = list.paths_in(row);
                                cx.emit(FileListEvent::Act(paths));
                            }
                        })),
                )
        }));
        let below = match (row, &self.below) {
            (Row::File { item, .. }, Some((_, below))) => {
                let width = self.scroll.0.borrow().base_handle.bounds().size.width;
                Some(below(
                    &self.items[*item],
                    width - px(2. * INSET),
                    window,
                    cx,
                ))
            }
            _ => None,
        };
        let tint = self.tint(ix, cx.background_executor().now());
        let is_open = matches!(row, Row::File { item, .. }
            if self.open.as_ref() == Some(&self.items[*item].path));
        self.interactive(
            div()
                .id(SharedString::from(format!("file:{}", self.name(ix))))
                .debug_selector(|| match row {
                    Row::File { item, .. } => {
                        let item = &self.items[*item];
                        format!("status:{}:{}", item.letter, item.path)
                    }
                    _ => format!("folder:{}", self.name(ix)),
                })
                .group(group.clone())
                .h(self.row_height())
                .w_full()
                .px(px(INSET))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .when(self.is_leaving(ix), |row| row.opacity(0.45))
                        .map(|row| match (highlight.here, focused) {
                            (true, true) => row.bg(palette.row_selected),
                            (true, false) => row.bg(palette.row_selected.opacity(0.55)),
                            (false, _) => {
                                row.group_hover(group, |style| style.bg(palette.row_hover))
                            }
                        })
                        .when(!(highlight.here && highlight.above), |row| {
                            row.rounded_t(px(RADIUS))
                        })
                        .when(!(highlight.here && highlight.below), |row| {
                            row.rounded_b(px(RADIUS))
                        })
                        .children(tint.map(|strength| {
                            div()
                                .debug_selector(|| format!("{}:arrived:{}", self.id, self.name(ix)))
                                .absolute()
                                .inset_0()
                                .rounded(px(RADIUS))
                                .bg(palette.accent.opacity(0.2 * strength))
                        }))
                        .when(is_open, |row| {
                            row.child(
                                div()
                                    .debug_selector(|| {
                                        format!("{}:open:{}", self.id, self.name(ix))
                                    })
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(7.))
                                    .bottom(px(7.))
                                    .w(px(2.5))
                                    .rounded_full()
                                    // A highlight says it already.
                                    .when(!highlight.here, |mark| mark.bg(palette.accent)),
                            )
                        })
                        .child(line)
                        .children(below),
                ),
            ix,
            cx,
        )
        .into_any_element()
    }

    /// The row's path, for a `debug_selector`.
    fn name(&self, row: usize) -> String {
        match &self.rows[row] {
            Row::File { item, .. } => self.items[*item].path.to_string(),
            Row::Folder { path, .. } => path.to_string(),
            Row::Note { directory, .. } => self.items[*directory].path.to_string(),
        }
    }

    /// What a row does under the pointer.
    fn interactive(
        &self,
        element: Stateful<Div>,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let key = self.rows[ix].key(&self.items);
        let down = cx.listener({
            let key = key.clone();
            move |list, event: &MouseDownEvent, _, cx| {
                if let Some(row) = list.row_of(&key) {
                    list.mouse_down(row, event, cx);
                }
            }
        });
        let click = cx.listener(move |list, event, _, cx| {
            if let Some(row) = list.row_of(&key) {
                list.click(row, event, cx);
            }
        });
        let element = element.on_any_mouse_down(down).on_click(click);
        let Row::File { item, .. } = &self.rows[ix] else {
            return element;
        };
        let item = self.items[*item].clone();
        let path = item.path.clone();
        element
            .tooltip(move |window, cx| {
                // A right click doesn't take back a tooltip that is on its way, which would then
                // cover the menu.
                let menu_open = |context: &KeyContext| context.contains("PopupMenu");
                if window.context_stack().iter().any(menu_open) {
                    return cx.new(|_| gpui::Empty).into();
                }
                let item = item.clone();
                Tooltip::element(move |_, cx| {
                    div()
                        .child(item.path.to_string())
                        .child(div().text_color(cx.palette().muted).child(item.change()))
                })
                .build(window, cx)
            })
            // The name is in the row, so this waits until the user looks for more.
            .tooltip_show_delay(Duration::from_millis(900))
            .when(self.takes_drops, |element| {
                element.on_drag(
                    Dragged {
                        list: cx.entity(),
                        path,
                    },
                    |dragged, _, _, cx| {
                        let count = dragged.paths(cx).len();
                        cx.new(|_| DragLabel(count))
                    },
                )
            })
    }

    /// A file's line: the letter, then its name, then its folder, from the byte `within` on. The
    /// row of a directory that opens is told whether it is.
    fn file(
        &self,
        line: Div,
        item: &FileItem,
        within: usize,
        open: Option<bool>,
        palette: &Palette,
    ) -> Div {
        let (folder, name) = rows::split(&RepoPath::new(&item.path.as_bytes()[within..]));
        // The folders above it already say where it is.
        let folder = if self.as_tree { String::new() } else { folder };
        let (name_before, folder_before) = match &item.from {
            Some(from) => {
                let (from_folder, from_name) = rows::split(from);
                (
                    (from_name != name).then_some(from_name),
                    (from_folder != rows::split(&item.path).0).then_some(from_folder),
                )
            }
            None => (None, None),
        };
        let place = match folder_before {
            Some(before) => {
                let shown = |folder: String| {
                    if folder.is_empty() {
                        "/".into()
                    } else {
                        folder
                    }
                };
                format!("{} → {}", shown(before), shown(rows::split(&item.path).0))
            }
            None => folder,
        };
        let clipped = || div().min_w_0().overflow_hidden().whitespace_nowrap();
        let mut place = clipped()
            .text_ellipsis_start()
            .text_xs()
            .text_color(palette.muted)
            .child(place);
        // The folder gives up all of its room before the name gives up any.
        place.style().flex_shrink = Some(10_000.);
        line.child(status_mark(
            item.letter,
            letter_color(item.letter, palette),
            palette,
        ))
        .children(open.map(|open| chevron(open, palette)))
        .child(
            h_flex()
                .debug_selector(|| format!("{}:{}", self.id, item.path))
                .flex_1()
                .min_w_0()
                .gap(px(GAP))
                .children(name_before.map(|before| {
                    clipped()
                        .text_ellipsis_middle()
                        .text_color(palette.muted)
                        .child(format!("{before} →"))
                }))
                .child(
                    clipped()
                        .text_ellipsis_middle()
                        .font_weight(FontWeight::MEDIUM)
                        .child(name),
                )
                .child(place),
        )
        .children(self.line_stats(&item.lines, palette))
    }
}

impl FileList {
    /// `+12 −3`, each in a column of its own, or `binary`.
    fn line_stats(&self, lines: &Lines, palette: &Palette) -> Option<Div> {
        let stats = h_flex()
            .flex_none()
            .gap_1()
            .text_xs()
            .font_features(theme::figures());
        // Two thirds of the text's size is more than a digit or a sign takes in either font.
        let column = |chars: usize| {
            div()
                .flex_none()
                .text_right()
                .min_w(rems(0.75 * 0.66 * chars as f32))
        };
        let [widest_added, widest_removed] = self.widest;
        match lines {
            Lines::Unknown => None,
            Lines::Binary => Some(stats.text_color(palette.muted).child("binary")),
            Lines::Counted(LineStats { added, removed }) => Some(
                stats
                    .when(*added > 0, |stats| {
                        stats.child(
                            column(widest_added)
                                .text_color(palette.added)
                                .child(format!("+{added}")),
                        )
                    })
                    .when(widest_removed > 0, |stats| {
                        stats.child(
                            column(widest_removed)
                                .text_color(palette.removed)
                                .when(*removed > 0, |column| column.child(format!("−{removed}"))),
                        )
                    }),
            ),
        }
    }
}

impl Dragged {
    /// Every selected file, or only the dragged one when it isn't among them.
    fn paths(&self, cx: &App) -> Vec<RepoPath> {
        let list = self.list.read(cx);
        if list.selected.contains(&self.path) {
            list.selected().into_iter().map(|item| item.path).collect()
        } else {
            vec![self.path.clone()]
        }
    }
}

/// What follows the pointer while files are dragged.
struct DragLabel(usize);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette();
        div()
            .px_2()
            .py_1()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(palette.border)
            .shadow_md()
            .bg(palette.raised)
            .text_color(palette.text)
            .text_size(px(13.))
            .child(files(self.0))
    }
}

/// `items`, sorted by path, without those that are in a directory among them.
pub fn outermost<'i>(
    items: impl IntoIterator<Item = &'i FileItem>,
) -> impl Iterator<Item = &'i FileItem> {
    let mut around: Option<&FileItem> = None;
    items.into_iter().filter(move |item| {
        let inside = around.is_some_and(|directory| {
            let path = directory.path.as_bytes();
            item.path.as_bytes().starts_with(path)
        });
        if !inside && item.is_directory() {
            around = Some(item);
        }
        !inside
    })
}

/// A rename is two paths to git, and undoing or stashing only one of them leaves half of it.
pub fn with_origins<'i>(files: impl IntoIterator<Item = &'i FileItem>) -> Vec<RepoPath> {
    files
        .into_iter()
        .flat_map(|item| [Some(item.path.clone()), item.from.clone()])
        .flatten()
        .collect()
}

/// `1 file`, `12 files`.
pub fn files(count: usize) -> String {
    match count {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    }
}

/// How many characters the longest `+12` and `−3` of the list have, and none where there is none.
fn widest(items: &[FileItem]) -> [usize; 2] {
    items.iter().fold([0, 0], |[added, removed], item| {
        let Lines::Counted(lines) = item.lines else {
            return [added, removed];
        };
        let chars = |lines: u32| lines.checked_ilog10().map_or(0, |log| log as usize + 2);
        [
            added.max(chars(lines.added)),
            removed.max(chars(lines.removed)),
        ]
    })
}

/// git's letter for a change, on a tile of its colour.
pub fn status_mark(letter: impl ToString, color: Hsla, palette: &Palette) -> Div {
    div()
        .size(px(MARK))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(color.opacity(0.1))
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.legible(color))
        .child(SharedString::from(letter.to_string()))
}

fn chevron(open: bool, palette: &Palette) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .xsmall()
    .flex_none()
    .text_color(palette.muted)
}

fn letter_color(letter: char, palette: &Palette) -> Hsla {
    match letter {
        'A' => palette.added,
        'D' => palette.removed,
        'R' => palette.renamed,
        'U' => palette.conflicted,
        '?' => palette.muted,
        _ => palette.modified,
    }
}

impl Render for FileList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.set_as_tree(Settings::get(cx).files_as_tree);
        let drop = cx.palette().row_selected;
        let this = cx.weak_entity();
        let menu = self.menu.clone();
        div()
            .id(ElementId::from(self.id))
            .debug_selector(|| self.id.to_owned())
            .key_context("FileList")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|list, _: &actions::SelectNext, _, cx| list.step(1, false, cx)))
            .on_action(
                cx.listener(|list, _: &actions::SelectPrevious, _, cx| list.step(-1, false, cx)),
            )
            .size_full()
            .relative()
            .when(self.takes_drops, |list| {
                let id = cx.entity_id();
                list.can_drop(move |dragged, _, _| {
                    dragged
                        .downcast_ref::<Dragged>()
                        .is_some_and(|dragged| dragged.list.entity_id() != id)
                })
                .drag_over::<Dragged>(move |style, _, _, _| style.bg(drop))
                .on_drop(cx.listener(|_, dragged: &Dragged, _, cx| {
                    let paths = dragged.paths(cx);
                    cx.emit(FileListEvent::Dropped(paths));
                }))
            })
            .child(
                uniform_list(
                    "rows",
                    self.rows.len(),
                    cx.processor(|list, range, window, cx| list.rows(range, window, cx)),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .vertical_scrollbar(&self.scroll)
            .context_menu(move |popup, window, cx| {
                let selected = this
                    .upgrade()
                    .map(|list| list.read(cx).selected())
                    .unwrap_or_default();
                match &menu {
                    Some(build) if !selected.is_empty() => build(popup, &selected, window, cx),
                    _ => popup,
                }
            })
    }
}

/// A small button that copies `text`, and shows for a moment that it has.
#[derive(IntoElement)]
pub struct CopyButton {
    id: &'static str,
    tooltip: &'static str,
    text: SharedString,
}

/// How long the button says so.
const COPIED: Duration = Duration::from_millis(1200);

#[derive(Default)]
struct Copied {
    done: bool,
    _over: Option<Task<()>>,
}

impl CopyButton {
    pub fn new(id: &'static str, tooltip: &'static str, text: impl Into<SharedString>) -> Self {
        Self {
            id,
            tooltip,
            text: text.into(),
        }
    }
}

impl RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let copied = window.use_keyed_state(self.id, cx, |_, _| Copied::default());
        let done = copied.read(cx).done;
        let button = Button::new(self.id)
            .debug_selector(move || self.id.to_owned())
            .ghost()
            .xsmall()
            .icon(if done {
                IconName::Check
            } else {
                IconName::Copy
            })
            .tooltip(self.tooltip)
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(self.text.to_string()));
                copied.update(cx, |copied, cx| {
                    copied.done = true;
                    copied._over = Some(cx.spawn(async move |copied, cx| {
                        cx.background_executor().timer(COPIED).await;
                        let _ = copied.update(cx, |copied, cx| {
                            copied.done = false;
                            cx.notify();
                        });
                    }));
                    cx.notify();
                });
            });
        div()
            .when(done, |done| {
                done.debug_selector(move || format!("{}:done", self.id))
            })
            .child(button)
    }
}

/// Switches every file list between a flat list and folders.
pub fn tree_button(id: &'static str, cx: &App) -> Button {
    let as_tree = Settings::get(cx).files_as_tree;
    Button::new(id)
        .debug_selector(move || id.to_owned())
        .ghost()
        .xsmall()
        .icon(IconName::Folder)
        .selected(as_tree)
        .tooltip(if as_tree {
            "Show a flat list"
        } else {
            "Show folders"
        })
        .on_click(|_, _, cx| {
            Settings::update(cx, |settings| {
                settings.files_as_tree = !settings.files_as_tree
            });
        })
}

/// Adds what can be done with files on disk: open, show in the file manager, copy the path.
pub fn path_menu(menu: PopupMenu, workdir: Option<&Path>, files: &[FileItem]) -> PopupMenu {
    let on_disk: Vec<PathBuf> = files
        .iter()
        .filter(|item| item.letter != 'D')
        .filter_map(|item| full_path(workdir?, &item.path))
        .collect();
    let names = |path: &dyn Fn(&FileItem) -> Option<String>| {
        files.iter().filter_map(path).collect::<Vec<_>>().join("\n")
    };
    let relative = names(&|item| Some(item.path.to_string()));
    let full = names(&|item| Some(full_path(workdir?, &item.path)?.display().to_string()));
    let copy = |label: &'static str, text: String| {
        PopupMenuItem::new(label)
            .disabled(text.is_empty())
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
            })
    };
    let reveal = on_disk.first().cloned();
    let few = !on_disk.is_empty() && on_disk.len() <= 10;
    menu.item(
        PopupMenuItem::new("Open")
            .disabled(!few)
            .on_click(move |_, _, cx| {
                for path in &on_disk {
                    crate::open_file::open(path, cx);
                }
            }),
    )
    .item(
        PopupMenuItem::new(if cfg!(target_os = "macos") {
            "Reveal in Finder"
        } else if cfg!(target_os = "windows") {
            "Show in Explorer"
        } else {
            "Show in file manager"
        })
        .disabled(files.len() != 1 || reveal.is_none())
        .on_click(move |_, _, cx| {
            if let Some(path) = &reveal {
                cx.reveal_path(path);
            }
        }),
    )
    .separator()
    .item(copy("Copy path", relative))
    .item(copy("Copy full path", full))
}

/// The file in the worktree, or `None` for a name this system can't have.
pub fn full_path(workdir: &Path, path: &RepoPath) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(workdir.join(std::ffi::OsStr::from_bytes(path.as_bytes())))
    }
    #[cfg(not(unix))]
    {
        // Explorer finds no path with a `/` in it.
        let path = std::str::from_utf8(path.as_bytes()).ok()?;
        Some(workdir.join(path.replace('/', std::path::MAIN_SEPARATOR_STR)))
    }
}
