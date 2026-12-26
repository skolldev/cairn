//! What is said of a diff's lines while it is part of a review: where the cards of
//! [`Notes`] go, and choosing the lines a new one is about.
//!
//! A card is no row. It is in [room](super::geometry::Geometry::make_room) that belongs to the row
//! above it, so that the keys, a selection and everything else that goes from row to row passes over
//! it. Only the cards on screen are laid out, and that is when their real height is known. When one
//! turns out higher or lower, the first row on screen stays where it is.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use cairn_forge::{Anchor, LineSide, Lines};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Entity, IntoElement, MouseDownEvent,
    ParentElement, Pixels, SharedString, Styled, Window, div, point, prelude::*, px, size,
};
use gpui_component::notification::Notification;
use gpui_component::{Icon, WindowExt as _};

use super::body::Hit;
use super::document::{Document, Row, Side};
use super::{DiffView, Drag, Goal, text};
use crate::icons::IconName;
use crate::pulls::notes::{Key, Notes, Wanted};
use crate::theme::ActivePalette;

/// The widest a card gets: longer lines are hard to read.
pub const WIDEST: f32 = 760.;
/// A side at least this wide has its cards to itself. A narrower one lets them have both.
const COLUMN: f32 = 440.;
/// Above and below each card.
const GAP: f32 = 6.;
/// The button that comments on a line.
const ADD: f32 = 18.;
/// Lines shown around one that somebody said something of.
const AROUND: u32 = 3;

pub(super) struct Below {
    notes: Entity<Notes>,
    /// The open file is one of a review's.
    in_review: bool,
    /// The cards on lines, from the top.
    cards: Vec<Card>,
    /// What the cards were placed for: the layout, and what there was to place.
    placed: Option<(u64, Vec<crate::pulls::notes::Note>)>,
    /// The heights cards had when they were last on screen.
    heights: HashMap<Key, f64>,
    /// Those that were on screen in the last frame.
    seen: Vec<Key>,
    /// Lines being chosen: the row where that began and the one it is at, on this side.
    picking: Option<(usize, usize, Side)>,
    /// More lines were asked for before the user had scrolled: the diff still begins at its top.
    pub from_top: bool,
    /// The context git has to print for every line that was spoken of.
    pub context: u32,
    /// Those lines, with some around them.
    pub shown: Vec<(Side, Range<u32>)>,
}

struct Card {
    key: Key,
    row: usize,
    side: Side,
    height: f64,
}

/// The cards laid out in one frame, by their place in [`Below::cards`].
pub(super) type LaidOut = HashMap<usize, AnyElement>;

fn side_of(side: LineSide) -> Side {
    match side {
        LineSide::Old => Side::Old,
        LineSide::New => Side::New,
    }
}

impl DiffView {
    /// Has the diff show what is said of its lines while it is part of a review.
    pub fn set_notes(&mut self, notes: Entity<Notes>, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        notes.update(cx, |notes, _| notes.give_back_to(focus));
        self._subscriptions
            .push(cx.observe(&notes, |view, _, cx| view.notes_changed(cx)));
        self.below = Some(Below {
            notes,
            in_review: false,
            cards: Vec::new(),
            placed: None,
            heights: HashMap::new(),
            seen: Vec::new(),
            picking: None,
            from_top: false,
            context: 0,
            shown: Vec::new(),
        });
    }

    /// The comments of the open pull request that the user began and left, whatever is open.
    pub fn left_behind(&self, cx: &App) -> Vec<Anchor> {
        let below = self.below.as_ref();
        below.map_or(Vec::new(), |below| below.notes.read(cx).left_behind(cx))
    }

    fn notes(&self) -> Option<&Entity<Notes>> {
        let below = self.below.as_ref().filter(|below| below.in_review)?;
        Some(&below.notes)
    }

    /// Whether the diff on screen is one of a review's, and so can be commented on.
    pub(super) fn in_review(&self) -> bool {
        self.notes().is_some() && self.is_current()
    }

    pub(super) fn has_cards(&self) -> bool {
        self.below
            .as_ref()
            .is_some_and(|below| !below.cards.is_empty())
    }

    /// Another file is open, or none. The cards stay as long as the lines they are below.
    pub(super) fn forget_notes(&mut self) {
        if let Some(below) = &mut self.below {
            below.picking = None;
            below.from_top = false;
            below.context = 0;
            below.shown.clear();
        }
    }

