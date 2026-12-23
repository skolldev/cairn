//! Syntax colours, line by line.

mod powershell;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use cairn_core::RepoPath;
use syntect::parsing::{
    BasicScopeStackOp, ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet,
};

use crate::model::{DiffBody, DiffLine, FileDiff, Highlights, LineKind, Span, TextDiff, Token};

/// A bigger file isn't highlighted at all.
const MAX_BYTES: usize = 2 * 1024 * 1024;

/// A longer line is left plain, and the lines after it are read as if it weren't there. Such a
/// line is generated, and takes the regexes seconds.
const MAX_LINE: usize = 2000;

/// How far above the lines asked for [`Highlighter::peek`] looks for a place to start.
const LOOK_BACK: usize = 300;

/// Reads the syntaxes, which every highlighter shares and the first one otherwise does. It takes
/// a few milliseconds, so a background thread should do it early.
///
/// The first file of a language takes longer than the next ones, by some 50 ms for Rust and
/// a few hundred for TypeScript, because the language's regexes are compiled when they are first
/// used. Calling [`highlight`] on a hundred lines of one ahead of time gets that over with.
pub fn load_syntaxes() {
    syntaxes();
}

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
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

#[derive(Clone, Copy)]
enum Language {
    Syntax(&'static SyntaxReference),
    PowerShell,
}

impl Language {
    fn name(self) -> &'static str {
        match self {
            Language::Syntax(syntax) => &syntax.name,
            Language::PowerShell => "PowerShell",
        }
    }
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
        let language = pick_language(&path.to_str_lossy(), &content)?;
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

    /// The colours of `lines` (from 0) as they most likely are, without reading everything above
    /// them. It starts at a line close above that looks like the start of a declaration, so it can
    /// be wrong inside a long string, say, until [`advance`](Self::advance) gets there.
    ///
    /// `None` where a guess would be wrong more often than not: far down a file whose language
    /// holds others, such as HTML or Markdown.
    pub fn peek(&self, lines: Range<usize>, stop: &dyn Fn() -> bool) -> Option<Vec<Vec<Span>>> {
        self.clone().jump(lines, stop)
    }

    /// [`peek`](Self::peek), staying at the end of `lines`, so that the next one can go on from
    /// there. After it the state may be a guess.
    fn jump(&mut self, lines: Range<usize>, stop: &dyn Fn() -> bool) -> Option<Vec<Vec<Span>>> {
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
    Syntax(Box<SyntaxState>),
    PowerShell(powershell::Inside),
}

impl State {
    fn new(language: Language) -> Self {
        match language {
            Language::Syntax(syntax) => State::Syntax(Box::new(SyntaxState {
                parser: ParseState::new(syntax),
                scopes: ScopeStack::new(),
                tokens: Vec::new(),
            })),
            Language::PowerShell => State::PowerShell(powershell::Inside::default()),
        }
    }

