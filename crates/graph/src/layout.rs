//! The finished layout, and reading rows back from it.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use cairn_core::Oid;

use crate::RowLanes;
use crate::event::{BLOCK, Event, Lanes};
use crate::index::{self, Index};

/// Rows a chunk holds. A snapshot copies the last, unfinished chunk and shares the rest.
pub(crate) const CHUNK: usize = 16 * BLOCK;

/// A run of rows: their ids, and their events and frames.
#[derive(Clone, Default)]
pub(crate) struct Chunk {
    pub(crate) ids: Vec<u8>,
    pub(crate) events: Vec<u8>,
    pub(crate) frames: Vec<u8>,
    pub(crate) blocks: Vec<Block>,
}

/// [`BLOCK`] rows, the last block of a layout perhaps fewer.
#[derive(Clone, Copy)]
pub(crate) struct Block {
    /// Where its first event starts in [`Chunk::events`].
    pub(crate) events: u32,
    /// Where the lines at its top border start in [`Chunk::frames`]. They end where the next
    /// block's start.
    pub(crate) frame: u32,
    /// The columns its widest row needs.
    pub(crate) width: u32,
}

impl Chunk {
    pub(crate) fn shrink(&mut self) {
        self.ids.shrink_to_fit();
        self.events.shrink_to_fit();
        self.frames.shrink_to_fit();
        self.blocks.shrink_to_fit();
    }

    fn frame(&self, block: usize) -> &[u8] {
        let end = self
            .blocks
            .get(block + 1)
            .map_or(self.frames.len(), |next| next.frame as usize);
        &self.frames[self.blocks[block].frame as usize..end]
    }
}

/// Which commit is on which row, and the lines there. Row 0 is the first commit pushed.
///
/// Immutable, and cheap to clone and to send between threads: clones and later snapshots share
/// the rows.
#[derive(Clone)]
pub struct Layout(Arc<Rows>);

struct Rows {
    hash_len: usize,
    len: usize,
    /// Each of [`CHUNK`] rows, except the last.
    chunks: Vec<Arc<Chunk>>,
    index: Index,
}

impl Layout {
    pub(crate) fn new(hash_len: usize, chunks: Vec<Arc<Chunk>>, index: Index) -> Self {
        let len = chunks.last().map_or(0, |last| {
            (chunks.len() - 1) * CHUNK + last.ids.len() / hash_len
        });
        Self(Arc::new(Rows {
            hash_len,
            len,
            chunks,
            index,
        }))
    }

    /// How many rows there are.
    pub fn len(&self) -> usize {
        self.0.len
    }

    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    /// The commit on `row`. Panics past the last row, as indexing does.
    pub fn id(&self, row: usize) -> Oid {
        Oid::from_hex(hex(self.id_bytes(row)))
    }

    /// [`id`](Self::id), as raw bytes.
    pub fn id_bytes(&self, row: usize) -> &[u8] {
        let len = self.0.hash_len;
        let at = row % CHUNK * len;
        &self.0.chunks[row / CHUNK].ids[at..at + len]
    }

    /// Every commit as raw bytes, from row 0.
    pub fn ids(&self) -> impl Iterator<Item = &[u8]> + Clone {
        self.0
            .chunks
            .iter()
            .flat_map(|chunk| chunk.ids.chunks_exact(self.0.hash_len))
    }

    /// The row `id` is on, or `None` if it isn't in the layout.
    pub fn row_of(&self, id: &Oid) -> Option<usize> {
        let mut bytes = [0; 32];
        let bytes = bytes.get_mut(..self.0.hash_len)?;
        let hex = id.as_str().as_bytes();
        if hex.len() != 2 * bytes.len() {
            return None;
        }
        for (byte, digits) in bytes.iter_mut().zip(hex.as_chunks::<2>().0) {
            *byte = digit(digits[0])? << 4 | digit(digits[1])?;
        }
        self.row_of_bytes(bytes)
    }

    /// [`row_of`](Self::row_of) for raw bytes.
    pub fn row_of_bytes(&self, id: &[u8]) -> Option<usize> {
        if id.len() != self.0.hash_len {
            return None;
        }
        let prefix = index::prefix(id);
        self.0
            .index
            .rows(prefix..=prefix)
            .find(|&row| self.id_bytes(row) == id)
    }

