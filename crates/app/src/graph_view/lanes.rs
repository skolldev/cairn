//! The picture of the lanes: what a run of rows looks like as lines, bends and nodes, where each
//! goes on the screen, and painting them.
//!
//! A line is painted as one quad however many rows it passes, and only bends are paths. Every straight edge lies on a border between device pixels, at any scale, so that the
//! pieces join without a seam and a line looks the same in every row.

use std::ops::Range;

use cairn_graph::{Edge, EdgeKind, RowLanes};
use gpui::{
    Bounds, ContentMask, Hsla, PathBuilder, Pixels, Point, Window, fill, linear_color_stop,
    linear_gradient, point, px, size,
};

use super::scroll::ROW;

/// The distance between two columns.
pub const PITCH: f32 = 14.;
/// The space on both sides of the columns.
pub const MARGIN: f32 = 5.;
const LINE: f32 = 1.8;
/// Dashes in one row of a dashed line.
const DASHES: usize = 4;

/// A straight piece of a line. Heights are counted in half rows from the top of row 0: an even
/// one is a border between rows, an odd one the middle of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub column: u16,
    pub color: u16,
    pub from: usize,
    pub to: usize,
    pub dashed: bool,
    /// It has nothing to do with any commit in the picture.
    pub passes: bool,
}

/// Where a line changes column: from the node in the middle of `row` to `column` at one of the
/// row's borders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bend {
    pub row: usize,
    pub node: u16,
    pub column: u16,
    pub color: u16,
    /// It meets the row's bottom border, not its top one.
    pub down: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    WorkingTree,
    Commit,
    Merge,
    Stash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub row: usize,
    pub column: u16,
    pub color: u16,
    pub shape: Shape,
    pub is_head: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub lines: Vec<Line>,
    pub bends: Vec<Bend>,
    pub nodes: Vec<Node>,
    /// The rows with more columns than were asked for.
    pub overflows: Vec<usize>,
}

impl Picture {
    /// What `rows` look like, the first of them being row `first`. `head` is the row of HEAD's
    /// commit. The line down to it from the working tree is dashed for the first `dashes` half
    /// rows, because no commit is on it.
    /// `left` is the first column in view, and nothing wholly before it is in the picture.
    pub fn new(
        rows: &[RowLanes],
        first: usize,
        head: Option<usize>,
        dashes: usize,
        left: usize,
        is_stash: impl Fn(usize) -> bool,
    ) -> Self {
        let mut picture = Self::default();
        // The line that last ended in each column, for the row below to go on with.
        let mut open: Vec<Option<usize>> = Vec::new();
        for (row, lanes) in (first..).zip(rows) {
            for &edge in &lanes.edges {
                let Edge {
                    from, to, color, ..
                } = edge;
                if usize::from(from.max(to)) < left {
                    continue;
                }
                let (top, middle, bottom) = (2 * row, 2 * row + 1, 2 * row + 2);
                let (from_half, to_half) = match edge.kind {
                    EdgeKind::Pass => (top, bottom),
                    EdgeKind::IntoNode => (top, middle),
                    EdgeKind::FromNode => (middle, bottom),
                };
                if from != to {
                    let down = edge.kind == EdgeKind::FromNode;
                    picture.bends.push(Bend {
                        row,
                        node: lanes.node,
                        column: if down { to } else { from },
                        color,
                        down,
                    });
                    continue;
                }
                let line = Line {
                    column: from,
                    color,
                    from: from_half,
                    to: to_half,
                    dashed: from == 0 && from_half < dashes,
                    passes: false,
                };
                let column = usize::from(from);
                if open.len() <= column {
                    open.resize(column + 1, None);
                }
                if let Some(at) = open[column]
                    && let above = &mut picture.lines[at]
                    && (above.to, above.color, above.dashed) == (line.from, line.color, line.dashed)
                {
                    above.to = line.to;
                } else {
                    open[column] = Some(picture.lines.len());
                    picture.lines.push(line);
                }
            }
            picture.nodes.push(Node {
                row,
                column: lanes.node,
                color: lanes.color,
                shape: match lanes.is_merge {
                    _ if row == 0 => Shape::WorkingTree,
                    _ if is_stash(row) => Shape::Stash,
                    true => Shape::Merge,
                    false => Shape::Commit,
                },
                is_head: head == Some(row),
            });
            if lanes.overflow {
                picture.overflows.push(row);
            }
        }
        let (top, bottom) = (2 * first, 2 * (first + rows.len()));
        for line in &mut picture.lines {
            line.passes = (line.from, line.to) == (top, bottom)
                && picture.nodes.iter().all(|node| node.column != line.column)
                && picture.bends.iter().all(|bend| bend.column != line.column);
        }
        picture
    }
}

