//! A conflicted file taken apart: what both sides agree on, what only one of them changed, and
//! the conflicts, each with the ways to resolve it.
//!
//! The file on disk decides where the conflicts are. git has written its markers there, with the
//! merge strategy, options and drivers the user has, and the user may have edited it since. The
//! sides, which git keeps whole in the index, say what the lines around the conflicts are. So
//! nothing here merges, and nothing the user did to the file is lost on it.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use gix_diff::blob::{Algorithm, Diff, Interner, Token};

use crate::model::{DiffLine, Hunk, LineKind, TextDiff};
use crate::words::{SplitRow, mark_changes, split_rows};

/// How many `<` git starts a conflict with, unless `conflict-marker-size` says otherwise.
pub const MARKER_SIZE: usize = 7;

/// A file as lines, each with its terminator.
#[derive(Clone, Default)]
pub struct Lines {
    content: Arc<[u8]>,
    /// Where each line starts, and the end of the content.
    starts: Arc<[usize]>,
}

impl Lines {
    pub fn new(content: impl Into<Arc<[u8]>>) -> Self {
        let content = content.into();
        let mut starts = vec![0];
        let ends = content.iter().enumerate().filter(|(_, b)| **b == b'\n');
        starts.extend(ends.map(|(at, _)| at + 1));
        if starts.last() != Some(&content.len()) {
            starts.push(content.len());
        }
        Self {
            content,
            starts: starts.into(),
        }
    }

    pub fn content(&self) -> &Arc<[u8]> {
        &self.content
    }

    pub fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A line with its `\n` or `\r\n`. The last one may have neither.
    pub fn line(&self, line: usize) -> &[u8] {
        self.slice(line..line + 1)
    }

    /// These lines in one piece.
    pub fn slice(&self, lines: Range<usize>) -> &[u8] {
        match self.starts.len() {
            0 => &[],
            _ => &self.content[self.starts[lines.start]..self.starts[lines.end]],
        }
    }

    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        (0..self.len()).map(|line| self.line(line))
    }
}

impl std::fmt::Debug for Lines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} lines", self.len())
    }
}

impl PartialEq for Lines {
    fn eq(&self, other: &Self) -> bool {
        self.content == other.content
    }
}

impl Eq for Lines {}

/// Where a line of a resolution comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Ours,
    Theirs,
    Base,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkKind {
    /// The same on both sides and in the file.
    Same,
    /// Only ours changed it, and the file has that.
    Ours,
    /// Only theirs changed it, and the file has that.
    Theirs,
    /// The file is like neither side here: the user has edited it, or a merge driver has.
    Edited,
    /// The two changed it differently, and git's markers are in the file.
    Conflict,
}

/// Lines that belong together, as ranges into each version of the file. Chunks follow each other
/// without a gap in ours, theirs and the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub kind: ChunkKind,
    pub ours: Range<usize>,
    pub theirs: Range<usize>,
    /// With the markers, in a conflict.
    pub file: Range<usize>,
}

/// A conflicted file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    /// What both sides started from. Empty where they had nothing in common, as when both added
    /// the file.
    pub base: Lines,
    pub ours: Lines,
    pub theirs: Lines,
    /// The file on disk, with git's markers and whatever the user has done to it.
    pub file: Lines,
    pub chunks: Vec<Chunk>,
    /// The conflicts among the chunks.
    conflicts: Vec<Conflict>,
    marker_size: usize,
    /// Lines the versions have that look like markers.
    own_markers: HashSet<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Conflict {
    chunk: usize,
    base: Range<usize>,
}

/// One line of one version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Pick {
    pub source: Source,
    pub line: usize,
}

/// What becomes of one conflict.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Resolution {
    /// Not resolved: the file keeps the text it has there, markers and all.
    #[default]
    Open,
    /// These lines in this order. None takes neither side.
    Lines(Vec<Pick>),
    /// Whatever the user wrote.
    Text(Vec<u8>),
}

