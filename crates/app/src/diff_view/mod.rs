//! The open file's diff, unified or side by side, with staging by hunk and by line.
//!
//! [`Document`] lays a diff out in rows, [`body`] draws the ones on screen, and this module holds
//! what the user does to them: the current line, what is selected, and what is asked of the
//! Repo service.

pub mod body;
mod document;
pub mod geometry;
mod header;
pub mod keys;
pub mod notes;
mod pictures;
mod placing;
pub mod plain;
mod staging;
pub mod states;
#[cfg(test)]
mod tests;
pub mod text;

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_repo::{DiffAnswer, DiffBody, DiffRequest, DiffSnapshot, DiffSource, FileDiff, Sides};
use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Point, Render, SharedString, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::Scrollbar;

use crate::operations::Operations;
use crate::pulls::notes::Key;
use crate::selection::Selection;
use crate::settings::{DiffLayout, Settings};
use crate::theme::{ActivePalette, Palette};

use body::{Chars, DiffRowsElement, Drawn, Spot};
use document::{At, Document, Options, Side};
use geometry::{Geometry, Metrics, Numbers, Scroll};
use pictures::Pictures;

pub use body::thousands;
use staging::Applying;

/// Lines of context a file opens with, git's own default.
const CONTEXT: u32 = 3;
/// What "more context" goes through. The last is the whole file.
const CONTEXTS: [u32; 6] = [3, 8, 20, 50, 200, WHOLE_FILE];
const WHOLE_FILE: u32 = 1_000_000;
/// How long another file's diff stays while the next one is read. Most take less, and then
/// nothing flashes in between.
const LINGER: Duration = Duration::from_millis(180);
/// A diff with more lines is laid out off the UI thread.
const SMALL: usize = 4000;

pub struct DiffView {
    operations: Operations,
    selection: Entity<Selection>,
    focus: FocusHandle,
    /// What had focus before the diff took it, and gets it back when the diff closes.
    came_from: Option<FocusHandle>,
    /// The settings the view last acted on.
    settings: Settings,

    /// The file that is open, as last asked for.
    open: Option<DiffRequest>,
    /// The newest answer to it, or for a moment the one to the file before.
    shown: Option<Shown>,
    /// The answer has taken long enough to say so.
    slow: bool,
    slow_timer: Option<Task<()>>,
    /// A large diff being laid out.
    layout: Option<Task<()>>,
    /// Counts every layout, so that each is known by its number.
    layouts: u64,

    /// Lines of context to show, and the lines shown beyond it, by number on the new side.
    context: u32,
    revealed: Vec<Range<u32>>,
    /// The user wants the open file's diff however long it is.
    unlimited: bool,

    pictures: Option<Pictures>,
    /// The pictures of the diff shown, on their way.
    decoding: Option<Task<()>>,

    geometry: Geometry,
    metrics: Option<Metrics>,
    scroll: Scroll,
    /// How much wider the longest line is than the view.
    overflow: f64,
    /// Where to scroll to once the rows have been placed.
    goal: Option<Goal>,
    drawn: HashMap<At, Rc<Drawn>>,
    /// The changes as drawn beside the scrollbar: from, to, adds, removes.
    marks: Vec<(f32, f32, bool, bool)>,

    /// The row the keyboard is on.
    cursor: Option<usize>,
    picked: Option<Picked>,
    /// Since when the bar for the lines chosen is up.
    lines_since: Cell<Option<Instant>>,
    chars: Option<Chars>,
    drag: Option<Drag>,
    /// The line whose number the pointer is on.
    hovered: Option<(usize, Side)>,

    applying: Option<Applying>,
    /// What is said of the lines, where there can be a review.
    below: Option<notes::Below>,
    /// It shows whole files for another view, and no diff.
    plain: Option<plain::Plain>,
    _subscriptions: Vec<Subscription>,
}

/// An answer, and what is made of it.
struct Shown {
    request: DiffRequest,
    /// The diff as the Repo service published it.
    diff: Option<Arc<FileDiff>>,
    body: Body,
}

enum Body {
    Rows(Box<DiffRows>),
    /// No lines to show. [`states`] says why.
    State,
    /// git's error.
    Failed(SharedString),
}

struct DiffRows {
    id: u64,
    document: Document,
    numbers: Numbers,
    combined: bool,
}

/// Lines chosen to be staged.
#[derive(Clone, Debug, Default)]
struct Picked {
    lines: BTreeSet<At>,
    /// What was chosen before the range now being drawn out.
    kept: BTreeSet<At>,
    /// Where that range starts, and its other end.
    anchor: usize,
    lead: usize,
    /// Only the lines of one side, in a split view.
    side: Option<Side>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    Lines,
    Text,
    /// Lines to comment on.
    Note,
}

/// What a press takes: more with each click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Char,
    Word,
    Line,
}