/// Where rows and columns are on the screen, in logical pixels that fall on device pixels.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    scale: f32,
    /// The viewport's corner.
    origin: Point<Pixels>,
    /// How far the viewport's top is below the top of row 0.
    top: f64,
    /// How far the lanes are scrolled to the right.
    pan: f32,
}

impl Grid {
    pub fn new(scale: f32, origin: Point<Pixels>, top: f64, pan: f32) -> Self {
        Self {
            scale,
            origin,
            top,
            pan,
        }
    }

    /// How many device pixels wide a line is.
    fn line(&self) -> f32 {
        (LINE * self.scale).round().max(1.)
    }

    /// A length as a whole number of device pixels that can be centred on a line.
    fn centred(&self, length: f32) -> f32 {
        let line = self.line();
        line + 2. * ((length * self.scale - line) / 2.).round().max(0.)
    }

    fn logical(&self, device: f32) -> Pixels {
        px(device / self.scale)
    }

    /// The device pixel this many rows below the top of row 0, down from the top of the window.
    /// It depends on the row alone, so what is on a row keeps its shape while the list scrolls.
    fn device_y(&self, rows: f64, shift: f32) -> f32 {
        let scale = f64::from(self.scale);
        let y = (rows * f64::from(ROW) * scale - f64::from(shift)).round();
        let top = (self.top * scale).round();
        (y - top) as f32 + (f32::from(self.origin.y) * self.scale).round()
    }

    /// The top of `row`.
    pub fn row(&self, row: usize) -> Pixels {
        self.logical(self.device_y(row as f64, 0.))
    }

    /// The top of `row`, down from the top of the viewport.
    pub fn row_in_viewport(&self, row: usize) -> Pixels {
        self.row(row) - self.origin.y
    }

    /// The centre of a line in the middle of `row`.
    pub fn middle(&self, row: usize) -> Pixels {
        let half = self.line() / 2.;
        self.logical(self.device_y(row as f64 + 0.5, half) + half)
    }

    fn half(&self, halves: usize) -> Pixels {
        match halves % 2 {
            0 => self.row(halves / 2),
            _ => self.middle(halves / 2),
        }
    }

    /// The centre of a line in `column`.
    pub fn column(&self, column: u16) -> Pixels {
        let half = self.line() / 2.;
        let x = f32::from(self.origin.x) + MARGIN - self.pan + (f32::from(column) + 0.5) * PITCH;
        self.logical((x * self.scale - half).round() + half)
    }

    /// A square of about this size, centred where a line crosses the middle of a row.
    fn around(&self, center: Point<Pixels>, length: f32) -> Bounds<Pixels> {
        let length = self.logical(self.centred(length));
        Bounds::new(
            point(center.x - length / 2., center.y - length / 2.),
            size(length, length),
        )
    }
}

/// How wide the lanes are with this many columns.
pub fn width(columns: usize) -> f32 {
    2. * MARGIN + columns as f32 * PITCH
}

/// How many columns begin in this width.
pub fn columns(width: f32) -> usize {
    ((width - MARGIN) / PITCH).ceil().max(1.) as usize
}

/// The colours the lanes are painted with.
pub struct Colors<'a> {
    pub lane: &'a dyn Fn(u16) -> Hsla,
    /// What is behind a row: the background, unless it is selected or under the pointer.
    pub behind: &'a dyn Fn(usize) -> Hsla,
    /// The working tree's node when nothing in it changed.
    pub quiet: Hsla,
    /// How strong lines are that only pass by.
    pub passing: f32,
}

