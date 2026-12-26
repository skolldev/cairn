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
mod credentials;
mod diff;
mod fallback;
mod file_history;
mod forge;
mod graph;
mod head_moves;
mod intent;
mod jobs;
mod lfs;
mod local_write;
mod narrow;
mod network;
mod outbox;
mod outgoing;
mod queries;
mod reads;
mod rebase;
mod refresh;
mod scheduler;
mod service;
mod snapshot;
mod stash;
mod state;
mod status;
mod submodules;
mod switch;
mod tokens;
mod undo;
mod watch;
mod worktrees;
mod writes;

pub use cairn_auth::{
    Account, AccountError, AuthFailure, AuthFailureKind, SavedToken, Secret, SecretError,
    TokenStatus,
};
pub use cairn_core::{
    ChangeKind, CommitDetails, CommitFile, CommitSummary, CommitTemplate, FileChange, Head,
    InProgress, Lfs, LineStats, Oid, RefEntry, RefName, Refs, Remote, RepoPath, RepoState,
    Signature, Stash, Upstream, Worktree,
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
pub use forge::{SignIn, branch_in, remotes_in, sign_in, sign_in_within};
pub use head_moves::{HeadAction, HeadMove};
pub use intent::{
    BlameRequest, Comparison, DiffRequest, DiffSource, FileHistoryRequest, GraphOptions, Intent,
    PullFetch, SearchQuery, Seen, SwitchTarget,
};
pub use local_write::{
    CommitRequest, IgnoreFile, IgnoreRule, LocalWrite, MergeMode, MovedRef, PatchTarget, PullMode,
    PushRequest, RebaseAction, RebasePlan, RebaseStep, RebaseUndo, ReopenConflict, ResetMode,
    ResolveConflict, Side, StashRef, WorktreeHead,
};
pub use network::PushRejection;
pub use outgoing::{Outgoing, OutgoingCommit, first_text, outgoing};
pub use rebase::{RebaseCommit, RebaseFrom, RebaseRange};
pub use service::RepoService;
pub use snapshot::{
    BlameSnapshot, ChangesSnapshot, CommitSnapshot, CommitsSnapshot, ComparisonSnapshot,
    ConflictSnapshot, Count, Counts, CountsSnapshot, DiffAnswer, DiffSnapshot, FileHistorySnapshot,
    Generation, GraphSnapshot, HeadMovesSnapshot, History, JobId, JobKind, JobSnapshot, JobState,
    LostForGood, RebaseSnapshot, RefsSnapshot, SearchResults, SearchSnapshot, Sides, SlotSnapshot,
    Snapshot, StateSnapshot, SubmodulesSnapshot, UntrackedDirectory, UntrackedInSnapshot,
    UntrackedSnapshot,
};
pub use submodules::{Checkout, Submodule};
pub use tokens::{Tokens, TokensSnapshot};
pub use undo::{MoveBack, Operation, Position, TakenSide, Undo, UndoStep};

pub(crate) use outbox::Outbox;
pub(crate) use reads::Reads;
pub(crate) use refresh::{Refresh, Touched};
