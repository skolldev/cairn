//! The rows on screen, drawn afresh each frame from the scroll position.

use cairn_graph::Layout;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Element, ElementId, Empty, GlobalElementId,
    HighlightStyle, Hsla, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, ScrollDelta, ScrollEvent, SharedString, Size, Style,
    Styled, StyledText, Window, canvas, div, fill, point, prelude::*, px, relative, size, svg,
};
use gpui_component::scroll::Scrollbar;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon};

use super::badges::{Badge, Kind, fit};
use super::commits::{Key, Text};
use super::lanes::{Backdrop, Colors, Grid, Node, Picture, Shape, columns, paint, width};
use super::scroll::ROW;
use super::{GraphView, date, search, stone};
use crate::icons::{CAIRN, IconName};
use crate::settings::Settings;
use crate::theme::{ActivePalette, Palette};
use crate::when;

/// Lines a notch of the wheel scrolls are this high: Windows asks for three at a time.
const WHEEL_LINE: f32 = ROW;
/// No badge is wider, however long its branch's name.
const BADGE: f32 = 220.;
const BADGE_ICON: f32 = 12.;
const BADGE_GAP: f32 = 4.;
/// What the count of the badges that don't fit takes.
const MORE: f32 = 36.;
/// Inside a badge, on both sides.
const BADGE_PAD: f32 = 5.;
/// The space for the scrollbar.
const SCROLLBAR: f32 = 14.;
const GAP: f32 = 12.;

/// What the user drags to give the lanes more or less room.
struct DragLanes;
/// What the user drags to scroll the lanes sideways.
struct DragPan;

/// Builds its content once it knows how much room there is, and gives it all of that.
pub struct Fill<F>(Option<F>);

impl<F> Fill<F> {
    pub fn new(build: F) -> Self {
        Self(Some(build))
    }
}

impl<F> Element for Fill<F>
where
    F: FnOnce(Bounds<Pixels>, &mut Window, &mut App) -> AnyElement + 'static,
{
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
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
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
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
    ) -> Option<AnyElement> {
        let mut content = (self.0.take()?)(bounds, window, cx);
        let space = Size {
            width: AvailableSpace::Definite(bounds.size.width),
            height: AvailableSpace::Definite(bounds.size.height),
        };
        content.prepaint_as_root(bounds.origin, space, window, cx);
        Some(content)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        content: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(content) = content {
            content.paint(window, cx);
        }
    }
}

/// The columns right of the subject, each left out where it would take the subject's room.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Columns {
    subject: f32,
    author: Option<f32>,
    date: Option<f32>,
    sha: Option<f32>,
}

impl Columns {
    /// Shares out what is right of the lanes. The subject keeps 240 px before any other column
    /// comes in, and 340 px before the id does, and gets most of what is left after them.
    fn new(room: f32) -> Self {
        let mut subject = room;
        let mut take = |width: f32, kept: f32| {
            let fits = subject - width - GAP >= kept;
            if fits {
                subject -= width + GAP;
            }
            fits.then_some(width)
        };
        let date = take(78., 240.);
        let author = date.and_then(|_| take(110., 240.));
        // The least of them never comes in before a wider one.
        let sha = author.and_then(|_| take(56., 340.));
        let more = ((subject - 240.) * 0.2).clamp(0., 60.);
        Self {
            subject: subject - author.map_or(0., |_| more),
            author: author.map(|width| width + more),
            date,
            sha,
        }
    }
}

/// What every row of one frame is drawn with.
struct Frame<'a> {
    palette: &'a Palette,
    columns: Columns,
    /// Where the text starts.
    left: f32,
    font_size: Pixels,
    now: i64,
    search: Option<&'a str>,
    mono: SharedString,
}