/// Paints the lanes inside `bounds`. `clean` says that the working tree has no changes.
pub fn paint(
    picture: &Picture,
    grid: &Grid,
    bounds: Bounds<Pixels>,
    clean: bool,
    colors: &Colors,
    window: &mut Window,
) {
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        // Bends go under everything, and nodes keep a little distance from them, so that a line
        // from another branch reads as arriving there. The straight lines go over both.
        window.paint_layer(|window| {
            // The nearest on top: where several leave a node together, each shows where it turns.
            let mut bends: Vec<&Bend> = picture.bends.iter().collect();
            bends.sort_by_key(|bend| std::cmp::Reverse(bend.node.abs_diff(bend.column)));
            let line = grid.logical(grid.line());
            for bend in bends {
                let mut path = PathBuilder::stroke(line);
                add_bend(&mut path, bend, grid);
                if let Ok(path) = path.build() {
                    window.paint_path(path, (colors.lane)(bend.color));
                }
            }
        });
        window.paint_layer(|window| {
            for node in &picture.nodes {
                let center = point(grid.column(node.column), grid.middle(node.row));
                let size = match node.shape {
                    Shape::Merge => 9.,
                    _ => 12.,
                };
                let halo = grid.around(center, size);
                let color = (colors.behind)(node.row);
                window.paint_quad(fill(halo, color).corner_radii(halo.size.width / 2.));
            }
            for line in &picture.lines {
                let color = (colors.lane)(line.color);
                let strength = if line.passes { colors.passing } else { 1. };
                paint_line(line, grid, bounds, color.opacity(strength), window);
            }
        });
        fade(picture, grid, bounds, colors, window);
        window.paint_layer(|window| {
            for node in &picture.nodes {
                paint_node(node, grid, bounds, clean, colors, window);
            }
        });
    });
}

fn paint_line(line: &Line, grid: &Grid, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let width = grid.logical(grid.line());
    let left = grid.column(line.column) - width / 2.;
    if left > bounds.right() || left + width < bounds.left() {
        return;
    }
    let mut piece = |from: Pixels, to: Pixels| {
        let bounds = Bounds::from_corners(point(left, from), point(left + width, to));
        window.paint_quad(fill(bounds, color));
    };
    if !line.dashed {
        piece(grid.half(line.from), grid.half(line.to));
        return;
    }
    let (from, to) = (grid.half(line.from), grid.half(line.to));
    for row in line.from / 2..line.to.div_ceil(2) {
        let top = grid.row(row);
        let step = px(ROW) / DASHES as f32;
        for dash in 0..DASHES {
            let start = top + step * (dash as f32 + 0.25);
            let end = start + step * 0.55;
            if end > from && start < to {
                piece(start.max(from), end.min(to));
            }
        }
    }
}

/// From the node sideways, then around a corner to the row's border: a line that goes far reads
/// as one that turns off, and its neighbours stay apart.
fn add_bend(path: &mut PathBuilder, bend: &Bend, grid: &Grid) {
    let node = point(grid.column(bend.node), grid.middle(bend.row));
    let end = point(
        grid.column(bend.column),
        grid.row(bend.row + usize::from(bend.down)),
    );
    let (across, along) = (end.x - node.x, end.y - node.y);
    let radius = across.abs().min(along.abs());
    let turn = end.x - radius * across.signum();
    // The control points of a quarter circle.
    let bow = radius * (1. - 0.5523);
    path.move_to(node);
    path.line_to(point(turn, node.y));
    path.cubic_bezier_to(
        end - point(px(0.), (along.abs() - radius) * along.signum()),
        point(end.x - bow * across.signum(), node.y),
        point(end.x, node.y + bow * along.signum()),
    );
    path.line_to(end);
}

