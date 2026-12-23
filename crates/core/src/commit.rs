//! Commits, as the graph and the details panel show them.

use crate::{FileChange, Oid};

/// Who did something and when, from a commit's `author` or `committer` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    pub name: String,
    pub email: String,
    /// Seconds since the Unix epoch.
    pub time: i64,
    /// The time zone it was written in, in seconds east of UTC.
    pub offset: i32,
}

/// What one row of the graph shows of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitSummary {
    pub id: Oid,
    pub parents: Vec<Oid>,
    pub author: Signature,
    pub committer: Signature,
    /// The message's subject as `git log --format=%s` prints it: its first paragraph on one line. Cut
    /// off where nobody would read on.
    pub subject: String,
}

/// What the details panel shows of a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitDetails {
    pub summary: CommitSummary,
    /// The whole message, as `git log --format=%B` prints it, without the line break at its end.
    pub message: String,
    /// The files it changed against its first parent, or against nothing for a root commit,
    /// with renames detected. Sorted by path.
    pub files: Vec<CommitFile>,
}

/// One file a commit changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitFile {
    pub change: FileChange,
    /// Lines added and removed, as `git diff --numstat` counts them. `None` for a binary file.
    pub lines: Option<LineStats>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineStats {
    pub added: u32,
    pub removed: u32,
}

/// The longest subject anything shows, in characters.
const LONGEST_SUBJECT: usize = 1000;

/// `subject`, or its start if a tool wrote a whole file into it. It is one line that every row
/// lays out, however little of it is in view.
pub fn cut_subject(subject: &str) -> String {
    match subject.char_indices().nth(LONGEST_SUBJECT) {
        Some((end, _)) => format!("{}…", &subject[..end]),
        None => subject.to_owned(),
    }
}
