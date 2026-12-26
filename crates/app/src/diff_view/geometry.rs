//! Where each row is, in pixels, and how far the view is scrolled.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use gpui::{Bounds, Font, FontId, Pixels, Point, Size, Window, point, px, size};
use gpui_component::scroll::ScrollbarHandle;

use super::document::{Document, Row};
use super::text;
use crate::motion::{Glide, SETTLE};

/// The height of a hunk's heading, and of the row below the last line.
pub const HEADING: f32 = 28.;
/// Left free below the last row, so that what floats under a line has room there too.
const FOOT: f32 = 44.;

/// The size of the text.
#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    pub font: Font,
    pub font_id: FontId,
    pub font_size: Pixels,
    /// The width of a digit, and of any character of a monospace font.
    pub char: Pixels,
    pub line: Pixels,
}

impl Metrics {
    pub fn new(font: Font, font_size: Pixels, window: &Window) -> Self {
        let text = window.text_system();
        let font_id = text.resolve_font(&font);
        Self {
            char: text.layout_width(font_id, font_size, '0'),
            line: (font_size * 1.54).round(),
            font_id,
            font_size,
            font,
        }
    }
}

/// Which line numbers a diff has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Numbers {
    Both,
    /// A new file, a deleted one, or a conflict.
    One,
}

/// What the layout of the rows depends on.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    document: u64,
    size: Size<Pixels>,
    char: Pixels,
    line: Pixels,
    wrap: bool,
    margin: Pixels,
}

/// The rows of one document at one width.
#[derive(Default)]
pub struct Geometry {
    key: Option<Key>,
    /// Where each row starts, and the end of the last.
    tops: Vec<f64>,
    /// Room below the lines of some rows for what is said of them, in order. It belongs to the row,
    /// so whatever goes from row to row passes over it.
    room: Vec<(usize, f64)>,
    pub split: bool,
    /// Left of the line numbers: what the view leaves to another.
    pub margin: Pixels,
    /// The width of one column of line numbers, its padding included.
    pub number: Pixels,
    /// Left of the text: the line numbers and the mark. Of one side, when split.
    pub gutter: Pixels,
    /// One side's width, when split, or the whole.
    pub side: Pixels,
    /// Columns of text in a row, when lines wrap.
    pub wrap: Option<usize>,
}

impl Geometry {
    /// Lays the document out again if anything it depends on changed.
    pub fn update(
        &mut self,
        id: u64,
        document: &Document,
        numbers: Numbers,
        metrics: &Metrics,
        viewport: Size<Pixels>,
        wrap: bool,
    ) -> bool {
        let key = Key {
            document: id,
            size: viewport,
            char: metrics.char,
            line: metrics.line,
            wrap,
            margin: self.margin,
        };
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        self.key = Some(key);
        let split = document.options.split;
        let digits = document.last_number.max(1).ilog10() as f32 + 1.;
        self.split = split;
        self.number = metrics.char * digits.max(3.) + px(12.);
        // A file that isn't a diff has no marks beside its numbers.
        let marks = if self.margin > px(0.) { 1. } else { 3. };
        let columns = if split || numbers == Numbers::One {
            1.
        } else {
            2.
        };
        self.gutter = (self.margin + self.number * columns + metrics.char * marks + px(4.)).round();
        self.side = if split {
            (viewport.width / 2.).round()
        } else {
            viewport.width
        };
        let text = (self.side - self.gutter - px(18.)).max(metrics.char * 8.);
        self.wrap = wrap.then(|| ((text / metrics.char) as usize).max(8));

        self.tops.clear();
        self.tops.reserve(document.rows.len() + 1);
        let mut top = 0f64;
        let line_height = f64::from(f32::from(metrics.line));
        for row in &document.rows {
            self.tops.push(top);
            top += match (*row, self.wrap) {
                (Row::Heading(_) | Row::Tail, _) => f64::from(HEADING),
                (_, None) => line_height,
                (row, Some(wrap)) => {
                    let lines = row.lines().map(|at| {
                        let columns = document.columns_of(at);
                        text::rows(&document.line(at).content, columns, wrap)
                    });
                    line_height * lines.max().unwrap_or(1) as f64
                }
            };
        }
        self.tops.push(top);
        self.room.clear();
        true
    }

    /// Leaves this much room below these rows, which are in order. Says whether that moved any.
    pub fn make_room(&mut self, room: Vec<(usize, f64)>) -> bool {
        if room == self.room {
            return false;
        }
        self.shift(-1.);
        self.room = room;
        self.shift(1.);
        true
    }

    /// Moves the rows below each room by its height, up or down.
    fn shift(&mut self, way: f64) {
        let Some((first, _)) = self.room.first() else {
            return;
        };
        let mut rooms = self.room.iter().peekable();
        let mut by = 0.;
        for (row, top) in self.tops.iter_mut().enumerate().skip(first + 1) {
            while let Some((_, height)) = rooms.next_if(|(above, _)| *above < row) {
                by += height * way;
            }
            *top += by;
        }
    }

