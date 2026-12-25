//! The plan itself: what the user wants to become of each commit, and what that makes.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use cairn_repo::{Oid, RebaseAction, RebaseCommit, RebasePlan, RebaseRange, RebaseStep};

/// What the user chose for a commit. The message of [`Reword`](Self::Reword) and
/// [`Squash`](Self::Squash) is the plan's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Pick,
    Reword,
    Edit,
    Squash,
    Fixup,
    Drop,
}

impl Action {
    pub const ALL: [Action; 6] = [
        Action::Pick,
        Action::Reword,
        Action::Edit,
        Action::Squash,
        Action::Fixup,
        Action::Drop,
    ];

    /// git's own word for it.
    pub fn name(self) -> &'static str {
        match self {
            Action::Pick => "Pick",
            Action::Reword => "Reword",
            Action::Edit => "Edit",
            Action::Squash => "Squash",
            Action::Fixup => "Fixup",
            Action::Drop => "Drop",
        }
    }

    pub fn does(self) -> &'static str {
        match self {
            Action::Pick => "Keep the commit as it is",
            Action::Reword => "Keep it, with another message",
            Action::Edit => "Stop at it, so that you can change its files",
            Action::Squash => "Meld it into the commit below, and join the messages",
            Action::Fixup => "Meld it into the commit below, and forget its message",
            Action::Drop => "Leave it out, with its changes",
        }
    }

    pub fn melds(self) -> bool {
        matches!(self, Action::Squash | Action::Fixup)
    }

    fn next(self) -> Self {
        let at = Self::ALL.iter().position(|action| *action == self);
        Self::ALL[(at.unwrap_or(0) + 1) % Self::ALL.len()]
    }
}

/// A commit in its place in the plan.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    /// Its place in the range.
    commit: usize,
    action: Action,
    /// The message the user typed: its own, or that of everything melded into it.
    message: Option<String>,
}

/// What the user can take back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rows(Vec<Row>);

/// Rows are counted as git's todo list has them, from the oldest commit on.
#[derive(Clone)]
pub struct Plan {
    range: Arc<RebaseRange>,
    /// The stretch each row is in, which no change alters.
    stretches: Arc<[Range<usize>]>,
    rows: Vec<Row>,
}

/// One commit there will be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub row: usize,
    pub subject: String,
    /// It gets a new id.
    pub rewritten: bool,
    /// How many others go into it.
    pub melded: usize,
}

/// What the plan does to the branch, in numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effect {
    /// Commits made again, with a new id.
    pub rewritten: usize,
    pub melded: usize,
    pub dropped: usize,
    /// Commits a remote has that the branch won't have any more as they are.
    pub pushed: usize,
}

/// What follows from the plan, worked out once after each change for everything that shows it.
pub struct Follows {
    /// Which rows aren't there any more as they are.
    pub rewritten: Vec<bool>,
    pub effect: Effect,
    /// The commits there will be, oldest first.
    pub outcome: Rc<[Outcome]>,
    /// The branches that point at a commit that will be another one.
    pub moved: Vec<String>,
    /// The rows with a problem.
    pub problems: Vec<usize>,
    /// git has nothing to do.
    pub idle: bool,
}

impl Plan {
    /// The plan that changes nothing, but for leaving out what is there already.
    pub fn new(range: Arc<RebaseRange>) -> Self {
        let rows = range.commits.iter().enumerate();
        let rows = rows
            .map(|(commit, read)| Row {
                commit,
                action: if read.already_there {
                    Action::Drop
                } else {
                    Action::Pick
                },
                message: None,
            })
            .collect();
        let stretches = (range.commits)
            .chunk_by(|a, b| a.stretch == b.stretch)
            .scan(0, |start, stretch| {
                let rows = *start..*start + stretch.len();
                *start = rows.end;
                Some(rows)
            })
            .flat_map(|rows| std::iter::repeat_n(rows.clone(), rows.len()))
            .collect();
        Self {
            range,
            stretches,
            rows,
        }
    }