impl Merge {
    /// Takes `file` apart. `marker_size` is the path's `conflict-marker-size`.
    pub fn new(base: Lines, ours: Lines, theirs: Lines, file: Lines, marker_size: usize) -> Self {
        let blocks = blocks(&file, [&base, &ours, &theirs], marker_size);
        let mut lines = Tokens::default();
        let [exact_base, exact_ours, exact_theirs, exact_file] =
            [&base, &ours, &theirs, &file].map(|version| lines.exact(version));
        let mut loose = Tokens::default();
        let [loose_ours, loose_theirs, loose_file] =
            [&ours, &theirs, &file].map(|version| loose.loose(version));
        let ours_at = anchors(&loose_ours, &loose_file, &blocks, Block::ours);
        let theirs_at = anchors(&loose_theirs, &loose_file, &blocks, Block::theirs);

        let to_ours = hunks(&exact_base, &exact_ours);
        let to_theirs = hunks(&exact_base, &exact_theirs);
        let own_markers = own_markers([&base, &ours, &theirs], marker_size);
        let mut merge = Self {
            own_markers: own_markers.into_iter().map(<[u8]>::to_vec).collect(),
            chunks: Vec::new(),
            conflicts: Vec::new(),
            marker_size,
            base,
            ours,
            theirs,
            file,
        };
        let mut at = (0, 0, 0);
        for ((block, ours), theirs) in blocks.iter().zip(ours_at).zip(theirs_at) {
            merge.compare(
                [&exact_ours, &exact_theirs, &exact_file],
                [at.0..ours.start, at.1..theirs.start, at.2..block.start],
            );
            let (a, b) = (before(&to_ours, &ours), before(&to_theirs, &theirs));
            merge.conflicts.push(Conflict {
                chunk: merge.chunks.len(),
                base: a.start.min(b.start)..a.end.max(b.end),
            });
            at = (ours.end, theirs.end, block.end);
            merge.chunks.push(Chunk {
                kind: ChunkKind::Conflict,
                ours,
                theirs,
                file: block.start..block.end,
            });
        }
        merge.compare(
            [&exact_ours, &exact_theirs, &exact_file],
            [
                at.0..merge.ours.len(),
                at.1..merge.theirs.len(),
                at.2..merge.file.len(),
            ],
        );
        merge
    }

    /// Adds the chunks of lines that hold no conflict.
    fn compare(&mut self, tokens: [&[Token]; 3], ranges: [Range<usize>; 3]) {
        let [ours, theirs, file] = tokens;
        let [our, their, own] = ranges;
        let mut sides = [
            hunks(&ours[our.clone()], &file[own.clone()]),
            hunks(&theirs[their.clone()], &file[own.clone()]),
        ]
        .map(|hunks| hunks.into_iter().peekable());
        let mut at = [our.start, their.start];
        let mut done = own.start;
        loop {
            let next = sides
                .iter_mut()
                .filter_map(|hunks| hunks.peek())
                .map(|(_, after)| own.start + after.start)
                .min();
            let start = next.unwrap_or(own.end);
            let same = start - done;
            if same > 0 {
                self.chunks.push(Chunk {
                    kind: ChunkKind::Same,
                    ours: at[0]..at[0] + same,
                    theirs: at[1]..at[1] + same,
                    file: done..start,
                });
                at = at.map(|line| line + same);
            }
            if next.is_none() {
                return;
            }
            // Changes that touch are one: neither side alone explains it then.
            let mut end = start;
            let mut differs = [false; 2];
            // Lines each side has more than the file.
            let mut more = [0isize; 2];
            while let Some(side) = (0..2).find(|&side| {
                let hunk = sides[side].peek();
                hunk.is_some_and(|(_, after)| own.start + after.start <= end)
            }) {
                let (before, after) = sides[side].next().expect("peeked");
                end = end.max(own.start + after.end);
                more[side] += before.len() as isize - after.len() as isize;
                differs[side] = true;
            }
            let [ours, theirs] = [0, 1].map(|side| {
                let lines = (end - start).checked_add_signed(more[side]);
                at[side]..at[side] + lines.expect("a side has no fewer than no lines")
            });
            at = [ours.end, theirs.end];
            done = end;
            self.chunks.push(Chunk {
                kind: match differs {
                    [true, false] => ChunkKind::Theirs,
                    [false, true] => ChunkKind::Ours,
                    _ => ChunkKind::Edited,
                },
                ours,
                theirs,
                file: start..end,
            });
        }
    }

