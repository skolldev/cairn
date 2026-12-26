//! The rows of a diff, drawn by one element: it lays out only the rows on screen, and paints each
//! line's background, numbers and shaped text itself. Only headings and what floats above the
//! lines are elements of their own.

use std::cell::OnceCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use cairn_diff::{DiffLine, LineKind, Span, TextDiff};
use gpui::{
    AnyElement, App, AvailableSpace, Background, Bounds, Context, CursorStyle, Element, ElementId,
    Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ScrollEvent, ShapedLine, SharedString, Style, TextAlign, TextRun, Window, fill, pattern_slash,
    point, px, relative, size,
};
use gpui_component::ActiveTheme as _;

use super::document::{At, Row, Side};
use super::geometry::{HEADING, Metrics};
use super::notes::LaidOut;
use super::text::{self, Display, Ending, Piece};
use super::{Body, DiffView, Goal, Unit};
use crate::theme::{ActivePalette, Palette};

/// A line's text, laid out, and shaped as far as it has been on screen.
pub struct Drawn {
    pub display: Display,
    pub pieces: Vec<Piece>,
    shaped: Vec<OnceCell<ShapedLine>>,
    colors: Vec<(Range<usize>, Hsla)>,
}

impl Drawn {
    pub fn new(line: &DiffLine, text: &TextDiff, wrap: Option<usize>, palette: &Palette) -> Self {
        Self::of(&line.content, text.spans(line), wrap, palette)
    }

    /// Any line of source code with its colours.
    pub fn of(content: &[u8], spans: &[Span], wrap: Option<usize>, palette: &Palette) -> Self {
        let display = Display::new(content);
        let pieces = super::text::pieces(&display.text, wrap);
        let colors = spans
            .iter()
            .map(|span| (display.range(&span.range), palette.token(span.token)))
            .filter(|(range, _)| !range.is_empty())
            .collect();
        Self {
            shaped: pieces.iter().map(|_| OnceCell::new()).collect(),
            display,
            pieces,
            colors,
        }
    }

    pub fn shaped(
        &self,
        piece: usize,
        metrics: &Metrics,
        plain: Hsla,
        window: &Window,
    ) -> &ShapedLine {
        self.shaped[piece].get_or_init(|| {
            let range = self.pieces[piece].range.clone();
            let mut runs: Vec<TextRun> = Vec::new();
            // Each run is shaped by itself, which is most of what a line costs. So a space, whose
            // colour nobody sees, goes with the text before it.
            let mut push = |part: Range<usize>, color| match runs.last_mut() {
                Some(last)
                    if last.color == color || self.display.text[part.clone()].trim().is_empty() =>
                {
                    last.len += part.len();
                }
                _ => runs.push(TextRun {
                    len: part.len(),
                    font: metrics.font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }),
            };
            let mut at = range.start;
            let first = self
                .colors
                .partition_point(|(own, _)| own.end <= range.start);
            for (own, color) in &self.colors[first..] {
                let (start, end) = (own.start.max(at), own.end.min(range.end));
                if own.start >= range.end {
                    break;
                }
                if start > at {
                    push(at..start, plain);
                }
                if end > start {
                    push(start..end, *color);
                }
                at = end.max(at);
            }
            if at < range.end {
                push(at..range.end, plain);
            }
            let text = SharedString::from(self.display.text[range].to_owned());
            window
                .text_system()
                .shape_line(text, metrics.font_size, &runs, None)
        })
    }

    /// Where the text at `offset` is: its row, and how far right of the line's start.
    pub fn position(
        &self,
        piece: usize,
        offset: usize,
        metrics: &Metrics,
        plain: Hsla,
        window: &Window,
    ) -> Pixels {
        let own = &self.pieces[piece];
        let shaped = self.shaped(piece, metrics, plain, window);
        let inside = offset.clamp(own.range.start, own.range.end) - own.range.start;
        metrics.char * own.column as f32 + shaped.x_for_index(inside)
    }

    /// The text nearest to a point of the line, given as its row and distance from the start.
    pub fn offset_at(
        &self,
        row: usize,
        x: Pixels,
        metrics: &Metrics,
        plain: Hsla,
        window: &Window,
    ) -> usize {
        let last_row = self.pieces.last().map_or(0, |piece| piece.row);
        let row = row.min(last_row);
        let mut found = 0;
        for (index, piece) in self.pieces.iter().enumerate() {
            let start = metrics.char * piece.column as f32;
            if piece.row == row && (start <= x || found == 0 || self.pieces[found].row != row) {
                found = index;
            }
        }
        let piece = &self.pieces[found];
        let shaped = self.shaped(found, metrics, plain, window);
        piece.range.start + shaped.closest_index_for_x(x - metrics.char * piece.column as f32)
    }
}

/// Room at the right edge for where the changes are in the whole diff.
pub const MARKS: f32 = 8.;

/// Where the pointer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub row: usize,
    pub side: Side,
    pub gutter: bool,
    /// Where in the line's text.
    pub offset: usize,
    /// In the room below the line, where there may be a card.
    pub below: bool,
}

