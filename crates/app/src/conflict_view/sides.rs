//! The two sides of a conflicted file as rows: the lines both have beside each other, and each
//! conflict under a heading of its own. Side by side, or one under the other where there is
//! little room.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use cairn_repo::merge::{ChunkKind, Compared, Comparison, Merge, Pick, Source, compare};

use crate::diff_view::text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// Over a conflict: its number, and the buttons that settle it.
    Heading(usize),
    /// Over one version's lines of a conflict, where the sides aren't beside each other, and
    /// over the base.
    Version(usize, Source),
    Pair {
        chunk: usize,
        left: Option<usize>,
        right: Option<usize>,
    },
    One {
        chunk: usize,
        source: Source,
        line: usize,
    },
    /// Room below the last line.
    Tail,
}

impl Row {
    /// The line at `slot`, which is 1 only for the right one of a pair.
    pub fn line(self, slot: usize) -> Option<Pick> {
        let (source, line) = match (self, slot) {
            (Row::Pair { left, .. }, 0) => (Source::Ours, left?),
            (Row::Pair { right, .. }, _) => (Source::Theirs, right?),
            (Row::One { source, line, .. }, 0) => (source, line),
            _ => return None,
        };
        Some(Pick { source, line })
    }

    pub fn chunk(self) -> Option<usize> {
        match self {
            Row::Pair { chunk, .. } | Row::One { chunk, .. } => Some(chunk),
            _ => None,
        }
    }
}

/// How the two sides of each chunk that isn't the same on both compare. Takes a while in a long
/// file, and stays right however the rows are laid out.
#[derive(Debug, Default)]
pub struct Comparisons {
    /// By chunk.
    chunks: Vec<Option<Comparison>>,
    /// The conflict each chunk is, if it is one.
    conflicts: Vec<Option<usize>>,
    /// Columns of the longest line.
    pub columns: usize,
}

impl Comparisons {
    pub fn new(merge: &Merge) -> Self {
        let chunks = merge.chunks.iter().map(|chunk| {
            (chunk.kind != ChunkKind::Same).then(|| {
                let lines = [chunk.ours.clone(), chunk.theirs.clone()];
                compare(&merge.ours, &merge.theirs, lines)
            })
        });
        let mut conflicts = vec![None; merge.chunks.len()];
        for index in 0..merge.conflicts() {
            conflicts[merge.conflict_chunk(index)] = Some(index);
        }
        let versions = [&merge.ours, &merge.theirs];
        let columns = versions
            .into_iter()
            .flat_map(|lines| (0..lines.len()).map(|line| text::columns(lines.line(line))));
        Self {
            chunks: chunks.collect(),
            conflicts,
            columns: columns.max().unwrap_or(0),
        }
    }
}

pub struct Sides {
    pub merge: Arc<Merge>,
    comparisons: Arc<Comparisons>,
    /// Ours on the left and theirs on the right. Otherwise one under the other.
    pub split: bool,
    pub rows: Vec<Row>,
    /// The rows of each conflict, its heading included.
    pub conflicts: Vec<Range<usize>>,
}

impl Sides {
    /// `bases` are the conflicts to show the base of.
    pub fn new(
        merge: Arc<Merge>,
        comparisons: Arc<Comparisons>,
        split: bool,
        bases: &BTreeSet<usize>,
    ) -> Self {
        let mut rows = Vec::with_capacity(merge.ours.len().max(merge.theirs.len()) + 16);
        let mut conflicts = Vec::new();
        for (index, chunk) in merge.chunks.iter().enumerate() {
            let conflict = comparisons.conflicts[index];
            let start = rows.len();
            if let Some(conflict) = conflict {
                rows.push(Row::Heading(conflict));
            }
            let one = |source, lines: Range<usize>| {
                lines.map(move |line| Row::One {
                    chunk: index,
                    source,
                    line,
                })
            };
            let (ours, theirs) = (chunk.ours.clone(), chunk.theirs.clone());
            match (&comparisons.chunks[index], split) {
                (Some(comparison), true) => {
                    rows.extend(comparison.rows.iter().map(|row| Row::Pair {
                        chunk: index,
                        left: row.left.map(|line| ours.start + line),
                        right: row.right.map(|line| theirs.start + line),
                    }))
                }
                (None, true) => rows.extend(ours.zip(theirs).map(|(left, right)| Row::Pair {
                    chunk: index,
                    left: Some(left),
                    right: Some(right),
                })),
                (_, false) => match chunk.kind {
                    ChunkKind::Same | ChunkKind::Ours => rows.extend(one(Source::Ours, ours)),
                    ChunkKind::Theirs => rows.extend(one(Source::Theirs, theirs)),
                    ChunkKind::Edited => {
                        rows.extend(one(Source::Ours, ours));
                        rows.extend(one(Source::Theirs, theirs));
                    }
                    ChunkKind::Conflict => {
                        let conflict = conflict.expect("every conflict has a number");
                        for (source, lines) in [(Source::Ours, ours), (Source::Theirs, theirs)] {
                            rows.push(Row::Version(conflict, source));
                            rows.extend(one(source, lines));
                        }
                    }
                },
            }
            if let Some(conflict) = conflict {
                if bases.contains(&conflict) {
                    rows.push(Row::Version(conflict, Source::Base));
                    rows.extend(one(Source::Base, merge.base_of(conflict)));
                }
                conflicts.push(start..rows.len());
            }
        }
        rows.push(Row::Tail);
        Self {
            merge,
            comparisons,
            split,
            rows,
            conflicts,
        }
    }