    pub fn range(&self) -> &Arc<RebaseRange> {
        &self.range
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn commit(&self, row: usize) -> &RebaseCommit {
        &self.range.commits[self.rows[row].commit]
    }

    /// Names a commit wherever it has moved to.
    pub fn key(&self, row: usize) -> usize {
        self.rows[row].commit
    }

    pub fn row_of(&self, key: usize) -> Option<usize> {
        self.rows.iter().position(|row| row.commit == key)
    }

    pub fn row_of_id(&self, id: &Oid) -> Option<usize> {
        (0..self.len()).find(|row| self.commit(*row).summary.id == *id)
    }

    pub fn action(&self, row: usize) -> Action {
        self.rows[row].action
    }

    pub fn rows(&self) -> Rows {
        Rows(self.rows.clone())
    }

    pub fn restore(&mut self, rows: Rows) {
        self.rows = rows.0;
    }

    /// Whether the user has changed anything.
    pub fn is_edited(&self) -> bool {
        self.rows != Self::new(self.range.clone()).rows
    }

    /// The rows this one can change places with, itself among them: those between two merges or
    /// forks.
    pub fn stretch(&self, row: usize) -> Range<usize> {
        self.stretches[row].clone()
    }

    /// Whether the line of history goes on from this row to the one below. Another line, which a
    /// merge above brings in, starts somewhere else.
    pub fn goes_on_below(&self, row: usize) -> bool {
        let stretch = self.stretch(row);
        let Some(below) = stretch.start.checked_sub(1) else {
            return true;
        };
        let commits = &self.range.commits;
        let parents = &commits[stretch.start].summary.parents;
        row > stretch.start || parents.contains(&commits[below].summary.id)
    }

    /// Why the plan can't be carried out because of this row.
    pub fn problem(&self, row: usize) -> Option<&'static str> {
        let action = self.action(row);
        if self.has_message(row) && self.message(row).trim().is_empty() {
            return Some("It needs a message");
        }
        if !action.melds() || self.target(row).is_some() {
            return None;
        }
        let start = self.stretch(row).start;
        Some(match start.checked_sub(1).map(|below| self.commit(below)) {
            _ if (start..row).any(|below| self.action(below) == Action::Drop) => {
                "Everything below it is dropped, so there is nothing to meld it into"
            }
            None => "The first commit has none below it to go into",
            Some(below) if below.is_merge() => "A merge can't take in other commits",
            Some(_) => "The commit below is on another line",
        })
    }