pub struct DiffRowsElement {
    view: Entity<DiffView>,
}

impl DiffRowsElement {
    pub fn new(view: Entity<DiffView>) -> Self {
        Self { view }
    }
}

/// What one frame paints, in order.
pub struct Frame {
    behind: Vec<PaintQuad>,
    sides: Vec<SideFrame>,
    /// Over the text's left edge, where it may scroll under.
    gutter: Vec<PaintQuad>,
    gutter_text: Vec<(ShapedLine, Point<Pixels>)>,
    above: Vec<PaintQuad>,
    above_text: Vec<(ShapedLine, Point<Pixels>)>,
    elements: Vec<AnyElement>,
    line: Pixels,
    hitbox: Hitbox,
    selectable: bool,
    /// A press on the numbers comments on the line.
    comments: bool,
}

struct SideFrame {
    clip: Bounds<Pixels>,
    quads: Vec<PaintQuad>,
    text: Vec<(ShapedLine, Point<Pixels>)>,
    text_hitbox: Hitbox,
    gutter_hitbox: Hitbox,
}

impl Element for DiffRowsElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Frame>;

    fn id(&self) -> Option<ElementId> {
        Some("diff-body".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Frame> {
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            self.view
                .update(cx, |view, cx| view.lay_out(bounds, window, cx))
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        frame: &mut Option<Frame>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(mut frame) = frame.take() else {
            return;
        };
        let line = frame.line;
        let text = |all: &[(ShapedLine, Point<Pixels>)], window: &mut Window, cx: &mut App| {
            for (text, at) in all {
                // It fails only for a glyph that can't be drawn, which then isn't.
                let _ = text.paint(*at, line, TextAlign::Left, None, window, cx);
            }
        };
        let quads = |all: &mut Vec<PaintQuad>, window: &mut Window| {
            window.paint_layer(|window| {
                for quad in all.drain(..) {
                    window.paint_quad(quad);
                }
            });
        };
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            quads(&mut frame.behind, window);
            for side in &mut frame.sides {
                let mask = gpui::ContentMask { bounds: side.clip };
                window.with_content_mask(Some(mask), |window| {
                    quads(&mut side.quads, window);
                    text(&side.text, window, cx);
                });
                if frame.selectable || frame.comments {
                    window.set_cursor_style(CursorStyle::PointingHand, &side.gutter_hitbox);
                }
                window.set_cursor_style(CursorStyle::IBeam, &side.text_hitbox);
            }
            quads(&mut frame.gutter, window);
            text(&frame.gutter_text, window, cx);
            quads(&mut frame.above, window);
            text(&frame.above_text, window, cx);
            for element in &mut frame.elements {
                element.paint(window, cx);
            }
        });
        self.listen(frame.hitbox, window);
    }
}