/// Where the view should be scrolled to.
#[derive(Clone, Debug, PartialEq)]
enum Goal {
    Top,
    /// This row stays this far below the top of the view.
    Hold {
        row: usize,
        y: f64,
    },
    /// These rows are to be seen, with as little movement as possible.
    Reveal(Range<usize>),
    /// The same, and if that isn't far, it glides there so that the eye keeps its place.
    GlideTo(Range<usize>),
    /// This card is to be seen: with its line and gliding if `whole`, and otherwise with as little
    /// movement as possible.
    Card {
        key: Key,
        whole: bool,
    },
}

impl DiffView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_in(&selection, window, |view, _, window, cx| {
                view.file_changed(window, cx);
            }),
            cx.observe_global::<Settings>(|view, cx| view.settings_changed(cx)),
            cx.observe_global::<Palette>(|view, cx| {
                view.drawn.clear();
                cx.notify();
            }),
        ];
        Self::empty(operations, selection, subscriptions, cx)
    }

    fn empty(
        operations: Operations,
        selection: Entity<Selection>,
        subscriptions: Vec<Subscription>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            operations,
            selection,
            focus: cx.focus_handle(),
            came_from: None,
            settings: Settings::get(cx).clone(),
            open: None,
            shown: None,
            slow: false,
            slow_timer: None,
            layout: None,
            layouts: 0,
            context: CONTEXT,
            revealed: Vec::new(),
            unlimited: false,
            pictures: None,
            decoding: None,
            geometry: Geometry::default(),
            metrics: None,
            scroll: Scroll::default(),
            overflow: 0.,
            goal: None,
            drawn: HashMap::new(),
            marks: Vec::new(),
            cursor: None,
            picked: None,
            lines_since: Cell::new(None),
            chars: None,
            drag: None,
            hovered: None,
            applying: None,
            below: None,
            plain: None,
            _subscriptions: subscriptions,
        }
    }

    /// The window opened another file, asked for the same one differently, or closed it.
    fn file_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.selection.read(cx).file().cloned();
        if file == self.open {
            return;
        }
        let same_file = match (&file, &self.open) {
            (Some(new), Some(old)) => is_same_file(old, new),
            _ => false,
        };
        self.open = file;
        // Opened again from its list, with as little around the changes as a file opens with.
        if let Some(open) = self
            .open
            .as_ref()
            .filter(|open| open.context < self.context)
        {
            self.context = open.context;
            self.revealed.clear();
        }
        if self.open.is_none() {
            self.shown = None;
            self.decoding = None;
            self.set_pictures(None, cx);
            self.reset();
            self.drawn = HashMap::new();
            self.slow_timer = None;
            self.look_for_notes(cx);
            if self.focus.contains_focused(window, cx)
                && let Some(before) = self.came_from.take()
            {
                window.focus(&before, cx);
            }
        } else if !same_file {
            self.reset();
            self.set_pictures(None, cx);
            self.slow = false;
            self.slow_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LINGER).await;
                let _ = this.update(cx, |view, cx| {
                    view.slow = true;
                    cx.notify();
                });
            }));
        } else if let (Some(open), Some(below)) = (&self.open, &self.below)
            && open.context < below.context
        {
            // Opened again while the lines somebody spoke of were on their way.
            self.ask(cx);
        }
        cx.notify();
    }

    /// Forgets everything that was about the file open before.
    fn reset(&mut self) {
        self.context = self.open.as_ref().map_or(CONTEXT, |open| open.context);
        self.unlimited = false;
        self.revealed.clear();
        self.picked = None;
        self.chars = None;
        self.drag = None;
        self.cursor = None;
        self.hovered = None;
        self.applying = None;
        self.forget_notes();
    }

    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let settings = Settings::get(cx).clone();
        let before = std::mem::replace(&mut self.settings, settings);
        if before.diff_layout != self.settings.diff_layout {
            self.lay_out_again(cx);
        }
        if before.ignore_whitespace != self.settings.ignore_whitespace {
            self.ask(cx);
        }
        cx.notify();
    }

    /// Asks for the open file's diff as the settings and the context now want it.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let mut request = open.clone();
        request.ignore_whitespace = self.settings.ignore_whitespace;
        request.context = request.context.max(self.context);
        request.unlimited = self.unlimited;
        if self.revealed.is_empty() {
            request.context = self.context;
        }
        // Whatever somebody said something of is in it.
        let noted = self.below.as_ref().map_or(0, |below| below.context);
        request.context = request.context.max(noted);
        self.selection
            .update(cx, |selection, cx| selection.request(request, cx));
    }

    /// Whether what is on screen is the open file, and not what was open before it.
    fn is_current(&self) -> bool {
        match (&self.shown, &self.open) {
            (Some(shown), Some(open)) => is_same_file(&shown.request, open),
            _ => false,
        }
    }

    pub fn set_diff(&mut self, snapshot: Arc<DiffSnapshot>, cx: &mut Context<Self>) {
        self.answered(&snapshot.result, cx);
    }

    /// What it is asked for and what it shows, for a test's failure.
    #[cfg(test)]
    pub fn summary(&self) -> String {
        let shown = self.shown.as_ref();
        let counts = self.document().map(|d| (d.added, d.removed));
        format!(
            "wants {:?}, shows {:?} with (added, removed) {counts:?}, applying {}, selected {:?}",
            self.open,
            shown.map(|shown| &shown.request),
            self.applying.is_some(),
            self.cursor,
        )
    }

    fn answered(&mut self, result: &Result<DiffAnswer, String>, cx: &mut Context<Self>) {
        let Some(open) = self.open.clone() else {
            return;
        };
        match result {
            // An answer to a file, or to settings, the user has left.
            Ok(answer) if answer.request != open => {}
            Ok(answer) => self.set_answer(answer, cx),
            Err(error) => {
                self.show(open, None, Body::Failed(error.clone().into()), cx);
            }
        }
    }

    fn set_answer(&mut self, answer: &DiffAnswer, cx: &mut Context<Self>) {
        // The same lines again, now with their colours, or because something else changed. What
        // the user selected and where they are stays as it is.
        if self.same_lines(answer) {
            let shown = self.shown.as_mut();
            if let (Some(shown), Some(diff)) = (shown, &answer.diff) {
                shown.request = answer.request.clone();
                shown.diff = Some(diff.clone());
                if let Body::Rows(rows) = &mut shown.body
                    && !rows.combined
                {
                    rows.document.diff = diff.clone();
                }
            }
            self.drawn.clear();
            cx.notify();
            return;
        }
        let request = answer.request.clone();
        let Some(diff) = answer.diff.clone() else {
            self.show(request, None, Body::State, cx);
            return;
        };
        let (own, combined) = match &diff.body {
            DiffBody::Text(_) if !states::is_submodule(&diff) => (diff.clone(), false),
            DiffBody::Combined { text } if !text.is_empty() => {
                (Arc::new(document::from_combined(&diff, text)), true)
            }
            _ => {
                self.show(request, Some(diff), Body::State, cx);
                self.show_pictures(answer.picture.clone(), cx);
                return;
            }
        };
        let numbers = if diff.old_path.is_none() || diff.new_path.is_none() || combined {
            Numbers::One
        } else {
            Numbers::Both
        };
        self.look_for_notes(cx);
        let options = self.options(&request);
        let lines: usize = document::text_of(&own)
            .hunks
            .iter()
            .map(|h| h.lines.len())
            .sum();
        self.layouts += 1;
        let id = self.layouts;
        let rows = move |document| {
            Body::Rows(Box::new(DiffRows {
                id,
                document,
                numbers,
                combined,
            }))
        };
        if lines <= SMALL {
            let document = Document::new(own, options);
            self.show(request, Some(diff), rows(document), cx);
            return;
        }
        let document = cx.background_spawn(async move { Document::new(own, options) });
        self.layout = Some(cx.spawn(async move |this, cx| {
            let document = document.await;
            let _ = this.update(cx, |view, cx| {
                if view.layouts == id && view.open.as_ref() == Some(&request) {
                    view.show(request, Some(diff), rows(document), cx);
                }
            });
        }));
    }

    /// Shows the two sides of a changed picture once they are decoded.
    fn show_pictures(&mut self, sides: Option<Sides>, cx: &mut Context<Self>) {
        let Some(sides) = sides else {
            self.set_pictures(None, cx);
            return;
        };
        let decoded = cx.background_spawn(async move { Pictures::decode(&sides) });
        // Dropped, and so forgotten, when another answer is shown first.
        self.decoding = Some(cx.spawn(async move |this, cx| {
            let pictures = decoded.await;
            let _ = this.update(cx, |view, cx| {
                view.decoding = None;
                view.set_pictures(pictures, cx);
            });
        }));
    }

    fn same_lines(&self, answer: &DiffAnswer) -> bool {
        let Some(shown) = &self.shown else {
            return false;
        };
        let (Some(old), Some(new)) = (&shown.diff, &answer.diff) else {
            return false;
        };
        shown.request == answer.request
            && matches!(shown.body, Body::Rows(_))
            && (&old.old_path, &old.new_path) == (&new.old_path, &new.new_path)
            && (&old.old_mode, &old.new_mode) == (&new.old_mode, &new.new_mode)
            && match (&old.body, &new.body) {
                (DiffBody::Text(old), DiffBody::Text(new)) => old.hunks == new.hunks,
                (old, new) => old == new,
            }
    }

    fn options(&self, request: &DiffRequest) -> Options {
        Options {
            split: self.settings.diff_layout == DiffLayout::SideBySide,
            context: self.context,
            asked: request.context,
            revealed: self.revealed.clone(),
            noted: self
                .below
                .as_ref()
                .map_or(Vec::new(), |below| below.shown.clone()),
        }
    }

    /// Lays the shown diff out by the options as they are now.
    fn lay_out_again(&mut self, cx: &mut Context<Self>) {
        let Some(Shown {
            request,
            diff: Some(diff),
            body: Body::Rows(_),
        }) = &self.shown
        else {
            return;
        };
        let answer = DiffAnswer {
            request: request.clone(),
            diff: Some(diff.clone()),
            picture: None,
        };
        let own = document::text_of(diff);
        // Large ones take the same way as a new diff, and the old layout stays until then.
        let lines: usize = own.hunks.iter().map(|hunk| hunk.lines.len()).sum();
        if lines > SMALL {
            if let Some(shown) = &mut self.shown {
                shown.diff = None;
            }
            self.set_answer(&answer, cx);
            return;
        }
        let options = self.options(&answer.request);
        let Some(Shown {
            body: Body::Rows(rows),
            ..
        }) = &self.shown
        else {
            return;
        };
        let (numbers, combined) = (rows.numbers, rows.combined);
        let document = Document::new(rows.document.diff.clone(), options);
        self.layouts += 1;
        let body = Body::Rows(Box::new(DiffRows {
            id: self.layouts,
            document,
            numbers,
            combined,
        }));
        self.show(answer.request, answer.diff, body, cx);
    }

    /// Puts a new body on screen, at the place in the file the last one was at.
    fn show(
        &mut self,
        request: DiffRequest,
        diff: Option<Arc<FileDiff>>,
        body: Body,
        cx: &mut Context<Self>,
    ) {
        let below = self.below.as_mut();
        let from_top = below.is_some_and(|below| std::mem::take(&mut below.from_top));
        let from_top = from_top && self.scroll.y() == 0.;
        let place = (self.is_current() && !from_top).then(|| self.place());
        let place = place.flatten();
        let applied = self.applying.take();
        self.layout = None;
        self.decoding = None;
        self.shown = Some(Shown {
            request,
            diff,
            body,
        });
        self.drawn.clear();
        self.marks.clear();
        self.picked = None;
        self.chars = None;
        self.drag = None;
        self.hovered = None;
        self.cursor = None;
        self.goal = Some(Goal::Top);
        if let Some(document) = self.document() {
            let first = document.changes.first().map(|change| change.rows.start);
            let find = |side, number, changed| document.row_at(side, number, changed);
            let (cursor, goal) = match (applied, place) {
                // On to what comes after the lines just staged, where they were.
                (Some(applied), _) => {
                    let row = find(applied.side, applied.number, true);
                    (row, row.map(|row| Goal::Hold { row, y: applied.y }))
                }
                (None, Some(place)) => {
                    let row = find(place.side, place.number, false);
                    let cursor = place
                        .cursor
                        .and_then(|n| find(place.side, n, place.on_change));
                    (cursor, row.map(|row| Goal::Hold { row, y: place.y }))
                }
                (None, None) => (first, None),
            };
            self.cursor = cursor.or(first);
            self.goal = Some(goal.unwrap_or(Goal::Top));
        } else {
            self.look_for_notes(cx);
        }
        self.drop_picked_lines();
        self.place_notes(cx);
        cx.notify();
    }

    fn document(&self) -> Option<&Document> {
        match &self.shown.as_ref()?.body {
            Body::Rows(rows) => Some(&rows.document),
            _ => None,
        }
    }

    fn numbers(&self) -> Numbers {
        match self.shown.as_ref().map(|shown| &shown.body) {
            Some(Body::Rows(rows)) => rows.numbers,
            _ => Numbers::Both,
        }
    }

    fn is_combined(&self) -> bool {
        matches!(
            self.shown.as_ref().map(|shown| &shown.body),
            Some(Body::Rows(rows)) if rows.combined
        )
    }

    /// Where the view is in the file, to find it again in another diff of it.
    fn place(&self) -> Option<Place> {
        let document = self.document()?;
        if !self.geometry.is_ready() {
            return None;
        }
        let y = self.scroll.y();
        let side = self.steady_side();
        let first = self.geometry.row_at(y)?;
        let row = (first..document.rows.len())
            .find(|&row| document.rows[row].lines().next().is_some())?;
        let changed = |row: usize| document.rows[row].lines().any(|at| document.is_change(at));
        Some(Place {
            side,
            number: document.number_of(side, row)?,
            y: self.geometry.top(row) - y,
            cursor: self.cursor.and_then(|row| document.number_of(side, row)),
            on_change: self.cursor.is_some_and(changed),
        })
    }

    /// The side whose line numbers staging doesn't change: the working tree while staging out of
    /// it, and HEAD while unstaging.
    fn steady_side(&self) -> Side {
        match self.shown.as_ref().map(|shown| &shown.request.source) {
            Some(DiffSource::Staged) => Side::Old,
            _ => Side::New,
        }
    }

    /// Brings the current line along when the user scrolls away from it, so that a key never acts
    /// on something out of sight.
    fn keep_cursor_in_view(&mut self) {
        let (Some(cursor), Some(document)) = (self.cursor, self.document()) else {
            return;
        };
        // On the way to the current line it is still out of sight.
        let on_its_way = self.goal.is_some() || self.scroll.is_gliding();
        if on_its_way || !self.geometry.is_ready() || cursor >= document.rows.len() {
            return;
        }
        let (y, height) = (self.scroll.y(), self.scroll.height());
        let (top, bottom) = (self.geometry.top(cursor), self.geometry.line_end(cursor));
        let rows = self.geometry.visible(y, height);
        let has_line = |row: &usize| document.rows[*row].lines().next().is_some();
        let found = if bottom <= y {
            rows.clone()
                .find(|row| has_line(row) && self.geometry.top(*row) >= y)
        } else if top >= y + height {
            let whole = |row: &usize| self.geometry.line_end(*row) <= y + height;
            rows.clone().rev().find(|row| has_line(row) && whole(row))
        } else {
            return;
        };
        self.cursor = found
            .or_else(|| rows.clone().find(has_line))
            .or(self.cursor);
    }

    // What the keyboard does.

    /// Moves the current line to the next row there is one on, `by` rows away.
    fn move_cursor(&mut self, by: isize, select: bool, cx: &mut Context<Self>) {
        let Some(document) = self.document() else {
            return;
        };
        let rows = &document.rows;
        let has_line = |row: &usize| rows[*row].lines().next().is_some();
        let from = self.cursor.or_else(|| self.top_row()).unwrap_or(0);
        let to = from
            .saturating_add_signed(by)
            .min(rows.len().saturating_sub(1));
        let found = if by < 0 {
            (0..=to)
                .rev()
                .find(has_line)
                .or_else(|| (to..rows.len()).find(has_line))
        } else {
            (to..rows.len())
                .find(has_line)
                .or_else(|| (0..to).rev().find(has_line))
        };
        let Some(row) = found else {
            return;
        };
        self.leave_card(cx);
        match (select, self.in_review()) {
            (true, true) => self.pick_lines_to(from, row),
            (true, false) => self.pick_to(from, row),
            (false, _) => {
                self.drop_picked_lines();
            }
        }
        self.cursor = Some(row);
        self.goal = Some(Goal::Reveal(row..row + 1));
        cx.notify();
    }

    fn top_row(&self) -> Option<usize> {
        self.geometry
            .is_ready()
            .then(|| self.geometry.row_at(self.scroll.y()))
            .flatten()
    }

    /// The change the current line is in, or the last one above it.
    fn current_change(&self) -> Option<usize> {
        let changes = &self.document()?.changes;
        let row = self.cursor?;
        changes
            .partition_point(|change| change.rows.start <= row)
            .checked_sub(1)
    }

    fn go_to_change(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(document) = self.document() else {
            return;
        };
        let row = self.cursor.or_else(|| self.top_row()).unwrap_or(0);
        let changes = &document.changes;
        let found = if next {
            changes.iter().find(|change| change.rows.start > row)
        } else {
            changes.iter().rev().find(|change| change.rows.start < row)
        };
        let Some(rows) = found.map(|change| change.rows.clone()) else {
            return;
        };
        self.leave_card(cx);
        self.cursor = Some(rows.start);
        self.goal = Some(Goal::GlideTo(rows));
        cx.notify();
    }

    fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let line = self
            .metrics
            .as_ref()
            .map_or(20., |m| f64::from(f32::from(m.line)));
        let by = (self.scroll.height() - 2. * line).max(line);
        let rows = (by / line) as isize;
        self.scroll.by(0., if down { by } else { -by });
        self.move_cursor(if down { rows } else { -rows }, false, cx);
    }

    fn go_to_end(&mut self, last: bool, cx: &mut Context<Self>) {
        let rows = self.document().map_or(0, |document| document.rows.len()) as isize;
        self.move_cursor(if last { rows } else { -rows }, false, cx);
        if !last {
            self.goal = Some(Goal::Top);
        }
    }

    fn scroll_sideways(&mut self, by: f64, cx: &mut Context<Self>) {
        let char = self
            .metrics
            .as_ref()
            .map_or(8., |m| f64::from(f32::from(m.char)));
        if self.scroll.by(by * 4. * char, 0.) {
            cx.notify();
        }
    }

    // Context.

    fn change_context(&mut self, more: bool, cx: &mut Context<Self>) {
        let next = if more {
            CONTEXTS.into_iter().find(|context| *context > self.context)
        } else {
            CONTEXTS
                .into_iter()
                .rev()
                .find(|context| *context < self.context)
        };
        if let Some(next) = next {
            self.context = next;
            self.revealed.clear();
            self.ask_or_fold(cx);
        }
    }

    /// Shows these lines that were left out, by number on the new side.
    fn reveal(&mut self, lines: Range<u32>, context: u32, cx: &mut Context<Self>) {
        self.revealed.push(lines);
        if let Some(open) = &self.open {
            let mut request = open.clone();
            request.context = request.context.max(context);
            if &request != open {
                self.selection
                    .update(cx, |selection, cx| selection.request(request, cx));
                return;
            }
        }
        self.lay_out_again(cx);
    }

    fn ask_or_fold(&mut self, cx: &mut Context<Self>) {
        self.ask(cx);
        cx.notify();
    }

    // Settings.

    fn toggle_layout(&mut self, cx: &mut Context<Self>) {
        Settings::update(cx, |settings| {
            settings.diff_layout = match settings.diff_layout {
                DiffLayout::Unified => DiffLayout::SideBySide,
                DiffLayout::SideBySide => DiffLayout::Unified,
            };
        });
    }

    fn toggle_whitespace(&mut self, cx: &mut Context<Self>) {
        Settings::update(cx, |s| s.ignore_whitespace = !s.ignore_whitespace);
    }

    fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        Settings::update(cx, |settings| settings.wrap_lines = !settings.wrap_lines);
    }

    // The pointer.

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.take_focus(window, cx);
        let Some(hit) = self.hit(event.position, window, cx) else {
            return;
        };
        let has_line = |document: &Document| document.rows[hit.row].lines().next().is_some();
        if hit.below || !self.document().is_some_and(has_line) {
            return;
        }
        self.leave_card(cx);
        let from = self.cursor.unwrap_or(hit.row);
        self.cursor = Some(hit.row);
        self.drop_picked_lines();
        if hit.gutter && self.in_review() {
            self.press_number(hit, from, event);
        } else if hit.gutter {
            self.chars = None;
            if self.staging().is_none() {
                self.picked = None;
            } else if event.modifiers.shift {
                self.pick_to(from, hit.row);
            } else {
                let side = (self.geometry.split && event.modifiers.alt).then_some(hit.side);
                self.pick(hit.row, side, event.modifiers.secondary(cx));
            }
            self.drag = Some(Drag::Lines);
        } else {
            self.picked = None;
            let unit = match event.click_count {
                1 => Unit::Char,
                2 => Unit::Word,
                _ => Unit::Line,
            };
            let range = self.spots(hit.row, hit.side, hit.offset, unit, cx);
            match &mut self.chars {
                Some(chars) if event.modifiers.shift && chars.side == hit.side => {
                    chars.extend(range);
                }
                _ => self.chars = Some(Chars::new(hit.side, unit, range)),
            }
            self.drag = Some(Drag::Text);
        }
        cx.notify();
    }

    /// A right click is about what is selected, or else about the line it is on.
    fn right_down(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.take_focus(window, cx);
        let Some(row) = self.hit(position, window, cx).map(|hit| hit.row) else {
            return;
        };
        let Some(document) = self.document() else {
            return;
        };
        let own: Vec<At> = document.rows[row].lines().collect();
        let picked = self.picked.as_ref();
        let picked = picked.is_some_and(|picked| own.iter().any(|at| picked.lines.contains(at)));
        let marked = self
            .chars
            .as_ref()
            .is_some_and(|chars| chars.on(row).is_some());
        if !picked && !marked && !own.is_empty() {
            self.picked = None;
            self.chars = None;
            self.cursor = Some(row);
        }
        cx.notify();
    }

    fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.contains_focused(window, cx) {
            self.came_from = window.focused(cx);
            window.focus(&self.focus, cx);
        }
    }

    fn mouse_moved(
        &mut self,
        event: &MouseMoveEvent,
        inside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_some() {
            if event.dragging() {
                self.drag_to(event.position, window, cx);
            } else {
                // The button was let go where the window couldn't see it.
                self.mouse_up(window, cx);
            }
            return;
        }
        let hovered = inside
            .then(|| self.hit(event.position, window, cx))
            .flatten()
            // Wherever the pointer is on a line, it can be commented on.
            .filter(|hit| hit.gutter || (!hit.below && self.in_review()))
            .map(|hit| (hit.row, hit.side));
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn drag_to(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.scroll.viewport();
        // Past the edge, the view follows, faster the further out.
        let past = if position.y < bounds.top() {
            position.y - bounds.top()
        } else if position.y > bounds.bottom() {
            position.y - bounds.bottom()
        } else {
            px(0.)
        };
        if past != px(0.) && self.scroll.by(0., f64::from(f32::from(past)) / 4.) {
            let view = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = view.update(cx, |view, cx| {
                    if view.drag.is_some() {
                        view.drag_to(window.mouse_position(), window, cx);
                    }
                });
            });
        }
        let clamped = Point {
            x: position.x,
            y: position.y.clamp(bounds.top(), bounds.bottom() - px(1.)),
        };
        let Some(hit) = self.hit(clamped, window, cx) else {
            return;
        };
        match self.drag {
            Some(Drag::Lines) => {
                if let Some(picked) = &self.picked {
                    let anchor = picked.anchor;
                    self.pick_to(anchor, hit.row);
                    self.cursor = Some(hit.row);
                }
            }
            Some(Drag::Text) => {
                let Some((side, unit)) = self.chars.as_ref().map(|c| (c.side, c.unit)) else {
                    return;
                };
                // The other side's text isn't part of it: the pointer there is past the end.
                let offset = if !self.geometry.split || hit.side == side {
                    hit.offset
                } else if side == Side::Old {
                    usize::MAX
                } else {
                    0
                };
                let range = self.spots(hit.row, side, offset, unit, cx);
                if let Some(chars) = &mut self.chars {
                    chars.extend(range);
                }
                self.cursor = Some(hit.row);
            }
            Some(Drag::Note) => {
                self.pick_lines_to(hit.row, hit.row);
                self.cursor = Some(hit.row);
            }
            None => {}
        }
        cx.notify();
    }

    fn mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let drag = self.drag.take();
        if drag == Some(Drag::Note) {
            self.comment(window, cx);
        }
        if drag.is_some() {
            if self.chars.as_ref().is_some_and(Chars::is_empty) {
                self.chars = None;
            }
            cx.notify();
        }
    }

    /// What a press at `offset` of a line takes.
    fn spots(
        &mut self,
        row: usize,
        side: Side,
        offset: usize,
        unit: Unit,
        cx: &App,
    ) -> (Spot, Spot) {
        let spot = |offset| Spot { row, offset };
        if unit == Unit::Line {
            return (spot(0), spot(usize::MAX));
        }
        let palette = cx.palette().clone();
        let at = self
            .document()
            .and_then(|document| document.rows[row].on(side));
        let drawn = at.and_then(|at| self.drawn(at, &palette));
        let Some(drawn) = drawn else {
            return (spot(0), spot(0));
        };
        let offset = offset.min(drawn.display.text.len());
        match unit {
            Unit::Word => {
                let word = text::word(&drawn.display.text, offset);
                (spot(word.start), spot(word.end))
            }
            _ => (spot(offset), spot(offset)),
        }
    }

    // Copying.

    /// The selected text, the chosen lines, or the current one, without the diff's marks.
    fn selected_text(&self) -> Option<String> {
        let document = self.document()?;
        let whole = |at: At| text::body(&document.line(at).content).to_vec();
        let mut lines: Vec<Vec<u8>> = Vec::new();
        if let Some(chars) = &self.chars {
            let rows = document.rows.iter().enumerate().take(chars.end.row + 1);
            for (index, row) in rows.skip(chars.start.row) {
                let (Some(at), Some(range)) = (row.on(chars.side), chars.on(index)) else {
                    continue;
                };
                let content = whole(at);
                let shown = text::Display::new(&content);
                let byte = |offset: usize| {
                    if offset >= shown.text.len() {
                        content.len()
                    } else {
                        shown.byte(offset)
                    }
                };
                lines.push(content[byte(range.start)..byte(range.end)].to_vec());
            }
            if chars.end.offset == usize::MAX {
                lines.push(Vec::new());
            }
        } else if let Some(picked) = self.picked.as_ref().filter(|p| !p.lines.is_empty()) {
            lines.extend(picked.lines.iter().map(|at| whole(*at)));
            lines.push(Vec::new());
        } else {
            lines.extend(document.rows[self.cursor?].lines().map(whole));
            lines.push(Vec::new());
        }
        Some(String::from_utf8_lossy(&lines.join(&b"\n"[..])).into_owned())
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let Some(document) = self.document() else {
            return;
        };
        let last = document.rows.len().saturating_sub(1);
        let side = self.chars.as_ref().map_or(Side::New, |chars| chars.side);
        let spot = |row, offset| Spot { row, offset };
        self.picked = None;
        let all = (spot(0, 0), spot(last, usize::MAX));
        self.chars = Some(Chars::new(side, Unit::Line, all));
        cx.notify();
    }

    /// Escape first gives up what is selected, and only then closes the file.
    fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        let had = self
            .picked
            .take()
            .is_some_and(|picked| !picked.lines.is_empty());
        let had = self.chars.take().is_some() || had;
        let had = self.drop_picked_lines() || had;
        let had = self.leave_card(cx) || had;
        if had {
            cx.notify();
        }
        had
    }
}

