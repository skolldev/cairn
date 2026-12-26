//! What the UI asks the Repo service for.

use std::path::PathBuf;
use std::time::Duration;

use crate::{
    Account, Head, JobId, LocalWrite, Oid, PullMode, PushRequest, RebaseFrom, RefName, RepoPath,
    Secret,
};
#[cfg(doc)]
use crate::{JobSnapshot, Snapshot};

/// Something the user wants from the repository.
#[derive(Debug, Clone)]
pub enum Intent {
    /// Open the repository at this path, replacing any open one, and read its refs and status.
    Open(PathBuf),
    /// Switch the open repository to this local branch: `git switch`, run as a Local
    /// write Job. It never creates a branch, not even from a remote-tracking one.
    Switch(String),
    /// Stash and switch: stash the local changes, then make the switch `to` names, as the
    /// Intent it stands for does, as two Local write Jobs. The
    /// switch starts only if the stash succeeded, and not once a Quit has begun. `untracked`
    /// stashes untracked files too. [`JobSnapshot::stash_and_switch`] says when a failed
    /// switch offers this.
    StashAndSwitch { to: SwitchTarget, untracked: bool },
    /// Switch to this remote-tracking branch, such as `refs/remotes/origin/feature/x`, as a
    /// Local write Job. The Job reads the local branches first. If one tracks it, the Job
    /// switches to that branch as [`Intent::Switch`] does: the one named after the remote
    /// branch (`feature/x`) if several track it, or else the first by name. If none does, it
    /// runs `git switch --track`, which creates `feature/x` tracking it. A local `feature/x`
    /// that tracks something else makes git refuse, and the Job fails with git's error.
    SwitchToRemote(RefName),
    /// Fetch every remote, pruning what they deleted: `git fetch --all --prune`, run as a
    /// Network Job beside any Local write Job. With several remotes one that fails doesn't keep
    /// the others from being fetched, though the Job then fails.
    Fetch,
    /// Fetch as [`Intent::Fetch`] does this often from now on, in whichever repository is open, or
    /// never again. Never at first. Such a fetch has [`JobSnapshot::automatic`] set, and isn't
    /// started while another Network Job is queued or running. Once a remote doesn't let one in,
    /// none starts until the user fetches or pulls, adds a token or opens another repository.
    AutoFetch(Option<Duration>),
    /// Show ahead/behind counts for these local branches, the ones whose rows are on screen,
    /// in place of those named before. Only a branch whose upstream exists is counted, and
    /// [`Snapshot::Counts`] answers. Counting runs in the Background lane, and a count already
    /// made for the same (local oid, upstream oid) is never made again.
    ShowCounts(Vec<RefName>),
    /// Push: run as a Network Job beside any Local write Job.
    Push(PushRequest),
    /// Pull: fetch the remote HEAD's branch tracks as a Network Job, then bring the branch up
    /// to its upstream as a Local write Job. The second starts only if the first succeeded.
    /// The first fails with no upstream, on a detached HEAD, and once the remote has deleted the
    /// upstream. If HEAD's branch isn't the same any more after the fetch, the second fails.
    Pull(PullMode),
    /// Fetch the commits of a pull request, as a Network Job, so that they can be compared. It ends
    /// at once if they are all here. It moves no ref and leaves none behind, so nothing is read
    /// again after it. It fails if the remote no longer has them.
    FetchPull(PullFetch),
    /// Clone `url` into the directory `into`, which is new or empty, as a Network Job that needs
    /// no open repository. It opens nothing: its [`Snapshot::Job`] says when it is done. Stopped
    /// or failed, it leaves nothing behind. It clones no submodules, as `git clone` doesn't.
    Clone { url: String, into: PathBuf },
    /// Make a repository at this path, which needs no open one either, as a Local write Job.
    Init(PathBuf),
    /// List the accounts Cairn has a token for. [`Snapshot::Tokens`] answers now, and again
    /// whenever they or what their remotes say of them change.
    ShowTokens,
    /// Save a token for the account the https remote at `url` belongs to, as a Network Job that
    /// needs no open repository. When `url` names a repository, git tries the token on it first,
    /// and if it doesn't get in the Job fails and nothing changes. Without a `username` it is the
    /// URL's own, or one that GitHub and Azure DevOps ignore.
    AddToken {
        url: String,
        username: Option<String>,
        token: Secret,
    },
    /// Delete this account's token. [`Snapshot::Tokens`] answers, with the error if it failed.
    RemoveToken(Account),
    /// Change the open repository, as one Local write Job.
    Write(LocalWrite),
    /// [`Write`](Self::Write), but only if all of this is still so once the Job runs. Otherwise it
    /// fails and changes nothing. For a write whose loss the user was told of and agreed to: a
    /// terminal, or a Job queued before this one, can have moved HEAD or the branch since.
    WriteIfStill { seen: Vec<Seen>, write: LocalWrite },
    /// Show the graph of these refs, from now on and in every repository opened later.
    /// [`Snapshot::Graph`] answers now, and again whenever the refs move.
    ShowGraph(GraphOptions),
    /// Read what the graph's rows show of these commits: those on screen, and some around
    /// them. [`Snapshot::Commits`] answers with all of them, in place of those asked for before.
    ShowCommits(Vec<Oid>),
    /// Read this commit's message and changed files. [`Snapshot::Commit`] answers.
    ShowCommit(Oid),
    /// Read this file's diff. [`Snapshot::Diff`] answers now, and again when the file or the
    /// index changes under it. `None` ends that.
    ShowDiff(Option<DiffRequest>),
    /// Read the commits an interactive rebase from there would replay. [`Snapshot::Rebase`] answers
    /// once: a plan made from it holds only while HEAD stays where it was, and a
    /// [`LocalWrite::RebasePlan`] checks that. `None` ends the reading.
    ShowRebase(Option<RebaseFrom>),
    /// Show the files in these directories of the Untracked list, the ones that are expanded, in
    /// place of those named before. [`Snapshot::UntrackedIn`] answers now, and again when they
    /// change. An empty list ends that.
    ShowUntrackedIn(Vec<RepoPath>),
    /// List what moved HEAD lately, the newest this many, from its reflog.
    /// [`Snapshot::HeadMoves`] answers now, and again whenever the refs move. 0 ends that.
    ShowHeadMoves(usize),
    /// Show the submodules, or stop: reading them runs git in each. [`Snapshot::Submodules`]
    /// answers now, and again when one of them changes.
    ShowSubmodules(bool),
    /// Clone and check out these submodules, or all of them when there are none here, as a Network
    /// Job: `git submodule update --init`. `recursive` does the same for the submodules in them.
    /// Each ends up at the commit this repository records, on no branch, so the caller confirms
    /// it for one that [has moved](crate::Submodule::has_moved).
    UpdateSubmodules {
        paths: Vec<RepoPath>,
        recursive: bool,
    },
    /// Read which commits changed this file, following it back through its renames.
    /// [`Snapshot::FileHistory`] answers with the commits so far, until it is complete, and
    /// again when HEAD moves if it starts there. `None` ends that.
    ShowFileHistory(Option<FileHistoryRequest>),
    /// Read which commit last changed each line of this file. [`Snapshot::Blame`] answers with
    /// the lines so far, until it is complete, and again when a working tree file or HEAD
    /// changes. `None` ends that.
    ShowBlame(Option<BlameRequest>),
    /// Read which files differ between two commits. [`Snapshot::Comparison`] answers. `None`
    /// ends it.
    ShowComparison(Option<Comparison>),
    /// Read this conflicted file, to resolve it. [`Snapshot::Conflict`] answers now, and again when
    /// the file or the index changes. `None` ends that.
    ShowConflict(Option<RepoPath>),
    /// Search every commit the graph shows, in the graph's order. [`Snapshot::Search`] answers
    /// with the hits so far, until it is done. `None` ends the search.
    Search(Option<SearchQuery>),
    /// Stop this Network Job. A queued one ends at once and never starts. A running one's
    /// git is killed, and refs are refreshed before it ends. Anything else, including a Local write Job or a Job that already ended, is
    /// left alone.
    Stop(JobId),
    /// Quit: drop Read Jobs, stop Network Jobs and wait for every Local write Job, queued
    /// ones included (ADR 0002). [`Snapshot::Quit`] follows once they have ended. A push
    /// is stopped like any Network Job, so the caller confirms that first. A repository
    /// can't be opened and no Job can start from here on.
    Quit,
    /// Quit without waiting: the only way out while a Local write Job runs. Whatever a
    /// Quit would do, plus: [`Snapshot::Quit`] follows at once, no Local write Job's git
    /// starts after that, and dropping the service no longer waits. A Local write Job whose
    /// git is running isn't killed, but exiting the process closes its pipes and can kill it
    /// mid-step, so the caller confirms this first.
    ForceQuit,
    /// Recheck: the user is looking again, as when the window gains focus. Reads again, in
    /// full, every Slot whose last Snapshot was an error, and nothing else (ADR 0009). It
    /// queues behind a running read as a refresh does. Counts never publish an error: a
    /// failed count is tried again by the next count. Where the repository couldn't be watched,
    /// as on a disk that wasn't there yet, it reads everything and tries that again too.
    Recheck,
}