    /// The rows whose id starts with `hex`, in either case: the topmost `limit` of them, from
    /// the top down. Empty for anything that isn't hex digits.
    pub fn find_prefix(&self, hex: &str, limit: usize) -> Vec<usize> {
        let digits: Option<Vec<u8>> = hex.bytes().map(digit).collect();
        let Some(digits) = digits.filter(|digits| !digits.is_empty()) else {
            return Vec::new();
        };
        let fill = |rest: u8| {
            (0..8).fold(0, |prefix, at| {
                prefix << 4 | u32::from(digits.get(at).copied().unwrap_or(rest))
            })
        };
        let matches = |id: &[u8]| {
            digits.len() <= 2 * id.len()
                && digits.iter().enumerate().skip(8).all(|(at, &digit)| {
                    let shift = if at % 2 == 0 { 4 } else { 0 };
                    id[at / 2] >> shift & 0xf == digit
                })
        };
        let mut rows: Vec<usize> = self
            .0
            .index
            .rows(fill(0)..=fill(0xf))
            .filter(|&row| matches(self.id_bytes(row)))
            .collect();
        rows.sort_unstable();
        rows.truncate(limit);
        rows
    }

    /// What to paint in each of these rows. Rows past the last one are left out.
    pub fn rows(&self, range: Range<usize>) -> Vec<RowLanes> {
        self.rows_capped(range, usize::MAX)
    }

    /// [`rows`](Self::rows) for a graph shown `max_columns` columns wide. Edges with both ends
    /// past that are left out, so a row costs no more than what it shows. An edge with one end
    /// past it stays, for the painter to clip, and so does [`RowLanes::node`].
    pub fn rows_capped(&self, range: Range<usize>, max_columns: usize) -> Vec<RowLanes> {
        let mut rows = Vec::with_capacity(range.end.min(self.0.len).saturating_sub(range.start));
        self.replay(range, |event, lanes| {
            rows.push(event.paint(lanes, max_columns));
        });
        rows
    }

    /// How many columns the widest of these rows needs. 0 for no rows.
    pub fn width(&self, range: Range<usize>) -> usize {
        let end = range.end.min(self.0.len);
        let mut start = range.start;
        let mut width = 0;
        while start < end {
            let block = start / BLOCK * BLOCK;
            let next = (block + BLOCK).min(end);
            if start == block && (next == block + BLOCK || next == self.0.len) {
                let block = &self.0.chunks[start / CHUNK].blocks[start % CHUNK / BLOCK];
                width = width.max(block.width as usize);
            } else {
                self.replay(start..next, |event, lanes| {
                    width = width.max(event.apply(lanes));
                });
            }
            start = next;
        }
        width
    }

    /// Runs `each` over the rows in `range`, with the lines at the row's top border, which it
    /// must take to the bottom one.
    fn replay(&self, range: Range<usize>, mut each: impl FnMut(&Event, &mut Lanes)) {
        let end = range.end.min(self.0.len);
        if range.start >= end {
            return;
        }
        let mut event = Event::default();
        let mut row = range.start / BLOCK * BLOCK;
        let (chunk, block) = (&self.0.chunks[row / CHUNK], row % CHUNK / BLOCK);
        let mut lanes = Lanes::from_frame(chunk.frame(block));
        let mut events = &chunk.events[chunk.blocks[block].events as usize..];
        while row < end {
            if events.is_empty() {
                events = &self.0.chunks[row / CHUNK].events;
            }
            event.read(&mut events);
            if row < range.start {
                event.apply(&mut lanes);
            } else {
                each(&event, &mut lanes);
            }
            row += 1;
        }
    }

    /// The bytes of memory it holds, those shared with other snapshots included.
    pub fn heap_size(&self) -> usize {
        let chunk = |chunk: &Arc<Chunk>| {
            chunk.ids.capacity()
                + chunk.events.capacity()
                + chunk.frames.capacity()
                + chunk.blocks.capacity() * size_of::<Block>()
                + size_of::<Chunk>()
        };
        self.0.chunks.iter().map(chunk).sum::<usize>() + self.0.index.heap_size()
    }
}

impl fmt::Debug for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Layout({} rows)", self.len())
    }
}

fn digit(hex: u8) -> Option<u8> {
    char::from(hex).to_digit(16).map(|digit| digit as u8)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| [byte >> 4, byte & 0xf])
        .map(|digit| char::from(DIGITS[usize::from(digit)]))
        .collect()
}
