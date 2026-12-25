//! The stone (`DESIGN.md`): a commit the user has just made comes down from the working tree to its
//! place, and the rows below make room for it.
//!
//! It takes two things to start one. The graph has to show one commit more than before, on top of
//! what HEAD was ([`added`]), and that commit has to be a Job's of this window. A fetch, an amend
//! and a commit made in a terminal don't have both.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_graph::{FIRST_LINE_COLOR, Layout};
use cairn_repo::{Intent, JobKind, JobSnapshot, JobState, LocalWrite, Oid, UndoStep};
use gpui::SharedString;

use crate::motion::{PLACE, SETTLE, ease_out};

/// The furthest down a new commit can be, for commits dated in the future above it.
const NEAR: usize = 3;
/// How far down the parent of HEAD's commit is looked for.
const PARENT: usize = 1000;
/// A graph that isn't drawn this soon after it came wasn't on screen, and what it added is no news
/// once it is.
const NEWS: Duration = Duration::from_millis(250);

/// The parts of [`PLACE`] that the stone falls for, and after which its ring starts: a little
/// before it lies still, because the last of the way is too short to see.
const FALLS: f32 = 0.6;
const RINGS: f32 = 0.35;

/// Where everything is in one frame of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fall {
    /// The new commit's row.
    pub row: usize,
    /// How much of the room for it the rows below have made. Never less than `drop`, so that the
    /// stone stays above its parent.
    pub room: f32,
    /// How much of its way down it has come.
    pub drop: f32,
    /// How far the ring has come, once it has started.
    pub ring: Option<f32>,
}

impl Fall {
    /// `passed` after it set off, or `None` once all is at rest.
    pub fn after(row: usize, passed: Duration) -> Option<Self> {
        let part = passed.as_secs_f32() / PLACE.as_secs_f32();
        (part < 1.).then(|| Self {
            row,
            room: ease_out(passed.as_secs_f32() / SETTLE.as_secs_f32()),
            drop: ease_out(part / FALLS),
            ring: (part > RINGS).then_some((part - RINGS) / (1. - RINGS)),
        })
    }
}

#[derive(Default)]
pub struct Stones {
    /// The row that the newest graph added, and when it came.
    added: Option<(usize, Instant)>,
    falls: Option<Stone>,
}

struct Stone {
    row: usize,
    since: Instant,
    /// What the user wrote, for the frames before the commit was read from the repository.
    subject: SharedString,
}

impl Stones {
    /// Another graph takes the old one's place. With the same rows on screen it interrupts nothing.
    pub fn graph_changed(&mut self, added: Option<usize>, same: bool, now: Instant) {
        if !same {
            self.added = added.map(|row| (row, now));
            self.falls = None;
        }
    }

    /// Nothing falls any more.
    pub fn stop(&mut self) {
        self.added = None;
        self.falls = None;
    }

    /// The subject of the commit on `row` while it falls. A hook can still have changed it.
    pub fn subject(&self, row: usize) -> Option<&SharedString> {
        let stone = self.falls.as_ref().filter(|stone| stone.row == row)?;
        Some(&stone.subject)
    }

    /// Where everything is in the frame at `now`. `own` gives the subject of the commit on a row
    /// if the user has just made it here.
    pub fn fall(
        &mut self,
        now: Instant,
        own: impl FnOnce(usize) -> Option<SharedString>,
    ) -> Option<Fall> {
        if let Some((row, came)) = self.added.take()
            && now - came < NEWS
            && let Some(subject) = own(row)
        {
            self.falls = Some(Stone {
                row,
                since: now,
                subject,
            });
        }
        let stone = self.falls.as_ref()?;
        let fall = Fall::after(stone.row, now - stone.since);
        if fall.is_none() {
            self.falls = None;
        }
        fall
    }
}

/// The newest of these Jobs that has started to change the repository.
pub fn newest_write<'j>(
    jobs: impl Iterator<Item = &'j Arc<JobSnapshot>>,
) -> Option<&'j Arc<JobSnapshot>> {
    let started =
        |job: &&Arc<JobSnapshot>| job.kind.is_local_write() && job.state != JobState::Queued;
    jobs.filter(started).last()
}

/// The subject of `commit`, if `job` puts it on top of HEAD. A Job that still runs doesn't say
/// which commit it makes, but nothing else can move HEAD to a child of what it was meanwhile, or
/// git would refuse the Job.
pub fn subject_if_made_by(job: &JobSnapshot, commit: &Oid) -> Option<SharedString> {
    let JobKind::Write(write) = &job.kind else {
        return None;
    };
    let LocalWrite::Commit(request) = write.plain() else {
        return None;
    };
    let made = || match job.undo()?.intent {
        Intent::Write(LocalWrite::Undo(UndoStep::Move { from, .. })) => from.at,
        _ => None,
    };
    let is_own = match &job.state {
        JobState::Running => true,
        JobState::Done(Ok(())) => made().as_ref() == Some(commit),
        _ => false,
    };
    let subject = request.message.trim_start().lines().next()?;
    (is_own && !request.amend).then(|| subject.trim_end().to_owned().into())
}

/// Whether both graphs have the same commits in the first `rows` rows, and in the one after them,
/// for a graph that ends there.
pub fn same(old: &Layout, new: &Layout, rows: usize) -> bool {
    let rows = rows + 1;
    old.len().min(rows) == new.len().min(rows)
        && (1..rows.min(new.len())).all(|row| old.id_bytes(row) == new.id_bytes(row))
}

