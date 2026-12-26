//! What Cairn knows of a pull request, in the same words for every forge.
//!
//! Times are seconds since 1970. What a forge doesn't say is `None`, and never a guess: a view
//! leaves it out rather than show a zero.

use std::hash::{Hash, Hasher};

use cairn_core::Oid;

use crate::Repository;

/// One pull request, by where it is and its number.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PullId {
    pub repository: Repository,
    pub number: u64,
}

/// Somebody on a forge. Whether they are `you` says who looks and not who they are, so it makes no
/// two of them different: a list of whom to ask is made without it.
#[derive(Clone, Debug, Default)]
pub struct Person {
    /// What the forge's API knows them by: a login, or Azure DevOps' GUID.
    pub id: String,
    /// What people call them: a login on GitHub and Forgejo, a full name on Azure DevOps.
    pub name: String,
    /// A group or a team, which is asked for a review as a person is.
    pub team: bool,
    /// The user themself, and not a team they are in.
    pub you: bool,
}

impl Person {
    fn who(&self) -> (&str, &str, bool) {
        (&self.id, &self.name, self.team)
    }
}

impl PartialEq for Person {
    fn eq(&self, other: &Self) -> bool {
        self.who() == other.who()
    }
}

impl Eq for Person {}

impl Hash for Person {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.who().hash(state);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PullState {
    #[default]
    Open,
    Merged,
    Closed,
}

/// One end of a pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Its short name, such as `feature/x`.
    pub name: String,
    pub oid: Oid,
    /// The owner of the fork it is in, when it isn't in the pull request's own repository.
    pub fork: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    /// `0xRRGGBB`, as the forge has it.
    pub color: Option<u32>,
}

/// How large a change is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub added: u32,
    pub removed: u32,
    pub files: u32,
}

/// How many checks ended how.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checks {
    pub passed: u32,
    pub failed: u32,
    pub running: u32,
}

/// What a reviewer says of a pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    Approved,
    /// Azure DevOps' "approved with suggestions".
    ApprovedWithSuggestions,
    /// They commented, and neither approved nor refused.
    Commented,
    /// Azure DevOps' "waiting for author", and "changes requested" elsewhere.
    ChangesRequested,
    /// Azure DevOps' "rejected".
    Rejected,
}

impl Verdict {
    pub fn approves(self) -> bool {
        matches!(self, Verdict::Approved | Verdict::ApprovedWithSuggestions)
    }

    /// Whether the pull request can't go in while this stands.
    pub fn blocks(self) -> bool {
        matches!(self, Verdict::ChangesRequested | Verdict::Rejected)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reviewer {
    pub person: Person,
    /// `None` until they have reviewed, and again once they are asked anew.
    pub verdict: Option<Verdict>,
    /// Nothing goes in without them.
    pub required: bool,
}

/// Whether git could merge it, as the forge last found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Merging {
    /// The forge is still working it out, or doesn't say.
    #[default]
    Unknown,
    Clean,
    Conflicts,
}

/// A pull request as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub id: PullId,
    pub title: String,
    pub author: Person,
    pub state: PullState,
    pub draft: bool,
    pub source: Branch,
    pub target: Branch,
    pub created: i64,
    pub updated: i64,
    pub size: Option<Size>,
    pub labels: Vec<Label>,
    /// `None` when there are none, or the forge's list doesn't say.
    pub checks: Option<Checks>,
    pub reviewers: Vec<Reviewer>,
    /// The approvals it still needs, where the forge says.
    pub approvals_missing: Option<u32>,
    pub merging: Merging,
    /// Threads nobody has resolved yet, where the forge says.
    pub unresolved: Option<u32>,
    pub comments: u32,
    /// The user opened it.
    pub mine: bool,
    /// The user, or a team of theirs, is asked for a review they haven't given.
    pub asked: bool,
    /// The user's own standing verdict.
    pub my_verdict: Option<Verdict>,
    /// The head the user last reviewed, where the forge says.
    pub reviewed_at: Option<Oid>,
    /// It goes in by itself once everything it waits for is there.
    pub auto_merge: bool,
}

impl Pull {
    /// Everybody it names.
    fn people(&mut self) -> impl Iterator<Item = &mut Person> {
        let reviewers = self.reviewers.iter_mut();
        [&mut self.author]
            .into_iter()
            .chain(reviewers.map(|reviewer| &mut reviewer.person))
    }

    /// Notes who of them is the user. An adapter does it once everything is read, so that nobody
    /// is missed.
    pub(crate) fn know_you(&mut self, is_you: impl Fn(&Person) -> bool) {
        for person in self.people() {
            person.you = is_you(person);
        }
    }
}

/// How a pull request goes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MergeMethod {
    /// A merge commit.
    Merge,
    /// One commit on top of the target.
    Squash,
    /// Its commits on top of the target.
    Rebase,
    /// Rebased, and then a merge commit: Azure DevOps' semi-linear merge, and Forgejo's.
    RebaseMerge,
}

/// Everything about one pull request but its files, which git reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    pub pull: Pull,
    /// In Markdown.
    pub body: String,
    /// The oldest first.
    pub commits: Vec<PullCommit>,
    pub checks: Vec<Check>,
    /// Every thread on the change, and none of the plain comments, which are in `timeline`.
    pub threads: Vec<Thread>,
    /// What happened, the oldest first.
    pub timeline: Vec<Event>,
    pub permissions: Permissions,
    /// Why it can't go in although no check, review or conflict stops it, in the forge's words.
    pub blocked: Option<String>,
}