/// Where something was when the user decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// HEAD: the branch it was on, and the commit.
    Head(Head),
    /// The branch HEAD was on, by its full name, wherever that is now. `None` when it was
    /// detached.
    OnBranch(Option<RefName>),
    /// A ref, and what it named.
    Ref(RefName, Oid),
}

/// What a switch goes to: the second Job of a Stash and switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchTarget {
    /// A local branch, by its short name, as [`Intent::Switch`] names it.
    Branch(String),
    /// A remote-tracking branch, by its full name, as [`Intent::SwitchToRemote`] names it.
    Remote(RefName),
    /// A commit, as [`LocalWrite::SwitchDetached`] does.
    Detached(Oid),
    /// A new branch starting `at`, as [`LocalWrite::CreateBranch`] makes and switches to one.
    New { name: String, at: Option<String> },
}

/// What a pull request is made of, as its forge says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullFetch {
    /// The remote it is on.
    pub remote: String,
    pub number: u64,
    /// Full names of refs on the remote that have its head in their history, the best first.
    pub refs: Vec<String>,
    /// The branch it goes into, by its short name.
    pub target: String,
    /// What has to be here afterwards: its head, and then where the target is.
    pub commits: Vec<Oid>,
}

/// Which refs the graph starts from. HEAD always counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphOptions {
    pub remotes: bool,
    pub tags: bool,
    pub stashes: bool,
    /// Only these refs, whatever the others say, when there are any.
    pub only: Vec<RefName>,
}