    /// Where a row's own lines end, and the room below them begins.
    pub fn line_end(&self, row: usize) -> f64 {
        let end = self.top(row + 1);
        if self.room.is_empty() {
            return end;
        }
        match self.room.binary_search_by_key(&row, |(row, _)| *row) {
            Ok(at) => end - self.room[at].1,
            Err(_) => end,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.key.is_some()
    }

    /// Where the last row ends.
    pub fn end(&self) -> f64 {
        self.tops.last().copied().unwrap_or(0.)
    }

    pub fn height(&self) -> f64 {
        self.end() + f64::from(FOOT)
    }

    pub fn top(&self, row: usize) -> f64 {
        self.tops[row.min(self.tops.len() - 1)]
    }

    /// The row at this distance from the top of the first one.
    pub fn row_at(&self, y: f64) -> Option<usize> {
        let row = self.tops.partition_point(|&top| top <= y);
        (row > 0 && row < self.tops.len()).then(|| row - 1)
    }

    /// The rows that show between two distances from the top.
    pub fn visible(&self, from: f64, height: f64) -> Range<usize> {
        let rows = self.tops.len().saturating_sub(1);
        let start = self
            .tops
            .partition_point(|&top| top <= from)
            .saturating_sub(1);
        let end = self
            .tops
            .partition_point(|&top| top < from + height)
            .min(rows);
        start.min(end)..end
    }
}

/// How far the view is scrolled. Shared with the scrollbars.
#[derive(Clone, Default)]
pub struct Scroll(Rc<RefCell<Scrolled>>);

#[derive(Default)]
struct Scrolled {
    x: f64,
    y: f64,
    viewport: Bounds<Pixels>,
    /// What can be scrolled over, with the parts that stay put.
    width: f64,
    height: f64,
    /// On its way to another place, which any other scrolling ends.
    way: Option<Way>,
    /// When it last set off, or was put there at once.
    sent: Option<Instant>,
}

/// To this far from the top, with `left` still to go.
#[derive(Clone, Copy)]
struct Way {
    to: f64,
    from: f64,
    /// From 1 down to 0: a distance itself is too long for its precision in a long file.
    left: Glide,
}

impl Scrolled {
    fn furthest(&self) -> f64 {
        (self.height - f64::from(f32::from(self.viewport.size.height))).max(0.)
    }

    fn clamp(&mut self) {
        let max = |all: f64, shown: Pixels| (all - f64::from(f32::from(shown))).max(0.);
        self.x = self.x.clamp(0., max(self.width, self.viewport.size.width));
        self.y = self.y.clamp(0., self.furthest());
    }
}

impl Scroll {
    pub fn resize(&self, viewport: Bounds<Pixels>, width: f64, height: f64) {
        let mut scroll = self.0.borrow_mut();
        (scroll.viewport, scroll.width, scroll.height) = (viewport, width, height);
        scroll.clamp();
    }

    pub fn x(&self) -> f64 {
        self.0.borrow().x
    }

    pub fn y(&self) -> f64 {
        self.0.borrow().y
    }

    pub fn viewport(&self) -> Bounds<Pixels> {
        self.0.borrow().viewport
    }

    pub fn height(&self) -> f64 {
        f64::from(f32::from(self.viewport().size.height))
    }

    /// Scrolls to these distances from the top left, as far as there is something. Says whether
    /// anything moved.
    pub fn to(&self, x: f64, y: f64) -> bool {
        let mut scroll = self.0.borrow_mut();
        scroll.way = None;
        let before = (scroll.x, scroll.y);
        // Whole pixels, or text is blurred.
        (scroll.x, scroll.y) = (x.round(), y.round());
        scroll.clamp();
        before != (scroll.x, scroll.y)
    }

    /// From where it is, or from where it is on its way to: the last of a flick, or a wheel turned
    /// right after a key, never keeps the view from getting there.
    pub fn by(&self, x: f64, y: f64) -> bool {
        let from = self.0.borrow().way.map(|way| way.to);
        self.to(self.x() + x, from.unwrap_or(self.y()) + y)
    }

    /// Goes to this far from the top, so that the eye can follow. It is there at once when `still`,
    /// or so far off that nothing on screen now is on screen then, or when the last time was just
    /// now, as with a key held down.
    pub fn glide_to(&self, y: f64, now: Instant, still: bool) {
        let mut scroll = self.0.borrow_mut();
        let to = y.round().clamp(0., scroll.furthest());
        let (from, shown) = (scroll.y, f64::from(f32::from(scroll.viewport.size.height)));
        let again = scroll.sent.is_some_and(|sent| now - sent < SETTLE);
        scroll.sent = Some(now);
        if still || again || (to - from).abs() >= shown {
            let x = scroll.x;
            drop(scroll);
            self.to(x, to);
        } else if to != from {
            let mut left = Glide::at(1.);
            left.go(0., now);
            scroll.way = Some(Way { to, from, left });
        }
    }

    /// Goes on with what [`glide_to`](Self::glide_to) began. Says how much of the way is left,
    /// from 1 to 0, while it is on it.
    pub fn go_on(&self, now: Instant) -> Option<f64> {
        let mut scroll = self.0.borrow_mut();
        let way = scroll.way?;
        let left = f64::from(way.left.value(now));
        scroll.y = (way.to + (way.from - way.to) * left).round();
        // The view may have become another size.
        scroll.clamp();
        if !way.left.moving(now) {
            scroll.way = None;
        }
        Some(left)
    }

    pub fn is_gliding(&self) -> bool {
        self.0.borrow().way.is_some()
    }
}

impl ScrollbarHandle for Scroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.viewport()
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(-self.x() as f32), px(-self.y() as f32))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.to(
            -f64::from(f32::from(offset.x)),
            -f64::from(f32::from(offset.y)),
        );
    }

    fn content_size(&self) -> Size<Pixels> {
        let scroll = self.0.borrow();
        size(px(scroll.width as f32), px(scroll.height as f32))
    }
}