    /// The conflict a chunk is, if it is one.
    pub fn conflict_of(&self, chunk: usize) -> Option<usize> {
        self.comparisons.conflicts[chunk]
    }

    /// The conflict this row is in.
    pub fn conflict_at(&self, row: usize) -> Option<usize> {
        let after = self.conflicts.partition_point(|rows| rows.start <= row);
        let last = after.checked_sub(1)?;
        self.conflicts[last].contains(&row).then_some(last)
    }

    /// How a line compares with the other side. `None` for a line both have, and for the base.
    pub fn compared(&self, chunk: usize, pick: Pick) -> Option<&Compared> {
        let comparison = self.comparisons.chunks[chunk].as_ref()?;
        let own = &self.merge.chunks[chunk];
        let found = match pick.source {
            Source::Ours => comparison.left.get(pick.line - own.ours.start),
            Source::Theirs => comparison.right.get(pick.line - own.theirs.start),
            Source::Base => None,
        };
        found.filter(|compared| compared.differs)
    }

    /// The row of the first line of the conflict at which a line can be picked.
    pub fn first_line(&self, conflict: usize) -> Option<usize> {
        let mut rows = self.conflicts.get(conflict)?.clone();
        rows.find(|row| {
            self.rows[*row]
                .line(0)
                .or(self.rows[*row].line(1))
                .is_some()
        })
    }

    /// The highest line number, for the width of the numbers.
    pub fn last_number(&self) -> usize {
        self.merge.ours.len().max(self.merge.theirs.len()).max(1)
    }

    pub fn columns(&self) -> usize {
        self.comparisons.columns
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_repo::merge::{Lines, MARKER_SIZE};

    fn sides(split: bool, bases: &[usize]) -> Sides {
        let versions = ["a\nold\nz\n", "a\none\ntwo\nz\n", "a\nuno\nz\n"];
        let [base, ours, theirs] = versions.map(|text| Lines::new(text.as_bytes()));
        let file = "a\n<<<<<<< x\none\ntwo\n=======\nuno\n>>>>>>> y\nz\n";
        let file = Lines::new(file.as_bytes());
        let merge = Merge::new(base, ours, theirs, file, MARKER_SIZE);
        let comparisons = Arc::new(Comparisons::new(&merge));
        let bases = bases.iter().copied().collect();
        Sides::new(Arc::new(merge), comparisons, split, &bases)
    }

    #[test]
    fn a_conflict_stands_under_its_heading_side_by_side() {
        let sides = sides(true, &[0]);
        let pair = |chunk, left, right| Row::Pair { chunk, left, right };
        let old = Row::One {
            chunk: 1,
            source: Source::Base,
            line: 1,
        };
        assert_eq!(
            sides.rows,
            [
                pair(0, Some(0), Some(0)),
                Row::Heading(0),
                pair(1, Some(1), Some(1)),
                pair(1, Some(2), None),
                Row::Version(0, Source::Base),
                old,
                pair(2, Some(3), Some(2)),
                Row::Tail,
            ]
        );
        assert_eq!((sides.conflicts.len(), &sides.conflicts[0]), (1, &(1..6)));
        assert_eq!(
            (sides.conflict_at(3), sides.conflict_at(6)),
            (Some(0), None)
        );
        assert_eq!(sides.first_line(0), Some(2));
    }

    #[test]
    fn where_there_is_little_room_the_sides_stand_one_under_the_other() {
        let sides = sides(false, &[]);
        let lines: Vec<_> = sides.rows.iter().map(|row| row.line(0)).collect();
        let pick = |source, line| Some(Pick { source, line });
        assert_eq!(
            lines,
            [
                pick(Source::Ours, 0),
                None,
                None,
                pick(Source::Ours, 1),
                pick(Source::Ours, 2),
                None,
                pick(Source::Theirs, 1),
                pick(Source::Ours, 3),
                None,
            ]
        );
    }
}