impl Details {
    /// The same as [`Pull::know_you`], of everybody who had a part in it.
    pub(crate) fn know_you(&mut self, is_you: impl Fn(&Person) -> bool) {
        self.pull.know_you(&is_you);
        let on_lines = (self.threads.iter_mut()).flat_map(|thread| &mut thread.comments);
        for comment in on_lines {
            comment.author.you = is_you(&comment.author);
        }
        for event in &mut self.timeline {
            event.who.you = is_you(&event.who);
            match &mut event.what {
                Happened::Commented(comment) => comment.author.you = is_you(&comment.author),
                Happened::AskedForReview(person) => person.you = is_you(person),
                _ => {}
            }
        }
    }
}

/// What this forge lets the user do to this pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    /// The ways it may go in, the repository's own default first. Empty when the user may not
    /// merge it.
    pub merge: Vec<MergeMethod>,
    /// Change its title, its description, its draft state and whether it is open.
    pub edit: bool,
    /// The verdicts the user may give. Nobody approves their own on GitHub.
    pub verdicts: Vec<Verdict>,
    /// Threads can be resolved here.
    pub resolve: bool,
    /// The source branch can be deleted once it is in.
    pub delete_branch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullCommit {
    pub oid: Oid,
    pub subject: String,
    pub author: String,
    pub when: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    Waiting,
    Running,
    Passed,
    Failed,
    /// Skipped, neutral or cancelled: it stops nothing.
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    /// What it says of its result, in one line.
    pub summary: Option<String>,
    /// Its own page.
    pub url: Option<String>,
    pub started: Option<i64>,
    pub ended: Option<i64>,
    pub required: bool,
}

/// Which version of a file a line is counted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LineSide {
    Old,
    New,
}

/// Lines of a file in the pull request's diff, counted from 1.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Lines {
    pub side: LineSide,
    pub first: u32,
    /// The same as `first` for one line.
    pub last: u32,
}

/// Where a thread is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Anchor {
    /// The file's path in the head, or in the base if it was deleted.
    pub path: String,
    /// `None` for the whole file.
    pub lines: Option<Lines>,
}

/// Comments that answer each other, on one place of the change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    /// The forge's own id. Opaque, and only good for the pull request it came with.
    pub id: String,
    /// Where it is now. For an `outdated` one, where it was in `commit`.
    pub anchor: Anchor,
    /// The commit it was written on, where the forge says.
    pub commit: Option<Oid>,
    /// Its lines have changed since, so it is on no line any more.
    pub outdated: bool,
    pub resolved: bool,
    /// Never empty. The oldest first.
    pub comments: Vec<Comment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub id: String,
    pub author: Person,
    /// In Markdown. A suggestion is a code block of the language `suggestion`, on every forge.
    pub body: String,
    pub when: i64,
    pub edited: bool,
    /// The user wrote it, so they may change or delete it.
    pub mine: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub when: i64,
    pub who: Person,
    pub what: Happened,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Happened {
    Commented(Comment),
    Reviewed {
        verdict: Verdict,
        /// In Markdown, and often empty.
        body: String,
        /// The head it was about.
        commit: Option<Oid>,
    },
    /// This many commits were pushed, up to `head`.
    Pushed {
        commits: u32,
        head: Oid,
    },
    ForcePushed {
        from: Option<Oid>,
        to: Oid,
    },
    AskedForReview(Person),
    Renamed {
        from: String,
        to: String,
    },
    ReadyForReview,
    MadeDraft,
    Merged {
        commit: Option<Oid>,
    },
    Closed,
    Reopened,
}

/// A comment of the user's on the change that no forge has seen yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub anchor: Anchor,
    pub body: String,
}

/// Something the user does to a pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A whole review at once: the verdict, what is said to it, and every comment.
    Review {
        /// [`Verdict::Commented`] gives none.
        verdict: Verdict,
        body: String,
        drafts: Vec<Draft>,
        /// The head the user looked at.
        head: Oid,
    },
    /// A comment on no line.
    Comment(String),
    /// A comment on the change, now and without a review.
    CommentOn {
        draft: Draft,
        head: Oid,
    },
    Reply {
        thread: String,
        body: String,
    },
    Resolve {
        thread: String,
        resolved: bool,
    },
    EditComment {
        comment: String,
        body: String,
    },
    DeleteComment {
        comment: String,
    },
    Edit {
        title: String,
        body: String,
    },
    SetDraft(bool),
    AskForReview(Vec<Person>),
    Merge {
        method: MergeMethod,
        /// The commit's message, where the method makes one. `None` leaves it to the forge.
        message: Option<String>,
        delete_branch: bool,
        /// The head the user saw. If it has moved, nothing goes in.
        head: Oid,
    },
    Close,
    Reopen,
}

/// A pull request to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPull {
    pub title: String,
    pub body: String,
    /// Short names of branches that are on the remote.
    pub source: String,
    pub target: String,
    pub draft: bool,
    pub reviewers: Vec<Person>,
}

/// What there is to choose from when opening one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// The repository's default branch, by its short name.
    pub default_branch: String,
    /// Who can be asked for a review, without the user.
    pub reviewers: Vec<Person>,
}