    fn notes_changed(&mut self, cx: &mut Context<Self>) {
        if self.is_current() {
            self.look_for_notes(cx);
            let hidden = |document: &Document| {
                let below = self.below.as_ref();
                below.is_some_and(|below| below.shown != document.options.noted)
            };
            if self.document().is_some_and(hidden) {
                self.lay_out_again(cx);
            }
            self.place_notes(cx);
        }
        cx.notify();
    }

    /// Learns what there is to say of the open file, before its lines are laid out.
    pub(super) fn look_for_notes(&mut self, cx: &mut Context<Self>) {
        let open = self.open.clone();
        let Some(below) = &mut self.below else {
            return;
        };
        let own = open.as_ref();
        below.in_review = below.notes.update(cx, |notes, cx| notes.follow(own, cx));
        let notes = below.notes.read(cx);
        let mut shown: Vec<(Side, Range<u32>)> = Vec::new();
        if below.in_review {
            let all = notes.on_lines(cx);
            let wanted = match notes.wanted() {
                Some(Wanted::Lines(lines)) => Some(lines),
                _ => None,
            };
            for lines in all.iter().map(|note| &note.lines).chain(wanted) {
                let from = lines.first.saturating_sub(AROUND);
                let range = (side_of(lines.side), from..lines.last + AROUND + 1);
                if !shown.contains(&range) {
                    shown.push(range);
                }
            }
        }
        below.shown = shown;
    }

    /// Finds the lines the cards are about, and asks for those that git left out.
    pub(super) fn place_notes(&mut self, cx: &mut Context<Self>) {
        let Some(notes) = self.notes().cloned() else {
            if let Some(below) = &mut self.below {
                below.cards.clear();
                below.placed = None;
            }
            return;
        };
        let (Some(document), Some(shown)) = (self.document(), &self.shown) else {
            // Nothing here has lines, so whatever is about some is shown above.
            if let Some(below) = &mut self.below {
                below.cards.clear();
                below.placed = None;
            }
            let all = notes.read(cx).on_lines(cx);
            let keys = all.into_iter().map(|note| note.key).collect();
            notes.update(cx, |notes, _| notes.found(HashMap::new(), keys));
            return;
        };
        let layout = match &shown.body {
            super::Body::Rows(rows) => rows.id,
            _ => 0,
        };
        let asked = shown.request.context;
        // More of the file is on its way, and would take the place of whatever is scrolled to now.
        let waits = (self.open.as_ref()).is_some_and(|open| open.context > asked);
        let all = notes.read(cx).on_lines(cx);
        let wanted = notes.read(cx).wanted().cloned();
        let marked = match &wanted {
            Some(Wanted::Lines(lines)) => Some(lines.clone()),
            _ => None,
        };
        let below = self.below.as_ref();
        let same = below.is_some_and(|below| {
            let placed = below.placed.as_ref();
            placed.is_some_and(|(own, of)| *own == layout && *of == all)
        });
        if !same || marked.is_some() {
            let ends = all.iter().map(|note| &note.lines).chain(&marked);
            let ends: HashSet<(Side, u32)> = ends
                .flat_map(|lines| {
                    let side = side_of(lines.side);
                    [(side, lines.first), (side, lines.last)]
                })
                .collect();
            let rows = rows_of(document, &ends);
            let missing = ends.iter().filter(|end| !rows.contains_key(*end));
            let context = missing.filter_map(|(side, number)| document.context_for(*side, *number));
            let context = context.max().map(|context| context + AROUND);
            // The first line will do where the last is past what there is.
            let row = |lines: &Lines| {
                let on = |number| rows.get(&(side_of(lines.side), number));
                on(lines.last).or(on(lines.first)).copied()
            };
            let to = marked.as_ref().and_then(row);

            let mut text = HashMap::new();
            let mut elsewhere = Vec::new();
            let mut cards = Vec::new();
            for note in &all {
                match row(&note.lines) {
                    Some(at) => {
                        if !text.contains_key(&note.lines) {
                            let own = text_above(document, at, &note.lines);
                            text.insert(note.lines.clone(), Arc::new(own));
                        }
                        cards.push((note.key.clone(), at, side_of(note.lines.side)));
                    }
                    None => elsewhere.push(note.key.clone()),
                }
            }
            // Those on one row stay in their order: threads, drafts, and what is being written.
            cards.sort_by_key(|(_, row, _)| *row);
            // On its way: until then nothing is said to be elsewhere.
            let asks = context.filter(|context| *context > asked);
            if asks.is_some() {
                elsewhere.clear();
            }
            notes.update(cx, |notes, _| notes.found(text, elsewhere));
            let guess = notes.read(cx);
            if let Some(below) = &mut self.below {
                below.cards = cards
                    .into_iter()
                    .map(|(key, row, side)| {
                        let known = below.heights.get(&key).copied();
                        Card {
                            height: known.unwrap_or_else(|| guess.guess(&key, cx)),
                            key,
                            row,
                            side,
                        }
                    })
                    .collect();
                below.placed = Some((layout, all));
                below.context = below.context.max(context.unwrap_or(0));
            }
            if asks.is_some() {
                let from_top = self.goal == Some(Goal::Top);
                if let Some(below) = &mut self.below {
                    below.from_top = from_top;
                }
                self.ask(cx);
                return;
            }
            if marked.is_some() && !waits {
                if let Some(row) = to {
                    self.cursor = Some(row);
                    self.goal = Some(Goal::GlideTo(row..row + 1));
                }
                notes.update(cx, |notes, _| notes.arrived());
            }
        }
        if waits {
            return;
        }
        if let Some(Wanted::Card(key) | Wanted::Field(key)) = wanted
            && let Some(card) = self.card_of(&key)
        {
            if matches!(notes.read(cx).wanted(), Some(Wanted::Card(_))) {
                self.cursor = Some(card);
            }
            let whole = matches!(notes.read(cx).wanted(), Some(Wanted::Card(_)));
            self.goal = Some(Goal::Card { key, whole });
            notes.update(cx, |notes, _| notes.arrived());
        }
    }