    /// Why this row can't have this action.
    pub fn refuses(&self, row: usize, action: Action) -> Option<&'static str> {
        let merge = self.commit(row).is_merge();
        (merge && !matches!(action, Action::Pick | Action::Reword))
            .then_some("A merge is made again as it was. Only its message can change.")
    }

    /// The row that `row` is melded into.
    pub fn target(&self, row: usize) -> Option<usize> {
        self.action(row).melds().then_some(())?;
        let start = self.stretch(row).start;
        let below = (start..row).rev();
        let mut kept = below.filter(|below| self.action(*below) != Action::Drop);
        kept.find(|below| !self.action(*below).melds())
    }

    /// The rows melded into `row`, oldest first.
    fn melded(&self, row: usize) -> impl Iterator<Item = usize> {
        let end = self.stretch(row).end;
        let above = (row + 1)..end;
        above
            .take_while(|above| self.action(*above).melds() || self.action(*above) == Action::Drop)
            .filter(|above| self.action(*above).melds())
    }

    /// Whether the message of `row` is the user's to write: it is reworded, or others are squashed
    /// into it.
    pub fn has_message(&self, row: usize) -> bool {
        match self.action(row) {
            Action::Reword => true,
            Action::Pick | Action::Edit => self
                .melded(row)
                .any(|melded| self.action(melded) == Action::Squash),
            _ => false,
        }
    }

    /// The message `row` ends up with, or brings along where it is squashed.
    pub fn message(&self, row: usize) -> String {
        if let Some(message) = &self.rows[row].message
            && (self.has_message(row) || self.action(row) == Action::Squash)
        {
            return message.clone();
        }
        if self.action(row).melds() || self.action(row) == Action::Drop {
            return self.commit(row).message.clone();
        }
        let squashed = self
            .melded(row)
            .filter(|melded| self.action(*melded) == Action::Squash);
        let mut message = self.commit(row).message.clone();
        for squashed in squashed {
            join(&mut message, &self.message(squashed));
        }
        message
    }

    pub fn set_message(&mut self, row: usize, message: String) {
        if message != self.message(row) {
            self.rows[row].message = Some(message);
        }
    }

    /// The first line of the message `row` ends up with.
    pub fn subject(&self, row: usize) -> String {
        if !self.has_message(row) {
            return self.commit(row).summary.subject.clone();
        }
        let message = self.message(row);
        let subject = message.lines().find(|line| !line.trim().is_empty());
        subject.unwrap_or_default().trim().to_owned()
    }

    pub fn set_action(&mut self, rows: &[usize], action: Action) {
        self.changing(|plan| {
            for row in rows {
                if plan.refuses(*row, action).is_none() {
                    plan.rows[*row].action = action;
                }
            }
        });
    }

    /// The next action for all of them, after that of the first.
    pub fn cycle(&mut self, rows: &[usize]) {
        let Some(first) = rows.first() else { return };
        let mut next = self.action(*first).next();
        while self.refuses(*first, next).is_some() {
            next = next.next();
        }
        self.set_action(rows, next);
    }

    /// Moves these commits one place up (newer) or down, and says whether any could.
    pub fn shift(&mut self, rows: &[usize], newer: bool) -> bool {
        let rows: BTreeSet<usize> = rows.iter().copied().collect();
        let mut moved = false;
        self.changing(|plan| {
            let mut stuck = None;
            let mut step = |row: usize, to: Option<usize>| {
                let to = to.filter(|to| plan.stretch(row).contains(to) && stuck != Some(*to));
                match to {
                    Some(to) => {
                        plan.rows.swap(row, to);
                        moved = true;
                    }
                    None => stuck = Some(row),
                }
            };
            if newer {
                (rows.iter().rev()).for_each(|row| step(*row, Some(row + 1)));
            } else {
                rows.iter().for_each(|row| step(*row, row.checked_sub(1)));
            }
        });
        moved
    }

    /// Where `row`, dropped in the gap below row `gap`, would go: gaps are counted from below the
    /// oldest row, and one outside its stretch means the nearest in it.
    pub fn gap_for(&self, row: usize, gap: usize) -> usize {
        let stretch = self.stretch(row);
        gap.clamp(stretch.start, stretch.end)
    }

    /// Moves these commits into a gap of the stretch that `held` is in, keeping their order. Those
    /// of other stretches stay.
    pub fn move_to(&mut self, rows: &[usize], held: usize, gap: usize) {
        let order = self.order_after(rows, held, gap);
        self.changing(|plan| {
            plan.rows = order
                .into_iter()
                .map(|row| plan.rows[row].clone())
                .collect();
        });
    }

    /// The rows as [`move_to`](Self::move_to) would order them, each by where it is now.
    pub fn order_after(&self, rows: &[usize], held: usize, gap: usize) -> Vec<usize> {
        let stretch = self.stretch(held);
        let gap = self.gap_for(held, gap);
        let moves = |row: &usize| rows.contains(row) || *row == held;
        let (moved, stay): (Vec<usize>, Vec<usize>) = stretch.clone().partition(moves);
        let above = stay.partition_point(|row| *row < gap);
        let mut order: Vec<usize> = (0..stretch.start).chain(stay).collect();
        order.splice(stretch.start + above..stretch.start + above, moved);
        order.extend(stretch.end..self.len());
        order
    }

    /// Makes a change. A message the user has typed for several commits stays, and the message of
    /// one more that is squashed into them goes at its end.
    fn changing(&mut self, change: impl FnOnce(&mut Self)) {
        let squashed = |plan: &Self| -> HashMap<usize, Vec<usize>> {
            let targets = (0..plan.len()).filter(|row| !plan.action(*row).melds());
            targets
                .map(|row| {
                    let squashed = plan
                        .melded(row)
                        .filter(|melded| plan.action(*melded) == Action::Squash);
                    (plan.key(row), squashed.map(|row| plan.key(row)).collect())
                })
                .collect()
        };
        let before = squashed(self);
        change(self);
        for (target, now) in squashed(self) {
            let Some(row) = self.row_of(target) else {
                continue;
            };
            let Some(mut message) = self.rows[row].message.clone() else {
                continue;
            };
            let before = before.get(&target);
            for new in &now {
                if before.is_none_or(|before| !before.contains(new))
                    && let Some(new) = self.row_of(*new)
                {
                    join(&mut message, &self.message(new));
                }
            }
            self.rows[row].message = Some(message);
        }
    }

    pub fn follows(&self) -> Follows {
        let rewritten = self.rewritten();
        let rows = 0..self.len();
        let effect = self.effect_of(&rewritten);
        let stops = rows.clone().any(|row| self.action(row) == Action::Edit);
        let made = rows.clone().filter(|row| {
            let action = self.action(*row);
            action != Action::Drop && (!action.melds() || self.target(*row).is_none())
        });
        let moved = rows.clone().filter(|row| rewritten[*row]);
        Follows {
            outcome: made
                .map(|row| Outcome {
                    row,
                    subject: self.subject(row),
                    rewritten: rewritten[row],
                    melded: self.melded(row).count(),
                })
                .collect(),
            moved: moved
                .flat_map(|row| &self.commit(row).branches)
                .map(|branch| branch.short().to_owned())
                .collect(),
            problems: rows.filter(|row| self.problem(*row).is_some()).collect(),
            idle: !stops && effect == Effect::default(),
            effect,
            rewritten,
        }
    }

    /// Which rows aren't there any more as they are, by row. git leaves a commit alone as long as
    /// nothing below it changes.
    fn rewritten(&self) -> Vec<bool> {
        let commits = &self.range.commits;
        let onto_another = self.goes_onto_another();
        // Whether the newest commit of each stretch is another one than before.
        let mut tips: HashMap<&Oid, bool> = HashMap::new();
        let mut rewritten = vec![false; self.len()];
        let mut row = 0;
        while row < self.len() {
            let stretch = self.stretch(row);
            let first = &commits[stretch.start];
            let parents = &first.summary.parents;
            let mut changed = onto_another
                || (parents.iter()).any(|parent| tips.get(parent).copied().unwrap_or(false));
            for at in stretch.clone() {
                let takes_in = self.melded(at).next().is_some();
                let same_message =
                    !self.has_message(at) || self.message(at).trim_end() == self.commit(at).message;
                let stays = self.key(at) == at
                    && matches!(
                        self.action(at),
                        Action::Pick | Action::Reword | Action::Edit
                    )
                    && !takes_in
                    && same_message;
                changed |= !stays;
                rewritten[at] = changed;
            }
            tips.insert(&commits[stretch.end - 1].summary.id, changed);
            row = stretch.end;
        }
        rewritten
    }

    /// HEAD isn't built on what it goes onto.
    fn goes_onto_another(&self) -> bool {
        let first = self.range.commits.first();
        first.is_some_and(|first| first.summary.parents.first() != self.range.base.as_ref())
    }

    pub fn effect(&self) -> Effect {
        self.effect_of(&self.rewritten())
    }

    fn effect_of(&self, rewritten: &[bool]) -> Effect {
        let mut effect = Effect::default();
        for (row, rewritten) in rewritten.iter().enumerate() {
            match self.action(row) {
                Action::Drop => effect.dropped += 1,
                Action::Squash | Action::Fixup => effect.melded += 1,
                _ => effect.rewritten += usize::from(*rewritten),
            }
            effect.pushed += usize::from(*rewritten && self.commit(row).pushed);
        }
        effect
    }

    pub fn to_write(&self, autostash: bool, update_refs: bool) -> RebasePlan {
        let steps = (0..self.len())
            .map(|row| RebaseStep {
                commit: self.commit(row).summary.id.clone(),
                action: match self.action(row) {
                    Action::Pick => RebaseAction::Pick,
                    Action::Reword => RebaseAction::Reword(self.message(row)),
                    Action::Edit => RebaseAction::Edit,
                    Action::Squash => {
                        let target = self.target(row).unwrap_or(row);
                        RebaseAction::Squash(self.message(target))
                    }
                    Action::Fixup => RebaseAction::Fixup,
                    Action::Drop => RebaseAction::Drop,
                },
            })
            .collect();
        RebasePlan {
            base: self.range.base.clone(),
            steps,
            expected_head: self.range.head.clone(),
            autostash,
            update_refs,
        }
    }
}

fn join(message: &mut String, next: &str) {
    if !message.trim().is_empty() {
        message.truncate(message.trim_end().len());
        message.push_str("\n\n");
    }
    message.push_str(next);
}
