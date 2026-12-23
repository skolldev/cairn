<<<<<<< HEAD
//! Lane layout from a commit stream, incremental and cacheable.

/// Every row of a graph. Placeholder: the graph branch replaces this file.
#[derive(Clone, Debug, Default)]
pub struct Layout {}
=======
//! Lane layout for the commit graph, built from a commit stream as it arrives.
//!
//! [`LayoutBuilder`] takes commits in walk order, children before parents, and gives a
//! [`Layout`]: which commit is on which row, and the lines to draw there. Nothing here reads a
//! repository. Commits are raw id bytes, 20 or 32 of them, and a whole layout costs about 35
//! bytes a commit with its ids.
//!
//! # The picture
//!
//! Every row has a node, its commit, in one column. Every link from a commit to a parent is a
//! line from the one node to the other:
//!
//! - A line stays in one column from one border of the graph to the next, and changes column
//!   only in the row of the commit it comes from or the commit it ends in.
//! - The line of a commit's first parent goes straight down from its node. The lines of a
//!   merge's other parents go to the nearest free column on the right, or join a line already
//!   on its way to the same parent.
//! - A commit sits on the leftmost line that reaches it as a first parent, so a branch keeps
//!   its column however many others fork from it.
//! - The first commit pushed starts the line in column 0, which stays there through first
//!   parents down to a root. Cairn pushes the working tree first (ADR 0012), so this is the
//!   branch the user is on.
//! - A line to a parent that is never pushed runs on through the last row.
//!
//! # Rows
//!
//! ADR 0003: a row is stored as what changes in it, and all lines are stored once every 256
//! rows. [`Layout::rows`] replays from there, so any row costs about the same to reach.

mod builder;
mod event;
mod index;
mod layout;

pub use builder::LayoutBuilder;
pub use layout::Layout;

/// How many colors a layout uses: every [`RowLanes::color`] and [`Edge::color`] is less.
pub const COLORS: u16 = 8;

/// The color of the line in column 0 that the first commit pushed starts. No other line has it.
pub const FIRST_LINE_COLOR: u16 = 0;

/// What to paint in one row. A row needs nothing from its neighbours: each edge ends either in
/// this row's node or in the middle of a column at one of the row's borders, and the next row
/// has an edge that starts at that same point, in the same color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLanes {
    /// The commit's column.
    pub node: u16,
    /// The color of the line the commit sits on. See [`Edge::color`].
    pub color: u16,
    /// Whether the commit has more than one parent.
    pub is_merge: bool,
    /// Whether the row has anything at or past the cap given to [`Layout::rows_capped`]: its
    /// node or an end of any edge, left out of `edges` or not. Always false from
    /// [`Layout::rows`].
    pub overflow: bool,
    /// In the order to paint them: lines passing by from left to right, then lines into the
    /// node, then lines out of it.
    pub edges: Vec<Edge>,
}

/// One piece of a line, inside one row. `from` and `to` are columns, and [`kind`](Self::kind)
/// says at which height each is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Edge {
    pub from: u16,
    pub to: u16,
    /// Below [`COLORS`], for the UI to map to a palette. A line has one color from the node it
    /// leaves, through every first parent, to the end of the branch. Lines that start beside
    /// each other get different ones.
    pub color: u16,
    pub kind: EdgeKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    /// Past the node: from column `from` at the row's top border to column `to` at its bottom
    /// border. A layout has the two equal, a straight line.
    Pass,
    /// From a child further up: from column `from` at the top border to the node in the middle
    /// of the row. `to` is the node's column.
    IntoNode,
    /// To a parent further down: from the node in the middle of the row to column `to` at the
    /// bottom border. `from` is the node's column. When the line joins one already on its way to
    /// that parent, the row has a [`Pass`](Self::Pass) in column `to` as well.
    FromNode,
}
>>>>>>> swarm/graph