/// Lets the lanes fade out at the edge where there are more than fit.
fn fade(
    picture: &Picture,
    grid: &Grid,
    bounds: Bounds<Pixels>,
    colors: &Colors,
    window: &mut Window,
) {
    let width = px(1.5 * PITCH);
    let mut strip = |rows: Range<usize>, left: Pixels, angle: f32| {
        let behind = (colors.behind)(rows.start);
        let strip = Bounds::from_corners(
            point(left, grid.row(rows.start)),
            point(left + width, grid.row(rows.end)),
        );
        window.paint_quad(fill(
            strip,
            linear_gradient(
                angle,
                linear_color_stop(behind.opacity(0.), 0.),
                linear_color_stop(behind, 1.),
            ),
        ));
    };
    // Rows with the same colour behind them share a strip.
    let mut runs: Vec<Range<usize>> = Vec::new();
    for &row in &picture.overflows {
        match runs.last_mut() {
            Some(run) if run.end == row && (colors.behind)(run.start) == (colors.behind)(row) => {
                run.end = row + 1;
            }
            _ => runs.push(row..row + 1),
        }
    }
    for run in runs {
        strip(run, bounds.right() - width, 90.);
    }
    if grid.pan > 0. {
        for node in &picture.nodes {
            strip(node.row..node.row + 1, bounds.left(), 270.);
        }
    }
}