impl GraphView {
    pub(super) fn list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        div()
            .id("graph-rows")
            .size_full()
            .overflow_hidden()
            .on_scroll(cx.listener(Self::scrolled))
            .on_mouse_move(cx.listener(Self::pointer_moved))
            .on_hover(cx.listener(|view, inside: &bool, _, cx| {
                if !inside && view.pointer.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pressed))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::pressed_right))
            .on_drag_move(
                cx.listener(|view, event: &gpui::DragMoveEvent<DragLanes>, _, cx| {
                    let left = view.scroll.viewport().left();
                    let limit = f32::from(event.event.position.x - left);
                    view.lanes.set_limit(Some(limit));
                    // As it is to be at the next launch too.
                    let limit = limit.max(1.).round();
                    Settings::update(cx, |settings| settings.lanes_width = Some(limit));
                    cx.notify();
                }),
            )
            .child(Fill::new(
                move |bounds, window: &mut Window, cx: &mut App| {
                    view.update(cx, |view, cx| view.frame(bounds, window, cx))
                },
            ))
            .into_any_element()
    }

    fn scrolled(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A wheel has one direction, and Shift turns it.
        let turned = event.modifiers.shift;
        match event.delta {
            ScrollDelta::Pixels(delta) => {
                let (x, y) = (f32::from(delta.x), f32::from(delta.y));
                let (x, y) = if turned && x == 0. { (y, 0.) } else { (x, y) };
                self.lanes.pan_by(-x);
                if y != 0. {
                    self.scroll.by(-f64::from(y));
                }
            }
            ScrollDelta::Lines(delta) => {
                let (x, y) = if turned && delta.x == 0. {
                    (delta.y, 0.)
                } else {
                    (delta.x, delta.y)
                };
                self.lanes.pan_by(-x * WHEEL_LINE);
                let distance = -f64::from(y * WHEEL_LINE);
                if cx.reduce_motion() {
                    self.scroll.by(distance);
                } else if distance != 0. {
                    let now = cx.background_executor().now();
                    self.scroll.glide_by(distance, now);
                }
            }
        }
        // What the user moves themselves is all that moves.
        self.stones.stop();
        self.pointer = Some(event.position);
        let _ = window;
        cx.stop_propagation();
        cx.notify();
    }

    fn row_under(&self, y: Pixels) -> Option<usize> {
        self.scroll.row_at(y - self.scroll.viewport().top())
    }

    fn pointer_moved(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let before = self.pointer.and_then(|at| self.row_under(at.y));
        self.pointer = Some(event.position);
        if self.row_under(event.position.y) != before {
            cx.notify();
        }
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        window.prevent_default();
        let Some(row) = self.row_under(event.position.y) else {
            return;
        };
        self.search_moved_on();
        if event.modifiers.secondary(cx) {
            self.compare_with_row(row, cx);
            return;
        }
        self.select_row(row, cx);
        if event.click_count == 2 {
            self.switch_to_selected(window, cx);
        }
    }

    fn pressed_right(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        window.prevent_default();
        let Some(row) = self.row_under(event.position.y) else {
            return;
        };
        self.search_moved_on();
        self.select_row(row, cx);
        self.open_row_menu(event.position, window, cx);
    }

    /// Draws the rows a viewport with these `bounds` shows.
    fn frame(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = cx.background_executor().now();
        self.scroll.set_viewport(bounds);
        let gliding = self.scroll.advance(now);
        self.ask_for_commits();
        if self.settled_at != self.scroll.top() {
            self.settled_at = self.scroll.top();
            self.settle_soon(cx);
        }
        let Some(graph) = &self.graph else {
            return Empty.into_any_element();
        };
        let palette = cx.palette().clone();
        let layout = graph.layout.clone();
        let ease = !cx.reduce_motion();
        if !ease || !self.scroll.is_at_top() {
            self.stones.stop();
        }
        let fall = self.stones.fall(now, |row| {
            let own = stone::newest_write(self.jobs.read(cx).seen())?;
            stone::subject_if_made_by(own, &layout.id(row))
        });
        let mut visible = self.scroll.visible();
        let view_width = f32::from(bounds.size.width);

        // The rows a page away count too, so that the column is wide enough before they come.
        let page = visible.len();
        let near = visible.start.saturating_sub(page)..visible.end + page;
        let (lanes_width, easing) = self.lanes.follow(layout.width(near), view_width, now, ease);
        if fall.is_some() {
            // The rows still on their way down leave room for one more.
            visible.end = (visible.end + 1).min(layout.len());
        }
        let (selected, compared) = (self.selected_row(), self.compared_row());
        let (away, settling) =
            (self.highlight).follow(selected, compared.is_none(), &self.scroll, now, ease);
        if gliding || easing || settling || fall.is_some() {
            window.request_animation_frame();
        }

        let grid = Grid::new(
            window.scale_factor(),
            bounds.origin,
            self.scroll.top(),
            self.lanes.pan(),
        )
        .with_fall(fall);
        let cap = self.lanes.first_column() + columns(lanes_width);
        let picture = Picture::new(
            &layout.rows_capped(visible.clone(), cap),
            visible.start,
            graph.head,
            graph.dashes,
            self.lanes.first_column(),
            |row| self.is_stash(&layout, row),
        );

        let nodes = picture.nodes.clone();

        let hovered = self.pointer.and_then(|at| self.row_under(at.y));
        let focused = self.focus.is_focused(window) || self.search.is_some() || self.menu.is_some();
        let strength = if focused { 1. } else { 0.55 };
        let selection = palette.row_selected.opacity(strength);
        let backdrop = Backdrop {
            background: palette.background,
            tints: [
                compared.map(|row| (grid.row(row), selection)),
                selected.map(|row| (grid.beside(row, away), selection)),
                hovered.map(|row| {
                    // On a selected row the quiet text needs what contrast there is.
                    let is_selected = Some(row) == selected || Some(row) == compared;
                    let strength = if is_selected { 0.5 } else { 1. };
                    (grid.row(row), palette.row_hover.opacity(strength))
                }),
            ],
        };

        let changes = self.operations.repo().read(cx).changes();
        let clean = changes.is_none_or(|changes| changes == Default::default());
        // With more lanes than fit, most of those in view belong to commits far away.
        let passing = if self.lanes.reach() > 0. { 0.35 } else { 1. };
        let lanes = {
            let palette = palette.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let colors = Colors {
                        lane: &|color| palette.lane(color),
                        behind: &backdrop,
                        quiet: palette.muted,
                        passing,
                    };
                    paint(&picture, &grid, bounds, clean, &colors, window);
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .h_full()
            .w(px(lanes_width))
        };

        // Which columns there are follows from the widest the lanes can get, so that none comes
        // and goes while the user scrolls.
        let left = lanes_width + 6.;
        let widest = width(graph.width).min(self.lanes.limit(view_width));
        let columns = Columns::new(view_width - widest - 6. - SCROLLBAR);
        let frame = Frame {
            palette: &palette,
            columns,
            left,
            font_size: window.text_style().font_size.to_pixels(window.rem_size()),
            now: when::now(),
            search: self.search.as_ref().and_then(|search| search.text()),
            mono: cx.theme().mono_font_family.clone(),
        };
        let commits = &mut self.commits;
        let texts: Vec<_> = visible
            .clone()
            .map(|row| commits.get(&Key::new(layout.id_bytes(row))))
            .collect();
        // The rows on their way down come out from under the new one, whose text is there to read.
        let covered = fall.map(|fall| {
            let top = grid.row_in_viewport(fall.row) + px(ROW);
            (fall.row + 1, top)
        });
        let mut rows: Vec<AnyElement> = visible
            .clone()
            .zip(texts.into_iter().zip(nodes))
            .map(|(row, (text, node))| {
                let cover = covered.filter(|(first, _)| row >= *first);
                let element = div()
                    .debug_selector(|| format!("graph-row:{row}"))
                    .absolute()
                    .top(grid.row_in_viewport(row) - cover.map_or(px(0.), |(_, top)| top))
                    .left_0()
                    .w_full()
                    .h(px(ROW));
                match row {
                    0 => self.working_tree_row(element, &frame, cx),
                    _ => self.commit_row(element, node, text.as_deref(), &frame, window, cx),
                }
            })
            .collect();
        let uncovered = covered.map(|(first, top)| {
            div()
                .absolute()
                .top(top)
                .bottom_0()
                .left_0()
                .w_full()
                .overflow_hidden()
                .children(rows.drain((first - visible.start).min(rows.len())..))
        });

        div()
            .size_full()
            .relative()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| backdrop.paint(bounds, window),
                )
                .absolute()
                .size_full(),
            )
            .children(uncovered)
            .children(rows)
            .child(lanes)
            .child(self.lanes_handle(lanes_width, &palette, cx))
            .children(self.lanes_scrollbar(lanes_width, &palette, cx))
            .when(layout.len() == 1 && graph.complete, |list| {
                list.child(self.no_commits(&palette, cx))
            })
            .child(self.marks(&palette))
            .child(
                Scrollbar::vertical(&self.scroll)
                    .id("graph-scrollbar")
                    .viewport_from_layout(),
            )
            .into_any_element()
    }

    fn is_stash(&self, layout: &Layout, row: usize) -> bool {
        let badges = self.badges.get(&Key::new(layout.id_bytes(row)));
        badges.iter().any(|badge| badge.kind == Kind::Stash)
    }

    /// The border right of the lanes, which shows once the pointer is on it.
    fn lanes_handle(
        &self,
        lanes_width: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let accent = palette.accent;
        div()
            .id("graph-lanes-handle")
            .debug_selector(|| "graph-lanes-handle".to_owned())
            .group("graph-lanes-handle")
            .absolute()
            .top_0()
            .left(px(lanes_width - 2.))
            .w(px(7.))
            .h_full()
            .cursor_col_resize()
            .on_drag(DragLanes, |_, _, _, cx| cx.new(|_| Empty))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|view, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    view.lanes.set_limit(None);
                    Settings::update(cx, |settings| settings.lanes_width = None);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .ml(px(3.))
                    .w(px(1.))
                    .h_full()
                    .group_hover("graph-lanes-handle", move |line| line.bg(accent)),
            )
    }

    /// The bar below the lanes that says which of them are in view, when there are more.
    fn lanes_scrollbar(
        &self,
        lanes_width: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let reach = self.lanes.reach();
        if reach == 0. {
            return None;
        }
        let track = lanes_width - 8.;
        let thumb = (track * lanes_width / (lanes_width + reach)).max(16.);
        let at = (track - thumb) * self.lanes.pan() / reach;
        let (color, hovered) = (palette.muted.opacity(0.4), palette.muted.opacity(0.7));
        Some(
            div()
                .id("graph-lanes-scrollbar")
                .debug_selector(|| "graph-lanes-scrollbar".to_owned())
                .absolute()
                .bottom_0()
                .left(px(4. + at))
                .w(px(thumb))
                .h(px(10.))
                .pt(px(4.))
                .group("graph-lanes-scrollbar")
                .on_drag(DragPan, |_, _, _, cx| cx.new(|_| Empty))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_drag_move(cx.listener(
                    move |view, event: &gpui::DragMoveEvent<DragPan>, _, cx| {
                        let left = view.scroll.viewport().left() + px(4. + thumb / 2.);
                        let part = f32::from(event.event.position.x - left) / (track - thumb);
                        view.lanes.pan_by(part * reach - view.lanes.pan());
                        cx.notify();
                    },
                ))
                .child(
                    div()
                        .h(px(4.))
                        .w_full()
                        .rounded(px(2.))
                        .bg(color)
                        .group_hover("graph-lanes-scrollbar", move |bar| bar.bg(hovered)),
                ),
        )
    }

    /// The hits of a search, beside the scrollbar.
    fn marks(&self, palette: &Palette) -> AnyElement {
        let Some(search) = self.search.as_ref().filter(|s| !s.hits().is_empty()) else {
            return Empty.into_any_element();
        };
        let rows = self.graph.as_ref().map_or(1, |graph| graph.layout.len());
        // One mark for each few pixels, however many hits it stands for.
        let slots = (f32::from(self.scroll.viewport().size.height) / 3.).max(1.) as usize;
        let mut marks: Vec<usize> = Vec::new();
        let mut at = 0;
        while let Some(&row) = search.hits().get(at) {
            let slot = row * slots / rows;
            marks.push(slot);
            let next = ((slot + 1) * rows).div_ceil(slots);
            at += search.hits()[at..]
                .partition_point(|&row| row < next)
                .max(1);
        }
        let color = palette.warning;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                for slot in marks {
                    let top = bounds.top() + bounds.size.height * (slot as f32 / slots as f32);
                    let mark = Bounds::new(point(bounds.left(), top), size(px(4.), px(2.)));
                    window.paint_quad(fill(mark, color));
                }
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .w(px(4.))
        .h_full()
        .into_any_element()
    }

    fn no_commits(&self, palette: &Palette, cx: &App) -> impl IntoElement + use<> {
        let branch = self.operations.repo().read(cx).branch();
        let text = match branch {
            Some(branch) => format!("No commits yet. The first one starts {branch}."),
            None => "No commits yet.".to_owned(),
        };
        div()
            .debug_selector(|| "graph-empty".to_owned())
            .absolute()
            .top(px(ROW))
            .bottom_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(palette.muted)
            .child(
                svg()
                    .path(CAIRN)
                    .size(px(40.))
                    .text_color(palette.muted.opacity(0.5)),
            )
            .child(text)
    }

    fn working_tree_row(&self, row: gpui::Div, frame: &Frame, cx: &App) -> AnyElement {
        let palette = frame.palette;
        let row = row
            .flex()
            .items_center()
            .gap(px(GAP))
            .pl(px(frame.left))
            .pr(px(SCROLLBAR));
        let Some(changes) = self.operations.repo().read(cx).changes() else {
            return row
                .text_color(palette.muted)
                .child("Working tree")
                .into_any_element();
        };
        if changes == Default::default() {
            return row
                .text_color(palette.muted)
                .child(
                    div()
                        .debug_selector(|| "graph-clean".to_owned())
                        .child("Working tree clean"),
                )
                .into_any_element();
        }
        let counts = [
            (changes.conflicted, "conflicted", palette.conflicted),
            (changes.staged, "staged", palette.added),
            (changes.unstaged, "unstaged", palette.modified),
            (changes.untracked, "untracked", palette.muted),
        ];
        row.child(div().flex_none().child("Uncommitted changes"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(10.))
                    .overflow_hidden()
                    .children(counts.into_iter().filter(|(count, ..)| *count > 0).map(
                        |(count, what, color)| {
                            div()
                                .debug_selector(|| format!("graph-changes:{count} {what}"))
                                .flex_none()
                                .text_color(color)
                                .child(format!("{count} {what}"))
                        },
                    )),
            )
            .into_any_element()
    }

    fn commit_row(
        &self,
        row: gpui::Div,
        node: Node,
        text: Option<&Text>,
        frame: &Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = frame.palette;
        let Some(graph) = &self.graph else {
            return row.into_any_element();
        };
        let (at, columns) = (node.row, frame.columns);
        let badges = self.badges.get(&Key::new(graph.layout.id_bytes(at)));
        let lane = palette.lane(node.color);
        let is_merge = node.shape == Shape::Merge;
        let row = row
            .flex()
            .items_center()
            .gap(px(GAP))
            .pl(px(frame.left))
            .pr(px(SCROLLBAR))
            .children((!badges.is_empty()).then(|| {
                let room = columns.subject * 0.6;
                self.badge_strip(badges, at, lane, room, frame, window, cx)
            }));
        let Some(text) = text else {
            return match self.stones.subject(at) {
                Some(subject) => row.child(div().flex_1().truncate().child(subject.clone())),
                None => row.child(placeholder(at, palette)),
            }
            .into_any_element();
        };
        // While a search is on, everything else steps back.
        let is_hit = self.search.as_ref().is_some_and(|search| search.is_hit(at));
        let quiet = frame.search.is_some() && !is_hit;
        let mark = |line: &SharedString| {
            let found = frame.search.filter(|_| is_hit);
            let found = found.map_or_else(Vec::new, |query| search::matches(line, query));
            if found.is_empty() {
                return line.clone().into_any_element();
            }
            let style = HighlightStyle {
                background_color: Some(palette.warning.opacity(0.35)),
                ..HighlightStyle::default()
            };
            StyledText::new(line.clone())
                .with_highlights(found.into_iter().map(|range| (range, style)))
                .into_any_element()
        };
        let cell = |width: Option<f32>| {
            width.map(|width| {
                div()
                    .flex_none()
                    .w(px(width))
                    .truncate()
                    .text_color(palette.muted)
            })
        };
        row.child(
            div()
                .debug_selector(|| format!("graph-subject:{}", text.subject))
                .flex_1()
                .min_w_0()
                .truncate()
                .when(is_merge, |subject| subject.text_color(palette.muted))
                .when(quiet, |subject| subject.opacity(0.45))
                .child(mark(&text.subject)),
        )
        .children(cell(columns.author).map(|cell| {
            cell.when(quiet, |cell| cell.opacity(0.45))
                .child(mark(&text.author))
        }))
        .children(cell(columns.date).map(|cell| {
            cell.when(quiet, |cell| cell.opacity(0.45))
                .child(date::short(text.time, text.offset, frame.now))
        }))
        .children(cell(columns.sha).map(|cell| {
            cell.when(quiet, |cell| cell.opacity(0.45))
                .font_family(frame.mono.clone())
                .text_size(frame.font_size - px(1.))
                .child(text.sha.clone())
        }))
        .into_any_element()
    }

    /// The badges of the commit on row `at` that fit into `room`, and a count of the others.
    #[allow(clippy::too_many_arguments)]
    fn badge_strip(
        &self,
        badges: &[Badge],
        at: usize,
        lane: Hsla,
        room: f32,
        frame: &Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let font_size = frame.font_size - px(1.5);
        let text_width = |text: &SharedString, window: &Window| {
            let run = window.text_style().to_run(text.len());
            let line = window
                .text_system()
                .layout_line(text.clone(), font_size, &[run], None);
            f32::from(line.width)
        };
        let widths: Vec<f32> = badges
            .iter()
            .map(|badge| {
                let icons = 1 + usize::from(!badge.level_with.is_empty());
                let icons = icons as f32 * (BADGE_ICON + 3.);
                let width = text_width(&badge.label, window) + icons + 2. * BADGE_PAD + 3.;
                width.min(BADGE) + BADGE_GAP
            })
            .collect();
        let shown = fit(&widths, MORE, room);
        // Only the first can be longer than what there is room for.
        let most = if shown < badges.len() {
            (room - MORE).max(0.)
        } else {
            room
        };
        // A tooltip would cover the menu a click opened.
        let menu_open = self.menu.is_some();
        let mut strip = div()
            .flex_none()
            .max_w(px(room))
            .flex()
            .items_center()
            .gap(px(BADGE_GAP))
            .overflow_hidden();
        for (index, badge) in badges[..shown].iter().enumerate() {
            let description = SharedString::from(badge.description());
            let (pressed, menu) = (badge.clone(), badge.clone());
            strip = strip.child(
                pill(badge, lane, frame, font_size)
                    .max_w(px(most.min(BADGE)))
                    .id(("graph-badge", at * 64 + index))
                    .debug_selector(|| format!("graph-badge:{}", badge.label))
                    .when(!menu_open, |badge| {
                        badge.tooltip(move |window, cx| {
                            Tooltip::new(description.clone()).build(window, cx)
                        })
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            if event.click_count == 2 {
                                cx.stop_propagation();
                                view.switch_to_badge(&pressed, window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            view.select_row(at, cx);
                            view.open_badge_menu(&menu, event.position, window, cx);
                        }),
                    ),
            );
        }
        let rest = &badges[shown..];
        if !rest.is_empty() {
            let names: Vec<String> = rest.iter().map(|b| b.label.to_string()).collect();
            let names = SharedString::from(names.join("\n"));
            let hidden = rest.to_vec();
            strip = strip.child(
                pill_shape(font_size)
                    .bg(neutral(frame.palette))
                    .text_color(frame.palette.quiet())
                    .child(format!("+{}", rest.len()))
                    .id(("graph-badges", at))
                    .debug_selector(|| format!("graph-badges:{at}"))
                    .hover(|more| more.bg(frame.palette.text.opacity(0.2)))
                    .cursor_pointer()
                    .when(!menu_open, |more| {
                        more.tooltip(move |window, cx| {
                            Tooltip::new(names.clone()).build(window, cx)
                        })
                    })
                    .on_click(
                        cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                            view.open_badges_menu(hidden.clone(), event.position(), window, cx);
                        }),
                    ),
            );
        }
        strip.into_any_element()
    }
}

