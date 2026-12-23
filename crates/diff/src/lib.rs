//! A file's diff: read from git's own patch output, coloured, and turned back into a patch.
//!
//! The hunks are git's (ADR 0010): this crate parses `git diff`'s output rather than computing
//! a diff of its own, so what Cairn shows can't disagree with `git diff`.
//!
//! Nothing here runs git or reads a file. A Job runs git with [`DIFF_ARGS`], gives what it
//! prints to [`parse`], has [`mark_changes`] compare the words, and colours the lines with a
//! [`DiffHighlighter`]. [`patch`] cuts what `git apply` takes to stage, unstage or discard a part.

mod highlight;
pub mod merge;
mod model;
mod parse;
mod patch;
mod words;

pub use highlight::{DiffHighlighter, Highlighter, highlight, load_syntaxes};
pub use model::{DiffBody, DiffLine, FileDiff, Highlights, Hunk, LineKind, Span, TextDiff, Token};
pub use parse::{DIFF_ARGS, ParseError, parse, parse_limited, path_of, print};
pub use patch::{Direction, Selection, patch};
pub use words::{SplitRow, mark_changes, split_rows};