    /// How many conflicts there are.
    pub fn conflicts(&self) -> usize {
        self.conflicts.len()
    }

    /// The chunk of the conflict `index`, counted from 0.
    pub fn conflict(&self, index: usize) -> &Chunk {
        &self.chunks[self.conflicts[index].chunk]
    }

    /// Where that chunk is in [`chunks`](Self::chunks).
    pub fn conflict_chunk(&self, index: usize) -> usize {
        self.conflicts[index].chunk
    }

    /// The lines of [`base`](Self::base) that the two sides changed into this conflict. Where git
    /// split one conflict in two around lines both sides added, each has all of them.
    pub fn base_of(&self, index: usize) -> Range<usize> {
        self.conflicts[index].base.clone()
    }

    pub fn version(&self, source: Source) -> &Lines {
        match source {
            Source::Ours => &self.ours,
            Source::Theirs => &self.theirs,
            Source::Base => &self.base,
        }
    }

    /// The lines of one version in this conflict.
    pub fn lines_of(&self, index: usize, source: Source) -> Range<usize> {
        match source {
            Source::Ours => self.conflict(index).ours.clone(),
            Source::Theirs => self.conflict(index).theirs.clone(),
            Source::Base => self.base_of(index),
        }
    }

    /// Resolves the conflict with everything these versions have in it, one after the other. With
    /// none, neither side is taken.
    pub fn take(&self, index: usize, sources: &[Source]) -> Resolution {
        let lines = |&source: &Source| {
            self.lines_of(index, source)
                .map(move |line| Pick { source, line })
        };
        Resolution::Lines(sources.iter().flat_map(lines).collect())
    }

    /// Adds a line to a resolution, or takes it out if it is there. Lines of one version stay
    /// together in their order, and the version picked from first comes first. A line goes to the
    /// end of a text the user wrote.
    pub fn toggle(&self, index: usize, resolution: &Resolution, pick: Pick) -> Resolution {
        match resolution {
            Resolution::Open => Resolution::Lines(vec![pick]),
            Resolution::Lines(picks) => {
                let mut picks = picks.clone();
                if let Some(at) = picks.iter().position(|own| *own == pick) {
                    picks.remove(at);
                } else {
                    let after = picks
                        .iter()
                        .rposition(|own| own.source == pick.source && own.line < pick.line);
                    let before = picks.iter().position(|own| own.source == pick.source);
                    let at = after.map(|at| at + 1).or(before).unwrap_or(picks.len());
                    picks.insert(at, pick);
                }
                Resolution::Lines(picks)
            }
            Resolution::Text(text) => {
                let mut text = text.clone();
                self.end_line(index, &mut text);
                text.extend_from_slice(self.version(pick.source).line(pick.line));
                Resolution::Text(text)
            }
        }
    }

    /// The text a resolution puts in the conflict's place.
    pub fn text<'a>(&'a self, index: usize, resolution: &'a Resolution) -> Cow<'a, [u8]> {
        let picks = match resolution {
            Resolution::Open => {
                return Cow::Borrowed(self.file.slice(self.conflict(index).file.clone()));
            }
            Resolution::Text(text) => return Cow::Borrowed(text),
            Resolution::Lines(picks) => picks,
        };
        let mut text = Vec::new();
        for pick in picks {
            // The last line of a version may have no terminator, and here it is no longer last.
            self.end_line(index, &mut text);
            text.extend_from_slice(self.version(pick.source).line(pick.line));
        }
        if self.conflict(index).file.end < self.file.len() {
            self.end_line(index, &mut text);
        }
        Cow::Owned(text)
    }