    /// The row a card is below.
    fn card_of(&self, key: &Key) -> Option<usize> {
        let cards = &self.below.as_ref()?.cards;
        cards
            .iter()
            .find(|card| card.key == *key)
            .map(|card| card.row)
    }

    /// Leaves room for the cards. Says whether that moved anything.
    pub(super) fn make_room(&mut self) -> bool {
        let mut room: Vec<(usize, f64)> = Vec::new();
        for card in self.below.iter().flat_map(|below| &below.cards) {
            match room.last_mut() {
                Some((row, height)) if *row == card.row => *height += card.height,
                _ => room.push((card.row, card.height)),
            }
        }
        self.geometry.make_room(room)
    }

    /// Lays out the cards between two distances from the top that aren't yet, and learns how high
    /// they are. Says whether any is higher or lower than was thought.
    pub(super) fn measure_cards(
        &mut self,
        between: Range<f64>,
        laid: &mut LaidOut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(notes) = self.notes().cloned() else {
            return false;
        };
        let field = notes.read(cx).field();
        let rows = self
            .geometry
            .visible(between.start, between.end - between.start);
        let mut changed = false;
        let count = self.below.as_ref().map_or(0, |below| below.cards.len());
        for ix in 0..count {
            let Some(card) = self.below.as_ref().and_then(|below| below.cards.get(ix)) else {
                break;
            };
            let seen = rows.contains(&card.row) && {
                let top = self.card_top(ix);
                top < between.end && top + card.height > between.start
            };
            if laid.contains_key(&ix) || !(seen || field.as_ref() == Some(&card.key)) {
                continue;
            }
            let (key, width) = (card.key.clone(), self.card_area(card.side).1);
            let card = notes.update(cx, |notes, cx| notes.card(&key, window, cx));
            let mut element = div().w(width).py(px(GAP)).child(card).into_any_element();
            let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
            let height = element.layout_as_root(space, window, cx).height;
            // Whole pixels, as every row has.
            let height = f64::from(f32::from(height)).ceil();
            laid.insert(ix, element);
            if let Some(below) = &mut self.below {
                let card = &mut below.cards[ix];
                changed |= card.height != height;
                card.height = height;
                below.heights.insert(key, height);
            }
        }
        changed
    }

    /// How far from the top of the first row a card starts.
    fn card_top(&self, ix: usize) -> f64 {
        let Some(below) = &self.below else {
            return 0.;
        };
        let row = below.cards[ix].row;
        let above = below.cards[..ix].iter().rev();
        let above = above.take_while(|card| card.row == row);
        self.geometry.line_end(row) + above.map(|card| card.height).sum::<f64>()
    }

    /// Where a card's line starts, and where the card itself starts and ends.
    pub(super) fn card_span(&self, key: &Key) -> Option<(f64, f64, f64)> {
        let cards = &self.below.as_ref()?.cards;
        let ix = cards.iter().position(|card| card.key == *key)?;
        let top = self.card_top(ix);
        Some((
            self.geometry.top(cards[ix].row),
            top,
            top + cards[ix].height,
        ))
    }

