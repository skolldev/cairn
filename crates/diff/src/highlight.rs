//! Syntax colours, line by line.

mod code;
mod css;
mod data;
mod fallback;
mod language;
mod markdown;
mod markup;
mod powershell;
mod reader;
mod shell;
mod spans;
mod words;

use std::ops::Range;
use std::sync::Arc;

use cairn_core::RepoPath;

use crate::model::{DiffBody, DiffLine, FileDiff, Highlights, LineKind, Span, TextDiff};
use fallback::SyntaxState;
use language::Language;
use reader::Reader;
use spans::Spans;

/// A bigger file isn't highlighted at all.
const MAX_BYTES: usize = 2 * 1024 * 1024;

/// A longer line is left plain: it is generated, and nobody reads it. In a language that takes
/// regexes, which such a line takes seconds, the lines after it are read as if it weren't there.
const MAX_LINE: usize = 2000;

/// An even longer one isn't read at all, in no language.
const LONGEST_READ: usize = 32 * 1024;

/// How far above the lines asked for [`Highlighter::peek`] looks for a place to start.
const LOOK_BACK: usize = 300;

/// Reads the syntaxes of the languages Cairn has no reader of its own for (ADR 0014). It takes some
/// milliseconds, and the first file of such a language waits for it otherwise, so a background
/// thread should do it early. The languages of every day need nothing loaded.
pub fn load_syntaxes() {
    fallback::syntaxes();
}

/// The colours of `lines` (from 0) of a file, reading it from the top. Fewer lines come back when
/// the file ends or `stop` returns `true`, and none for a file [`Highlighter::new`] doesn't take.
pub fn highlight(
    path: &RepoPath,
    content: &[u8],
    lines: Range<usize>,
    stop: &dyn Fn() -> bool,
) -> Vec<Vec<Span>> {
    let Some(mut highlighter) = Highlighter::new(path, content) else {
        return Vec::new();
    };
    let mut spans = highlighter.advance(lines.end, stop);
    spans.drain(..lines.start.min(spans.len()));
    spans
}

/// Highlights one file from the top down, a piece at a time.
///
/// What a line is depends on every line above it, so the far end of a long file takes a while.
/// [`peek`](Self::peek) is a quick guess for the lines on screen in the meantime.
#[derive(Clone)]
pub struct Highlighter {
    file: Arc<File>,
    state: State,
    line: usize,
}

struct File {
    content: Vec<u8>,
    /// Where each line starts, and the end of the content.
    starts: Vec<usize>,
    language: Language,
}

impl File {
    fn len(&self) -> usize {
        self.starts.len() - 1
    }

    /// A line without its terminator.
    fn line(&self, line: usize) -> &[u8] {
        let text = &self.content[self.starts[line]..self.starts[line + 1]];
        let text = text.strip_suffix(b"\n").unwrap_or(text);
        text.strip_suffix(b"\r").unwrap_or(text)
    }
}

impl Highlighter {
    /// `None` when there is nothing to colour: a language nobody knows, plain text, or a file over
    /// 2 MiB. The language is chosen by the file's name, then its extension, then its first line,
    /// such as a `#!`.
    pub fn new(path: &RepoPath, content: impl Into<Vec<u8>>) -> Option<Self> {
        let content = content.into();
        if content.len() > MAX_BYTES {
            return None;
        }
        let language = language::pick(&path.to_str_lossy(), &content)?;
        let mut starts = vec![0];
        let ends = content.iter().enumerate().filter(|(_, b)| **b == b'\n');
        starts.extend(ends.map(|(at, _)| at + 1));
        if starts.last() != Some(&content.len()) {
            starts.push(content.len());
        }
        Some(Self {
            file: Arc::new(File {
                content,
                starts,
                language,
            }),
            state: State::new(language),
            line: 0,
        })
    }