    /// Ends the last line of `text` as the lines around it end, if it isn't.
    fn end_line(&self, index: usize, text: &mut Vec<u8>) {
        if !text.is_empty() && !text.ends_with(b"\n") {
            let marker = self.file.line(self.conflict(index).file.start);
            let crlf = marker.ends_with(b"\r\n");
            text.extend_from_slice(if crlf { b"\r\n" } else { b"\n" });
        }
    }

    /// What `text`, found in the conflict's place, is: the lines picked, where it can be made of
    /// whole lines of one side and then the other. The opposite of [`text`](Self::text).
    pub fn recognise(&self, index: usize, text: &[u8]) -> Resolution {
        if *text == *self.text(index, &Resolution::Open) {
            return Resolution::Open;
        }
        use Source::{Base, Ours, Theirs};
        let whole: [&[Source]; 6] = [
            &[Ours],
            &[Theirs],
            &[Ours, Theirs],
            &[Theirs, Ours],
            &[],
            &[Base],
        ];
        for sources in whole {
            let taken = self.take(index, sources);
            if *text == *self.text(index, &taken) {
                return taken;
            }
        }
        let lines = Lines::new(text);
        for sources in [[Ours, Theirs], [Theirs, Ours]] {
            let mut picks = Vec::new();
            let mut at = 0;
            for source in sources {
                for line in self.lines_of(index, source) {
                    if at < lines.len()
                        && unterminated(lines.line(at))
                            == unterminated(self.version(source).line(line))
                    {
                        picks.push(Pick { source, line });
                        at += 1;
                    }
                }
            }
            let picked = Resolution::Lines(picks);
            if at == lines.len() && *text == *self.text(index, &picked) {
                return picked;
            }
        }
        Resolution::Text(text.to_vec())
    }

    /// The whole file with each conflict resolved so, in order. A conflict without one stays open.
    pub fn resolve(&self, resolutions: &[Resolution]) -> Vec<u8> {
        let mut text = Vec::with_capacity(self.file.content.len());
        let mut done = 0;
        for index in 0..self.conflicts.len() {
            let at = self.conflict(index).file.clone();
            text.extend_from_slice(self.file.slice(done..at.start));
            let resolution = resolutions.get(index).unwrap_or(&Resolution::Open);
            text.extend_from_slice(&self.text(index, resolution));
            done = at.end;
        }
        text.extend_from_slice(self.file.slice(done..self.file.len()));
        text
    }

    /// The lines of `text` that look like git's markers and that neither side has: those a file
    /// with this content would still be in conflict by. Counted from 0.
    pub fn markers(&self, text: &Lines) -> Vec<usize> {
        let found: Vec<(usize, Marker)> = (0..text.len())
            .filter_map(|line| Some((line, marker(text.line(line), self.marker_size)?)))
            .filter(|(line, _)| !self.own_markers.contains(unterminated(text.line(*line))))
            .collect();
        // A row of `=` is also how a heading is underlined.
        let conflict = |marker: &Marker| matches!(marker, Marker::Start | Marker::End);
        if !found.iter().any(|(_, marker)| conflict(marker)) {
            return Vec::new();
        }
        found.into_iter().map(|(line, _)| line).collect()
    }

    pub fn marker_size(&self) -> usize {
        self.marker_size
    }
}

/// Two runs of lines side by side: which stand in one row, and what differs in each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    /// Lines of each side, counted from the start of its run.
    pub rows: Vec<SplitRow>,
    pub left: Vec<Compared>,
    pub right: Vec<Compared>,
}

/// How a line compares with the other side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compared {
    /// The other side doesn't have this line.
    pub differs: bool,
    /// The parts that differ from the line it stands beside. Empty when all of it does.
    pub words: Vec<Range<usize>>,
}

