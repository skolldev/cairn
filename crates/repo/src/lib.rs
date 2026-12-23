//! The Repo service: Intents in, Snapshots out.
//!
//! This is the only seam `app` uses. Jobs, the Job scheduler and gix stay private: `app`
//! sends [`Intent`]s, is woken when Snapshots are ready, and drains them with
//! [`RepoService::drain`]. Jobs run on threads this crate owns, with no async runtime and
//! no UI executor, so the whole service runs headless in tests.

mod ahead_behind;
mod auto_fetch;
mod blame;
mod commits;
mod compare;
mod conflict;
mod diff;
mod fallback;
mod file_history;
mod graph;
mod intent;
mod jobs;
mod local_write;
mod narrow;
mod network;
mod outbox;
mod queries;
mod reads;
mod refresh;
mod scheduler;
mod service;
mod snapshot;
mod stash;
mod state;
mod status;
mod switch;
mod tokens;
mod watch;
mod writes;

pub use cairn_auth::{
    Account, AccountError, AuthFailure, AuthFailureKind, SavedToken, Secret, SecretError,
    TokenStatus,
};
pub use cairn_core::{
    ChangeKind, CommitDetails, CommitFile, CommitSummary, FileChange, Head, InProgress, LineStats,
    Oid, RefEntry, RefName, Refs, Remote, RepoPath, RepoState, Signature, Stash, Upstream,
};
pub use cairn_diff::merge;
pub use cairn_diff::{
    DiffBody, DiffLine, FileDiff, Highlights, Hunk, LineKind, Span, TextDiff, Token,
};
pub use cairn_read::repository_around;

pub use blame::{Blame, BlameCommit, BlameRun, BlameSource};
pub use compare::Compared;
pub use conflict::{
    Conflict, ConflictAnswer, ConflictKind, ConflictSeen, SideName, SideRole, Stage, Whole,
};
pub use file_history::{FileCommit, FileHistory, LineCount};
pub use intent::{
    BlameRequest, Comparison, DiffRequest, DiffSource, FileHistoryRequest, GraphOptions, Intent,
    SearchQuery, SwitchTarget,
};
pub use local_write::{
    CommitRequest, LocalWrite, MergeMode, PatchTarget, PullMode, PushRequest, ReopenConflict,
    ResetMode, ResolveConflict, Side, StashRef,
};
pub use network::PushRejection;
pub use service::RepoService;
pub use snapshot::{
    BlameSnapshot, ChangesSnapshot, CommitSnapshot, CommitsSnapshot, ComparisonSnapshot,
    ConflictSnapshot, Count, Counts, CountsSnapshot, DiffAnswer, DiffSnapshot, FileHistorySnapshot,
    Generation, GraphSnapshot, History, JobId, JobKind, JobSnapshot, JobState, RefsSnapshot,
    SearchResults, SearchSnapshot, SlotSnapshot, Snapshot, StateSnapshot, UntrackedSnapshot,
};
pub use tokens::{Tokens, TokensSnapshot};

pub(crate) use outbox::Outbox;
pub(crate) use reads::Reads;
pub(crate) use refresh::{Refresh, Touched};