    /// The language's name, such as `Rust`.
    pub fn language(&self) -> &'static str {
        self.file.language.name()
    }

    /// The line [`advance`](Self::advance) goes on from, counted from 0.
    pub fn line(&self) -> usize {
        self.line
    }

    /// Highlights from [`line`](Self::line) up to but not including line `to`, and returns those
    /// lines. Fewer come back when the file ends or `stop`, asked before each line, returns
    /// `true`. Either way the next call goes on from there.
    pub fn advance(&mut self, to: usize, stop: &dyn Fn() -> bool) -> Vec<Vec<Span>> {
        let to = to.min(self.file.len());
        let mut lines = Vec::with_capacity(to.saturating_sub(self.line));
        while self.line < to && !stop() {
            lines.push(self.state.line(self.file.line(self.line)));
            self.line += 1;
        }
        lines
    }

    /// The colours of `lines` (from 0), as soon as possible.
    ///
    /// For the languages of every day they are right, since those read a whole file in a few
    /// milliseconds. For the others, see [`load_syntaxes`], it is how they most likely are: it
    /// starts at a line close above that looks like the start of a declaration, so it can be wrong
    /// inside a long string, say, until [`advance`](Self::advance) gets there. `None` where a guess
    /// would be wrong more often than not: far down a file whose language holds others, such as
    /// PHP.
    pub fn peek(&self, lines: Range<usize>, stop: &dyn Fn() -> bool) -> Option<Vec<Vec<Span>>> {
        self.clone().jump(lines, stop)
    }

    /// [`peek`](Self::peek), staying at the end of `lines`, so that the next one can go on from
    /// there. After it the state may be a guess.
    fn jump(&mut self, lines: Range<usize>, stop: &dyn Fn() -> bool) -> Option<Vec<Vec<Span>>> {
        if let State::Known(reader) = &mut self.state {
            if self.line > lines.start {
                *self = Self {
                    file: self.file.clone(),
                    state: State::new(self.file.language),
                    line: 0,
                };
                return self.jump(lines, stop);
            }
            let to = lines.start.min(self.file.len());
            let mut unseen = Spans::default();
            while self.line < to && !stop() {
                let line = self.file.line(self.line);
                if line.len() <= LONGEST_READ {
                    reader.line(line, &mut unseen);
                    unseen.clear();
                }
                self.line += 1;
            }
            return Some(self.advance(lines.end, stop));
        }
        let near = self.line <= lines.start && lines.start - self.line <= LOOK_BACK / 2;
        if !near {
            let start = if lines.start <= LOOK_BACK {
                0
            } else if holds_other_languages(self.language()) {
                return None;
            } else {
                self.start_above(lines.start)
            };
            if self.line > lines.start || self.line < start {
                self.state = State::new(self.file.language);
                self.line = start;
            }
        }
        self.advance(lines.start, stop);
        Some(self.advance(lines.end, stop))
    }

    /// A line at or above `line` where nothing seems to be open.
    fn start_above(&self, line: usize) -> usize {
        let file = &self.file;
        let line = line.min(file.len());
        let top = line.saturating_sub(LOOK_BACK);
        let after_a_blank = |&line: &usize| {
            let first = file.line(line).first();
            file.line(line - 1).iter().all(u8::is_ascii_whitespace)
                && first.is_some_and(|b| !b.is_ascii_whitespace() && !b"})]*".contains(b))
        };
        // Prose in a long string can follow a blank line too, but seldom starts like code.
        let like_code = |line: &usize| {
            let text = file.line(*line);
            DECLARATIONS.iter().any(|start| text.starts_with(start))
        };
        let above = || (top.max(1)..line).rev().filter(after_a_blank);
        let start = above().find(like_code).or_else(|| above().next());
        let start = start.unwrap_or(top);
        // Unless it is inside a block comment, which is worth starting at. One that starts its line:
        // any other `/*` is as likely a glob.
        let opens = |line: &usize| file.line(*line).trim_ascii_start().starts_with(b"/*");
        let above = line.saturating_sub(2 * LOOK_BACK)..start;
        let Some(open) = above.rev().find(opens) else {
            return start;
        };
        let comment = &file.content[file.starts[open]..file.starts[start]];
        let closed = comment.windows(2).any(|pair| pair == b"*/");
        if closed { start } else { open }
    }
}

/// How a line starts that is most likely at the top level of its file, in common languages.
const DECLARATIONS: &[&[u8]] = &[
    b"#[",
    b"#define ",
    b"#if",
    b"#include ",
    b"@",
    b"abstract ",
    b"async ",
    b"class ",
    b"const ",
    b"def ",
    b"defmodule ",
    b"enum ",
    b"export ",
    b"extern ",
    b"final ",
    b"fn ",
    b"fun ",
    b"func ",
    b"function ",
    b"impl",
    b"import ",
    b"interface ",
    b"internal ",
    b"macro_rules!",
    b"mod ",
    b"module ",
    b"namespace ",
    b"object ",
    b"private ",
    b"protected ",
    b"pub",
    b"static ",
    b"struct ",
    b"template",
    b"trait ",
    b"type ",
    b"typedef ",
    b"var ",
    b"void ",
];

/// Highlights both sides of a file's diff: [`first`](Self::first) for what is on screen, then
/// [`all`](Self::all) to be sure. In a long file, [`hunks`](Self::hunks) is sure sooner, and
/// leaves the lines below them for [`rest`](Self::rest).
pub struct DiffHighlighter {
    old: Option<Highlighter>,
    new: Option<Highlighter>,
}