    /// How far right the cards of a side start, and how wide they are. A side with room for them
    /// has them below its own lines, so that it can be seen which version is spoken of.
    fn card_area(&self, side: Side) -> (Pixels, Pixels) {
        let whole = self.scroll.viewport().size.width;
        let (own, left) = if !self.geometry.split {
            (
                whole,
                if whole < px(560.) {
                    px(12.)
                } else {
                    self.geometry.gutter
                },
            )
        } else if self.geometry.side >= px(COLUMN) {
            let start = match side {
                Side::Old => px(0.),
                Side::New => self.geometry.side,
            };
            (start + self.geometry.side, start + px(12.))
        } else {
            (whole, px(12.))
        };
        let end = px(12. + super::body::MARKS);
        (left, (own - left - end).clamp(px(160.), px(WIDEST)))
    }

    /// The row to hold where it is, for the view's top at `y` in this one. That is the next one
    /// where a card reaches in from above that wasn't on screen before: what can be seen of it is
    /// its end.
    pub(super) fn steady_row(&self, row: usize, y: f64) -> usize {
        let Some(below) = &self.below else {
            return row;
        };
        let reaches_in = |ix: usize, card: &Card| {
            let top = self.card_top(ix);
            card.row == row && top <= y && y < top + card.height && !below.seen.contains(&card.key)
        };
        let mut cards = below.cards.iter().enumerate();
        match cards.any(|(ix, card)| reaches_in(ix, card)) {
            true => row + 1,
            false => row,
        }
    }

    /// Puts the cards laid out into the frame, and what is behind them.
    pub(super) fn paint_cards(
        &mut self,
        laid: LaidOut,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<Bounds<Pixels>>, Vec<AnyElement>) {
        let (mut rooms, mut elements) = (Vec::new(), Vec::new());
        let y = self.scroll.y();
        let mut on_screen = Vec::new();
        let mut laid: Vec<_> = laid.into_iter().collect();
        laid.sort_by_key(|(ix, _)| *ix);
        for (ix, mut element) in laid {
            let Some(card) = self.below.as_ref().and_then(|below| below.cards.get(ix)) else {
                continue;
            };
            let top = bounds.top() + px((self.card_top(ix) - y) as f32);
            let height = px(card.height as f32);
            let seen = top < bounds.bottom() && top + height > bounds.top();
            let field = self.notes().and_then(|notes| notes.read(cx).field());
            if !seen && field.as_ref() != Some(&card.key) {
                continue;
            }
            on_screen.push(card.key.clone());
            let left = bounds.left() + self.card_area(card.side).0;
            rooms.push(Bounds::new(
                point(bounds.left(), top),
                size(bounds.size.width, height),
            ));
            element.prepaint_at(point(left, top), window, cx);
            elements.push(element);
        }
        if let Some(below) = &mut self.below {
            below.seen = on_screen;
        }
        (rooms, elements)
    }

    /// The button beside the number of the line under the pointer.
    pub(super) fn add_button(&self, cx: &mut Context<Self>) -> Option<(AnyElement, usize, Pixels)> {
        if !self.in_review() || self.drag.is_some() {
            return None;
        }
        let (row, side) = self.hovered?;
        self.lines_between(row, row, side)?;
        let palette = cx.palette();
        let slot = match (self.geometry.split, side) {
            (true, Side::New) => self.geometry.side,
            _ => px(0.),
        };
        let button = div()
            .debug_selector(|| "note-add".to_owned())
            .size(px(ADD))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .bg(palette.accent)
            .child(
                Icon::new(IconName::Plus)
                    .size(px(14.))
                    .text_color(palette.on_accent),
            );
        // Over the mark, whose colour the line says too.
        let left = slot + self.geometry.gutter - px(ADD + 6.);
        Some((button.into_any_element(), row, left))
    }

    /// Where the number of a line is in the window, for a test to press.
    #[cfg(test)]
    pub fn number_on_screen(&self, side: LineSide, number: u32) -> Option<Bounds<Pixels>> {
        let end = (side_of(side), number);
        let row = *rows_of(self.document()?, &HashSet::from([end])).get(&end)?;
        let view = self.scroll.viewport();
        let slot = match (self.geometry.split, side) {
            (true, LineSide::New) => self.geometry.side,
            _ => px(0.),
        };
        let y = |at: f64| view.top() + px((at - self.scroll.y()) as f32);
        let (top, bottom) = (y(self.geometry.top(row)), y(self.geometry.line_end(row)));
        let left = view.left() + slot;
        (top >= view.top() && bottom <= view.bottom())
            .then(|| Bounds::new(point(left, top), size(self.geometry.gutter, bottom - top)))
    }