/// The row of HEAD's commit in `new`, if that is a child of what HEAD was in `old`, and all that
/// is new in the first `rows` rows.
pub fn added(old: &Layout, new: &Layout, rows: usize) -> Option<usize> {
    let head = on_first_line(new, 1, NEAR)?;
    let parent = on_first_line(new, head + 1, PARENT);
    let before = on_first_line(old, 1, PARENT);
    if parent.map(|row| new.id_bytes(row)) != before.map(|row| old.id_bytes(row)) {
        return None;
    }
    let others = (1..rows.min(old.len())).all(|row| {
        let moved = row + usize::from(row >= head);
        moved < new.len() && new.id_bytes(moved) == old.id_bytes(row)
    });
    others.then_some(head)
}

/// The first of `rows` rows from `from` on whose commit is on the line that starts at the working
/// tree: HEAD's commit, or after that a first parent.
fn on_first_line(layout: &Layout, from: usize, rows: usize) -> Option<usize> {
    let lanes = layout.rows_capped(from..from + rows, 0);
    let at = lanes.iter().position(|row| row.color == FIRST_LINE_COLOR)?;
    Some(from + at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_graph::LayoutBuilder;

    /// The rows of a graph, each as its name and the names of its parents. The first is the working
    /// tree.
    fn graph(rows: &[&str]) -> Layout {
        let id = |name: char| [name as u8; 20];
        let mut builder = LayoutBuilder::new(20);
        for row in rows {
            let ids: Vec<[u8; 20]> = row.chars().map(id).collect();
            let parents: Vec<&[u8]> = ids[1..].iter().map(<[u8; 20]>::as_slice).collect();
            builder.push(&ids[0], &parents);
        }
        builder.finish()
    }

    #[test]
    fn one_commit_on_top_of_what_head_was_is_a_stone_and_nothing_else_is() {
        let old = graph(&["wb", "sb", "ba", "xa", "a"]);
        assert_eq!(
            added(&old, &graph(&["wc", "cb", "sb", "ba", "xa", "a"]), 5),
            Some(1)
        );
        assert_eq!(
            added(&old, &graph(&["wc", "sb", "cb", "ba", "xa", "a"]), 5),
            Some(2),
            "under a commit with a later date"
        );
        assert_eq!(
            added(&old, &graph(&["wc", "cbx", "sb", "ba", "xa", "a"]), 5),
            Some(1),
            "a merge"
        );
        let not = [
            ("the same graph", graph(&["wb", "sb", "ba", "xa", "a"])),
            ("an amend", graph(&["wc", "ca", "sb", "ba", "xa", "a"])),
            ("a switch", graph(&["wx", "sb", "ba", "xa", "a"])),
            (
                "two commits",
                graph(&["wd", "dc", "cb", "sb", "ba", "xa", "a"]),
            ),
            (
                "another branch's commit too",
                graph(&["wc", "cb", "sb", "yx", "ba", "xa", "a"]),
            ),
        ];
        for (what, new) in not {
            assert_eq!(added(&old, &new, 5), None, "{what}");
        }
        assert_eq!(
            added(&graph(&["w"]), &graph(&["wa", "a"]), 1),
            Some(1),
            "the first commit of a repository"
        );
    }

    #[test]
    fn the_stone_leaves_from_the_working_tree_and_lies_still_after_its_time() {
        let at = |ms| Fall::after(1, Duration::from_millis(ms));
        let first = at(0).unwrap();
        assert_eq!((first.room, first.drop, first.ring), (0., 0., None));
        let mut last = first;
        for ms in 1..420 {
            let fall = at(ms).unwrap();
            assert!(fall.drop >= last.drop && fall.room >= last.room);
            // Seen red: `FALLS` of 0.4, which lets the stone catch up with its parent.
            assert!(fall.drop <= fall.room, "above its parent after {ms} ms");
            last = fall;
        }
        assert_eq!((last.room, last.drop), (1., 1.));
        assert_eq!(at(420), None);
    }

    #[test]
    fn only_a_commit_made_here_falls_and_another_graph_ends_it() {
        let (old, new) = (graph(&["wb", "b"]), graph(&["wc", "cb", "b"]));
        let now = Instant::now();
        let mut stones = Stones::default();
        let comes = |stones: &mut Stones| {
            stones.graph_changed(added(&old, &new, 2), same(&old, &new, 2), now);
        };
        let own = |_| Some("Place a stone".into());
        comes(&mut stones);
        assert_eq!(stones.fall(now, |_| None), None, "made in a terminal");
        assert_eq!(stones.fall(now, own), None, "it had its frame");

        comes(&mut stones);
        assert!(stones.fall(now, own).is_some());
        assert_eq!(stones.subject(1), own(1).as_ref());
        let later = now + Duration::from_millis(100);
        // Read again after the Job, as every graph is.
        stones.graph_changed(None, same(&new, &new, 3), later);
        let fall = stones.fall(later, |_| None).unwrap();
        assert!(fall.drop > 0.5, "it goes on");
        stones.graph_changed(None, same(&new, &old, 3), later);
        assert_eq!(stones.fall(later, own), None);

        // The first commit of all. Seen red: `same` not looking past the rows of the old graph.
        let (none, first) = (graph(&["w"]), graph(&["wa", "a"]));
        stones.graph_changed(added(&none, &first, 1), same(&none, &first, 1), now);
        assert!(stones.fall(now, own).is_some());

        comes(&mut stones);
        assert_eq!(
            stones.fall(now + NEWS, own),
            None,
            "the graph wasn't on screen"
        );
    }
}