fn paint_node(
    node: &Node,
    grid: &Grid,
    bounds: Bounds<Pixels>,
    clean: bool,
    colors: &Colors,
    window: &mut Window,
) {
    let color = (colors.lane)(node.color);
    let behind = (colors.behind)(node.row);
    let center = point(grid.column(node.column), grid.middle(node.row));
    let circle = |bounds: Bounds<Pixels>, color: Hsla| {
        fill(bounds, color).corner_radii(bounds.size.width / 2.)
    };
    let half = px(PITCH / 2.);
    let is_left = center.x < bounds.left() + half;
    if is_left || center.x > bounds.right() - half {
        // A node out of sight is pinned to the edge it is past, with an arrow the way it is.
        let (edge, away) = if is_left {
            (bounds.left(), px(-1.))
        } else {
            (bounds.right(), px(1.))
        };
        let pinned = grid.around(point(edge - away * 10., center.y), 6.);
        window.paint_quad(circle(grid.around(pinned.center(), 9.), behind));
        window.paint_quad(circle(pinned, color));
        let mut arrow = PathBuilder::stroke(px(1.5));
        let tip = point(edge - away * 2., center.y);
        arrow.move_to(tip + point(away * -3., px(-3.)));
        arrow.line_to(tip);
        arrow.line_to(tip + point(away * -3., px(3.)));
        if let Ok(arrow) = arrow.build() {
            window.paint_path(arrow, color);
        }
        return;
    }
    match node.shape {
        Shape::WorkingTree => {
            let color = if clean { colors.quiet } else { color };
            let around = grid.around(center, 11.);
            window.paint_quad(circle(around, behind));
            let line = grid.logical((1.5 * grid.scale).round().max(1.));
            let radius = (around.size.width - line) / 2.;
            // Eight dashes, the same length as the gaps.
            let dash = radius * std::f32::consts::PI / 8.;
            let mut path = PathBuilder::stroke(line).dash_array(&[dash, dash]);
            path.move_to(center + point(radius, px(0.)));
            for side in [-1., 1.] {
                path.arc_to(
                    point(radius, radius),
                    px(0.),
                    false,
                    true,
                    center + point(radius * side, px(0.)),
                );
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
        Shape::Stash => {
            window.paint_quad(fill(grid.around(center, 12.), behind).corner_radii(px(3.)));
            window.paint_quad(fill(grid.around(center, 9.), color).corner_radii(px(2.)));
            window.paint_quad(fill(grid.around(center, 4.), behind).corner_radii(px(0.5)));
        }
        Shape::Commit | Shape::Merge if node.is_head => {
            window.paint_quad(circle(grid.around(center, 14.), color));
            window.paint_quad(circle(grid.around(center, 10.), behind));
            window.paint_quad(circle(grid.around(center, 6.), color));
        }
        Shape::Merge => {
            window.paint_quad(circle(grid.around(center, 6.), color));
        }
        Shape::Commit => {
            window.paint_quad(circle(grid.around(center, 9.), color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_graph::{Layout, LayoutBuilder};

    /// The rows of a graph, each as its name and the names of its parents.
    fn layout(rows: &[&str]) -> Layout {
        let id = |name: char| [name as u8; 20];
        let mut builder = LayoutBuilder::new(20);
        for row in rows {
            let ids: Vec<[u8; 20]> = row.chars().map(id).collect();
            let parents: Vec<&[u8]> = ids[1..].iter().map(<[u8; 20]>::as_slice).collect();
            builder.push(&ids[0], &parents);
        }
        builder.finish()
    }

    fn picture(layout: &Layout, rows: Range<usize>, head: usize) -> Picture {
        let lanes = layout.rows(rows.clone());
        Picture::new(&lanes, rows.start, Some(head), 2 * head + 1, 0, |_| false)
    }

    /// Two branches and the merge that joins them, under a working tree.
    const MERGE: &[&str] = &["wm", "mab", "ac", "bc", "c"];

    #[test]
    fn a_line_is_one_piece_from_its_first_row_to_its_last() {
        let picture = picture(&layout(MERGE), 0..5, 1);
        let main: Vec<_> = picture.lines.iter().filter(|l| l.column == 0).collect();
        let pieces: Vec<_> = main.iter().map(|l| (l.from, l.to, l.dashed)).collect();
        assert_eq!(
            pieces,
            [(1, 3, true), (3, 9, false)],
            "dashed from the working tree to HEAD, and solid to the first commit"
        );
        let bends: Vec<_> = (picture.bends.iter())
            .map(|b| (b.row, b.node, b.column, b.down))
            .collect();
        assert_eq!(bends, [(1, 0, 1, true), (4, 0, 1, false)]);
        let shapes: Vec<_> = picture.nodes.iter().map(|n| (n.shape, n.is_head)).collect();
        assert_eq!(
            shapes,
            [
                (Shape::WorkingTree, false),
                (Shape::Merge, true),
                (Shape::Commit, false),
                (Shape::Commit, false),
                (Shape::Commit, false),
            ]
        );
    }

    #[test]
    fn a_line_without_a_commit_in_view_passes() {
        let layout = layout(&["wa", "bz", "ac", "cd", "de", "ef", "fz", "z"]);
        let passes = |rows| -> Vec<_> {
            let picture = picture(&layout, rows, 2);
            let mut lines: Vec<_> = (picture.lines.iter())
                .map(|l| (l.column, l.passes))
                .collect();
            lines.sort_unstable();
            lines
        };
        assert_eq!(passes(3..6), [(0, false), (1, true)]);
        assert!(passes(0..8).iter().all(|(_, passes)| !passes));
    }

    fn device(value: Pixels, scale: f32) -> f32 {
        f32::from(value) * scale
    }

    #[test]
    fn pieces_meet_on_device_pixels_at_any_scale_and_scroll_position() {
        for scale in [1., 1.25, 1.5, 1.75, 2., 3.] {
            for top in [0., 0.4, 13.7, 26. * 1_400_000. + 3.3] {
                let grid = Grid::new(scale, point(px(261.), px(78.4)), top, 0.);
                let first = (top / f64::from(ROW)) as usize;
                let line = grid.line();
                for at in 0..40_u16 {
                    let edge = device(grid.column(at), scale) - line / 2.;
                    assert!((edge - edge.round()).abs() < 1e-2, "column {at} at {edge}");
                    let row = first + usize::from(at);
                    let border = device(grid.row(row), scale);
                    assert!((border - border.round()).abs() < 1e-2);
                    let edge = device(grid.middle(row), scale) - line / 2.;
                    assert!((edge - edge.round()).abs() < 1e-2, "row {row} at {edge}");
                    let height = device(grid.row(row + 1), scale) - border;
                    assert!((height - ROW * scale).abs() <= 0.51, "{height}");
                }
            }
        }
    }

    #[test]
    fn a_row_keeps_its_shape_while_the_list_scrolls() {
        let shape = |top: f64| {
            let grid = Grid::new(1.25, point(px(0.), px(0.)), top, 0.);
            (100..110)
                .map(|row| device(grid.middle(row) - grid.row(row), 1.25).round())
                .collect::<Vec<_>>()
        };
        for step in 0..60 {
            assert_eq!(shape(2500. + f64::from(step) * 0.7), shape(2500.));
        }
    }
}