/// What a view with no diff has in place of a question.
fn no_request() -> DiffRequest {
    DiffRequest {
        source: DiffSource::Untracked,
        path: cairn_repo::RepoPath::new(""),
        from: None,
        context: 0,
        ignore_whitespace: false,
        unlimited: false,
    }
}

/// Whether two requests are about the same file and the same sides of it. An untracked file is the
/// same one once some of it is staged.
fn is_same_file(before: &DiffRequest, now: &DiffRequest) -> bool {
    let staged = before.source == DiffSource::Untracked && now.source == DiffSource::Unstaged;
    before.path == now.path && (before.source == now.source || staged)
}

/// See [`DiffView::place`].
struct Place {
    side: Side,
    number: u32,
    y: f64,
    cursor: Option<u32>,
    on_change: bool,
}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_cursor_in_view();
        let palette = cx.palette().clone();
        let header = (self.plain.is_none()).then(|| self.header(cx).into_any_element());
        let conflict = self.conflict(cx);
        let elsewhere = self.notes_strip(window, cx);
        let content = match self.state(window, cx) {
            Some(state) => state,
            None => div()
                .relative()
                .size_full()
                .child(DiffRowsElement::new(cx.entity()))
                .child(Scrollbar::vertical(&self.scroll).id("diff-scroll"))
                .child(Scrollbar::horizontal(&self.scroll).id("diff-scroll-x"))
                .context_menu({
                    let view = cx.entity();
                    move |menu, window, cx| {
                        let (menu, own) = {
                            let view = view.read(cx);
                            let own = view.plain.as_ref().zip(view.cursor);
                            let own = own.map(|(plain, line)| (plain.menu.clone(), line));
                            (view.menu(menu, cx), own)
                        };
                        match own {
                            Some((add, line)) => add(menu, line, window, cx),
                            None => menu,
                        }
                    }
                })
                .into_any_element(),
        };
        macro_rules! on {
            ($root:expr, $($action:ident => |$view:ident, $window:ident, $cx:ident| $do:expr),* $(,)?) => {
                $root$(.on_action(cx.listener(
                    |$view: &mut Self, _: &keys::$action, $window, $cx| $do,
                )))*
            };
        }
        let root = div()
            .id("diff")
            .debug_selector(|| "diff".to_owned())
            .key_context(
                self.plain
                    .as_ref()
                    .map_or(keys::CONTEXT, |plain| plain.context),
            )
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &crate::actions::CloseFile, _, cx| {
                if !view.escape(cx) {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|view, _: &crate::actions::ToggleDiffLayout, _, cx| {
                    view.toggle_layout(cx);
                }),
            )
            .on_action(
                cx.listener(|view, _: &crate::actions::ToggleWhitespace, _, cx| {
                    // Not a diff's to ignore: the view around it has its own way.
                    if view.plain.is_some() {
                        cx.propagate();
                    } else {
                        view.toggle_whitespace(cx);
                    }
                }),
            );
        on!(root,
            LineDown => |view, _w, cx| view.move_cursor(1, false, cx),
            LineUp => |view, _w, cx| view.move_cursor(-1, false, cx),
            SelectDown => |view, _w, cx| view.move_cursor(1, true, cx),
            SelectUp => |view, _w, cx| view.move_cursor(-1, true, cx),
            ToggleLine => |view, _w, cx| view.toggle_line(cx),
            Comment => |view, window, cx| view.comment(window, cx),
            NextThread => |view, _w, cx| view.go_to_thread(true, cx),
            PreviousThread => |view, _w, cx| view.go_to_thread(false, cx),
            ResolveThread => |view, _w, cx| view.resolve_thread(cx),
            NextChange => |view, _w, cx| view.go_to_change(true, cx),
            PreviousChange => |view, _w, cx| view.go_to_change(false, cx),
            PageDown => |view, _w, cx| view.page(true, cx),
            PageUp => |view, _w, cx| view.page(false, cx),
            FirstLine => |view, _w, cx| view.go_to_end(false, cx),
            LastLine => |view, _w, cx| view.go_to_end(true, cx),
            ScrollLeft => |view, _w, cx| view.scroll_sideways(-1., cx),
            ScrollRight => |view, _w, cx| view.scroll_sideways(1., cx),
            StageSelection => |view, window, cx| view.act(staging::Act::Stage, window, cx),
            UnstageSelection => |view, window, cx| view.act(staging::Act::Unstage, window, cx),
            DiscardSelection => |view, window, cx| view.act(staging::Act::Discard, window, cx),
            MoveSelection => |view, window, cx| if !view.answer(window, cx) {
                view.act_first(window, cx);
            },
            CopySelection => |view, _w, cx| view.copy(cx),
            SelectAllText => |view, _w, cx| view.select_all(cx),
            MoreContext => |view, _w, cx| view.change_context(true, cx),
            LessContext => |view, _w, cx| view.change_context(false, cx),
            ToggleWrap => |view, _w, cx| view.toggle_wrap(cx),
            OpenInEditor => |view, window, cx| view.open_in_editor(window, cx),
        )
        .size_full()
        .flex()
        .flex_col()
        .bg(palette.background)
        .children(header)
        .children(conflict)
        .children(elsewhere)
        .child(div().flex_1().min_h_0().child(content))
    }
}