/// Lays two runs of lines out side by side.
pub fn compare(left: &Lines, right: &Lines, lines: [Range<usize>; 2]) -> Comparison {
    let [left_lines, right_lines] = lines;
    let mut tokens = Tokens::default();
    let before = tokens.some(left, left_lines.clone());
    let after = tokens.some(right, right_lines.clone());
    let mut hunk = Hunk {
        old_start: 0,
        old_lines: 0,
        new_start: 0,
        new_lines: 0,
        section: String::new(),
        lines: Vec::with_capacity(before.len().max(after.len())),
    };
    let (mut old, mut new) = (0, 0);
    let mut push = |kind, line: &[u8], old: usize, new: usize| {
        hunk.lines.push(DiffLine {
            kind,
            old_number: Some(old as u32),
            new_number: Some(new as u32),
            // Of a line that is the same nobody looks at the words.
            content: match kind {
                LineKind::Context => Vec::new(),
                _ => line.to_vec(),
            },
            no_newline: false,
            changed: Vec::new(),
        });
    };
    let end = (before.len()..before.len(), after.len()..after.len());
    for (removed, added) in hunks(&before, &after).into_iter().chain([end]) {
        while old < removed.start {
            push(LineKind::Context, &[], old, new);
            (old, new) = (old + 1, new + 1);
        }
        for line in removed.clone() {
            let content = left.line(left_lines.start + line);
            push(LineKind::Removed, content, line, 0);
        }
        for line in added.clone() {
            let content = right.line(right_lines.start + line);
            push(LineKind::Added, content, 0, line);
        }
        (old, new) = (removed.end, added.end);
    }
    let rows = split_rows(&hunk);
    let mut diff = TextDiff {
        hunks: vec![hunk],
        highlights: None,
    };
    mark_changes(&mut diff);
    let mut lines = std::mem::take(&mut diff.hunks[0].lines);
    let number = |at: usize, right: bool| {
        let line = &lines[at];
        let number = if right {
            line.new_number
        } else {
            line.old_number
        };
        number.expect("set above") as usize
    };
    let rows = rows
        .into_iter()
        .map(|row| SplitRow {
            left: row.left.map(|at| number(at, false)),
            right: row.right.map(|at| number(at, true)),
        })
        .collect();
    let mut comparison = Comparison {
        rows,
        left: vec![Compared::default(); before.len()],
        right: vec![Compared::default(); after.len()],
    };
    for line in &mut lines {
        let (side, number) = match line.kind {
            LineKind::Context => continue,
            LineKind::Removed => (&mut comparison.left, line.old_number),
            LineKind::Added => (&mut comparison.right, line.new_number),
        };
        side[number.expect("set above") as usize] = Compared {
            differs: true,
            words: std::mem::take(&mut line.changed),
        };
    }
    comparison
}

/// Whether `text` starts a line that git marks a conflict with, and which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// `<<<<<<< ours`
    Start,
    /// `||||||| base`, which only some styles have.
    Base,
    /// `=======`
    Separator,
    /// `>>>>>>> theirs`
    End,
}

/// The marker a line is, if it is one of this size.
pub fn marker(line: &[u8], size: usize) -> Option<Marker> {
    let kind = match line.first()? {
        b'<' => Marker::Start,
        b'|' => Marker::Base,
        b'=' => Marker::Separator,
        b'>' => Marker::End,
        _ => return None,
    };
    let line = unterminated(line);
    let run = line.iter().take_while(|byte| *byte == &line[0]).count();
    (run == size && matches!(line.get(size), None | Some(b' '))).then_some(kind)
}

/// What git wrote behind a marker: the name it gives the side.
pub fn marker_label(line: &[u8], size: usize) -> Option<&[u8]> {
    marker(line, size)?;
    let label = unterminated(line).get(size + 1..)?;
    (!label.is_empty()).then_some(label)
}