    // Choosing lines.

    /// The lines from one row to another, on the side they were begun on. In one column that is the
    /// new side, unless all of them are gone.
    fn lines_between(&self, from: usize, to: usize, side: Side) -> Option<Lines> {
        let document = self.document()?;
        let rows = &document.rows[from.min(to)..(from.max(to) + 1).min(document.rows.len())];
        let on = |side: Side| {
            let lines = rows.iter().filter_map(|row| match row {
                Row::Line(at) => Some(*at),
                row => row.on(side),
            });
            let mut numbers = lines.filter_map(|at| side.number(document.line(at)));
            let first = numbers.next()?;
            let lines = Lines {
                side: match side {
                    Side::Old => LineSide::Old,
                    Side::New => LineSide::New,
                },
                first,
                last: numbers.next_back().unwrap_or(first),
            };
            Some(lines)
        };
        if self.geometry.split {
            on(side)
        } else {
            on(Side::New).or_else(|| on(Side::Old))
        }
    }

    /// A press on the numbers begins a comment on that line, and Shift takes those up to it.
    pub(super) fn press_number(&mut self, hit: Hit, from: usize, event: &MouseDownEvent) {
        self.chars = None;
        let from = if event.modifiers.shift { from } else { hit.row };
        self.pick_lines(from, hit.row, hit.side);
        self.drag = Some(Drag::Note);
    }

    fn pick_lines(&mut self, from: usize, to: usize, side: Side) {
        if let Some(below) = &mut self.below {
            below.picking = Some((from, to, side));
        }
    }

    /// Takes the lines up to this row, from where that began, or else from `from`.
    pub(super) fn pick_lines_to(&mut self, from: usize, to: usize) {
        let own = self.below.as_ref().and_then(|below| below.picking);
        let (from, _, side) = own.unwrap_or((from, to, self.side_of_cursor(from)));
        self.chars = None;
        self.pick_lines(from, to, side);
    }

    /// The side a key speaks of: the new one, unless the line is only on the other.
    fn side_of_cursor(&self, row: usize) -> Side {
        let row = self.document().and_then(|document| document.rows.get(row));
        match row.is_some_and(|row| row.on(Side::New).is_none()) {
            true => Side::Old,
            false => Side::New,
        }
    }

    pub(super) fn drop_picked_lines(&mut self) -> bool {
        let picking = self.below.as_mut().and_then(|below| below.picking.take());
        picking.is_some()
    }

    /// The lines that are marked: those being chosen, or what the card the user is at is about.
    pub(super) fn marked_lines(&self, cx: &App) -> Option<(Side, Range<u32>)> {
        let notes = self.notes()?;
        let below = self.below.as_ref()?;
        let picked = below
            .picking
            .and_then(|(from, to, side)| self.lines_between(from, to, side));
        let lines = picked.or_else(|| notes.read(cx).marked(cx).cloned())?;
        Some((side_of(lines.side), lines.first..lines.last + 1))
    }

