//! Which Slots a change can affect.

/// Which Slots a finished Job or an External change refreshes: only those it can change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refresh {
    Refs,
    /// Only what git is in the middle of: its state files changed, and nothing else did. Every
    /// other Refresh but [`Worktree`](Refresh::Worktree) reads that too.
    State,
    /// Staged, Unstaged and Untracked, in full.
    Status,
    RefsAndStatus,
    /// Files in the worktree changed, and nothing in git's own directories did. HEAD vs index
    /// can't change, so only Unstaged and Untracked are read, narrowed to these files.
    Worktree(Touched),
    /// The index or HEAD changed, and maybe these files. Staged is read in full, and Unstaged
    /// and Untracked only for these files and the entries the index changed (#54).
    Index(Touched),
    /// [`Refs`](Refresh::Refs) and [`Index`](Refresh::Index).
    RefsAndIndex(Touched),
}

/// How far a [`Refresh`] reads status, from least to most.
pub(crate) enum StatusRead {
    None,
    Worktree(Touched),
    Index(Touched),
    Full,
}

/// Worktree files an External change touched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Touched {
    /// Relative to the worktree root, with `/` separators.
    pub(crate) paths: std::collections::BTreeSet<Vec<u8>>,
    /// A `.gitignore` changed, so any untracked file may now be ignored or not.
    pub(crate) excludes: bool,
}

impl Refresh {
    /// How a `read_job` span names it.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Refresh::Refs => "refs",
            Refresh::State => "state",
            Refresh::Status => "status",
            Refresh::RefsAndStatus => "refs_and_status",
            Refresh::Worktree(_) => "worktree",
            Refresh::Index(_) => "index",
            Refresh::RefsAndIndex(_) => "refs_and_index",
        }
    }

    /// Whether it reads refs, and how far it reads status.
    pub(crate) fn parts(self) -> (bool, StatusRead) {
        match self {
            Refresh::Refs => (true, StatusRead::None),
            Refresh::State => (false, StatusRead::None),
            Refresh::Status => (false, StatusRead::Full),
            Refresh::RefsAndStatus => (true, StatusRead::Full),
            Refresh::Worktree(t) => (false, StatusRead::Worktree(t)),
            Refresh::Index(t) => (false, StatusRead::Index(t)),
            Refresh::RefsAndIndex(t) => (true, StatusRead::Index(t)),
        }
    }

    /// Everything either refreshes.
    pub(crate) fn union(self, other: Self) -> Self {
        let reads_state = !matches!(
            (&self, &other),
            (Refresh::Worktree(_), Refresh::Worktree(_))
        );
        let ((refs_a, a), (refs_b, b)) = (self.parts(), other.parts());
        let both = |mut a: Touched, b: Touched| {
            a.paths.extend(b.paths);
            a.excludes |= b.excludes;
            a
        };
        let status = match (a, b) {
            (StatusRead::Full, _) | (_, StatusRead::Full) => StatusRead::Full,
            (StatusRead::None, x) | (x, StatusRead::None) => x,
            (StatusRead::Worktree(a), StatusRead::Worktree(b)) => StatusRead::Worktree(both(a, b)),
            (StatusRead::Index(a) | StatusRead::Worktree(a), StatusRead::Index(b))
            | (StatusRead::Index(a), StatusRead::Worktree(b)) => StatusRead::Index(both(a, b)),
        };
        match (refs_a || refs_b, status) {
            (true, StatusRead::None) => Refresh::Refs,
            (false, StatusRead::Full) => Refresh::Status,
            (true, StatusRead::Full) => Refresh::RefsAndStatus,
            (false, StatusRead::Worktree(t)) if !reads_state => Refresh::Worktree(t),
            // Nothing reads state and only the worktree, so this reads Staged too.
            (false, StatusRead::Worktree(t)) => Refresh::Index(t),
            (false, StatusRead::Index(t)) => Refresh::Index(t),
            // Nothing reads refs and only the worktree, so this reads Staged too.
            (true, StatusRead::Worktree(t) | StatusRead::Index(t)) => Refresh::RefsAndIndex(t),
            (false, StatusRead::None) => Refresh::State,
        }
    }
}
