//! ADR 0003's delta format: one event a row, saying which lines change there, and the lines
//! themselves once a block. Reading a row replays the events of its block up to it.
//!
//! An event is a byte of flags, the node's column, the columns of the other lines that end in
//! the node, and the columns the node's other parents go to. Numbers are varints, so nearly
//! every row takes two or three bytes.

use crate::{Edge, EdgeKind, RowLanes};

/// Rows between two frames. See ADR 0003.
pub(crate) const BLOCK: usize = 256;

/// A column with no line in it, in place of a color.
pub(crate) const FREE: u8 = u8::MAX;

/// No line reached the node from above in its own column. The color is in the high bits.
const STARTS: u8 = 1;
/// The node's line goes on to its first parent.
const GOES_ON: u8 = 1 << 1;
const HAS_ENDS: u8 = 1 << 2;
const HAS_BRANCHES: u8 = 1 << 3;
const COLOR_SHIFT: u32 = 4;

/// The color of every column, up to the last one with a line in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lanes(Vec<u8>);

impl Lanes {
    pub(crate) fn from_frame(frame: &[u8]) -> Self {
        Self(frame.to_vec())
    }

    pub(crate) fn frame(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn color(&self, column: usize) -> u8 {
        self.0.get(column).copied().unwrap_or(FREE)
    }

    pub(crate) fn start(&mut self, column: usize, color: u8) {
        if column >= self.0.len() {
            self.0.resize(column + 1, FREE);
        }
        self.0[column] = color;
    }

    pub(crate) fn end(&mut self, column: usize) {
        self.0[column] = FREE;
    }

    /// Drops the free columns at the end. Between rows only, so that a row sees the lines that
    /// were there above it.
    fn trim(&mut self) {
        while self.0.last() == Some(&FREE) {
            self.0.pop();
        }
    }
}

/// A line to one of a merge's other parents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) column: usize,
    /// The new line's color, or `None` when it joins the line already in `column`.
    pub(crate) starts: Option<u8>,
}

/// What changes in one row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Event {
    pub(crate) node: usize,
    /// The node's color if no line reaches it from above in its own column.
    pub(crate) starts: Option<u8>,
    pub(crate) goes_on: bool,
    /// The other columns whose line ends in the node, ascending.
    pub(crate) ends: Vec<usize>,
    pub(crate) branches: Vec<Branch>,
}

impl Event {
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        let mut flags = 0;
        if let Some(color) = self.starts {
            flags |= STARTS | (color << COLOR_SHIFT);
        }
        if self.goes_on {
            flags |= GOES_ON;
        }
        if !self.ends.is_empty() {
            flags |= HAS_ENDS;
        }
        if !self.branches.is_empty() {
            flags |= HAS_BRANCHES;
        }
        out.push(flags);
        write_varint(out, self.node);
        if !self.ends.is_empty() {
            write_varint(out, self.ends.len());
            for &column in &self.ends {
                write_varint(out, column);
            }
        }
        if !self.branches.is_empty() {
            write_varint(out, self.branches.len());
            for branch in &self.branches {
                write_varint(
                    out,
                    branch.column << 1 | usize::from(branch.starts.is_some()),
                );
                out.extend(branch.starts);
            }
        }
    }

    /// Reads the event at the front of `bytes` into `self`, and moves `bytes` past it.
    pub(crate) fn read(&mut self, bytes: &mut &[u8]) {
        let flags = read_byte(bytes);
        self.node = read_varint(bytes);
        self.starts = (flags & STARTS != 0).then_some(flags >> COLOR_SHIFT);
        self.goes_on = flags & GOES_ON != 0;
        self.ends.clear();
        if flags & HAS_ENDS != 0 {
            let count = read_varint(bytes);
            self.ends.extend((0..count).map(|_| read_varint(bytes)));
        }
        self.branches.clear();
        if flags & HAS_BRANCHES != 0 {
            for _ in 0..read_varint(bytes) {
                let column = read_varint(bytes);
                self.branches.push(Branch {
                    column: column >> 1,
                    starts: (column & 1 != 0).then(|| read_byte(bytes)),
                });
            }
        }
    }

    /// Takes `lanes` from the row's top border to its bottom border, and returns how many
    /// columns the row needs.
    pub(crate) fn apply(&self, lanes: &mut Lanes) -> usize {
        let above = lanes.len();
        for &column in &self.ends {
            lanes.end(column);
        }
        if let Some(color) = self.starts {
            lanes.start(self.node, color);
        }
        if !self.goes_on {
            lanes.end(self.node);
        }
        for branch in &self.branches {
            if let Some(color) = branch.starts {
                lanes.start(branch.column, color);
            }
        }
        let width = above.max(lanes.len());
        lanes.trim();
        width
    }

    /// [`apply`](Self::apply), with what to paint. An edge with both ends at or past column
    /// `cap` is left out.
    pub(crate) fn paint(&self, lanes: &mut Lanes, cap: usize) -> RowLanes {
        let node = column(self.node);
        let color = self.starts.unwrap_or_else(|| lanes.color(self.node));
        let mut edges =
            Vec::with_capacity(lanes.len().min(cap) + self.ends.len() + self.branches.len() + 2);
        let mut ends = self.ends.iter().copied().peekable();
        for (at, &color) in lanes.0.iter().enumerate().take(cap) {
            if ends.next_if_eq(&at).is_some() || color == FREE || at == self.node {
                continue;
            }
            edges.push(Edge {
                from: column(at),
                to: column(at),
                color: color.into(),
                kind: EdgeKind::Pass,
            });
        }
        let visible = |at: usize| at < cap || self.node < cap;
        let into_node = self.starts.is_none().then_some(self.node);
        for at in into_node.into_iter().chain(self.ends.iter().copied()) {
            if visible(at) {
                edges.push(Edge {
                    from: column(at),
                    to: node,
                    color: lanes.color(at).into(),
                    kind: EdgeKind::IntoNode,
                });
            }
        }
        if self.goes_on && visible(self.node) {
            edges.push(Edge {
                from: node,
                to: node,
                color: color.into(),
                kind: EdgeKind::FromNode,
            });
        }
        let width = self.apply(lanes);
        for branch in &self.branches {
            if visible(branch.column) {
                edges.push(Edge {
                    from: node,
                    to: column(branch.column),
                    color: lanes.color(branch.column).into(),
                    kind: EdgeKind::FromNode,
                });
            }
        }
        RowLanes {
            node,
            color: color.into(),
            is_merge: !self.branches.is_empty(),
            overflow: width > cap,
            edges,
        }
    }
}

/// A column as the UI gets it. Lines past the last one a `u16` can name are drawn on it: no
/// screen reaches that far, and the layout itself keeps them apart.
fn column(at: usize) -> u16 {
    u16::try_from(at).unwrap_or(u16::MAX)
}

fn write_varint(out: &mut Vec<u8>, mut value: usize) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_byte(bytes: &mut &[u8]) -> u8 {
    let (&first, rest) = bytes.split_first().expect("a block holds whole events");
    *bytes = rest;
    first
}

fn read_varint(bytes: &mut &[u8]) -> usize {
    let mut value = 0;
    let mut shift = 0;
    loop {
        let byte = read_byte(bytes);
        value |= usize::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return value;
        }
        shift += 7;
    }
}
