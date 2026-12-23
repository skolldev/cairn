//! Which removed line became which added line, and what changed between the two.

use std::ops::Range;

use gix_diff::blob::{Algorithm, Diff, Interner, Token};

use crate::model::{Hunk, LineKind, TextDiff};

/// Two lines are the same line changed when at least this share of their text, whitespace aside,
/// is in both.
const SIMILAR: f32 = 0.5;

/// A line longer than this, such as one of a minified file, is compared only from its two ends.
const LONG_LINE: usize = 4096;

/// How many removed lines are compared with how many added ones at a time. A run longer than
/// this on both sides is paired window by window, so its cost grows with its length alone.
const WINDOW: usize = 48;

/// Fills in [`DiffLine::changed`](crate::DiffLine::changed) for every line that has a pair.
pub fn mark_changes(diff: &mut TextDiff) {
    for hunk in &mut diff.hunks {
        for run in runs(hunk) {
            let words = RunWords::new(hunk, &run);
            for (old, new) in words.pairs() {
                let (old_changed, new_changed) = words.changes(hunk, &run, old, new);
                hunk.lines[run.removed.start + old].changed = old_changed;
                hunk.lines[run.added.start + new].changed = new_changed;
            }
        }
    }
}

/// One row of a side-by-side view: indexes into [`Hunk::lines`], `None` where a side is blank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitRow {
    pub left: Option<usize>,
    pub right: Option<usize>,
}

/// Lays a hunk out in two columns, a changed line beside what it became. Every line is in
/// exactly one row, a context line on both sides of it, and each column keeps its order.
pub fn split_rows(hunk: &Hunk) -> Vec<SplitRow> {
    let mut rows = Vec::with_capacity(hunk.lines.len());
    let context = |rows: &mut Vec<SplitRow>, lines: Range<usize>| {
        rows.extend(lines.map(|line| SplitRow {
            left: Some(line),
            right: Some(line),
        }));
    };
    let mut done = 0;
    for run in runs(hunk) {
        context(&mut rows, done..run.removed.start);
        done = run.added.end;
        let mut pairs = RunWords::new(hunk, &run).pairs();
        pairs.push((run.removed.len(), run.added.len()));
        let (mut left, mut right) = (run.removed.start, run.added.start);
        for (old, new) in pairs {
            let (old, new) = (run.removed.start + old, run.added.start + new);
            // Lines without a pair share rows too, so the view stays short.
            while left < old || right < new {
                rows.push(SplitRow {
                    left: (left < old).then_some(left),
                    right: (right < new).then_some(right),
                });
                left = (left + 1).min(old);
                right = (right + 1).min(new);
            }
            if old < run.removed.end && new < run.added.end {
                rows.push(SplitRow {
                    left: Some(old),
                    right: Some(new),
                });
                (left, right) = (old + 1, new + 1);
            }
        }
    }
    context(&mut rows, done..hunk.lines.len());
    rows
}

/// Removed lines and the added ones after them, with no context between. Either may be empty.
struct Run {
    removed: Range<usize>,
    added: Range<usize>,
}

fn runs(hunk: &Hunk) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut at = 0;
    let lines = &hunk.lines;
    while at < lines.len() {
        if lines[at].kind == LineKind::Context {
            at += 1;
            continue;
        }
        let end_of = |start: usize, kind| {
            let same = lines[start..].iter().take_while(|line| line.kind == kind);
            start + same.count()
        };
        let middle = end_of(at, LineKind::Removed);
        let end = end_of(middle, LineKind::Added);
        runs.push(Run {
            removed: at..middle,
            added: middle..end,
        });
        at = end;
    }
    runs
}

/// The words of a run's lines, each word a number, so that comparing two is cheap.
struct RunWords {
    removed: Vec<LineWords>,
    added: Vec<LineWords>,
    /// How many different words there are.
    count: u32,
}

#[derive(Default)]
struct LineWords {
    words: Vec<Token>,
    /// Where each word is in the line.
    ranges: Vec<Range<usize>>,
    /// Every word that isn't whitespace with its length, sorted, for [`similarity`].
    sorted: Vec<(Token, u32)>,
    /// The length of all of them.
    weight: u32,
    long: bool,
}

impl RunWords {
    fn new(hunk: &Hunk, run: &Run) -> Self {
        // Nothing to compare with, so nothing to read.
        if run.removed.is_empty() || run.added.is_empty() {
            return Self {
                removed: Vec::new(),
                added: Vec::new(),
                count: 0,
            };
        }
        let mut interner = Interner::new(run.removed.len() + run.added.len());
        let mut side = |lines: &Range<usize>| -> Vec<LineWords> {
            hunk.lines[lines.clone()]
                .iter()
                .map(|line| line_words(&line.content, &mut interner))
                .collect()
        };
        let removed = side(&run.removed);
        let added = side(&run.added);
        Self {
            removed,
            added,
            count: interner.num_tokens(),
        }
    }

