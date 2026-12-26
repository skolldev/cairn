//! A diff laid out in rows: which lines show, what is folded away between them, what goes beside
//! what, and where each change is. Nothing here knows about pixels.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use cairn_diff::{DiffBody, DiffLine, FileDiff, Hunk, LineKind, SplitRow, TextDiff, split_rows};

use super::text::{self, Ending};

/// A line of the diff: its hunk in [`TextDiff::hunks`], and its place in [`Hunk::lines`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct At {
    pub hunk: u32,
    pub line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Old,
    New,
}

impl Side {
    /// A line's number on this side, if it is there.
    pub fn number(self, line: &DiffLine) -> Option<u32> {
        match self {
            Side::Old => line.old_number,
            Side::New => line.new_number,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// The heading of this [`Part`].
    Heading(usize),
    /// A line across the whole view.
    Line(At),
    /// Two lines side by side. A line of context is on both.
    Pair { left: Option<At>, right: Option<At> },
    /// Below the last line, where there may be more of the file.
    Tail,
}

impl Row {
    /// The lines on the row, each once.
    pub fn lines(self) -> impl Iterator<Item = At> {
        let (first, second) = match self {
            Row::Line(at) => (Some(at), None),
            Row::Pair { left, right } => (left, right.filter(|right| Some(*right) != left)),
            Row::Heading(_) | Row::Tail => (None, None),
        };
        first.into_iter().chain(second)
    }

    /// The line on one side of the row.
    pub fn on(self, side: Side) -> Option<At> {
        match (self, side) {
            (Row::Line(at), _) => Some(at),
            (Row::Pair { left, .. }, Side::Old) => left,
            (Row::Pair { right, .. }, Side::New) => right,
            _ => None,
        }
    }
}

/// Lines that follow each other in the file, under one heading: a hunk of git's, or what is left
/// of one between folded lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// Its rows, without the heading.
    pub rows: Range<usize>,
    /// First line and number of lines on each side, as in git's `@@`.
    pub old: (u32, u32),
    pub new: (u32, u32),
    pub section: String,
    /// The lines left out above it.
    pub above: Option<Gap>,
}

/// Unchanged lines that aren't shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gap {
    /// Their numbers, on the new side. Below the last hunk, how many there are isn't known.
    pub lines: Range<u32>,
    /// How far the nearest change is from its first and last line. `None` when there is none on
    /// that side.
    before: Option<u32>,
    after: Option<u32>,
}

impl Gap {
    pub fn len(&self) -> u32 {
        self.lines.end - self.lines.start
    }

    /// The context git has to print for these of its lines to be in the diff.
    pub fn context_for(&self, lines: &Range<u32>) -> u32 {
        lines
            .clone()
            .map(|line| {
                let from_above = self.before.map(|before| before + line - self.lines.start);
                let from_below = self.after.map(|after| after + self.lines.end - 1 - line);
                from_above.into_iter().chain(from_below).min().unwrap_or(0)
            })
            .max()
            .unwrap_or(0)
    }
}

/// A run of changed rows with no context between them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub rows: Range<usize>,
    pub adds: bool,
    pub removes: bool,
}

/// How to lay a diff out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub split: bool,
    /// Lines of context to show around a change. The diff can have more.
    pub context: u32,
    /// The context the diff was asked for.
    pub asked: u32,
    /// Lines to show beyond that, by their number on the new side.
    pub revealed: Vec<Range<u32>>,
    /// Lines somebody said something of, by their number on that side: they show as well.
    pub noted: Vec<(Side, Range<u32>)>,
}

pub struct Document {
    pub diff: Arc<FileDiff>,
    pub options: Options,
    pub rows: Vec<Row>,
    pub parts: Vec<Part>,
    pub changes: Vec<Change>,
    /// Below the last line, when there may be more of the file.
    pub below: Option<Gap>,
    pub added: usize,
    pub removed: usize,
    /// The longest line.
    pub columns: usize,
    /// The largest line number of either side.
    pub last_number: u32,
    /// Columns each line takes, by hunk.
    line_columns: Vec<Vec<u32>>,
    /// Lines whose ending is worth a note: it changed, or isn't the file's usual one.
    endings: HashMap<At, Ending>,
}

static NO_TEXT: TextDiff = TextDiff {
    hunks: Vec::new(),
    highlights: None,
};

