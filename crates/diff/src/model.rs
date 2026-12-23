//! What a file's diff is, as the diff viewer shows it and the patch builder reads it.

use std::ops::Range;
use std::sync::Arc;

use cairn_core::RepoPath;

/// One file's diff, as git computed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    /// `None` when the file is new.
    pub old_path: Option<RepoPath>,
    /// `None` when the file is deleted.
    pub new_path: Option<RepoPath>,
    /// File modes as git prints them, such as `100644`. `None` on the side without the file.
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    pub body: DiffBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffBody {
    Text(TextDiff),
    /// git calls it binary, `-diff` in `.gitattributes` included. Sizes in bytes, when known.
    Binary {
        old_size: Option<u64>,
        new_size: Option<u64>,
    },
    /// Too long to show. `lines` is how many the diff has, or 0 when nobody counted them.
    TooLarge {
        lines: usize,
    },
    /// Nothing in the content differs: an empty file, a pure rename or a mode change.
    Empty,
    /// The path has conflicts, or the commit is a merge: git compares the file with two or more
    /// others at once. `text` is its hunks as git printed them, each line with one mark per
    /// other side. Empty when git only named the path. No patch can be cut from it.
    Combined {
        text: Vec<u8>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextDiff {
    pub hunks: Vec<Hunk>,
    /// Colours for the lines, once they are ready: a diff can be shown before they are.
    pub highlights: Option<Arc<Highlights>>,
}

/// One `@@` hunk. Line numbers count from 1, as in git's header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// What git prints after the second `@@`, such as the enclosing function. Often empty.
    pub section: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Its number on each side it exists on, from 1.
    pub old_number: Option<u32>,
    pub new_number: Option<u32>,
    /// The line's bytes with its terminator (`\n` or `\r\n`), so that a change of line ending
    /// is a change, and a patch built from it is exact.
    pub content: Vec<u8>,
    /// git follows it with `\ No newline at end of file`, so `content` has no terminator.
    pub no_newline: bool,
    /// The parts that differ from the line it is paired with, as byte ranges into `content`.
    /// Empty when it has no pair or they differ as a whole.
    pub changed: Vec<Range<usize>>,
}

/// What a piece of source code is. The app maps each to a colour of its theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
    Comment,
    Keyword,
    String,
    Number,
    Constant,
    Function,
    Type,
    Variable,
    Property,
    Operator,
    Punctuation,
    Tag,
    Attribute,
    Heading,
    Invalid,
}

/// Syntax colours by line: `old[n]` is line `n + 1` of the old side. A line past the end
/// hasn't been highlighted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Highlights {
    pub old: Vec<Vec<Span>>,
    pub new: Vec<Vec<Span>>,
}

/// Byte range of a line and what it is. Spans of a line are in order and never overlap; what
/// they leave out is plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub token: Token,
}