    /// Reads the next line, given without its terminator.
    fn line(&mut self, line: &[u8]) -> Vec<Span> {
        if line.len() > MAX_LINE {
            return Vec::new();
        }
        match self {
            State::Syntax(state) => state.line(line),
            State::PowerShell(inside) => powershell::line(inside, line),
        }
    }
}

#[derive(Clone, PartialEq)]
struct SyntaxState {
    parser: ParseState,
    scopes: ScopeStack,
    /// What text is inside each of `scopes`.
    tokens: Vec<Option<Token>>,
}

impl SyntaxState {
    fn line(&mut self, line: &[u8]) -> Vec<Span> {
        let mut text = String::with_capacity(line.len() + 1);
        for chunk in line.utf8_chunks() {
            text.push_str(chunk.valid());
            // One byte for one, so that positions in the text are positions in the line.
            text.extend(chunk.invalid().iter().map(|_| '?'));
        }
        // The syntaxes are written for lines that end in `\n`.
        text.push('\n');
        let Ok(ops) = self.parser.parse_line(&text, syntaxes()) else {
            return Vec::new();
        };
        let mut spans: Vec<Span> = Vec::new();
        let mut start = 0;
        let mut add = |range: Range<usize>, token: Option<Token>| {
            let Some(token) = token else { return };
            match spans.last_mut() {
                Some(last) if last.token == token && last.range.end == range.start => {
                    last.range.end = range.end;
                }
                _ => spans.push(Span { range, token }),
            }
        };
        for (at, op) in ops {
            let at = at.min(line.len());
            if at > start {
                add(start..at, self.tokens.last().copied().flatten());
                start = at;
            }
            let tokens = &mut self.tokens;
            let applied = self.scopes.apply_with_hook(&op, |op, scopes| match op {
                BasicScopeStackOp::Push(scope) => {
                    let outer = tokens.last().copied().flatten();
                    tokens.push(match meaning(scope) {
                        Meaning::Is(Token::String) if in_key(scopes) => Some(Token::Property),
                        Meaning::Is(token) => Some(token),
                        Meaning::Plain => None,
                        Meaning::Unknown => outer,
                    });
                }
                BasicScopeStackOp::Pop => {
                    tokens.pop();
                }
            });
            if applied.is_err() {
                break;
            }
        }
        if start < line.len() {
            add(start..line.len(), self.tokens.last().copied().flatten());
        }
        spans
    }
}

/// What a scope says about the text in it.
#[derive(Clone, Copy)]
enum Meaning {
    Is(Token),
    /// Code again, inside a string for example.
    Plain,
    /// Nothing, so what is around it counts.
    Unknown,
}

/// The meaning of a scope name and every name it starts. The longest match counts.
const MEANINGS: &[(&str, Meaning)] = {
    use Meaning::{Is, Plain, Unknown};
    use Token::*;
    &[
        ("comment", Is(Comment)),
        ("constant", Is(Constant)),
        ("constant.numeric", Is(Number)),
        ("entity.name", Is(Type)),
        ("entity.name.constant", Is(Constant)),
        ("entity.name.function", Is(Function)),
        ("entity.name.label", Is(Constant)),
        ("entity.name.section", Is(Heading)),
        ("entity.name.tag", Is(Tag)),
        ("entity.name.tag.toml", Is(Property)),
        ("entity.name.tag.yaml", Is(Property)),
        ("entity.name.variable", Is(Variable)),
        ("entity.other.attribute-name", Is(Attribute)),
        ("entity.other.inherited-class", Is(Type)),
        ("entity.type", Is(Type)),
        ("entity.type.function", Is(Function)),
        ("invalid", Is(Invalid)),
        ("invalid.deprecated", Unknown),
        ("keyword", Is(Keyword)),
        ("keyword.operator", Is(Operator)),
        ("keyword.operator.word", Is(Keyword)),
        ("keyword.other.unit", Is(Number)),
        ("markup.heading", Is(Heading)),
        ("markup.raw", Is(String)),
        ("markup.underline.link", Is(String)),
        ("meta.annotation", Is(Attribute)),
        ("meta.interpolation", Plain),
        ("meta.template.expression", Plain),
        ("punctuation", Is(Punctuation)),
        ("punctuation.definition", Unknown),
        ("punctuation.definition.tag", Is(Punctuation)),
        ("punctuation.separator.decimal", Unknown),
        ("source", Plain),
        ("storage", Is(Keyword)),
        ("storage.type.string", Is(String)),
        ("string", Is(String)),
        ("support.class", Is(Type)),
        ("support.constant", Is(Constant)),
        ("support.function", Is(Function)),
        ("support.macro", Is(Function)),
        ("support.module", Is(Type)),
        ("support.punctuation", Is(Punctuation)),
        ("support.type", Is(Type)),
        ("support.type.property-name", Is(Property)),
        ("text", Plain),
        ("variable", Is(Variable)),
        ("variable.annotation", Is(Attribute)),
        ("variable.function", Is(Function)),
        ("variable.language", Is(Keyword)),
        ("variable.other.member", Is(Property)),
        ("variable.other.property", Is(Property)),
    ]
};

/// Whether the innermost of `scopes` is directly inside a key, as JSON's are.
fn in_key(scopes: &[Scope]) -> bool {
    static KEY: OnceLock<Scope> = OnceLock::new();
    let key = KEY.get_or_init(|| Scope::new("meta.mapping.key").expect("a short scope name"));
    let around = scopes.len().checked_sub(2).map(|at| scopes[at]);
    around.is_some_and(|around| key.is_prefix_of(around))
}

fn meaning(scope: Scope) -> Meaning {
    thread_local! {
        static SEEN: std::cell::RefCell<HashMap<Scope, Meaning>> = Default::default();
    }
    static PREFIXES: OnceLock<Vec<(Scope, Meaning)>> = OnceLock::new();
    SEEN.with_borrow_mut(|seen| {
        *seen.entry(scope).or_insert_with(|| {
            let prefixes = PREFIXES.get_or_init(|| {
                let scope = |name| Scope::new(name).expect("a scope name has few parts");
                MEANINGS.iter().map(|&(name, m)| (scope(name), m)).collect()
            });
            prefixes
                .iter()
                .filter(|(prefix, _)| prefix.is_prefix_of(scope))
                .max_by_key(|(prefix, _)| prefix.len())
                .map_or(Meaning::Unknown, |&(_, meaning)| meaning)
        })
    })
}

fn pick_language(path: &str, content: &[u8]) -> Option<Language> {
    let set = syntaxes();
    let name = path.rsplit('/').next().unwrap_or_default();
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    let is = |a: &str, b: &[&str]| b.iter().any(|b| a.eq_ignore_ascii_case(b));
    if extension.is_some_and(|extension| is(extension, &["ps1", "psm1", "psd1"])) {
        return Some(Language::PowerShell);
    }
    let named = |name: &str| {
        let (_, syntax) = NAMES.iter().find(|(names, _)| names.contains(&name))?;
        set.find_syntax_by_name(syntax)
    };
    let alias = |extension: &str| {
        let (_, syntax) = EXTENSIONS.iter().find(|(keys, _)| is(extension, keys))?;
        set.find_syntax_by_name(syntax)
    };
    let known = named(name)
        .or_else(|| set.find_syntax_by_extension(name))
        .or_else(|| alias(extension?))
        .or_else(|| set.find_syntax_by_extension(extension?))
        // Such as `Dockerfile.dev`.
        .or_else(|| named(name.split('.').next()?));
    if known.is_none()
        && let Some((stem, extension)) = name.rsplit_once('.')
        && is(
            extension,
            &["dist", "example", "in", "sample", "template", "tmpl"],
        )
    {
        return pick_language(stem, content);
    }
    let by_first_line = || {
        let line = content.split(|&b| b == b'\n').next()?;
        let line = std::string::String::from_utf8_lossy(&line[..line.len().min(200)]);
        set.find_syntax_by_first_line(&line)
    };
    known
        .or_else(by_first_line)
        .filter(|syntax| syntax.name != "Plain Text")
        .map(Language::Syntax)
}

/// File names the syntaxes don't list, and the syntax for each.
const NAMES: &[(&[&str], &str)] = &[
    (&["Containerfile", "Dockerfile", "dockerfile"], "Dockerfile"),
    (&["Jenkinsfile"], "Groovy"),
    (
        &["Justfile", "Makefile", "justfile", "makefile"],
        "Makefile",
    ),
    (&["BUILD", "Tiltfile", "WORKSPACE"], "Python"),
];

/// Extensions the syntaxes don't list, or that mean something else more often.
const EXTENSIONS: &[(&[&str], &str)] = &[
    (&["ksh"], "Bourne Again Shell (bash)"),
    (&["cl", "ino", "metal"], "C++"),
    // Listed for C and Objective-C as well, which C++ reads fine.
    (&["h", "cu", "cuh", "hip", "ixx", "cppm", "tpp"], "C++"),
    (&["cake", "csx"], "C#"),
    // Listed for GLSL too.
    (&["fs"], "F#"),
    (&["hlsl", "hlsli", "fx", "usf", "ush"], "GLSL"),
    (
        &[
            "astro",
            "cshtml",
            "razor",
            "hbs",
            "handlebars",
            "mustache",
            "njk",
        ],
        "HTML",
    ),
    (
        &["service", "socket", "timer", "npmrc", "properties", "iss"],
        "INI",
    ),
    (&["cjs", "mjs", "es6"], "JavaScript"),
    // JSX is only in TypeScript's.
    (&["jsx"], "TypeScriptReact"),
    (
        &[
            "json5",
            "jsonc",
            "jsonl",
            "ndjson",
            "geojson",
            "har",
            "webmanifest",
            "code-workspace",
            "babelrc",
            "eslintrc",
            "swcrc",
            "prettierrc",
            "topojson",
        ],
        "JSON",
    ),
    (&["mdx", "mdc", "rmd", "qmd"], "Markdown"),
    (&["bazel", "star", "gn", "gni"], "Python"),
    (&["clang-format", "clang-tidy", "cff"], "YAML"),
    (
        &[
            "axaml",
            "config",
            "csproj",
            "fsproj",
            "manifest",
            "nuspec",
            "plist",
            "props",
            "resx",
            "slnx",
            "storyboard",
            "targets",
            "vbproj",
            "vcxproj",
            "wxs",
            "xib",
            "xsl",
        ],
        "XML",
    ),
];

/// Whether a line's language depends on tags or fences that may be far above it.
fn holds_other_languages(language: &str) -> bool {
    const HOLDERS: &[&str] = &["HTML", "PHP", "Vue", "Svelte", "Markdown", "Rails", "JSP"];
    HOLDERS.iter().any(|holder| language.contains(holder))
}
