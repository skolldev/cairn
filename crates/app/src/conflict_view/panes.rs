//! The two sides, drawn by one element: only the rows on screen are laid out, and only the
//! headings are elements of their own.

use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use cairn_repo::merge::{ChunkKind, Pick, Source};
use gpui::{
    App, AvailableSpace, Background, Bounds, Context, CursorStyle, Element, ElementId, Entity,
    GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollEvent,
    ShapedLine, SharedString, Style, TextAlign, TextRun, TransformationMatrix, Window, fill,
    outline, pattern_slash, point, px, relative, size,
};
use gpui_component::ActiveTheme as _;

use super::draft::{Draft, source_color};
use super::sides::{Row, Sides};
use super::{ConflictView, Goal, Pane};
use crate::diff_view::body::{Drawn, MARKS};
use crate::diff_view::geometry::Metrics;
use crate::icons::IconName;
use crate::theme::{ActivePalette, Palette};

/// The height of the strip over a conflict, and of the one over a version's lines.
pub const HEADING: f32 = 30.;
const VERSION: f32 = 24.;
const FOOT: f32 = 60.;
/// The column a line is ticked in.
const TICK: f32 = 22.;
/// Under this width the sides stand one under the other.
pub const NARROW: f32 = 620.;

/// Where the rows are.
#[derive(Default)]
pub struct Placed {
    /// The sides this is of, by number, and what else it depends on.
    key: Option<(u64, Bounds<Pixels>, Pixels, Pixels)>,
    /// Where each row starts, and the end of the last.
    tops: Vec<f64>,
    /// One side's width.
    pub side: Pixels,
    pub split: bool,
    /// Left of the text: the ticks and the numbers.
    gutter: Pixels,
}

impl Placed {
    pub fn is_ready(&self) -> bool {
        self.key.is_some()
    }

    /// Where a row starts, or the last one ends.
    pub fn top(&self, row: usize) -> f64 {
        self.tops
            .get(row)
            .or(self.tops.last())
            .copied()
            .unwrap_or(0.)
    }

    pub fn height(&self) -> f64 {
        self.tops.last().copied().unwrap_or(0.)
    }

    pub fn row_at(&self, y: f64) -> Option<usize> {
        let row = self.tops.partition_point(|&top| top <= y);
        (row > 0 && row < self.tops.len()).then(|| row - 1)
    }

    fn visible(&self, from: f64, height: f64) -> Range<usize> {
        let rows = self.tops.len().saturating_sub(1);
        let start = self.tops.partition_point(|&top| top <= from);
        let end = self.tops.partition_point(|&top| top < from + height);
        start.saturating_sub(1)..end.min(rows)
    }

    fn update(&mut self, id: u64, sides: &Sides, metrics: &Metrics, bounds: Bounds<Pixels>) {
        let key = (id, bounds, metrics.char, metrics.line);
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        self.split = sides.split;
        let digits = sides.last_number().ilog10() as f32 + 1.;
        let numbers = metrics.char * digits.max(3.) + px(14.);
        self.gutter = (px(TICK) + numbers).round();
        self.side = if sides.split {
            (bounds.size.width / 2.).round()
        } else {
            bounds.size.width
        };
        self.tops.clear();
        self.tops.reserve(sides.rows.len() + 1);
        let line = f64::from(f32::from(metrics.line));
        let mut top = 0f64;
        for row in &sides.rows {
            self.tops.push(top);
            top += match row {
                Row::Heading(_) => f64::from(HEADING),
                Row::Version(..) => f64::from(VERSION),
                Row::Tail => f64::from(FOOT),
                Row::Pair { .. } | Row::One { .. } => line,
            };
        }
        self.tops.push(top);
    }
}

/// Where the pointer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    pub row: usize,
    /// 1 on the right side, and 0 elsewhere.
    pub slot: usize,
}

pub struct SidesElement {
    view: Entity<ConflictView>,
}

impl SidesElement {
    pub fn new(view: Entity<ConflictView>) -> Self {
        Self { view }
    }
}

type Text = (ShapedLine, Point<Pixels>);

