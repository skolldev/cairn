//! Where a pull request stands, worked out from what the forge says: whose turn it is, and which
//! of its four stones are in place.

use crate::{Merging, Pull, PullState};

/// Who has to do something before a pull request can go on. The dashboard is sorted by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Turn {
    /// The user's.
    Yours(Why),
    /// Somebody else's.
    Theirs(Wait),
}

/// Why it is the user's turn, what others wait for most first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Why {
    /// Asked for a review.
    Review,
    /// They reviewed it, and it has changed since.
    LookAgain,
    /// Their own: every stone is in place.
    Merge,
    /// Their own: somebody wants changes.
    Changes,
    /// Their own: checks failed.
    Checks,
    /// Their own: it conflicts with its target.
    Conflicts,
    /// Their own: threads wait for an answer.
    Threads,
}

/// What a pull request waits for when it isn't the user's turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Wait {
    /// The user's own, for a review.
    Reviewers,
    /// The user's own, for checks still running.
    Checks,
    /// Somebody else's, which the user has reviewed.
    Author,
    /// Nobody asked the user.
    NotAsked,
    /// The user's own, and still a draft.
    Draft,
}

/// One of the four things a pull request needs before it goes in, the lowest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stone {
    /// It is ready for review, and merges without a conflict.
    Merges,
    Checks,
    Threads,
    Review,
}

impl Stone {
    pub const ALL: [Stone; 4] = [Stone::Merges, Stone::Checks, Stone::Threads, Stone::Review];
}

/// How a stone lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Set {
    /// In place.
    Placed,
    /// Not there yet, and nothing is wrong: checks run, or nobody has reviewed.
    Waiting,
    /// Something is wrong, and somebody has to act.
    Off,
}

impl Pull {
    pub fn stone(&self, stone: Stone) -> Set {
        if self.state == PullState::Merged {
            return Set::Placed;
        }
        match stone {
            Stone::Merges => match self.merging {
                Merging::Conflicts => Set::Off,
                _ if self.draft => Set::Waiting,
                Merging::Clean => Set::Placed,
                Merging::Unknown => Set::Waiting,
            },
            Stone::Checks => match self.checks {
                Some(checks) if checks.failed > 0 => Set::Off,
                Some(checks) if checks.running > 0 => Set::Waiting,
                // A repository without checks has nothing to wait for.
                _ => Set::Placed,
            },
            Stone::Threads => match self.unresolved {
                Some(count) if count > 0 => Set::Off,
                _ => Set::Placed,
            },
            Stone::Review => {
                let says = |test: fn(crate::Verdict) -> bool| {
                    (self.reviewers.iter()).any(|reviewer| reviewer.verdict.is_some_and(test))
                };
                let required_missing = (self.reviewers.iter()).any(|reviewer| {
                    reviewer.required && !reviewer.verdict.is_some_and(|v| v.approves())
                });
                if says(|verdict| verdict.blocks()) {
                    Set::Off
                } else if required_missing || self.approvals_missing.is_some_and(|n| n > 0) {
                    Set::Waiting
                } else if says(|verdict| verdict.approves()) || self.approvals_missing == Some(0) {
                    Set::Placed
                } else {
                    Set::Waiting
                }
            }
        }
    }

    /// The four stones, the lowest first.
    pub fn stones(&self) -> [Set; 4] {
        Stone::ALL.map(|stone| self.stone(stone))
    }

    /// Whether nothing keeps it from going in.
    pub fn is_ready(&self) -> bool {
        self.state == PullState::Open
            && !self.draft
            && self.stones().iter().all(|set| *set == Set::Placed)
    }

    /// Whether the user has reviewed it, and it has moved since.
    pub fn moved_since_review(&self) -> bool {
        (self.reviewed_at.as_ref()).is_some_and(|seen| *seen != self.source.oid)
    }

    /// Whose turn it is. Only an open one has a turn.
    pub fn turn(&self) -> Turn {
        let off = |stone| self.stone(stone) == Set::Off;
        if !self.mine {
            return if self.draft && !self.asked {
                Turn::Theirs(Wait::NotAsked)
            } else if self.asked {
                Turn::Yours(Why::Review)
            } else if self.moved_since_review() && !self.my_verdict.is_some_and(|v| v.approves()) {
                Turn::Yours(Why::LookAgain)
            } else if self.my_verdict.is_some() || self.reviewed_at.is_some() {
                Turn::Theirs(Wait::Author)
            } else {
                Turn::Theirs(Wait::NotAsked)
            };
        }
        if off(Stone::Review) {
            Turn::Yours(Why::Changes)
        } else if off(Stone::Checks) {
            Turn::Yours(Why::Checks)
        } else if off(Stone::Merges) {
            Turn::Yours(Why::Conflicts)
        } else if self.draft {
            Turn::Theirs(Wait::Draft)
        } else if off(Stone::Threads) {
            Turn::Yours(Why::Threads)
        } else if self.is_ready() && !self.auto_merge {
            Turn::Yours(Why::Merge)
        } else if self.stone(Stone::Checks) == Set::Waiting {
            Turn::Theirs(Wait::Checks)
        } else {
            Turn::Theirs(Wait::Reviewers)
        }
    }
}