impl DiffRowsElement {
    fn listen(&self, hitbox: Hitbox, window: &mut Window) {
        let view = self.view.clone();
        let over = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if !phase.bubble() || !over.is_hovered(window) {
                return;
            }
            view.update(cx, |view, cx| match event.button {
                MouseButton::Left => view.mouse_down(event, window, cx),
                MouseButton::Right => view.right_down(event.position, window, cx),
                _ => {}
            });
        });
        let view = self.view.clone();
        let over = hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() {
                let inside = over.is_hovered(window);
                view.update(cx, |view, cx| view.mouse_moved(event, inside, window, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase.bubble() && event.button == MouseButton::Left {
                view.update(cx, |view, cx| view.mouse_up(window, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase.bubble() && hitbox.should_handle_scroll(window) {
                view.update(cx, |view, cx| view.wheel(event, cx));
                cx.stop_propagation();
            }
        });
    }
}

/// How the lines of one side are painted.
struct Painter<'a> {
    palette: &'a Palette,
    metrics: &'a Metrics,
    scroll_x: Pixels,
    frame: &'a mut Frame,
}

/// Where one line goes: which side, its left edge, and the row's top and height.
struct Place {
    slot: usize,
    left: Pixels,
    top: Pixels,
    width: Pixels,
    height: Pixels,
    text: Pixels,
    /// Left of the line numbers, where the diff has the whole of its gutter.
    margin: Pixels,
}

/// What is marked in a line.
#[derive(Default)]
struct Marked {
    picked: bool,
    cursor: bool,
    hovered: bool,
    /// Selected text.
    selected: Option<Range<usize>>,
}

impl DiffView {
    /// Lays out the rows on screen, after whatever else decides where they are.
    fn lay_out(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Frame> {
        let theme = cx.theme();
        let font = gpui::font(theme.mono_font_family.clone());
        let metrics = Metrics::new(font, theme.mono_font_size, window);
        let cards = self.place_rows(bounds, &metrics, window, cx)?;
        if self.scroll.is_gliding() {
            window.request_animation_frame();
        }
        let palette = cx.palette().clone();
        let (split, side, gutter) = (
            self.geometry.split,
            self.geometry.side,
            self.geometry.gutter,
        );
        let origin = bounds.origin;
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        // The marks beside the scrollbar stand clear of the code.
        let marks = if self.geometry.height() > self.scroll.height() && self.plain.is_none() {
            px(MARKS)
        } else {
            px(0.)
        };
        let last = if split { 1 } else { 0 };
        let sides = (0..=last)
            .map(|slot| {
                let left = origin.x + side * slot as f32;
                let area = |left, width| {
                    Bounds::new(point(left, origin.y), size(width, bounds.size.height))
                };
                let end = if slot == last { marks } else { px(0.) };
                let clip = area(left + gutter, side - gutter - end);
                SideFrame {
                    clip,
                    quads: Vec::new(),
                    text: Vec::new(),
                    text_hitbox: window.insert_hitbox(clip, HitboxBehavior::Normal),
                    gutter_hitbox: window.insert_hitbox(area(left, gutter), HitboxBehavior::Normal),
                }
            })
            .collect();
        let mut frame = Frame {
            behind: Vec::new(),
            sides,
            gutter: Vec::new(),
            gutter_text: Vec::new(),
            above: Vec::new(),
            above_text: Vec::new(),
            elements: Vec::new(),
            line: metrics.line,
            hitbox,
            selectable: self.staging().is_some(),
            comments: self.in_review(),
        };
        let scroll_y = self.scroll.y();
        let visible = self.geometry.visible(scroll_y, self.scroll.height());
        let y = |view: &Self, row: usize| origin.y + px((view.geometry.top(row) - scroll_y) as f32);
        let end = |view: &Self, row: usize| {
            origin.y + px((view.geometry.line_end(row) - scroll_y) as f32)
        };
        let noted = self.marked_lines(cx);
        self.forget_far_lines(visible.len());

        let focused = self.focus.contains_focused(window, cx);
        for index in visible.clone() {
            let (top, bottom) = (y(self, index), end(self, index));
            let row = self.document()?.rows[index];
            let mut place = Place {
                slot: 0,
                left: origin.x,
                top,
                width: side,
                height: bottom - top,
                text: origin.x + gutter,
                margin: self.geometry.margin,
            };
            match row {
                Row::Heading(_) | Row::Tail => {
                    let mut element = match row {
                        Row::Heading(part) => self.heading(part, bounds.size.width, cx),
                        _ => self.tail(bounds.size.width, cx),
                    };
                    let space = size(bounds.size.width, px(HEADING)).map(AvailableSpace::Definite);
                    element.prepaint_as_root(point(origin.x, top), space, window, cx);
                    frame.elements.push(element);
                }
                Row::Line(at) => {
                    let mut painter = Painter {
                        palette: &palette,
                        metrics: &metrics,
                        scroll_x: px(self.scroll.x() as f32),
                        frame: &mut frame,
                    };
                    let marked = self.marked(index, at, None, noted.as_ref(), focused);
                    self.paint_line(&mut painter, at, None, &place, &marked, window);
                }
                Row::Pair { left, right } => {
                    for (slot, (at, on)) in [(left, Side::Old), (right, Side::New)]
                        .into_iter()
                        .enumerate()
                    {
                        place.slot = slot;
                        place.left = origin.x + side * slot as f32;
                        place.text = place.left + gutter;
                        let mut painter = Painter {
                            palette: &palette,
                            metrics: &metrics,
                            scroll_x: px(self.scroll.x() as f32),
                            frame: &mut frame,
                        };
                        match at {
                            Some(at) => {
                                let marked =
                                    self.marked(index, at, Some(on), noted.as_ref(), focused);
                                self.paint_line(
                                    &mut painter,
                                    at,
                                    Some(on),
                                    &place,
                                    &marked,
                                    window,
                                );
                            }
                            None => painter.blank(&place),
                        }
                    }
                }
            }
        }
        if split {
            let end = self.geometry.end() - scroll_y;
            let height = px((end as f32).min(f32::from(bounds.size.height)));
            let middle = Bounds::new(
                point(origin.x + side - px(1.), origin.y),
                size(px(1.), height),
            );
            frame.gutter.push(fill(middle, palette.border));
        }
        if self.has_cards() {
            let (rooms, cards) = self.paint_cards(cards, bounds, window, cx);
            let rooms = rooms.into_iter().map(|room| fill(room, palette.panel));
            frame.behind.extend(rooms);
            frame.elements.extend(cards);
        }
        if let Some((mut button, row, left)) = self.add_button(cx) {
            let top = y(self, row) + (metrics.line - px(18.)) / 2.;
            let space = size(AvailableSpace::MinContent, AvailableSpace::MinContent);
            button.prepaint_as_root(point(origin.x + left, top), space, window, cx);
            frame.elements.push(button);
        }
        self.overview(bounds, &palette, &mut frame);
        if let Some((mut element, row)) = self.floating(cx) {
            let space = size(AvailableSpace::MinContent, AvailableSpace::MinContent);
            let own = element.layout_as_root(space, window, cx);
            let below = end(self, row) + px(4.);
            let last = bounds.bottom() - own.height - px(8.);
            let at = point(
                (bounds.right() - own.width - px(18.)).max(origin.x),
                below.clamp(origin.y + px(4.), last.max(origin.y + px(4.))),
            );
            element.prepaint_at(at, window, cx);
            frame.elements.push(element);
        }
        Some(frame)
    }

    /// Decides where the rows are, and scrolls to where the view was asked to be.
    fn place_rows(
        &mut self,
        bounds: Bounds<Pixels>,
        metrics: &Metrics,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<LaidOut> {
        let wrap = self.settings.wrap_lines;
        let margin = self.margin();
        let Body::Rows(rows) = &self.shown.as_ref()?.body else {
            return None;
        };
        if self.metrics.as_ref() != Some(metrics) {
            self.metrics = Some(metrics.clone());
            self.drawn.clear();
        }
        // What the top row was, for when the rows above it change height.
        let before = self.scroll.y();
        let row = self.geometry.row_at(before);
        let row = row.map(|row| self.steady_row(row, before));
        let held = row.map(|row| Goal::Hold {
            row,
            y: self.geometry.top(row) - before,
        });
        let last_wrap = self.geometry.wrap;
        let document = &rows.document;
        self.geometry.margin = margin;
        let laid_out =
            self.geometry
                .update(rows.id, document, rows.numbers, metrics, bounds.size, wrap);
        if laid_out {
            if last_wrap != self.geometry.wrap {
                self.drawn.clear();
            }
            self.marks.clear();
            // The text of a row, and room for the note after it.
            let text = metrics.char * (document.columns as f32 + 26.);
            let over = self.geometry.gutter + text - self.geometry.side;
            let over = if wrap { px(0.) } else { over.max(px(0.)) };
            self.overflow = f64::from(f32::from(over));
        }
        let width = f64::from(f32::from(bounds.size.width)) + self.overflow;
        let line = f64::from(f32::from(metrics.line));
        let mut moved = laid_out | self.make_room();
        if moved {
            self.marks.clear();
        }
        self.scroll.resize(bounds, width, self.geometry.height());
        let goal = self.goal.take();
        let mut cards = LaidOut::new();
        if self.has_cards() {
            // A card is as high as it turns out on its first time on screen, which can bring others
            // there. Each is laid out once in a frame, so this ends.
            loop {
                let (y, height) = (self.scroll.y(), self.scroll.height());
                let goal = goal.as_ref().or(held.as_ref().filter(|_| moved));
                let furthest = (self.geometry.height() - height).max(0.);
                let to = goal.map_or(y, |goal| self.destination(goal, line).clamp(0., furthest));
                let seen = to..to + height;
                if !self.measure_cards(seen, &mut cards, window, cx) {
                    break;
                }
                moved |= self.make_room();
                self.marks.clear();
                self.scroll.resize(bounds, width, self.geometry.height());
            }
        }
        let goal = goal.or(held.filter(|_| moved));
        let now = cx.background_executor().now();
        if let Some(goal) = goal {
            // A diff that wasn't there has nowhere to glide from.
            self.go(goal, line, now, laid_out || cx.reduce_motion());
        }
        self.scroll.go_on(now);
        if self.has_cards() && self.scroll.is_gliding() {
            let y = self.scroll.y();
            let seen = y..y + self.scroll.height();
            if self.measure_cards(seen, &mut cards, window, cx) && self.make_room() {
                self.scroll.resize(bounds, width, self.geometry.height());
            }
        }
        Some(cards)
    }

    /// How far from the top the view is to be.
    fn destination(&self, goal: &Goal, line: f64) -> f64 {
        let (y, height) = (self.scroll.y(), self.scroll.height());
        match goal {
            Goal::Hold { row, y } => self.geometry.top(*row) - y,
            Goal::Top => 0.,
            Goal::Card { key, whole } => {
                let Some((row, top, bottom)) = self.card_span(key) else {
                    return y;
                };
                let margin = if *whole { 2. * line } else { line / 2. };
                let from = if *whole { row } else { top };
                if from >= y + margin && bottom <= y + height - margin {
                    y
                } else if *whole {
                    // In the upper part of the view, with what is above its line.
                    row - (height / 4.).min(height - (bottom - row)).max(margin)
                } else if bottom > y + height - margin {
                    // The end of it, where the buttons are.
                    bottom + margin - height
                } else {
                    from - margin
                }
            }
            Goal::Reveal(rows) | Goal::GlideTo(rows) => {
                let last = rows.end.max(rows.start + 1) - 1;
                let (top, bottom) = (self.geometry.top(rows.start), self.geometry.line_end(last));
                let margin = 2. * line;
                if rows.len() > 1 && (top < y + margin || bottom > y + height - margin) {
                    // A whole change that isn't all in view goes in the upper part of it.
                    top - (height / 4.).min(height - (bottom - top)).max(margin)
                } else if top < y + margin {
                    top - margin
                } else if bottom > y + height - margin {
                    bottom + margin - height
                } else {
                    y
                }
            }
        }
    }

    fn go(&mut self, goal: Goal, line: f64, now: Instant, still: bool) {
        let glides = matches!(goal, Goal::GlideTo(_) | Goal::Card { whole: true, .. });
        let to = self.destination(&goal, line);
        if glides {
            self.scroll.glide_to(to, now, still);
        } else {
            self.scroll.to(self.scroll.x(), to);
        }
    }

    /// `side` is the one it is painted on, in two columns, and `noted` the lines a comment is about.
    fn marked(
        &self,
        row: usize,
        at: At,
        side: Option<Side>,
        noted: Option<&(Side, Range<u32>)>,
        focused: bool,
    ) -> Marked {
        let noted = noted.is_some_and(|(on, lines)| {
            let line = self.document().map(|document| document.line(at));
            let number = line.and_then(|line| on.number(line));
            side.is_none_or(|side| side == *on)
                && number.is_some_and(|number| lines.contains(&number))
        });
        let side = side.unwrap_or(Side::New);
        let hovered = self.hovered.is_some_and(|(own, on)| {
            own == row && (!self.geometry.split || on == side || !self.one_sided())
        });
        Marked {
            picked: self
                .picked
                .as_ref()
                .is_some_and(|picked| picked.lines.contains(&at))
                || noted,
            cursor: focused && self.cursor == Some(row),
            hovered,
            selected: self
                .chars
                .as_ref()
                .filter(|chars| !self.geometry.split || chars.side == side)
                .and_then(|chars| chars.on(row)),
        }
    }

    /// A line's text as it is drawn, from the last frame if it was in it.
    pub(super) fn drawn(&mut self, at: At, palette: &Palette) -> Option<Rc<Drawn>> {
        if let Some(drawn) = self.drawn.get(&at) {
            return Some(drawn.clone());
        }
        let document = self.document()?;
        let drawn = Rc::new(Drawn::new(
            document.line(at),
            document.text(),
            self.geometry.wrap,
            palette,
        ));
        self.drawn.insert(at, drawn.clone());
        Some(drawn)
    }

    /// Keeps a few screens of drawn lines, for scrolling back and forth.
    fn forget_far_lines(&mut self, visible: usize) {
        if self.drawn.len() > visible.max(50) * 12 {
            self.drawn.clear();
        }
    }

    fn paint_line(
        &mut self,
        painter: &mut Painter,
        at: At,
        side: Option<Side>,
        place: &Place,
        marked: &Marked,
        window: &Window,
    ) {
        let Some(drawn) = self.drawn(at, painter.palette) else {
            return;
        };
        let number = self.geometry.number;
        let combined = self.is_combined();
        let trailing = !self.settings.ignore_whitespace && !combined;
        let Some(document) = self.document() else {
            return;
        };
        let line = document.line(at);
        let numbers = match side {
            Some(Side::Old) => vec![line.old_number],
            Some(Side::New) => vec![line.new_number],
            None if self.numbers() == super::geometry::Numbers::Both => {
                vec![line.old_number, line.new_number]
            }
            None => vec![line.new_number.or(line.old_number)],
        };
        if let Some(look) = self.plain.as_ref().and_then(|plain| plain.look.as_ref()) {
            painter.look(look(at.line as usize), place);
        }
        painter.background(line.kind, place, marked);
        painter.numbers(line.kind, &numbers, number, place, marked, window);
        painter.text(line, &drawn, place, marked, trailing, window);
        painter.notes(line, document.ending(at), &drawn, place, window);
    }

    /// Where the changes are in the whole diff, beside the scrollbar.
    fn overview(&mut self, bounds: Bounds<Pixels>, palette: &Palette, frame: &mut Frame) {
        let (all, shown) = (self.geometry.height(), self.scroll.height());
        if all <= shown {
            return;
        }
        if self.marks.is_empty() {
            let Some(document) = self.document() else {
                return;
            };
            let mut marks: Vec<(f32, f32, bool, bool)> = Vec::new();
            for change in &document.changes {
                let at = |row| (self.geometry.top(row) / all * shown) as f32;
                let (top, bottom) = (at(change.rows.start).floor(), at(change.rows.end).ceil());
                match marks.last_mut() {
                    // Many changes share a pixel in a long diff.
                    Some(last) if top <= last.1 => {
                        last.1 = last.1.max(bottom);
                        last.2 |= change.adds;
                        last.3 |= change.removes;
                    }
                    _ => marks.push((top, bottom.max(top + 2.), change.adds, change.removes)),
                }
            }
            self.marks = marks;
        }
        for (top, bottom, adds, removes) in &self.marks {
            let color = match (adds, removes) {
                (true, true) => palette.modified,
                (true, false) => palette.added,
                _ => palette.removed,
            };
            let at = point(bounds.right() - px(5.), bounds.top() + px(*top));
            let mark = Bounds::new(at, size(px(3.), px(bottom - top)));
            let mark = fill(mark, color.opacity(0.75)).corner_radii(px(1.5));
            frame.above.push(mark);
        }
    }

    /// What is under a point of the window.
    pub(super) fn hit(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<Hit> {
        let bounds = self.scroll.viewport();
        let metrics = self.metrics.clone()?;
        let within = f64::from(f32::from(position.y - bounds.top()));
        let y = (self.scroll.y() + within).max(0.);
        let rows = self.document()?.rows.len();
        let row = self.geometry.row_at(y).unwrap_or(rows.checked_sub(1)?);
        let x = position.x - bounds.left();
        let right = self.geometry.split && x >= self.geometry.side;
        let x = if right { x - self.geometry.side } else { x };
        let side = if right || !self.geometry.split {
            Side::New
        } else {
            Side::Old
        };
        let mut hit = Hit {
            row,
            side,
            gutter: x < self.geometry.gutter,
            offset: 0,
            below: y >= self.geometry.line_end(row),
        };
        let Some(at) = self.document()?.rows[row].on(side) else {
            return Some(hit);
        };
        let palette = cx.palette().clone();
        let drawn = self.drawn(at, &palette)?;
        let line = ((y - self.geometry.top(row)) / f64::from(f32::from(metrics.line))) as usize;
        let x = x - self.geometry.gutter + px(self.scroll.x() as f32);
        hit.offset = drawn.offset_at(line, x, &metrics, palette.text, window);
        Some(hit)
    }

    /// Scrolls by the wheel, or by a finger. Shift turns a wheel sideways.
    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line = self
            .metrics
            .as_ref()
            .map_or(px(20.), |metrics| metrics.line);
        let mut delta = event.delta.pixel_delta(line);
        if event.modifiers.shift && delta.x == px(0.) {
            delta = point(delta.y, px(0.));
        }
        let by = |delta: Pixels| -f64::from(f32::from(delta));
        if self.scroll.by(by(delta.x), by(delta.y)) {
            self.goal = None;
            cx.notify();
        }
    }
}

impl Painter<'_> {
    /// A side with no line beside the other's.
    fn blank(&mut self, place: &Place) {
        let bounds = Bounds::new(
            point(place.left, place.top),
            size(place.width, place.height),
        );
        let hatch: Background = pattern_slash(self.palette.border.opacity(0.55), 1., 7.);
        self.frame.behind.push(fill(bounds, self.palette.panel));
        self.frame.behind.push(fill(bounds, hatch));
    }

    /// What another view has to say of the line.
    fn look(&mut self, marks: super::plain::Marks, place: &Place) {
        let left = place.left + place.margin;
        let width = place.width - place.margin;
        let mut quad = |height, color| {
            let bounds = Bounds::new(point(left, place.top), size(width, height));
            self.frame.behind.push(fill(bounds, color));
        };
        if let Some(color) = marks.behind {
            quad(place.height, color);
        }
        if let Some(color) = marks.above {
            quad(px(1.), color);
        }
    }

    fn background(&mut self, kind: LineKind, place: &Place, marked: &Marked) {
        let bounds = Bounds::new(
            point(place.left, place.top),
            size(place.width, place.height),
        );
        let gutter = Bounds::new(
            bounds.origin,
            size(place.text - place.left - px(4.), place.height),
        );
        let color = match kind {
            LineKind::Context => None,
            LineKind::Added => Some(self.palette.added_line),
            LineKind::Removed => Some(self.palette.removed_line),
        };
        if let Some(color) = color {
            self.frame.behind.push(fill(bounds, color));
            // Once more, so that the numbers stand on a stronger tint than the text.
            if !marked.picked {
                self.frame.behind.push(fill(gutter, color.opacity(0.6)));
            }
        }
        if marked.picked {
            // The numbers say that it is chosen, and the text keeps saying what it is.
            let chosen = self.palette.accent.opacity(0.26);
            self.frame.behind.push(fill(gutter, chosen));
            let quiet = self.palette.row_selected.opacity(0.4);
            self.frame.behind.push(fill(bounds, quiet));
            let bar = Bounds::new(bounds.origin, size(px(3.), place.height));
            self.frame.gutter.push(fill(bar, self.palette.accent));
        } else if marked.hovered && kind != LineKind::Context && self.frame.selectable {
            self.frame
                .behind
                .push(fill(gutter, self.palette.row_selected));
        }
        if marked.cursor {
            self.frame.behind.push(fill(bounds, self.palette.row_hover));
            let line = |top| Bounds::new(point(place.left, top), size(place.width, px(1.)));
            let color = self.palette.accent.opacity(0.45);
            self.frame.gutter.push(fill(line(place.top), color));
            let bottom = place.top + place.height - px(1.);
            self.frame.gutter.push(fill(line(bottom), color));
        }
    }

    fn numbers(
        &mut self,
        kind: LineKind,
        numbers: &[Option<u32>],
        width: Pixels,
        place: &Place,
        marked: &Marked,
        window: &Window,
    ) {
        let color = match kind {
            _ if marked.picked || marked.cursor => self.palette.text,
            LineKind::Context => self.palette.muted,
            // Enough more to be read on the tint as well as the others are.
            _ => self.palette.muted.blend(self.palette.text.opacity(0.45)),
        };
        for (index, number) in numbers.iter().enumerate() {
            let Some(number) = number else {
                continue;
            };
            let text = self.shape(number.to_string().into(), color, window);
            let right = place.left + place.margin + width * (index + 1) as f32 - px(2.);
            let at = point(right - text.width(), place.top);
            self.frame.gutter_text.push((text, at));
        }
        let (mark, color) = match kind {
            LineKind::Context => return,
            LineKind::Added => ("+", self.palette.added),
            LineKind::Removed => ("\u{2212}", self.palette.removed),
        };
        let color = if marked.picked {
            color.blend(self.palette.text.opacity(0.5))
        } else {
            color
        };
        let text = self.shape(mark.into(), color, window);
        let left = place.left + place.margin + width * numbers.len() as f32 + self.metrics.char;
        self.frame.gutter_text.push((text, point(left, place.top)));
    }

    fn text(
        &mut self,
        line: &DiffLine,
        drawn: &Drawn,
        place: &Place,
        marked: &Marked,
        trailing: bool,
        window: &Window,
    ) {
        let (metrics, plain) = (self.metrics, self.palette.text);
        let clip = self.frame.sides[place.slot].clip;
        let word = match line.kind {
            LineKind::Removed => self.palette.removed_word,
            _ => self.palette.added_word,
        };
        // Whitespace that is the change itself, or that a new line ends with, is drawn.
        let body = text::body(&line.content);
        let blank = |range: &Range<usize>| {
            let range = range.start.min(body.len())..range.end.min(body.len());
            !range.is_empty() && body[range].iter().all(|b| matches!(b, b' ' | b'\t'))
        };
        let ends = body.trim_ascii_end().len()..body.len();
        let ends = (trailing && line.kind == LineKind::Added && blank(&ends)).then_some(ends);
        let blanks = line.changed.iter().filter(|range| blank(range));
        let blanks: Vec<_> = blanks.cloned().chain(ends.clone()).collect();

        for (index, piece) in drawn.pieces.iter().enumerate() {
            let left = place.text + metrics.char * piece.column as f32 - self.scroll_x;
            let top = place.top + metrics.line * piece.row as f32;
            // Only what a long line has on screen, with room for characters wider than a digit.
            let columns = metrics.char * (piece.range.len() as f32 * 2. + 1.);
            let below = top >= clip.bottom() || top + metrics.line <= clip.top();
            if below || left >= clip.right() || left + columns <= clip.left() {
                continue;
            }
            let x = |offset: usize| {
                let origin = place.text - self.scroll_x;
                origin + drawn.position(index, offset, metrics, plain, window)
            };
            let area = |range: &Range<usize>| {
                let start = range.start.max(piece.range.start);
                let end = range.end.min(piece.range.end);
                (start < end).then(|| {
                    let (start, end) = (x(start), x(end));
                    Bounds::new(point(start, top), size(end - start, metrics.line))
                })
            };
            let quads = &mut self.frame.sides[place.slot].quads;
            for changed in &line.changed {
                if let Some(mut area) = area(&drawn.display.range(changed)) {
                    // Clear of the lines above and below, so that each word is one by itself.
                    area.origin.y += px(1.);
                    area.size.height -= px(2.);
                    quads.push(fill(area, word).corner_radii(px(3.)));
                }
            }
            if let Some(area) = ends
                .as_ref()
                .and_then(|ends| area(&drawn.display.range(ends)))
            {
                quads.push(fill(area, self.palette.warning.opacity(0.3)).corner_radii(px(2.)));
            }
            for area in drawn.display.codes.iter().filter_map(&area) {
                quads.push(fill(area, self.palette.warning.opacity(0.3)).corner_radii(px(2.)));
            }
            if let Some(selected) = &marked.selected {
                let own = selected.start.max(piece.range.start)..selected.end;
                let mut found = area(&own);
                // A line selected past its end shows it, an empty one too.
                if selected.end == usize::MAX && index + 1 == drawn.pieces.len() {
                    let end = metrics.char * 0.6;
                    match &mut found {
                        Some(area) => area.size.width += end,
                        None => {
                            let at = point(x(own.start.min(piece.range.end)), top);
                            found = Some(Bounds::new(at, size(end, metrics.line)));
                        }
                    }
                }
                if let Some(area) = found {
                    quads.push(fill(area, self.palette.accent.opacity(0.35)));
                }
            }
            let mut marks = Vec::new();
            for range in &blanks {
                for byte in range.clone() {
                    let own = drawn.display.range(&(byte..byte + 1));
                    if piece.range.contains(&own.start) {
                        marks.push((
                            if body[byte] == b'\t' {
                                "\u{2192}"
                            } else {
                                "\u{b7}"
                            },
                            x(own.start),
                        ));
                    }
                }
            }
            for (mark, left) in marks {
                let mark = self.shape(mark.into(), self.palette.muted, window);
                self.frame.sides[place.slot]
                    .text
                    .push((mark, point(left, top)));
            }
            let shaped = drawn.shaped(index, metrics, plain, window).clone();
            self.frame.sides[place.slot]
                .text
                .push((shaped, point(left, top)));
        }
    }

    /// What is said after a line: its ending, when that is the change, that it has none, and how
    /// much of it isn't shown.
    fn notes(
        &mut self,
        line: &DiffLine,
        ending: Option<Ending>,
        drawn: &Drawn,
        place: &Place,
        window: &Window,
    ) {
        let clip = self.frame.sides[place.slot].clip;
        let (word, color) = match line.kind {
            LineKind::Added => (self.palette.added_word, self.palette.added),
            LineKind::Removed => (self.palette.removed_word, self.palette.removed),
            LineKind::Context => (self.palette.row_hover, self.palette.muted),
        };
        let mut notes: Vec<(SharedString, Hsla, Hsla)> = Vec::new();
        match ending {
            Some(Ending::CrLf) => notes.push(("CRLF".into(), word, color)),
            Some(Ending::Lf) => notes.push(("LF".into(), word, color)),
            _ => {}
        }
        if line.no_newline {
            let quiet = self.palette.row_hover;
            notes.push((
                "No newline at end of file".into(),
                quiet,
                self.palette.muted,
            ));
        }
        let small = self.metrics.font_size * 0.8;
        let chip = |text: ShapedLine, left: Pixels, top: Pixels, back: Hsla| {
            let height = (self.metrics.line - px(6.)).max(px(10.));
            let area = Bounds::new(
                point(left, top + px(3.)),
                size(text.width() + px(10.), height),
            );
            let quad = fill(area, back).corner_radii(px(3.));
            (quad, (text, point(left + px(5.), top)))
        };
        let last = drawn.pieces.len() - 1;
        let row = place.top + self.metrics.line * drawn.pieces[last].row as f32;
        if !notes.is_empty() {
            let end = drawn.display.text.len();
            let plain = self.palette.text;
            let end = drawn.position(last, end, self.metrics, plain, window);
            let mut left = place.text + end - self.scroll_x + self.metrics.char * 1.5;
            for (text, back, color) in notes {
                let (quad, text) = chip(self.shape_at(text, small, color, window), left, row, back);
                left = quad.bounds.right() + px(6.);
                let side = &mut self.frame.sides[place.slot];
                side.quads.push(quad);
                side.text.push(text);
            }
        }
        if drawn.display.cut > 0 {
            let text = format!("Cut: {} more characters", thousands(drawn.display.cut));
            let text = self.shape_at(text.into(), small, self.palette.text, window);
            let left = clip.right() - text.width() - px(24.);
            let (quad, text) = chip(text, left, row, self.palette.raised);
            let quad = quad.border_widths(px(1.)).border_color(self.palette.border);
            self.frame.above.push(quad);
            self.frame.above_text.push(text);
        }
    }

    fn shape(&self, text: SharedString, color: Hsla, window: &Window) -> ShapedLine {
        self.shape_at(text, self.metrics.font_size, color, window)
    }

    fn shape_at(
        &self,
        text: SharedString,
        font_size: Pixels,
        color: Hsla,
        window: &Window,
    ) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: self.metrics.font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .shape_line(text, font_size, &[run], None)
    }
}

/// `1234567` as `1,234,567`.
pub fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Text selected with the pointer, from one place to another of one side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chars {
    pub side: Side,
    /// What the first press took: a place, a word or a line. A drag never gives it up.
    origin: (Spot, Spot),
    pub start: Spot,
    pub end: Spot,
    pub unit: Unit,
}

/// A row, and a place in its line's text. `usize::MAX` is past the end, the line's ending taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Spot {
    pub row: usize,
    pub offset: usize,
}

impl Chars {
    pub fn new(side: Side, unit: Unit, range: (Spot, Spot)) -> Self {
        Self {
            side,
            origin: range,
            start: range.0,
            end: range.1,
            unit,
        }
    }

    /// Takes everything from where it began to this too.
    pub fn extend(&mut self, range: (Spot, Spot)) {
        self.start = self.origin.0.min(range.0);
        self.end = self.origin.1.max(range.1);
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// What it takes of a row.
    pub fn on(&self, row: usize) -> Option<Range<usize>> {
        if row < self.start.row || row > self.end.row || self.is_empty() {
            return None;
        }
        let start = if row == self.start.row {
            self.start.offset
        } else {
            0
        };
        let end = if row == self.end.row {
            self.end.offset
        } else {
            usize::MAX
        };
        (start < end).then_some(start..end)
    }
}