pub struct Frame {
    behind: Vec<PaintQuad>,
    /// Each side's text and what lies right behind it, cut off at the side's edges.
    sides: Vec<(Bounds<Pixels>, Vec<PaintQuad>, Vec<Text>)>,
    above: Vec<PaintQuad>,
    numbers: Vec<Text>,
    ticks: Vec<(Bounds<Pixels>, Hsla)>,
    elements: Vec<gpui::AnyElement>,
    line: Pixels,
    hitbox: Hitbox,
    /// The rows with a line that can be taken, for the pointer.
    hovers_line: bool,
}

impl Element for SidesElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Frame>;

    fn id(&self) -> Option<ElementId> {
        Some("conflict-sides".into())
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
        let text = |all: &[Text], window: &mut Window, cx: &mut App| {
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
            for (clip, behind, lines) in &mut frame.sides {
                let mask = gpui::ContentMask { bounds: *clip };
                window.with_content_mask(Some(mask), |window| {
                    quads(behind, window);
                    text(lines, window, cx);
                });
            }
            quads(&mut frame.above, window);
            text(&frame.numbers, window, cx);
            for (bounds, color) in &frame.ticks {
                let _ = window.paint_svg(
                    *bounds,
                    IconName::Check.path(),
                    None,
                    TransformationMatrix::unit(),
                    *color,
                    cx,
                );
            }
            for element in &mut frame.elements {
                element.paint(window, cx);
            }
        });
        if frame.hovers_line {
            window.set_cursor_style(CursorStyle::PointingHand, &frame.hitbox);
        }
        self.listen(&frame.hitbox, window);
    }
}

impl SidesElement {
    fn listen(&self, hitbox: &Hitbox, window: &mut Window) {
        let (view, own) = (self.view.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase.bubble() && own.should_handle_scroll(window) {
                view.update(cx, |view, cx| view.wheel(event, cx));
                cx.stop_propagation();
            }
        });
        let (view, own) = (self.view.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase.bubble() && event.button == MouseButton::Left && own.is_hovered(window) {
                view.update(cx, |view, cx| view.mouse_down(event, window, cx));
            }
        });
        let (view, own) = (self.view.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() {
                let inside = own.is_hovered(window);
                view.update(cx, |view, cx| view.mouse_moved(event, inside, window, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase.bubble() && event.button == MouseButton::Left {
                view.update(cx, |view, cx| view.mouse_up(cx));
            }
        });
    }
}

/// One line about to be painted.
struct Cell<'a> {
    left: Pixels,
    width: Pixels,
    top: Pixels,
    /// Which of the frame's sides its text is in.
    clip: usize,
    pick: Option<Pick>,
    slot: usize,
    row: usize,
    draft: &'a Draft,
    sides: &'a Sides,
    now: Instant,
}