/// The hunks of a diff, if it has any.
pub fn text_of(diff: &FileDiff) -> &TextDiff {
    match &diff.body {
        DiffBody::Text(text) => text,
        _ => &NO_TEXT,
    }
}

impl Document {
    pub fn new(diff: Arc<FileDiff>, options: Options) -> Self {
        let text = text_of(&diff);
        let mut build = Build {
            options: &options,
            rows: Vec::new(),
            parts: Vec::new(),
        };
        let mut above: Option<(Range<u32>, Option<u32>)> = None;
        for (index, hunk) in text.hunks.iter().enumerate() {
            let start = first_line(hunk.new_start, hunk.new_lines);
            let (from, before) = match above.take() {
                Some((lines, before)) => (lines.start, before),
                None => (1, None),
            };
            above = Some(build.hunk(index as u32, hunk, from..start.max(from), before));
        }
        // git prints all the context it was asked for, unless the file ends first.
        let last = text.hunks.last();
        let trailing = last.map_or(0, |hunk| {
            let context = |line: &&DiffLine| line.kind == LineKind::Context;
            hunk.lines.iter().rev().take_while(context).count() as u32
        });
        let ends = last.is_none_or(|hunk| hunk.lines.iter().any(|line| line.no_newline));
        let mut below = None;
        if let Some((folded, before)) = above {
            let more = trailing >= options.asked && !ends;
            if more || !folded.is_empty() {
                below = Some(Gap {
                    // A guess where the end isn't known: enough for one step.
                    lines: folded.start..if more { folded.end + STEP } else { folded.end },
                    before,
                    after: None,
                });
                build.rows.push(Row::Tail);
            }
        }
        let Build { rows, parts, .. } = build;

        let mut document = Self {
            changes: changes(text, &rows, &parts),
            line_columns: Vec::with_capacity(text.hunks.len()),
            endings: endings(text),
            rows,
            parts,
            below,
            added: 0,
            removed: 0,
            columns: 0,
            last_number: 0,
            options,
            diff: diff.clone(),
        };
        for hunk in &text.hunks {
            let mut all = Vec::with_capacity(hunk.lines.len());
            for line in &hunk.lines {
                let columns = text::columns(&line.content);
                document.columns = document.columns.max(columns);
                all.push(columns as u32);
                match line.kind {
                    LineKind::Added => document.added += 1,
                    LineKind::Removed => document.removed += 1,
                    LineKind::Context => {}
                }
            }
            document.line_columns.push(all);
            let last = |start: u32, lines: u32| (start + lines).saturating_sub(1);
            document.last_number = document
                .last_number
                .max(last(hunk.old_start, hunk.old_lines))
                .max(last(hunk.new_start, hunk.new_lines));
        }
        document
    }

    /// A whole file: its lines are one hunk without a heading, and none of them is a change.
    pub fn of_file(
        diff: Arc<FileDiff>,
        options: Options,
        rows: Vec<Row>,
        columns: Vec<u32>,
    ) -> Self {
        Self {
            diff,
            options,
            parts: Vec::new(),
            changes: Vec::new(),
            below: None,
            added: 0,
            removed: 0,
            columns: columns.iter().max().map_or(0, |columns| *columns as usize),
            last_number: rows.len() as u32,
            rows,
            line_columns: vec![columns],
            endings: HashMap::new(),
        }
    }

    pub fn text(&self) -> &TextDiff {
        text_of(&self.diff)
    }

    pub fn line(&self, at: At) -> &DiffLine {
        &self.text().hunks[at.hunk as usize].lines[at.line as usize]
    }

    pub fn is_change(&self, at: At) -> bool {
        self.line(at).kind != LineKind::Context
    }

    pub fn columns_of(&self, at: At) -> usize {
        self.line_columns[at.hunk as usize][at.line as usize] as usize
    }

    pub fn ending(&self, at: At) -> Option<Ending> {
        self.endings.get(&at).copied()
    }

    /// The part a row belongs to.
    pub fn part_of(&self, row: usize) -> Option<usize> {
        let part = self.parts.partition_point(|part| part.rows.end <= row);
        (part < self.parts.len()).then_some(part)
    }

