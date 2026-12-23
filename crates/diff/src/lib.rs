//! A file's diff: read from git's own patch output, coloured, and turned back into a patch.
//!
//! The hunks are git's (ADR 0010): this crate parses `git diff`'s output rather than computing
//! a diff of its own, so what Cairn shows can't disagree with `git diff`.

mod model;

pub use model::{DiffBody, DiffLine, FileDiff, Highlights, Hunk, LineKind, Span, TextDiff, Token};