impl DiffHighlighter {
    /// `old` and `new` are the content of each side, empty where the file isn't there. The new
    /// side may be read from the working tree: line endings make no difference. `None` when
    /// neither side can be highlighted, or the diff has no lines.
    pub fn new(diff: &FileDiff, old: impl Into<Vec<u8>>, new: impl Into<Vec<u8>>) -> Option<Self> {
        if !matches!(diff.body, DiffBody::Text(_)) {
            return None;
        }
        let side = |path: &Option<RepoPath>, content| Highlighter::new(path.as_ref()?, content);
        let old = side(&diff.old_path, old.into());
        let new = side(&diff.new_path, new.into());
        (old.is_some() || new.is_some()).then_some(Self { old, new })
    }

    /// A quick guess, by [`Highlighter::peek`], at the colours of some of the diff's lines, such
    /// as the first ones on screen. `lines` counts the lines of every hunk together, from 0. Once
    /// `stop` returns `true`, the lines still to come are left plain, so it can be a deadline.
    ///
    /// Only what [`TextDiff::spans`] looks at is filled in: a context line has its colours on the
    /// new side alone.
    pub fn first(
        &self,
        diff: &TextDiff,
        lines: Range<usize>,
        stop: &dyn Fn() -> bool,
    ) -> Highlights {
        let (mut old, mut new) = (self.old.clone(), self.new.clone());
        let mut highlights = Highlights::default();
        let mut above = 0;
        for hunk in &diff.hunks {
            let len = hunk.lines.len();
            let part = lines.start.max(above)..lines.end.min(above + len);
            if !part.is_empty() {
                let shown = &hunk.lines[part.start - above..part.end - above];
                let removed = shown.iter().filter(|line| line.kind == LineKind::Removed);
                let removed = removed.filter_map(|line| line.old_number);
                jump_into(&mut highlights.old, &mut old, removed, stop);
                let others = shown.iter().filter_map(|line| line.new_number);
                jump_into(&mut highlights.new, &mut new, others, stop);
            }
            above += len;
        }
        highlights
    }

    /// The colours of both sides from the top to the end of the last hunk, lines between hunks
    /// included. `None` if `stop` returned `true`. Where the sides are the same, only one of them
    /// is read.
    pub fn hunks(&mut self, diff: &TextDiff, stop: &dyn Fn() -> bool) -> Option<Highlights> {
        let mut highlights = Highlights::default();
        let last = |number: fn(&DiffLine) -> Option<u32>| {
            let mut lines = diff
                .hunks
                .iter()
                .rev()
                .flat_map(|hunk| hunk.lines.iter().rev());
            lines.find_map(number).unwrap_or(0) as usize
        };
        let (old_end, new_end) = (last(|line| line.old_number), last(|line| line.new_number));
        if let (Some(old), Some(new)) = (&mut self.old, &mut self.new)
            && old.language() == new.language()
        {
            for line in diff.hunks.iter().flat_map(|hunk| &hunk.lines) {
                // How far the sides are the same before this line.
                match (line.kind, line.old_number, line.new_number) {
                    (LineKind::Removed, Some(number), _) => {
                        let number = number as usize;
                        in_step(old, new, number - 1, &mut highlights, stop);
                        highlights.old.extend(old.advance(number, stop));
                    }
                    (LineKind::Added, _, Some(number)) => {
                        let number = number as usize;
                        let same = (number - 1).saturating_sub(new.line);
                        in_step(old, new, old.line + same, &mut highlights, stop);
                        highlights.new.extend(new.advance(number, stop));
                    }
                    _ => {}
                }
            }
            in_step(old, new, old_end, &mut highlights, stop);
        }
        let finish = |side: &mut Option<Highlighter>, end: usize, into: &mut Vec<_>| {
            let Some(side) = side else { return true };
            into.extend(side.advance(end, stop));
            side.line >= end.min(side.file.len())
        };
        let done = finish(&mut self.old, old_end, &mut highlights.old)
            & finish(&mut self.new, new_end, &mut highlights.new);
        done.then_some(highlights)
    }

    /// The colours of every line of both sides: [`hunks`](Self::hunks) and then
    /// [`rest`](Self::rest). `None` if `stop` returned `true`.
    pub fn all(mut self, diff: &TextDiff, stop: &dyn Fn() -> bool) -> Option<Highlights> {
        let mut highlights = self.hunks(diff, stop)?;
        self.rest(&mut highlights, stop);
        let done = |side: &Option<Highlighter>| {
            let side = side.as_ref();
            side.is_none_or(|side| side.line == side.file.len())
        };
        (done(&self.old) && done(&self.new)).then_some(highlights)
    }