    /// The changed lines on these rows, on one side or on both.
    pub fn changed_lines(&self, rows: Range<usize>, side: Option<Side>) -> BTreeSet<At> {
        let kind = |at: &At| match (self.line(*at).kind, side) {
            (LineKind::Context, _) => false,
            (_, None) => true,
            (LineKind::Removed, Some(side)) => side == Side::Old,
            (LineKind::Added, Some(side)) => side == Side::New,
        };
        let rows = rows.start.min(self.rows.len())..rows.end.min(self.rows.len());
        self.rows[rows]
            .iter()
            .flat_map(|row| row.lines())
            .filter(kind)
            .collect()
    }

    /// The first row at or after line `number` of `side`, or else the last row with a line.
    /// Changed rows only, if `changed`.
    pub fn row_at(&self, side: Side, number: u32, changed: bool) -> Option<usize> {
        let mut last = None;
        // A line that is only on the other side goes where the next one of this side does.
        let mut next = 1;
        for (index, row) in self.rows.iter().enumerate() {
            for at in row.lines() {
                let line = self.line(at);
                let own = match side {
                    Side::Old => line.old_number,
                    Side::New => line.new_number,
                };
                let here = own.unwrap_or(next);
                next = own.map_or(next, |own| own + 1);
                if changed && line.kind == LineKind::Context {
                    continue;
                }
                last = Some(index);
                if here >= number {
                    return last;
                }
            }
        }
        last
    }

    /// How much context git has to print for a line that isn't in the diff to be in it. `None` if it
    /// is there, or isn't in the file.
    pub fn context_for(&self, side: Side, number: u32) -> Option<u32> {
        let shown = |(start, lines): (u32, u32)| {
            let first = first_line(start, lines);
            first..first + lines
        };
        // What the numbers of unchanged lines are apart on the two sides, above a part or below it.
        let on_new = |old: u32, new: u32| match side {
            Side::New => Some(number),
            Side::Old => (number + new).checked_sub(old),
        };
        let above = self.parts.iter().find_map(|part| {
            let number = on_new(shown(part.old).start, shown(part.new).start)?;
            let gap = part.above.as_ref()?;
            gap.lines.contains(&number).then_some((gap, number))
        });
        let below = || {
            let (last, gap) = (self.parts.last()?, self.below.as_ref()?);
            let number = on_new(shown(last.old).end, shown(last.new).end)?;
            // How long this one is isn't known.
            (number >= gap.lines.start).then_some((gap, number))
        };
        let (gap, number) = above.or_else(below)?;
        let context = match (gap.before, gap.after) {
            (Some(before), None) => before + number - gap.lines.start,
            _ => gap.context_for(&(number..number + 1)),
        };
        (context > self.options.asked).then_some(context)
    }

    /// Where a row is in the file, on one side: the number [`row_at`](Self::row_at) finds it by.
    pub fn number_of(&self, side: Side, row: usize) -> Option<u32> {
        let number = |at: At| {
            let line = self.line(at);
            match side {
                Side::Old => line.old_number,
                Side::New => line.new_number,
            }
        };
        let own = self.rows.get(row)?.lines().find_map(number);
        own.or_else(|| {
            let part = &self.parts[self.part_of(row)?];
            // A part's heading is above its rows, and where its first line is.
            let start = part.rows.start;
            let above = self.rows[start..row.max(start)].iter().rev();
            let above = above.flat_map(|row| row.lines()).find_map(number);
            let start = match side {
                Side::Old => part.old,
                Side::New => part.new,
            };
            Some(above.map_or(first_line(start.0, start.1), |above| above + 1))
        })
    }
}

/// Lines one press on "show more" reveals.
pub const STEP: u32 = 20;

/// The number of a range's first line. git gives the line before it when the range is empty.
fn first_line(start: u32, lines: u32) -> u32 {
    if lines == 0 { start + 1 } else { start }
}

/// How far a line is from the last change above it, and from the next one below.
type Nearest = (Option<u32>, Option<u32>);

struct Build<'a> {
    options: &'a Options,
    rows: Vec<Row>,
    parts: Vec<Part>,
}