/// Behind a badge that has no line's colour, on a selected row too.
fn neutral(palette: &Palette) -> Hsla {
    palette.text.opacity(0.1)
}

fn pill_shape(font_size: Pixels) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .h(px(18.))
        .px(px(BADGE_PAD))
        .rounded(px(4.))
        .text_size(font_size)
}

/// What a badge has behind it, its text and its icon, by the colour of its commit's line: the same
/// wherever the ref is shown. Where no line is, `line` is the muted colour.
pub fn badge_colors(kind: Kind, line: Hsla, palette: &Palette) -> (Hsla, Hsla, Hsla) {
    match kind {
        Kind::Current => (line, palette.on_accent, palette.on_accent),
        Kind::Local => (line.opacity(0.22), palette.text, line),
        Kind::Remote => (line.opacity(0.1), palette.quiet(), line),
        Kind::Tag | Kind::Stash => (neutral(palette), palette.text, palette.muted),
    }
}

/// One ref: in the colour of its line, filled for the branch HEAD is on.
fn pill(badge: &Badge, lane: Hsla, frame: &Frame, font_size: Pixels) -> gpui::Div {
    let palette = frame.palette;
    let (behind, text, icon_color) = badge_colors(badge.kind, lane, palette);
    let icon = |name: IconName| {
        Icon::new(name)
            .size(px(BADGE_ICON))
            .flex_none()
            .text_color(icon_color)
    };
    pill_shape(font_size)
        .bg(behind)
        .text_color(text)
        .child(icon(match badge.kind {
            Kind::Current if badge.name.is_none() => IconName::GitCommitHorizontal,
            Kind::Current | Kind::Local => IconName::GitBranch,
            Kind::Remote => IconName::Cloud,
            Kind::Tag => IconName::Tag,
            Kind::Stash => IconName::Archive,
        }))
        .child(
            // Both ends tell branches apart: the remote, and what its last part is.
            div()
                .min_w_0()
                .truncate()
                .text_ellipsis_middle()
                .child(badge.label.clone()),
        )
        .children((!badge.level_with.is_empty()).then(|| icon(IconName::Cloud)))
}

/// What stands for a subject until it was read: about as long as one, and never the same.
fn placeholder(row: usize, palette: &Palette) -> impl IntoElement + use<> {
    let length = 0.3 + (row.wrapping_mul(2_654_435_761) >> 7 & 0xff) as f32 / 256. * 0.45;
    div()
        .debug_selector(|| format!("graph-placeholder:{row}"))
        .flex_1()
        .child(
            div()
                .w(relative(length))
                .h(px(8.))
                .rounded(px(4.))
                .bg(palette.text.opacity(0.06)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_subject_keeps_its_room_as_the_view_narrows() {
        let shown = |room| {
            let columns = Columns::new(room);
            assert!(columns.subject >= 240_f32.min(room), "{columns:?}");
            (
                columns.date.is_some(),
                columns.author.is_some(),
                columns.sha.is_some(),
            )
        };
        assert_eq!(shown(1200.), (true, true, true));
        assert_eq!(shown(680.), (true, true, true));
        assert_eq!(shown(600.), (true, true, false));
        assert_eq!(shown(500.), (true, true, false));
        assert_eq!(shown(380.), (true, false, false));
        assert_eq!(shown(240.), (false, false, false));
    }
}
