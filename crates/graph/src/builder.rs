//! Gives each commit its column as it arrives, looking at nothing but the lines that reach it.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use crate::event::{BLOCK, Branch, Event, Lanes};
use crate::index::{self, Index};
use crate::layout::{Block, CHUNK, Chunk, Layout};
use crate::{COLORS, FIRST_LINE_COLOR};

/// Builds a [`Layout`] from commits in walk order.
pub struct LayoutBuilder {
    hash_len: usize,
    /// The lines at the bottom border of the last row.
    lanes: Lanes,
    /// What each column's line is on its way to. As long as the columns ever used.
    heading: Vec<Heading>,
    free: FreeColumns,
    /// The first of the lines on their way to a commit. [`Heading::next`] has the others.
    waiting: HashMap<Id, usize, BuildHasherDefault<IdHasher>>,
    next_color: u8,
    /// Full chunks.
    chunks: Vec<Arc<Chunk>>,
    index: Index,
    /// The rows since the last full chunk.
    tail: Chunk,
    tail_index: Vec<u64>,
    /// Reused from row to row.
    event: Event,
    reached: Vec<usize>,
}

#[derive(Clone, Copy, Default)]
struct Heading {
    /// Whether it goes to the commit as a first parent.
    first_parent: bool,
    /// Another column whose line goes to the same commit.
    next: Option<usize>,
}

impl LayoutBuilder {
    /// For ids of `hash_len` bytes: 20 for SHA-1, 32 for SHA-256.
    pub fn new(hash_len: usize) -> Self {
        assert!(matches!(hash_len, 4..=32), "no git hash is {hash_len} long");
        Self {
            hash_len,
            lanes: Lanes::default(),
            heading: Vec::new(),
            free: FreeColumns::default(),
            waiting: HashMap::default(),
            next_color: 0,
            chunks: Vec::new(),
            index: Index::default(),
            tail: Chunk::default(),
            tail_index: Vec::new(),
            event: Event::default(),
            reached: Vec::new(),
        }
    }