impl Build<'_> {
    /// Adds a hunk's rows, `gap` being the lines above it that aren't in the diff, and `before`
    /// the distance of the first of them to the last change. Returns the same for below it.
    fn hunk(
        &mut self,
        index: u32,
        hunk: &Hunk,
        mut gap: Range<u32>,
        mut before: Option<u32>,
    ) -> (Range<u32>, Option<u32>) {
        let (shown, nearest) = self.shown(hunk);
        let at = |line: usize| At {
            hunk: index,
            line: line as u32,
        };
        let split = self.options.split.then(|| split_rows(hunk));
        let mut pairs = split.into_iter().flatten().peekable();
        let after_hunk = first_line(hunk.new_start, hunk.new_lines) + hunk.new_lines;
        let mut line = 0;
        while line < hunk.lines.len() {
            // Only context is folded, so a folded line has a number on both sides.
            if !shown[line] {
                if gap.is_empty() {
                    let number = hunk.lines[line].new_number.unwrap_or(gap.end);
                    gap = number..number;
                    before = nearest[line].0;
                }
                gap.end += 1;
                line += 1;
                continue;
            }
            let end = (line..hunk.lines.len())
                .find(|&line| !shown[line])
                .unwrap_or(hunk.lines.len());
            let lines = &hunk.lines[line..end];
            let above = (!gap.is_empty()).then(|| Gap {
                lines: gap.clone(),
                before,
                after: lines
                    .iter()
                    .position(|line| line.kind != LineKind::Context)
                    .map(|distance| distance as u32 + 1),
            });
            self.rows.push(Row::Heading(self.parts.len()));
            let start = self.rows.len();
            if self.options.split {
                let first = |row: &SplitRow| row.left.or(row.right).unwrap_or(0);
                while let Some(pair) = pairs.next_if(|row| first(row) < end) {
                    if first(&pair) >= line {
                        self.rows.push(Row::Pair {
                            left: pair.left.map(at),
                            right: pair.right.map(at),
                        });
                    }
                }
            } else {
                self.rows
                    .extend((line..end).map(|line| Row::Line(at(line))));
            }
            let count = |number: fn(&DiffLine) -> Option<u32>, empty: u32| {
                let mut numbers = lines.iter().filter_map(number);
                match numbers.next() {
                    Some(first) => (first, numbers.count() as u32 + 1),
                    // git's own number for an empty side.
                    None => (empty, 0),
                }
            };
            self.parts.push(Part {
                rows: start..self.rows.len(),
                old: count(|line| line.old_number, hunk.old_start),
                new: count(|line| line.new_number, hunk.new_start),
                section: section(hunk, line),
                above,
            });
            gap = after_hunk..after_hunk;
            before = nearest[end - 1].0.map(|distance| distance + 1);
            line = end;
        }
        (gap, before)
    }

    /// Which lines of a hunk to show, and how far each is from the change above and below it.
    fn shown(&self, hunk: &Hunk) -> (Vec<bool>, Vec<Nearest>) {
        let mut nearest = vec![(None, None); hunk.lines.len()];
        let mut last: Option<u32> = None;
        for (line, near) in hunk.lines.iter().zip(&mut nearest) {
            last = match line.kind {
                LineKind::Context => last.map(|distance| distance + 1),
                _ => Some(0),
            };
            near.0 = last;
        }
        last = None;
        for (line, near) in hunk.lines.iter().zip(&mut nearest).rev() {
            last = match line.kind {
                LineKind::Context => last.map(|distance| distance + 1),
                _ => Some(0),
            };
            near.1 = last;
        }
        let context = self.options.context;
        // Asked for no more than is shown, so every line is.
        let all = self.options.asked <= context;
        let shown = hunk.lines.iter().zip(&nearest).map(|(line, near)| {
            all || near.0.is_some_and(|d| d <= context)
                || near.1.is_some_and(|d| d <= context)
                || line.new_number.is_some_and(|number| {
                    self.options
                        .revealed
                        .iter()
                        .any(|range| range.contains(&number))
                })
                || self.options.noted.iter().any(|(side, range)| {
                    side.number(line)
                        .is_some_and(|number| range.contains(&number))
                })
        });
        (shown.collect(), nearest)
    }
}

/// What to call the part of a hunk that starts at `line`: git's own words at its top, and
/// otherwise the nearest line above that git would pick by its default rule.
fn section(hunk: &Hunk, line: usize) -> String {
    let names = |line: &&DiffLine| {
        line.new_number.is_some()
            && line
                .content
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
    };
    match hunk.lines[..line].iter().rev().find(names) {
        Some(line) => {
            let text = text::Display::new(&line.content).text;
            text.chars()
                .take(80)
                .collect::<String>()
                .trim_end()
                .to_owned()
        }
        None => hunk.section.clone(),
    }
}