    /// The pairs of the run, as positions in its removed and added lines. Both go up from one
    /// pair to the next: pairs never cross.
    fn pairs(&self) -> Vec<(usize, usize)> {
        let mut pairs = Vec::new();
        let (mut old, mut new) = (0, 0);
        while old < self.removed.len() && new < self.added.len() {
            // The shorter side may be alone in a long run, so look as far as one window's worth
            // of comparisons reaches.
            let (old_left, new_left) = (self.removed.len() - old, self.added.len() - new);
            let olds = old_left.min((WINDOW * WINDOW / new_left).max(WINDOW));
            let news = new_left.min((WINDOW * WINDOW / old_left).max(WINDOW));
            let found = align(
                &self.removed[old..old + olds],
                &self.added[new..new + news],
                &mut pairs,
                (old, new),
            );
            let more = olds < old_left || news < new_left;
            (old, new) = match found {
                // Go on from the last pair, whose followers the next window sees whole. At least
                // half a window on, or a run could take a window's work for every line.
                Some(last) if more => (
                    (last.0 + 1).max(old + olds / 2),
                    (last.1 + 1).max(new + news / 2),
                ),
                _ => (old + olds, new + news),
            };
        }
        pairs
    }

    /// What changed in each line of a pair. Both empty if the two have too little in common.
    fn changes(
        &self,
        hunk: &Hunk,
        run: &Run,
        old: usize,
        new: usize,
    ) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let old_text = &hunk.lines[run.removed.start + old].content;
        let new_text = &hunk.lines[run.added.start + new].content;
        let (old, new) = (&self.removed[old], &self.added[new]);
        if old.long || new.long {
            return changed_middle(old_text, new_text);
        }
        let mut diff = Diff::default();
        diff.compute_with(Algorithm::Myers, &old.words, &new.words, self.count);
        let old_ranges = join(old_text, old, |word| diff.is_removed(word));
        let new_ranges = join(new_text, new, |word| diff.is_added(word));
        (old_ranges, new_ranges)
    }
}

/// The changed words as ranges, run together where only whitespace is between two of them.
fn join(text: &[u8], line: &LineWords, changed: impl Fn(u32) -> bool) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (word, range) in line.ranges.iter().enumerate() {
        if !changed(word as u32) {
            continue;
        }
        match ranges.last_mut() {
            Some(last)
                if text[last.end..range.start]
                    .iter()
                    .all(u8::is_ascii_whitespace) =>
            {
                last.end = range.end;
            }
            _ => ranges.push(range.clone()),
        }
    }
    ranges
}