    /// Opens the field for the lines that are chosen, or else for the current one.
    pub(super) fn comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = self.notes().cloned().filter(|_| self.in_review()) else {
            cx.propagate();
            return;
        };
        let picking = self.below.as_mut().and_then(|below| below.picking.take());
        let picked = match (picking, &self.chars) {
            (Some(picking), _) => Some(picking),
            (None, Some(chars)) => Some((chars.start.row, chars.end.row, chars.side)),
            (None, None) => self.cursor.map(|row| (row, row, self.side_of_cursor(row))),
        };
        let lines = picked.and_then(|(from, to, side)| self.lines_between(from, to, side));
        let Some(lines) = lines else {
            return;
        };
        self.chars = None;
        if !notes.read(cx).takes(lines.side) {
            let gone = "This line went away since your last look. Comment on it under Everything.";
            window.push_notification(Notification::info(gone), cx);
            return;
        }
        notes.update(cx, |notes, cx| notes.write(lines, window, cx));
        cx.notify();
    }

    // The keys of a thread.

    /// The card a key acts on: the current one, or the first below the current line.
    fn card_at_hand(&self, cx: &App) -> Option<Key> {
        let notes = self.notes()?.read(cx);
        let below = self.below.as_ref()?;
        notes.current().cloned().or_else(|| {
            let card = below
                .cards
                .iter()
                .find(|card| Some(card.row) == self.cursor)?;
            Some(card.key.clone())
        })
    }

    pub(super) fn go_to_thread(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(notes) = self.notes().cloned() else {
            cx.propagate();
            return;
        };
        let Some(below) = &self.below else {
            return;
        };
        let read = notes.read(cx);
        let open = |card: &&Card| read.is_open(&card.key, cx);
        // Those that are settled are passed over while there are others.
        let mut cards: Vec<&Card> = below.cards.iter().filter(open).collect();
        if cards.is_empty() {
            cards = below.cards.iter().collect();
        }
        let at = (read.current()).and_then(|key| cards.iter().position(|card| card.key == *key));
        let row = self.cursor.unwrap_or(0);
        let last = cards.len().checked_sub(1);
        let to = match (at, next) {
            (Some(at), true) => at + 1,
            (Some(at), false) => at.checked_sub(1).or(last).unwrap_or(0),
            (None, true) => cards.partition_point(|card| card.row < row),
            (None, false) => {
                let above = cards.partition_point(|card| card.row < row);
                above.checked_sub(1).or(last).unwrap_or(0)
            }
        };
        // Round again from the end.
        let Some(card) = cards.get(to).or(cards.first()) else {
            return;
        };
        let (key, row) = (card.key.clone(), card.row);
        self.cursor = Some(row);
        self.drop_picked_lines();
        self.goal = Some(Goal::Card {
            key: key.clone(),
            whole: true,
        });
        notes.update(cx, |notes, cx| notes.set_current(Some(key), cx));
        cx.notify();
    }

    /// Answers the thread at hand. Says whether there is one.
    pub(super) fn answer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (Some(notes), Some(key)) = (self.notes().cloned(), self.card_at_hand(cx)) else {
            return false;
        };
        notes.update(cx, |notes, cx| notes.answer(&key, window, cx));
        true
    }

    pub(super) fn resolve_thread(&mut self, cx: &mut Context<Self>) {
        match (self.notes().cloned(), self.card_at_hand(cx)) {
            (Some(notes), Some(key)) => {
                notes.update(cx, |notes, cx| {
                    notes.set_current(Some(key.clone()), cx);
                    notes.toggle_resolved(&key, cx);
                });
            }
            _ => cx.propagate(),
        }
    }

    /// The keyboard has left the card it was on. Says whether it was on one.
    pub(super) fn leave_card(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(notes) = self.notes().cloned() else {
            return false;
        };
        let was = notes.read(cx).current().is_some();
        if was {
            notes.update(cx, |notes, cx| notes.set_current(None, cx));
        }
        was
    }

    // Around the lines.

    /// What was said of the file and is on none of its lines.
    pub(super) fn notes_strip(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let notes = self.notes().cloned().filter(|_| self.is_current())?;
        notes.update(cx, |notes, cx| notes.strip(window, cx))
    }

    /// Why nothing can be said here, for a file without lines.
    pub(super) fn no_comments(&self) -> Option<SharedString> {
        self.in_review().then(|| {
            "Comments go on lines, and there are none here. Say it in the pull request's conversation."
                .into()
        })
    }
}

/// The rows of these lines, by their number on a side.
fn rows_of(document: &Document, ends: &HashSet<(Side, u32)>) -> HashMap<(Side, u32), usize> {
    let mut rows = HashMap::new();
    if ends.is_empty() {
        return rows;
    }
    for (index, row) in document.rows.iter().enumerate() {
        for at in row.lines() {
            let line = document.line(at);
            for side in [Side::Old, Side::New] {
                if let Some(number) = side.number(line)
                    && ends.contains(&(side, number))
                {
                    rows.entry((side, number)).or_insert(index);
                }
            }
        }
    }
    rows
}

/// The text of these lines, the last of which is on this row.
fn text_above(document: &Document, last: usize, lines: &Lines) -> Vec<String> {
    let side = side_of(lines.side);
    let mut own = Vec::new();
    for row in document.rows[..=last].iter().rev() {
        for at in row.lines() {
            let line = document.line(at);
            match side.number(line) {
                Some(number) if number < lines.first => {
                    own.reverse();
                    return own;
                }
                Some(number) if number <= lines.last => {
                    let text = String::from_utf8_lossy(text::body(&line.content));
                    own.push(text.into_owned());
                }
                _ => {}
            }
        }
    }
    own.reverse();
    own
}