fn changes(text: &TextDiff, rows: &[Row], parts: &[Part]) -> Vec<Change> {
    let mut changes: Vec<Change> = Vec::new();
    for part in parts {
        let mut open = false;
        for index in part.rows.clone() {
            let kinds = rows[index]
                .lines()
                .map(|at| text.hunks[at.hunk as usize].lines[at.line as usize].kind);
            let (mut adds, mut removes) = (false, false);
            for kind in kinds {
                adds |= kind == LineKind::Added;
                removes |= kind == LineKind::Removed;
            }
            if !adds && !removes {
                open = false;
                continue;
            }
            match changes.last_mut() {
                Some(change) if open => {
                    change.rows.end = index + 1;
                    change.adds |= adds;
                    change.removes |= removes;
                }
                _ => changes.push(Change {
                    rows: index..index + 1,
                    adds,
                    removes,
                }),
            }
            open = true;
        }
    }
    changes
}

/// The changed lines whose ending differs from the line they are paired with, or, without a pair,
/// from what the file's lines mostly have.
fn endings(text: &TextDiff) -> HashMap<At, Ending> {
    let mut notes = HashMap::new();
    let (mut lf, mut crlf, mut added) = (0usize, 0usize, [false; 2]);
    for line in text.hunks.iter().flat_map(|hunk| &hunk.lines) {
        match (line.kind, Ending::of(&line.content)) {
            (LineKind::Added, Ending::Lf) => added[0] = true,
            (LineKind::Added, Ending::CrLf) => added[1] = true,
            (_, Ending::Lf) => lf += 1,
            (_, Ending::CrLf) => crlf += 1,
            (_, Ending::None) => {}
        }
    }
    let both = (lf > 0 || added[0]) && (crlf > 0 || added[1]);
    if !both {
        return notes;
    }
    let usual = match (lf, crlf) {
        (0, 0) => None,
        _ if crlf > lf => Some(Ending::CrLf),
        _ => Some(Ending::Lf),
    };
    for (index, hunk) in text.hunks.iter().enumerate() {
        for row in split_rows(hunk) {
            let ending = |line: Option<usize>| {
                let line = &hunk.lines[line?];
                let ending = Ending::of(&line.content);
                (line.kind != LineKind::Context && ending != Ending::None).then_some(ending)
            };
            let (old, new) = (ending(row.left), ending(row.right));
            let mut note = |line: Option<usize>, ending: Option<Ending>| {
                if let (Some(line), Some(ending)) = (line, ending) {
                    let at = At {
                        hunk: index as u32,
                        line: line as u32,
                    };
                    notes.insert(at, ending);
                }
            };
            match (old, new) {
                (Some(a), Some(b)) if a != b => {
                    note(row.left, old);
                    note(row.right, new);
                }
                (None, Some(b)) if usual.is_some_and(|usual| usual != b) => note(row.right, new),
                _ => {}
            }
        }
    }
    notes
}