    /// Adds the lines below the last hunk to what [`hunks`](Self::hunks) returned, for a view that
    /// shows more lines around a hunk. Fewer if `stop` returned `true`.
    pub fn rest(&mut self, highlights: &mut Highlights, stop: &dyn Fn() -> bool) {
        if let (Some(old), Some(new)) = (&mut self.old, &mut self.new)
            && old.language() == new.language()
        {
            in_step(old, new, usize::MAX, highlights, stop);
        }
        if let Some(old) = &mut self.old {
            highlights.old.extend(old.advance(usize::MAX, stop));
        }
        if let Some(new) = &mut self.new {
            highlights.new.extend(new.advance(usize::MAX, stop));
        }
    }
}

/// Takes both sides on together to line `old_to` of the old one, over lines they should have in
/// common. A line that is the same, read in the same state, has the same colours.
fn in_step(
    old: &mut Highlighter,
    new: &mut Highlighter,
    old_to: usize,
    highlights: &mut Highlights,
    stop: &dyn Fn() -> bool,
) {
    let mut same_state = old.state == new.state;
    while old.line < old_to.min(old.file.len()) && new.line < new.file.len() && !stop() {
        let old_text = old.file.line(old.line);
        let new_text = new.file.line(new.line);
        if same_state && old_text != new_text {
            old.state = new.state.clone();
            same_state = false;
        }
        let spans = new.state.line(new_text);
        if same_state {
            highlights.old.push(spans.clone());
        } else {
            highlights.old.push(old.state.line(old_text));
            same_state = old.state == new.state;
        }
        highlights.new.push(spans);
        old.line += 1;
        new.line += 1;
    }
    if same_state {
        old.state = new.state.clone();
    }
}

/// Fills in the lines from the first to the last of `numbers`, which count from 1 and go up.
fn jump_into(
    side: &mut Vec<Vec<Span>>,
    highlighter: &mut Option<Highlighter>,
    mut numbers: impl DoubleEndedIterator<Item = u32>,
    stop: &dyn Fn() -> bool,
) {
    let (Some(highlighter), Some(first)) = (highlighter, numbers.next()) else {
        return;
    };
    let last = numbers.next_back().unwrap_or(first) as usize;
    let first = (first as usize).saturating_sub(1);
    if side.len() <= first
        && let Some(spans) = highlighter.jump(first..last, stop)
        && !spans.is_empty()
    {
        side.resize(first, Vec::new());
        side.extend(spans);
    }
}

impl TextDiff {
    /// The colours of a line, as ranges into its content. Empty until they are ready.
    pub fn spans(&self, line: &DiffLine) -> &[Span] {
        let Some(highlights) = &self.highlights else {
            return &[];
        };
        let (side, number) = match line.kind {
            LineKind::Removed => (&highlights.old, line.old_number),
            LineKind::Context | LineKind::Added => (&highlights.new, line.new_number),
        };
        let spans = number
            .and_then(|number| side.get(number as usize - 1))
            .map_or(&[][..], Vec::as_slice);
        // Colours read from a file that has changed since the diff may not fit it.
        match spans.last() {
            Some(last) if last.range.end > line.content.len() => &[],
            _ => spans,
        }
    }
}

/// Where reading is between two lines.
#[derive(Clone, PartialEq)]
enum State {
    Known(Reader),
    Syntax(Box<SyntaxState>),
}

impl State {
    fn new(language: Language) -> Self {
        match language {
            Language::Known(known) => State::Known(Reader::new(known.kind)),
            Language::Syntax(syntax) => State::Syntax(Box::new(SyntaxState::new(syntax))),
        }
    }

    /// Reads the next line, given without its terminator.
    fn line(&mut self, line: &[u8]) -> Vec<Span> {
        let plain = line.len() > MAX_LINE;
        if line.len() > LONGEST_READ {
            return Vec::new();
        }
        match self {
            State::Known(reader) => {
                let mut spans = Spans::default();
                reader.line(line, &mut spans);
                if plain { Vec::new() } else { spans.into_vec() }
            }
            State::Syntax(_) if plain => Vec::new(),
            State::Syntax(state) => state.line(line),
        }
    }
}

/// Whether a line's language depends on tags or fences that may be far above it.
fn holds_other_languages(language: &str) -> bool {
    const HOLDERS: &[&str] = &["HTML", "PHP", "Rails", "JSP"];
    HOLDERS.iter().any(|holder| language.contains(holder))
}