impl Default for GraphOptions {
    fn default() -> Self {
        Self {
            remotes: true,
            tags: true,
            stashes: true,
            only: Vec::new(),
        }
    }
}

/// One file's diff, and how to compute it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRequest {
    pub source: DiffSource,
    pub path: RepoPath,
    /// The path on the older side, when it was renamed.
    pub from: Option<RepoPath>,
    /// Lines of context around a change. git's own default is 3.
    pub context: u32,
    pub ignore_whitespace: bool,
    /// Read it though it has more lines than anyone is likely to read. Without this such a diff
    /// answers [`DiffBody::TooLarge`](crate::DiffBody::TooLarge), and so does one so long that
    /// it could never be scrolled through, whatever this says.
    pub unlimited: bool,
}

/// The two sides of a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffSource {
    /// Index vs worktree.
    Unstaged,
    /// HEAD vs index.
    Staged,
    /// Nothing vs a file git doesn't track.
    Untracked,
    /// A commit's first parent, or nothing for a root commit, vs the commit.
    Commit(Oid),
    /// One commit vs another.
    Between { from: Oid, to: Oid },
}

/// One file's history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHistoryRequest {
    /// The file's path in the commit the history starts from, whether or not that still has it.
    pub path: RepoPath,
    /// `None` starts from HEAD, wherever it moves. The path is then the one the index has, if a
    /// rename is staged.
    pub from: Option<Oid>,
}

/// One file's blame.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BlameRequest {
    /// The file's path in that commit, or in the working tree.
    pub path: RepoPath,
    /// `None` is the working tree.
    pub at: Option<Oid>,
    /// Look past a change of whitespace alone for the commit before it.
    pub ignore_whitespace: bool,
}

/// Two commits to compare.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    /// The older side.
    pub from: Oid,
    pub to: Oid,
    /// Compare with the commit both came from instead of with `from`: what `to` has done since
    /// it left, as `git diff <from>...<to>` shows it.
    pub merge_base: bool,
}

/// Matches a commit whose message, author's name or email holds the text, whatever the case,
/// or whose id starts with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
}
