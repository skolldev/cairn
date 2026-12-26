//! What moves on the dashboard. A pull request whose turn has changed goes to its new place, and
//! the rows between make room. The cursor's highlight slides from one row to the next. Nothing
//! else moves, and nothing at all while the user scrolls.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cairn_forge::PullId;

use super::order::Group;
use crate::motion::{Glide, TRACE};

/// Somebody who scrolled this short a time ago is still at it.
const AT_REST: Duration = Duration::from_millis(250);

/// What has a place of its own in the list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    Pull(PullId),
    Heading(Group),
}

/// Where each is in the whole list, and in which group.
pub type Places = HashMap<Spot, (Group, f32)>;

#[derive(Default)]
pub struct Moves {
    rows: HashMap<Spot, Glide>,
    /// The pull requests that have come to another group, and when.
    came: HashMap<Spot, Instant>,
    scrolled: Rc<Cell<Option<Instant>>>,
}

impl Moves {
    /// For the list to say when it is scrolled.
    pub fn scrolled(&self) -> Rc<Cell<Option<Instant>>> {
        self.scrolled.clone()
    }

    /// News has put the rows at `to`. They set off from `from` if somebody's turn has changed. What
    /// comes from far off comes in at the edge of `seen`, or it would only flash by.
    pub fn go(&mut self, from: &Places, to: &Places, seen: std::ops::Range<f32>, now: Instant) {
        let turned: Vec<&Spot> = (to.iter())
            .filter(|(id, (group, _))| from.get(id).is_some_and(|(was, _)| was != group))
            .map(|(id, _)| id)
            .collect();
        let scrolling = (self.scrolled.get()).is_some_and(|at| now - at < AT_REST);
        if turned.is_empty() || scrolling {
            // Those on the way were going to places that may be others' now.
            if from != to {
                self.rows.clear();
            }
            return;
        }
        let mut rows = HashMap::new();
        for (id, (_, top)) in to {
            let Some((_, was)) = from.get(id) else {
                continue;
            };
            let at = self.rows.get(id).map_or(*was, |glide| glide.value(now));
            if at != *top {
                let mut glide = Glide::at(at.clamp(seen.start, seen.end.max(seen.start)));
                glide.go(*top, now);
                rows.insert(id.clone(), glide);
            }
        }
        self.rows = rows;
        self.came
            .extend(turned.into_iter().map(|id| (id.clone(), now)));
    }

    pub fn stop(&mut self) {
        self.rows.clear();
        self.came.clear();
    }

    /// How far a row is from its place.
    pub fn away(&self, id: &Spot, now: Instant) -> f32 {
        let glide = self.rows.get(id);
        glide.map_or(0., |glide| glide.value(now) - glide.goal())
    }

    /// How much is left of the trace of colour on a row that has come from another group: 1 to 0.
    pub fn trace(&self, id: &Spot, now: Instant) -> f32 {
        self.came.get(id).map_or(0., |at| {
            1. - ((now - *at).as_secs_f32() / TRACE.as_secs_f32()).min(1.)
        })
    }

    /// Forgets what has come to rest. Whether anything still moves.
    pub fn moving(&mut self, now: Instant) -> bool {
        self.rows.retain(|_, glide| glide.moving(now));
        self.came.retain(|_, at| now - *at < TRACE);
        !self.rows.is_empty() || !self.came.is_empty()
    }
}

/// The highlight behind the row the cursor is on, by its place in the whole list.
#[derive(Clone, Default)]
pub struct Highlight(Rc<RefCell<Option<Glide>>>);

impl Highlight {
    /// The user has moved the cursor. One that is still on its way jumps, so that a key held down
    /// leaves nothing behind.
    pub fn go(&self, to: f32, now: Instant) {
        let mut at = self.0.borrow_mut();
        match at.as_mut() {
            Some(glide) if !glide.moving(now) => glide.go(to, now),
            _ => *at = Some(Glide::at(to)),
        }
    }

    /// The row under it has another place, or there is another row.
    pub fn stay(&self, to: Option<f32>) {
        *self.0.borrow_mut() = to.map(Glide::at);
    }

    /// Where it is, and whether it still moves.
    pub fn at(&self, now: Instant) -> Option<(f32, bool)> {
        let glide = (*self.0.borrow())?;
        Some((glide.value(now), glide.moving(now)))
    }
}

#[cfg(test)]
mod tests {
    use cairn_forge::{Located, Repository};

    use super::*;
    use crate::motion::SETTLE;

    fn id(number: u64) -> Spot {
        let Some(Located::On(repository)) = Repository::locate("https://github.com/a/b") else {
            unreachable!()
        };
        Spot::Pull(PullId { repository, number })
    }

    fn places(rows: &[(u64, Group, f32)]) -> Places {
        let rows = rows.iter();
        rows.map(|(number, group, top)| (id(*number), (*group, *top)))
            .collect()
    }

    #[test]
    fn rows_set_off_only_when_a_turn_has_changed() {
        let now = Instant::now();
        let before = places(&[(1, Group::Yours, 0.), (2, Group::Yours, 52.)]);
        let mut moves = Moves::default();
        // One came in above: everything is lower at once.
        let more = places(&[
            (3, Group::Yours, 0.),
            (1, Group::Yours, 52.),
            (2, Group::Yours, 104.),
        ]);
        moves.go(&before, &more, 0. ..600., now);
        assert_eq!(moves.away(&id(1), now), 0.);
        assert!(!moves.moving(now));

        let after = places(&[(2, Group::Yours, 0.), (1, Group::Others, 100.)]);
        moves.go(&before, &after, 0. ..600., now);
        assert_eq!(moves.away(&id(1), now), -100.);
        assert_eq!(moves.away(&id(2), now), 52.);
        assert_eq!(moves.trace(&id(1), now), 1.);
        assert_eq!(moves.trace(&id(2), now), 0., "it has only made room");
        assert_eq!(moves.away(&id(1), now + SETTLE), 0.);
        assert!(moves.moving(now + SETTLE), "the trace outlasts the way");
        assert!(!moves.moving(now + TRACE));
    }

    #[test]
    fn nothing_starts_to_move_while_the_user_scrolls() {
        let now = Instant::now();
        let before = places(&[(1, Group::Yours, 0.)]);
        let after = places(&[(1, Group::Others, 100.)]);
        let mut moves = Moves::default();
        moves.scrolled().set(Some(now));
        moves.go(&before, &after, 0. ..600., now + Duration::from_millis(50));
        assert!(!moves.moving(now + Duration::from_millis(50)));
        // The control: a moment later it does.
        let later = now + Duration::from_secs(1);
        moves.go(&before, &after, 0. ..600., later);
        assert!(moves.moving(later));
    }
}
