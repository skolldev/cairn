//! Domain types and errors shared by every Cairn crate.

pub mod commit;
pub mod refs;
pub mod state;
pub mod status;

pub use commit::{CommitDetails, CommitFile, CommitSummary, LineStats, Signature, cut_subject};
pub use refs::{Head, Oid, RefEntry, RefName, Refs, Stash, Upstream};
pub use state::{CommitTemplate, InProgress, Lfs, Remote, RepoState, Worktree};
pub use status::{ChangeKind, FileChange, RepoPath};