/// A line without its `\n` or `\r\n`.
fn unterminated(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// One conflict in the file: the lines of its markers.
#[derive(Clone, Debug)]
struct Block {
    start: usize,
    base: Option<usize>,
    separator: usize,
    /// After the last marker.
    end: usize,
}

impl Block {
    fn ours(&self) -> Range<usize> {
        self.start + 1..self.base.unwrap_or(self.separator)
    }

    fn theirs(&self) -> Range<usize> {
        self.separator + 1..self.end - 1
    }
}

/// The conflicts git marked in `file`. A file can hold such lines of its own, as this project's
/// tests do. Those a version has too aren't git's.
fn blocks(file: &Lines, versions: [&Lines; 3], size: usize) -> Vec<Block> {
    let marks: Vec<(usize, Marker)> = (0..file.len())
        .filter_map(|line| Some((line, marker(file.line(line), size)?)))
        .collect();
    let own: HashSet<&[u8]> = own_markers(versions, size);
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < marks.len() {
        let (start, Marker::Start) = marks[at] else {
            at += 1;
            continue;
        };
        let inside = marks[at + 1..]
            .iter()
            .take_while(|(_, marker)| !matches!(marker, Marker::Start | Marker::End))
            .count();
        let Some(&(last, Marker::End)) = marks.get(at + 1 + inside) else {
            at += 1 + inside;
            continue;
        };
        let inside = &marks[at + 1..at + 1 + inside];
        at += inside.len() + 2;
        if own.contains(unterminated(file.line(start))) {
            let whole: Vec<usize> = (start..last + 1).collect();
            if versions.iter().any(|version| holds(version, file, &whole)) {
                continue;
            }
        }
        let first_of = |wanted: Marker| {
            let found = inside.iter().find(|(_, marker)| *marker == wanted);
            found.map(|(line, _)| *line)
        };
        let base = first_of(Marker::Base);
        let separators: Vec<usize> = inside
            .iter()
            .filter(|(line, marker)| *marker == Marker::Separator && Some(*line) > base)
            .map(|(line, _)| *line)
            .collect();
        let block = |separator| Block {
            start,
            base,
            separator,
            end: last + 1,
        };
        // Where a side has a line of `=` of its own, git's is the one that leaves both sides as
        // they are, and best also between the same lines.
        let fits = |separator: usize, around: bool| {
            let block = block(separator);
            [(versions[1], block.ours()), (versions[2], block.theirs())]
                .into_iter()
                .all(|(version, lines)| {
                    let above = (around && start > 0).then(|| start - 1);
                    let below = (around && last + 1 < file.len()).then_some(last + 1);
                    let lines: Vec<usize> = above.into_iter().chain(lines).chain(below).collect();
                    holds(version, file, &lines)
                })
        };
        let separator = match &separators[..] {
            [] => continue,
            [only] => only,
            [first, ..] => [true, false]
                .into_iter()
                .find_map(|around| separators.iter().find(|line| fits(**line, around)))
                .unwrap_or(first),
        };
        blocks.push(block(*separator));
    }
    blocks
}

/// The lines of these versions that look like markers.
fn own_markers(versions: [&Lines; 3], size: usize) -> HashSet<&[u8]> {
    versions
        .into_iter()
        .flat_map(Lines::iter)
        .filter(|line| marker(line, size).is_some())
        .map(unterminated)
        .collect()
}

/// Whether `version` has these lines of `file` somewhere, one right after the other.
fn holds(version: &Lines, file: &Lines, lines: &[usize]) -> bool {
    let same =
        |own: usize, line: usize| unterminated(version.line(own)) == unterminated(file.line(line));
    let starts = 0..(version.len() + 1).saturating_sub(lines.len());
    starts
        .into_iter()
        .any(|at| lines.iter().zip(at..).all(|(line, own)| same(own, *line)))
}

/// Numbers for lines, equal where the lines are, so that comparing them is cheap.
struct Tokens<'a>(Interner<&'a [u8]>);

impl Default for Tokens<'_> {
    fn default() -> Self {
        Self(Interner::new(64))
    }
}

impl<'a> Tokens<'a> {
    fn exact(&mut self, lines: &'a Lines) -> Vec<Token> {
        self.some(lines, 0..lines.len())
    }