    /// How many rows there are so far.
    pub fn len(&self) -> usize {
        self.chunks.len() * CHUNK + self.tail_index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds the next row. Every commit comes once, after all its children. A parent named twice
    /// counts once.
    ///
    /// The working tree goes first, as a commit whose id is all zeros and whose parent is HEAD,
    /// or that has no parent while HEAD's branch is unborn (ADR 0012).
    pub fn push(&mut self, id: &[u8], parents: &[&[u8]]) {
        self.place(id, parents);

        let row = self.len();
        if self.tail_index.len().is_multiple_of(BLOCK) {
            self.tail.blocks.push(Block {
                events: self.tail.events.len() as u32,
                frame: self.tail.frames.len() as u32,
                width: 0,
            });
            self.tail.frames.extend_from_slice(self.lanes.frame());
        }
        self.event.write(&mut self.tail.events);
        let width = self.event.apply(&mut self.lanes);
        let block = self.tail.blocks.last_mut().expect("just pushed one");
        block.width = block.width.max(width as u32);

        self.tail.ids.extend_from_slice(id);
        self.tail_index.push(index::entry(id, row));
        if self.tail_index.len() == CHUNK {
            let mut chunk = std::mem::take(&mut self.tail);
            chunk.shrink();
            self.chunks.push(Arc::new(chunk));
            self.index.add(std::mem::take(&mut self.tail_index));
        }
    }

    /// Decides the row's event, and keeps track of what each line goes to.
    fn place(&mut self, id: &[u8], parents: &[&[u8]]) {
        self.reached.clear();
        let mut next = self.waiting.remove(&self.key(id));
        while let Some(column) = next {
            self.reached.push(column);
            next = self.heading[column].next;
        }
        self.reached.sort_unstable();

        let node = self
            .reached
            .iter()
            .copied()
            .find(|&column| self.heading[column].first_parent)
            .or_else(|| self.reached.first().copied());
        self.event.starts = None;
        self.event.node = node.unwrap_or_else(|| {
            let column = self.free.after(0);
            self.event.starts = Some(self.color_for(column, None));
            self.free.take(column);
            column
        });
        let node = self.event.node;
        self.event.ends.clear();
        for &column in self.reached.iter().filter(|&&column| column != node) {
            self.free.release(column);
            self.event.ends.push(column);
        }

        self.event.goes_on = !parents.is_empty();
        match parents.first() {
            Some(parent) => self.head_for(node, parent, true),
            None => self.free.release(node),
        }
        self.event.branches.clear();
        for (at, parent) in parents.iter().enumerate().skip(1) {
            if parents[..at].contains(parent) {
                continue;
            }
            let branch = match self.nearest_line_to(parent, node) {
                Some(column) => Branch {
                    column,
                    starts: None,
                },
                None => {
                    let column = self.free.after(node);
                    let color = self.color_for(column, Some(node));
                    self.free.take(column);
                    self.head_for(column, parent, false);
                    Branch {
                        column,
                        starts: Some(color),
                    }
                }
            };
            self.event.branches.push(branch);
        }
    }

    /// The column nearest to `node` with a line on its way to `parent`.
    fn nearest_line_to(&self, parent: &[u8], node: usize) -> Option<usize> {
        let first = self.waiting.get(&self.key(parent)).copied();
        std::iter::successors(first, |&column| self.heading[column].next)
            .min_by_key(|&column| (column.abs_diff(node), column))
    }

    fn head_for(&mut self, column: usize, parent: &[u8], first_parent: bool) {
        let next = self.waiting.insert(self.key(parent), column);
        if column >= self.heading.len() {
            self.heading.resize(column + 1, Heading::default());
        }
        self.heading[column] = Heading { first_parent, next };
    }

    /// The next color in turn that neither neighbour of `column` has, nor the commit in `node`
    /// that the line starts from.
    fn color_for(&mut self, column: usize, node: Option<usize>) -> u8 {
        if self.is_empty() && node.is_none() {
            return FIRST_LINE_COLOR as u8;
        }
        let taken = [
            column.checked_sub(1).map(|left| self.lanes.color(left)),
            Some(self.lanes.color(column + 1)),
            node.map(|node| self.event.starts.unwrap_or_else(|| self.lanes.color(node))),
        ];
        loop {
            // Every color but the first line's, in turn.
            self.next_color = self.next_color % (COLORS as u8 - 1) + 1;
            if !taken.contains(&Some(self.next_color)) {
                return self.next_color;
            }
        }
    }

    fn key(&self, id: &[u8]) -> Id {
        assert_eq!(id.len(), self.hash_len, "every id has the same length");
        let mut key = Id([0; 32]);
        key.0[..id.len()].copy_from_slice(id);
        key
    }

    /// The rows so far, to show while more are coming. Costs about as much as the last few
    /// thousand rows, however many came before: the rest is shared.
    pub fn snapshot(&self) -> Layout {
        let mut chunks = self.chunks.clone();
        let mut index = self.index.clone();
        if !self.tail_index.is_empty() {
            chunks.push(Arc::new(self.tail.clone()));
            index.add(self.tail_index.clone());
        }
        Layout::new(self.hash_len, chunks, index)
    }

    pub fn finish(mut self) -> Layout {
        if !self.tail_index.is_empty() {
            self.tail.shrink();
            self.chunks.push(Arc::new(self.tail));
            self.index.add(self.tail_index);
        }
        Layout::new(self.hash_len, self.chunks, self.index.into_one_run())
    }
}

/// An id of up to 32 bytes, zeros after its end.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Id([u8; 32]);

impl std::hash::Hash for Id {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(u64::from_le_bytes(self.0[..8].try_into().expect("8 bytes")));
    }
}

/// An id is a hash already. The multiplication spreads its bits to where the map looks.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, _: &[u8]) {
        unreachable!("only ids are hashed");
    }

    fn write_u64(&mut self, start: u64) {
        self.0 = start.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// Which columns have no line, one bit each. Every column past the end is free.
#[derive(Default)]
struct FreeColumns {
    taken: Vec<u64>,
}

impl FreeColumns {
    fn take(&mut self, column: usize) {
        if column / 64 >= self.taken.len() {
            self.taken.resize(column / 64 + 1, 0);
        }
        self.taken[column / 64] |= 1 << (column % 64);
    }

    fn release(&mut self, column: usize) {
        self.taken[column / 64] &= !(1 << (column % 64));
    }

    /// The first free column at or right of `column`.
    fn after(&self, column: usize) -> usize {
        let mut word = column / 64;
        let mut ignore = (1 << (column % 64)) - 1;
        while let Some(&taken) = self.taken.get(word) {
            let free = !taken & !ignore;
            if free != 0 {
                return word * 64 + free.trailing_zeros() as usize;
            }
            word += 1;
            ignore = 0;
        }
        (word * 64).max(column)
    }
}