/// The best way to pair `removed` with `added` in order, added to `pairs` with `offset` added.
/// Returns the last pair. The classic alignment table, with similarity as the score.
fn align(
    removed: &[LineWords],
    added: &[LineWords],
    pairs: &mut Vec<(usize, usize)>,
    offset: (usize, usize),
) -> Option<(usize, usize)> {
    let width = added.len() + 1;
    // best[i * width + j]: the best total for removed[i..] with added[j..].
    let mut best = vec![0f32; (removed.len() + 1) * width];
    let mut scores = vec![0f32; removed.len() * added.len()];
    for i in (0..removed.len()).rev() {
        for j in (0..added.len()).rev() {
            let score = similarity(&removed[i], &added[j]);
            scores[i * added.len() + j] = score;
            let without = best[(i + 1) * width + j].max(best[i * width + j + 1]);
            best[i * width + j] = if score >= SIMILAR {
                without.max(score + best[(i + 1) * width + j + 1])
            } else {
                without
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut last = None;
    while i < removed.len() && j < added.len() {
        let here = best[i * width + j];
        let score = scores[i * added.len() + j];
        if score >= SIMILAR && here == score + best[(i + 1) * width + j + 1] {
            let pair = (offset.0 + i, offset.1 + j);
            pairs.push(pair);
            last = Some(pair);
            (i, j) = (i + 1, j + 1);
        } else if here == best[(i + 1) * width + j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    last
}

/// How much of two lines is in both, wherever it is in them: from 0 to 1.
fn similarity(old: &LineWords, new: &LineWords) -> f32 {
    if old.weight == 0 && new.weight == 0 {
        // Two blank lines. Enough to pair them, and too little to take a better pair apart.
        return SIMILAR;
    }
    let total = old.weight + new.weight;
    // The most the two can share.
    if (2 * old.weight.min(new.weight)) as f32 / (total as f32) < SIMILAR {
        return 0.0;
    }
    let mut common = 0;
    let (mut i, mut j) = (0, 0);
    while let (Some(a), Some(b)) = (old.sorted.get(i), new.sorted.get(j)) {
        match a.0.0.cmp(&b.0.0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                common += a.1;
                (i, j) = (i + 1, j + 1);
            }
        }
    }
    (2 * common) as f32 / total as f32
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Word,
    Space,
    /// A character that is a word of its own: punctuation, and scripts written without spaces.
    Single,
}

fn class(c: char) -> Class {
    match c {
        '\r' => Class::Single,
        '_' => Class::Word,
        c if c.is_whitespace() => Class::Space,
        // Kana, CJK ideographs, Hangul, and the full-width forms.
        '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' => {
            Class::Single
        }
        '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' => Class::Single,
        c if c.is_alphanumeric() => Class::Word,
        _ => Class::Single,
    }
}

/// Splits a line into words: identifiers and numbers, whitespace, and each other character.
/// The final `\n` is left out, so a line that only gained or lost it has nothing marked. A `\r`
/// is a word, so that a change of line ending shows.
fn line_words<'a>(content: &'a [u8], interner: &mut Interner<&'a [u8]>) -> LineWords {
    let text = content.strip_suffix(b"\n").unwrap_or(content);
    if text.len() > LONG_LINE {
        return long_line_words(text, interner);
    }
    let mut line = LineWords::default();
    let mut push = |range: Range<usize>, class: Class| {
        let word = interner.intern(&text[range.clone()]);
        if class != Class::Space {
            line.sorted.push((word, range.len() as u32));
            line.weight += range.len() as u32;
        }
        line.words.push(word);
        line.ranges.push(range);
    };
    let mut open: Option<(usize, Class)> = None;
    let mut at = 0;
    let mut character = |at: &mut usize, len: usize, class: Class| {
        if let Some((start, last)) = open
            && (last != class || class == Class::Single)
        {
            push(start..*at, last);
            open = None;
        }
        open.get_or_insert((*at, class));
        *at += len;
    };
    for chunk in text.utf8_chunks() {
        for c in chunk.valid().chars() {
            character(&mut at, c.len_utf8(), class(c));
        }
        for _ in chunk.invalid() {
            character(&mut at, 1, Class::Word);
        }
    }
    if let Some((start, class)) = open {
        push(start..at, class);
    }
    line.sorted.sort_unstable_by_key(|(word, _)| word.0);
    line
}

/// A long line by fixed pieces rather than words, for its similarity only.
fn long_line_words<'a>(text: &'a [u8], interner: &mut Interner<&'a [u8]>) -> LineWords {
    // Cut after a separator now and then, so that an insertion only disturbs the piece it is in.
    let mut sorted = Vec::new();
    let mut start = 0;
    for (at, byte) in text.iter().enumerate() {
        let len = at + 1 - start;
        if (len >= 64 && b",;{} ".contains(byte)) || len >= 1024 || at + 1 == text.len() {
            sorted.push((interner.intern(&text[start..=at]), len as u32));
            start = at + 1;
        }
    }
    sorted.sort_unstable_by_key(|(word, _)| word.0);
    LineWords {
        sorted,
        weight: text.len() as u32,
        long: true,
        ..LineWords::default()
    }
}

/// What is between the start and the end two long lines share, if those are most of them.
fn changed_middle(old: &[u8], new: &[u8]) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let old = old.strip_suffix(b"\n").unwrap_or(old);
    let new = new.strip_suffix(b"\n").unwrap_or(new);
    let same = |(a, b): &(&u8, &u8)| a == b;
    let mut before = old.iter().zip(new).take_while(same).count();
    let boundary = |text: &[u8], at: usize| text.get(at).is_none_or(|b| b & 0xc0 != 0x80);
    while before > 0 && !(boundary(old, before) && boundary(new, before)) {
        before -= 1;
    }
    let ends = old[before..].iter().rev().zip(new[before..].iter().rev());
    let mut after = ends.take_while(same).count();
    while after > 0 && !(boundary(old, old.len() - after) && boundary(new, new.len() - after)) {
        after -= 1;
    }
    let shared = (2 * (before + after)) as f32 / (old.len() + new.len()) as f32;
    if shared < SIMILAR {
        return (Vec::new(), Vec::new());
    }
    let middle = |text: &[u8]| {
        let range = before..text.len() - after;
        (!range.is_empty()).then_some(range).into_iter().collect()
    };
    (middle(old), middle(new))
}