impl ConflictView {
    fn lay_out(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Frame> {
        let theme = cx.theme();
        let font = gpui::font(theme.mono_font_family.clone());
        let metrics = Metrics::new(font, theme.mono_font_size, window);
        let split = bounds.size.width >= px(NARROW);
        if self.draft()?.split != split {
            self.set_split(split);
        }
        if self.metrics.as_ref() != Some(&metrics) {
            self.metrics = Some(metrics.clone());
            self.drawn.clear();
        }
        let line = f64::from(f32::from(metrics.line));
        // The place in the file stays when the rows get another size.
        let before = self.scroll.y();
        let held = self.placed.is_ready().then(|| self.placed.row_at(before));
        let id = self.layouts;
        let open = self.open.as_ref()?.draft()?;
        let sides = open.sides.clone();
        let old = self.placed.key;
        self.placed.update(id, &sides, &metrics, bounds);
        let text = metrics.char * (sides.columns() as f32 + 4.);
        let over = (self.placed.gutter + text - self.placed.side).max(px(0.));
        let width = f64::from(f32::from(bounds.size.width + over));
        self.scroll.resize(bounds, width, self.placed.height());
        let resized = old.is_some_and(|(own, ..)| own == id) && old != self.placed.key;
        let goal = self.goal.take().or_else(|| {
            let row = held.flatten().filter(|_| resized)?;
            Some(Goal::Row(row))
        });
        if let Some(goal) = goal {
            self.go(goal, line, cx);
        }
        let now = cx.background_executor().now();
        let left = self.scroll.go_on(now);
        self.glide_result(left.unwrap_or(0.), cx);
        self.follow_sides(cx);
        self.settling.take_if(|(_, left)| !left.moving(now));
        if self.scroll.is_gliding() || self.settling.is_some() {
            window.request_animation_frame();
        }

        let palette = cx.palette().clone();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let (side, gutter) = (self.placed.side, self.placed.gutter);
        let slots = if sides.split { 2 } else { 1 };
        // The marks beside the scrollbar stand clear of the code.
        let marks = if self.placed.height() > self.scroll.height() {
            px(MARKS)
        } else {
            px(0.)
        };
        let clips = (0..slots).map(|slot| {
            let left = bounds.left() + side * slot as f32 + gutter;
            let end = if slot + 1 == slots { marks } else { px(0.) };
            let clip = Bounds::new(
                point(left, bounds.top()),
                size(side - gutter - end, bounds.size.height),
            );
            (clip, Vec::new(), Vec::new())
        });
        // The lines of the base go across both.
        let whole = Bounds::new(
            point(bounds.left() + gutter, bounds.top()),
            size(bounds.size.width - gutter, bounds.size.height),
        );
        let clips = clips.chain([(whole, Vec::new(), Vec::new())]);
        let mut frame = Frame {
            behind: Vec::new(),
            sides: clips.collect(),
            above: Vec::new(),
            numbers: Vec::new(),
            ticks: Vec::new(),
            elements: Vec::new(),
            line: metrics.line,
            hitbox,
            hovers_line: false,
        };
        let scroll_y = self.scroll.y();
        let visible = self.placed.visible(scroll_y, self.scroll.height());
        if self.drawn.len() > visible.len().max(50) * 16 {
            self.drawn.clear();
        }
        let focused = self.focus.is_focused(window);
        let current = self.current();
        let mut elements = Vec::new();
        for index in visible {
            let top = bounds.top() + px((self.placed.top(index) - scroll_y) as f32);
            let height = px((self.placed.top(index + 1) - self.placed.top(index)) as f32);
            let whole = Bounds::new(point(bounds.left(), top), size(bounds.size.width, height));
            match sides.rows[index] {
                Row::Heading(conflict) => elements.push((
                    self.heading(conflict, current == Some(conflict), side, cx),
                    whole,
                )),
                Row::Version(conflict, source) => {
                    elements.push((self.version_heading(conflict, source, cx), whole));
                }
                Row::Tail => {}
                row @ (Row::Pair { .. } | Row::One { .. }) => {
                    let across = matches!(row, Row::One { .. });
                    for slot in 0..if across { 1 } else { slots } {
                        let pick = row.line(slot);
                        let drawn = pick.and_then(|pick| self.drawn_line(pick, &palette));
                        let cell = Cell {
                            left: bounds.left() + side * slot as f32,
                            width: if across { bounds.size.width } else { side },
                            clip: if across { slots } else { slot },
                            top,
                            pick,
                            slot,
                            row: index,
                            draft: &self.open.as_ref()?.draft()?.draft,
                            sides: &sides,
                            now,
                        };
                        self.paint_line(
                            &cell, drawn, focused, &palette, &metrics, &mut frame, window,
                        );
                    }
                }
            }
        }
        if sides.split {
            let end = px((self.placed.height() - f64::from(FOOT) - scroll_y) as f32);
            let middle = Bounds::new(
                point(bounds.left() + side - px(1.), bounds.top()),
                size(px(1.), end.min(bounds.size.height).max(px(0.))),
            );
            frame.above.push(fill(middle, palette.border));
        }
        self.overview(&sides, bounds, &palette, &mut frame);
        for (mut element, at) in elements {
            let space = at.size.map(AvailableSpace::Definite);
            element.prepaint_as_root(at.origin, space, window, cx);
            frame.elements.push(element);
        }
        frame.hovers_line = self
            .hovered
            .is_some_and(|hit| self.conflict_line(hit).is_some());
        Some(frame)
    }

    /// A line's text as it is drawn, from the last frame if it was in it.
    fn drawn_line(&mut self, pick: Pick, palette: &Palette) -> Option<Rc<Drawn>> {
        if let Some(drawn) = self.drawn.get(&pick) {
            return Some(drawn.clone());
        }
        let open = self.open.as_ref()?.draft()?;
        let content = open.draft.merge.version(pick.source).line(pick.line);
        let spans = open.spans(pick);
        let drawn = Rc::new(Drawn::of(content, spans, None, palette));
        self.drawn.insert(pick, drawn.clone());
        Some(drawn)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_line(
        &self,
        cell: &Cell,
        drawn: Option<Rc<Drawn>>,
        focused: bool,
        palette: &Palette,
        metrics: &Metrics,
        frame: &mut Frame,
        window: &Window,
    ) {
        let gutter = self.placed.gutter;
        let line = metrics.line;
        let bounds = Bounds::new(point(cell.left, cell.top), size(cell.width, line));
        let Some((pick, drawn)) = cell.pick.zip(drawn) else {
            let hatch: Background = pattern_slash(palette.border.opacity(0.55), 1., 7.);
            frame.behind.push(fill(bounds, palette.panel));
            frame.behind.push(fill(bounds, hatch));
            return;
        };
        let row = cell.sides.rows[cell.row];
        let chunk = row.chunk().expect("a line is in a chunk");
        let kind = cell.sides.merge.chunks[chunk].kind;
        let color = source_color(pick.source, palette);
        let compared = cell.sides.compared(chunk, pick);
        let conflict = cell.sides.conflict_of(chunk);
        let state = conflict.map(|conflict| &cell.draft.states[conflict]);
        let taken = state.is_some_and(|state| state.has(pick));
        // Settled, and without this line.
        let left_out = state.is_some_and(|state| !state.open) && !taken;
        let strength = if palette.dark { 1. } else { 0.85 };

        // More of its colour for a moment, when it has just been taken.
        let settling = conflict.map_or(0., |index| self.settling(index, cell.now));

        // What the line is, behind it.
        match kind {
            ChunkKind::Same => {}
            ChunkKind::Conflict => {
                let alpha = match (taken, left_out) {
                    (true, _) => 0.2 + 0.2 * settling,
                    (_, true) => 0.04,
                    _ => 0.11,
                };
                frame
                    .behind
                    .push(fill(bounds, color.opacity(alpha * strength)));
                if taken {
                    let bar = Bounds::new(bounds.origin, size(px(3.), line));
                    frame.above.push(fill(bar, color));
                }
            }
            // The one that changed it, and that the file already has.
            ChunkKind::Ours | ChunkKind::Theirs => {
                let own = (kind == ChunkKind::Ours) == (pick.source == Source::Ours);
                if own {
                    frame
                        .behind
                        .push(fill(bounds, color.opacity(0.06 * strength)));
                    let bar = Bounds::new(bounds.origin, size(px(2.), line));
                    frame.above.push(fill(bar, color.opacity(0.5)));
                }
            }
            ChunkKind::Edited => {
                let color = palette.muted.opacity(0.08);
                frame.behind.push(fill(bounds, color));
            }
        }

        // The text, and the words that differ.
        let x = cell.left + gutter - px(self.scroll.x() as f32);
        let slot = cell.slot;
        let plain = palette.text;
        for (index, piece) in drawn.pieces.iter().enumerate() {
            let left = x + metrics.char * piece.column as f32;
            let clip = frame.sides[cell.clip].0;
            let columns = metrics.char * (piece.range.len() as f32 * 2. + 1.);
            if left >= clip.right() || left + columns <= clip.left() {
                continue;
            }
            // In what one side changed, only that side's words are a change.
            let own = match kind {
                ChunkKind::Ours => pick.source == Source::Ours,
                ChunkKind::Theirs => pick.source == Source::Theirs,
                ChunkKind::Edited => false,
                _ => true,
            };
            let words = compared.filter(|_| own).into_iter();
            for word in words.flat_map(|compared| &compared.words) {
                let word = drawn.display.range(word);
                let (start, end) = (
                    word.start.max(piece.range.start),
                    word.end.min(piece.range.end),
                );
                if start < end {
                    let at = |offset| x + drawn.position(index, offset, metrics, plain, window);
                    let (from, to) = (at(start), at(end));
                    let area = Bounds::new(point(from, cell.top), size(to - from, line));
                    let color = color.opacity(if left_out { 0.1 } else { 0.3 });
                    let quad = fill(area, color).corner_radii(px(2.));
                    frame.sides[cell.clip].1.push(quad);
                }
            }
            let shaped = drawn.shaped(index, metrics, plain, window).clone();
            frame.sides[cell.clip]
                .2
                .push((shaped, point(left, cell.top)));
        }
        if left_out {
            // Over the text, so that what isn't taken steps back.
            frame
                .above
                .push(fill(bounds, palette.background.opacity(0.35)));
        }

        let hovered = self.hovered
            == Some(Hit {
                row: cell.row,
                slot,
            });
        let number = {
            let color = if taken || hovered {
                palette.text
            } else {
                palette.muted.opacity(if left_out { 0.5 } else { 0.85 })
            };
            shape((pick.line + 1).to_string().into(), color, metrics, window)
        };
        let right = cell.left + gutter - px(9.) - number.width();
        frame.numbers.push((number, point(right, cell.top)));

        if conflict.is_some() {
            let tick = px(13.);
            let at = point(cell.left + px(7.), cell.top + ((line - tick) / 2.).round());
            let tick = Bounds::new(at, size(tick, tick));
            if taken {
                frame.above.push(fill(tick, color).corner_radii(px(3.)));
                let inside = tick.inset(px(1.5));
                frame.ticks.push((inside, palette.background));
            } else if hovered {
                let quad = outline(tick, color, gpui::BorderStyle::Solid);
                frame.above.push(quad.corner_radii(px(3.)));
            } else if !left_out {
                let color = color.opacity(0.4);
                let quad = outline(tick, color, gpui::BorderStyle::Solid);
                frame.above.push(quad.corner_radii(px(3.)));
            }
        }
        if focused && self.cursor == Some((cell.row, slot)) {
            let color = palette.accent.opacity(0.7);
            frame
                .above
                .push(outline(bounds, color, gpui::BorderStyle::Solid));
        }
    }

    /// Where the conflicts are in the whole file, beside the scrollbar.
    fn overview(
        &self,
        sides: &Sides,
        bounds: Bounds<Pixels>,
        palette: &Palette,
        frame: &mut Frame,
    ) {
        let (all, shown) = (self.placed.height(), self.scroll.height());
        let Some(open) = self.open.as_ref().and_then(|open| open.draft()) else {
            return;
        };
        if all <= shown {
            return;
        }
        for (rows, state) in sides.conflicts.iter().zip(&open.draft.states) {
            let at = |row| (self.placed.top(row) / all * shown) as f32;
            let (top, bottom) = (at(rows.start).floor(), at(rows.end).ceil());
            let color = if state.open {
                palette.conflicted
            } else {
                palette.success
            };
            let mark = Bounds::new(
                point(bounds.right() - px(5.), bounds.top() + px(top)),
                size(px(3.), px((bottom - top).max(3.))),
            );
            let mark = fill(mark, color.opacity(0.85)).corner_radii(px(1.5));
            frame.above.push(mark);
        }
    }

    /// Scrolls to where the view was asked to be.
    fn go(&mut self, goal: Goal, line: f64, cx: &mut Context<Self>) {
        let (y, height) = (self.scroll.y(), self.scroll.height());
        match goal {
            Goal::Row(row) => {
                self.scroll.to(self.scroll.x(), self.placed.top(row));
            }
            Goal::Reveal(row) => {
                let (top, bottom) = (self.placed.top(row), self.placed.top(row + 1));
                let to = if top < y + line {
                    top - 2. * line
                } else if bottom > y + height - line {
                    bottom + 2. * line - height
                } else {
                    return;
                };
                self.scroll.to(self.scroll.x(), to);
            }
            Goal::Conflict(index) | Goal::GlideTo(index) => {
                let Some(open) = self.open.as_ref().and_then(|open| open.draft()) else {
                    return;
                };
                let Some(rows) = open.sides.conflicts.get(index) else {
                    return;
                };
                // All of it if it fits, with a few lines of what is around it above.
                let (top, bottom) = (self.placed.top(rows.start), self.placed.top(rows.end));
                let above = (height - (bottom - top)).clamp(2. * line, 5. * line);
                let y = top - above.min(height / 4.);
                let start = open.draft.rows(index, cx).start;
                let editor = open.draft.editor.read(cx);
                let line = editor
                    .line_height()
                    .map_or(line, |line| f32::from(line).into());
                let to = (start as f64 * line - 2. * line).max(0.);
                self.result_way = Some((-editor.scroll_y_f64(), to));
                if matches!(goal, Goal::GlideTo(_)) {
                    let now = cx.background_executor().now();
                    self.scroll.glide_to(y, now, cx.reduce_motion());
                } else {
                    self.scroll.to(self.scroll.x(), y);
                }
                self.driver = Pane::Sides;
            }
        }
    }

    /// The conflict and the line a point is on, if it is a line one can take.
    pub(super) fn conflict_line(&self, hit: Hit) -> Option<(usize, Pick)> {
        let open = self.open.as_ref()?.draft()?;
        let row = *open.sides.rows.get(hit.row)?;
        let conflict = open.sides.conflict_of(row.chunk()?)?;
        Some((conflict, row.line(hit.slot)?))
    }

    fn hit(&self, position: Point<Pixels>) -> Option<Hit> {
        let bounds = self.scroll.viewport();
        let y = self.scroll.y() + f64::from(f32::from(position.y - bounds.top()));
        let row = self.placed.row_at(y)?;
        let right = self.placed.split && position.x - bounds.left() >= self.placed.side;
        let open = self.open.as_ref()?.draft()?;
        let across = matches!(open.sides.rows[row], Row::One { .. });
        Some(Hit {
            row,
            slot: usize::from(right && !across),
        })
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let line = self.metrics.as_ref().map_or(px(20.), |m| m.line);
        let mut delta = event.delta.pixel_delta(line);
        if event.modifiers.shift && delta.x == px(0.) {
            delta = point(delta.y, px(0.));
        }
        let by = |delta: Pixels| -f64::from(f32::from(delta));
        self.driver = Pane::Sides;
        if self.scroll.by(by(delta.x), by(delta.y)) {
            self.goal = None;
            self.result_way = None;
            cx.notify();
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.driver = Pane::Sides;
        self.take_focus(window, cx);
        let Some(hit) = self.hit(event.position) else {
            return;
        };
        let Some((conflict, pick)) = self.conflict_line(hit) else {
            return;
        };
        self.cursor = Some((hit.row, hit.slot));
        let Some(open) = self.open.as_ref().and_then(|open| open.draft()) else {
            return;
        };
        let taking = !open.draft.states[conflict].has(pick);
        self.drag = Some((hit.slot, taking));
        self.set_lines(conflict, &[pick], taking, window, cx);
    }

    fn mouse_moved(
        &mut self,
        event: &MouseMoveEvent,
        inside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hit = inside.then(|| self.hit(event.position)).flatten();
        if inside && self.driver != Pane::Sides {
            self.driver = Pane::Sides;
            self.synced = self.scroll.y();
        }
        if let Some((slot, taking)) = self.drag {
            if !event.dragging() {
                self.drag = None;
            } else if let Some(hit) = hit.filter(|hit| hit.slot == slot)
                && let Some((from, _)) = self.cursor.filter(|(row, _)| *row != hit.row)
                && let Some((conflict, _)) = self.conflict_line(hit)
            {
                // Every line in between too: a fast pointer passes some by.
                let picks: Vec<Pick> = (from.min(hit.row)..=from.max(hit.row))
                    .filter_map(|row| self.conflict_line(Hit { row, slot }))
                    .filter(|(own, _)| *own == conflict)
                    .map(|(_, pick)| pick)
                    .collect();
                self.cursor = Some((hit.row, slot));
                self.set_lines(conflict, &picks, taking, window, cx);
            }
        }
        if hit != self.hovered {
            self.hovered = hit;
            cx.notify();
        }
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }
}

fn shape(text: SharedString, color: Hsla, metrics: &Metrics, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: metrics.font.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text, metrics.font_size, &[run], None)
}