    fn some(&mut self, lines: &'a Lines, range: Range<usize>) -> Vec<Token> {
        range.map(|line| self.0.intern(lines.line(line))).collect()
    }

    /// Whatever ends the line: git ends the last one of a side before it writes the marker.
    fn loose(&mut self, lines: &'a Lines) -> Vec<Token> {
        let line = |line| self.0.intern(unterminated(lines.line(line)));
        (0..lines.len()).map(line).collect()
    }
}

/// What changed, as ranges before and after.
fn hunks(before: &[Token], after: &[Token]) -> Vec<(Range<usize>, Range<usize>)> {
    if before == after {
        return Vec::new();
    }
    let count = before.iter().chain(after).map(|token| token.0 + 1).max();
    let mut diff = Diff::default();
    // As `git merge` compares.
    diff.compute_with(Algorithm::Histogram, before, after, count.unwrap_or(0));
    let range = |lines: Range<u32>| lines.start as usize..lines.end as usize;
    diff.hunks()
        .map(|hunk| (range(hunk.before), range(hunk.after)))
        .collect()
}

/// Where each conflict's lines of one side are in that side's file. Between two conflicts the
/// file and the side can differ by the other side's changes, so a comparison of the two says
/// roughly where, and the lines themselves say exactly.
fn anchors(
    side: &[Token],
    file: &[Token],
    blocks: &[Block],
    of: impl Fn(&Block) -> Range<usize>,
) -> Vec<Range<usize>> {
    // The file as it would be with this side taken everywhere.
    let mut taken = Vec::with_capacity(side.len());
    let mut done = 0;
    let mut wanted = Vec::with_capacity(blocks.len());
    for block in blocks {
        taken.extend_from_slice(&file[done..block.start]);
        let start = taken.len();
        taken.extend_from_slice(&file[of(block)]);
        wanted.push(start..taken.len());
        done = block.end;
    }
    taken.extend_from_slice(&file[done..]);

    let changes = hunks(side, &taken);
    let mut from = 0;
    let mut found = Vec::with_capacity(blocks.len());
    for wanted in wanted {
        let lines = &taken[wanted.clone()];
        let near = before(&changes, &wanted);
        let is_at = |at: &usize| side.get(*at..*at + lines.len()) == Some(lines);
        let guess = near.start.clamp(from, side.len());
        let last = side.len().saturating_sub(lines.len());
        let away = (0..=side.len()).flat_map(|by| [guess.checked_add(by), guess.checked_sub(by)]);
        let at = if lines.is_empty() {
            Some(guess)
        } else {
            away.flatten()
                .filter(|at| (from..=last).contains(at))
                .find(is_at)
        };
        let range = match at {
            Some(at) => at..at + lines.len(),
            // The user has edited it between the markers.
            None => guess..near.end.clamp(guess, side.len()),
        };
        from = range.end;
        found.push(range);
    }
    found
}

/// What `range` was before these changes. A change that `range` has only a part of counts whole.
fn before(changes: &[(Range<usize>, Range<usize>)], range: &Range<usize>) -> Range<usize> {
    // The first change that ends in the range or after it, or touches an empty one.
    let first = changes.partition_point(|(_, after)| match range.is_empty() {
        true => after.end < range.start,
        false => after.end <= range.start && !(after.is_empty() && after.start == range.start),
    });
    let past = changes.partition_point(|(_, after)| match range.is_empty() {
        true => after.start <= range.end,
        false => after.start < range.end || (after.is_empty() && after.start == range.end),
    });
    // How far apart the two are after the first `count` changes.
    let shift = |line: usize, count: usize| match count {
        0 => line,
        _ => changes[count - 1].0.end + (line - changes[count - 1].1.end),
    };
    let start = match changes.get(first) {
        Some((was, after)) if first < past && after.start <= range.start => was.start,
        _ => shift(range.start, first),
    };
    let end = match past.checked_sub(1).map(|last| &changes[last]) {
        Some((was, after)) if first < past && after.end >= range.end => was.end,
        _ => shift(range.end, past),
    };
    start..end.max(start)
}