/// A conflicted file's or a merge's diff, as git printed it, in the shape of an ordinary one so
/// that the same rows show it. Nothing can be staged from it: its lines keep git's marks, one per
/// parent.
pub fn from_combined(diff: &FileDiff, printed: &[u8]) -> FileDiff {
    let mut hunks: Vec<Hunk> = Vec::new();
    let (mut parents, mut number) = (0, 0);
    for line in printed.split_inclusive(|b| *b == b'\n') {
        let ats = line.iter().take_while(|b| **b == b'@').count();
        if ats >= 3 {
            parents = ats - 1;
            let header = String::from_utf8_lossy(text::body(line)).into_owned();
            let ranges = header.trim_matches('@');
            let mut words = ranges.split('@').next().unwrap_or_default().split(' ');
            let new = words.find_map(|word| word.strip_prefix('+')).unwrap_or("1");
            number = new
                .split(',')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(1);
            let section = header.rsplit(&"@".repeat(ats)).next().unwrap_or_default();
            hunks.push(Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: number,
                new_lines: 0,
                section: section.trim().to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        let Some(hunk) = hunks.last_mut() else {
            continue;
        };
        if line.starts_with(b"\\") {
            if let Some(last) = hunk.lines.last_mut() {
                last.no_newline = true;
                last.content.pop_if(|b| *b == b'\n');
            }
            continue;
        }
        let marks = &line[..parents.min(line.len())];
        let kind = if marks.contains(&b'-') {
            LineKind::Removed
        } else if marks.contains(&b'+') {
            LineKind::Added
        } else {
            LineKind::Context
        };
        let new_number = (kind != LineKind::Removed).then_some(number);
        if new_number.is_some() {
            number += 1;
            hunk.new_lines += 1;
        }
        hunk.lines.push(DiffLine {
            kind,
            old_number: None,
            new_number,
            content: line.to_vec(),
            no_newline: false,
            changed: Vec::new(),
        });
    }
    FileDiff {
        body: DiffBody::Text(TextDiff {
            hunks,
            highlights: None,
        }),
        ..diff.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file's diff with `context`, as git printed it.
    fn parse(patch: &str) -> Arc<FileDiff> {
        let patch = format!("diff --git a/f b/f\n--- a/f\n+++ b/f\n{patch}");
        let mut files = cairn_diff::parse(patch.as_bytes()).expect("a patch");
        Arc::new(files.remove(0))
    }

    /// 40 lines, the 10th and the 31st changed, with everything between in one hunk.
    fn wide() -> Arc<FileDiff> {
        let mut patch = "@@ -1,40 +1,40 @@\n".to_owned();
        for line in 1..=40 {
            match line {
                10 | 31 => patch += &format!("-old {line}\n+new {line}\n"),
                20 => patch += " fn twenty() {\n",
                _ => patch += &format!("   {line}\n"),
            }
        }
        parse(&patch)
    }

    fn options(context: u32, asked: u32) -> Options {
        Options {
            split: false,
            context,
            asked,
            revealed: Vec::new(),
            noted: Vec::new(),
        }
    }

    #[test]
    fn a_line_somebody_spoke_of_shows_however_little_context_does() {
        let mut options = options(3, 40);
        options.noted.push((Side::Old, 19..22));
        let document = Document::new(wide(), options);
        let news: Vec<_> = document.parts.iter().map(|part| part.new).collect();
        assert_eq!(news, [(7, 7), (19, 3), (28, 7)]);
        assert!(document.context_for(Side::New, 20).is_none(), "it is there");
    }

    #[test]
    fn a_line_git_left_out_says_how_much_context_reaches_it() {
        // One line more on the new side from the first change on.
        let patch =
            "@@ -10,3 +10,4 @@ fn a\n a\n+b\n c\n d\n@@ -30,3 +31,3 @@ fn b\n a\n-b\n+x\n c\n";
        let document = Document::new(parse(patch), options(1, 1));
        assert_eq!(document.context_for(Side::New, 9), Some(2));
        assert_eq!(document.context_for(Side::New, 15), Some(4));
        // Seen red: without the shift between the sides, this was the distance of new line 14.
        assert_eq!(document.context_for(Side::Old, 14), Some(4));
        assert_eq!(document.context_for(Side::Old, 40), Some(9));
        assert_eq!(document.context_for(Side::New, 11), None);
    }

    #[test]
    fn context_nobody_asked_for_is_folded_with_its_own_headings() {
        let document = Document::new(wide(), options(3, 40));
        let shown: Vec<_> = document
            .parts
            .iter()
            .map(|part| (part.old, part.new, part.rows.len(), part.section.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ((7, 7), (7, 7), 8, ""),
                ((28, 7), (28, 7), 8, "fn twenty() {")
            ]
        );
        let gaps: Vec<_> = document
            .parts
            .iter()
            .map(|p| p.above.as_ref().unwrap().lines.clone())
            .collect();
        assert_eq!(gaps, [1..7, 14..28]);
        assert_eq!(document.below.as_ref().unwrap().lines, 35..41);
        assert_eq!(document.changes.len(), 2);
        assert_eq!((document.added, document.removed), (2, 2));
    }

    #[test]
    fn every_row_has_a_place_in_the_file_a_heading_too() {
        for split in [false, true] {
            let mut options = options(3, 40);
            options.split = split;
            let document = Document::new(wide(), options);
            let heading = document.parts[1].rows.start - 1;
            assert_eq!(document.rows[heading], Row::Heading(1));
            // Seen red: looking for a line above the heading in its own part was a panic, as
            // when lines were chosen by dragging onto one and the layout then changed.
            for side in [Side::Old, Side::New] {
                assert_eq!(document.number_of(side, heading), Some(28));
                let rows = 0..document.rows.len();
                assert!(rows.clone().all(|row| {
                    document.number_of(side, row).is_some() || document.rows[row] == Row::Tail
                }));
            }
        }
    }

    #[test]
    fn revealing_a_gap_asks_for_the_context_that_reaches_it() {
        let document = Document::new(wide(), options(3, 40));
        let gap = document.parts[1].above.clone().unwrap();
        // Line 14 is 4 below the change at 10, and line 27 is 4 above the one at 31.
        assert_eq!(gap.context_for(&(14..15)), 4);
        assert_eq!(gap.context_for(&(27..28)), 4);
        assert_eq!(gap.context_for(&gap.lines), 10);
        assert_eq!(
            document.parts[0]
                .above
                .as_ref()
                .unwrap()
                .context_for(&(1..7)),
            9
        );
        assert_eq!(document.below.as_ref().unwrap().context_for(&(35..37)), 5);

        let mut options = options(3, 40);
        options.revealed.push(14..28);
        let document = Document::new(wide(), options);
        assert_eq!(document.parts.len(), 1, "nothing is left between the two");
    }

    #[test]
    fn the_gap_between_two_hunks_is_what_git_left_out() {
        let patch = "@@ -10,3 +10,4 @@ fn a\n a\n+b\n c\n d\n@@ -30,3 +31,2 @@ fn b\n a\n-b\n c\n";
        let document = Document::new(parse(patch), options(1, 1));
        assert_eq!(document.parts[0].above.as_ref().unwrap().lines, 1..10);
        assert_eq!(document.parts[1].above.as_ref().unwrap().lines, 14..31);
        assert_eq!(document.parts[1].section, "fn b");
        assert_eq!(document.last_number, 32);
        assert!(
            document.below.is_some(),
            "all the context came, so there may be more"
        );
        let document = Document::new(parse(patch), options(3, 3));
        assert!(
            document.below.is_none(),
            "the file ended before the context did"
        );
    }

    #[test]
    fn side_by_side_keeps_a_changed_line_beside_what_it_became() {
        let patch = "@@ -1,4 +1,5 @@\n top\n-let alpha = 1;\n-let beta = 2;\n+// a note\n+let alpha = 10;\n+let beta = 20;\n end\n";
        let mut options = options(3, 3);
        options.split = true;
        let document = Document::new(parse(patch), options);
        let numbers: Vec<_> = document.rows[document.parts[0].rows.clone()]
            .iter()
            .map(|row| {
                let number = |side| row.on(side).map(|at| at.line);
                (number(Side::Old), number(Side::New))
            })
            .collect();
        assert_eq!(
            numbers,
            [
                (Some(0), Some(0)),
                (None, Some(3)),
                (Some(1), Some(4)),
                (Some(2), Some(5)),
                (Some(6), Some(6))
            ]
        );
        assert_eq!(document.changes.len(), 1);
    }

    #[test]
    fn a_change_of_line_ending_is_noted_and_a_usual_one_isnt() {
        let patch = "@@ -1,3 +1,3 @@\n a\r\n-b\r\n+b\n c\r\n";
        let document = Document::new(parse(patch), options(3, 3));
        let at = |line| At { hunk: 0, line };
        assert_eq!(document.ending(at(1)), Some(Ending::CrLf));
        assert_eq!(document.ending(at(2)), Some(Ending::Lf));
        assert_eq!(document.ending(at(0)), None);
        let patch = "@@ -1,2 +1,4 @@\n a\r\n+b\r\n+c\n d\r\n";
        let document = Document::new(parse(patch), options(3, 3));
        assert_eq!(document.ending(at(1)), None);
        assert_eq!(document.ending(at(2)), Some(Ending::Lf), "the odd one out");
    }

    #[test]
    fn a_conflict_keeps_gits_marks_and_numbers_the_file() {
        let diff = parse("@@ -1 +1 @@\n-a\n+b\n");
        let printed = b"@@@ -1,3 -1,3 +1,7 @@@ fn main\n  one\n++<<<<<<< HEAD\n +ours\n++=======\n+ theirs\n++>>>>>>> b\n  end\n";
        let combined = from_combined(&diff, printed);
        let hunk = &text_of(&combined).hunks[0];
        assert_eq!(
            (hunk.new_start, hunk.new_lines, hunk.section.as_str()),
            (1, 7, "fn main")
        );
        assert_eq!(hunk.lines[1].kind, LineKind::Added);
        assert_eq!(hunk.lines[1].content, b"++<<<<<<< HEAD\n");
        assert_eq!(hunk.lines[6].new_number, Some(7));
    }
}
