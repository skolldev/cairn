//! How wide the lanes' column is: as wide as the rows on screen need, up to a limit the user can
//! drag.

use std::time::Instant;

use super::lanes::{PITCH, width};

/// The time in which the way left to a new width falls to a third, in seconds.
const EASE: f32 = 0.045;

/// What decides how far the lanes are scrolled.
#[derive(Clone, Copy, Default)]
enum Follows {
    #[default]
    Nothing,
    /// The user scrolled sideways, and that stays until they select something.
    User,
    /// This column stays in view.
    Column(usize),
    /// This one is the first in view.
    From(usize),
}

#[derive(Clone, Copy, Default)]
pub struct LanesColumn {
    /// The width shown, and when it was. `None` before the first frame.
    shown: Option<(f32, Instant)>,
    /// What the user dragged the limit to.
    limit: Option<f32>,
    /// How far the lanes are scrolled to the right.
    pan: f32,
    follows: Follows,
    /// How far they can be scrolled.
    reach: f32,
}

impl LanesColumn {
    /// With the limit the user dragged it to before.
    pub fn limited_to(limit: Option<f32>) -> Self {
        Self {
            limit,
            ..Self::default()
        }
    }

    /// The user's limit stays with them.
    pub fn for_another_repository(self) -> Self {
        Self {
            limit: self.limit,
            ..Self::default()
        }
    }

    /// The widest the lanes get in a view this wide.
    pub fn limit(&self, view: f32) -> f32 {
        let most = match self.limit {
            // Dragged, they can take all but a few words of the subject.
            Some(limit) => limit.min(view - 160.),
            None => width(14).min(view * 0.25),
        };
        most.max(width(2))
    }

    pub fn set_limit(&mut self, limit: Option<f32>) {
        self.limit = limit;
    }

    /// The width to show now, on the way to what `columns` need, and whether it is still on its
    /// way. It eases over, so that the text beside it doesn't jump while the user scrolls.
    pub fn follow(&mut self, columns: usize, view: f32, now: Instant, ease: bool) -> (f32, bool) {
        let wanted = width(columns);
        let target = wanted.min(self.limit(view));
        let shown = match self.shown {
            Some((shown, at)) if ease && (target - shown).abs() > 0.5 => {
                let passed = (now - at).as_secs_f32().clamp(0.004, 0.1);
                target + (shown - target) * (-passed / EASE).exp()
            }
            _ => target,
        };
        let passed = self.shown.map(|(_, at)| (now - at).as_secs_f32());
        self.shown = Some((shown, now));
        self.reach = (wanted - target).max(0.);
        self.pan = self.pan.clamp(0., self.reach);
        let goal = self.goal(target);
        let passed = passed.filter(|_| ease && (goal - self.pan).abs() > 0.5);
        self.pan = match passed {
            Some(passed) => goal + (self.pan - goal) * (-passed.clamp(0.004, 0.1) / EASE).exp(),
            None => goal,
        };
        let moving = (target - shown).abs() > 0.5 || (goal - self.pan).abs() > 0.5;
        (shown, moving)
    }

    /// Where to scroll to: as little to the right as shows the column to follow, with a few
    /// columns around it.
    fn goal(&self, shown: f32) -> f32 {
        let column = match self.follows {
            Follows::Nothing | Follows::User => return self.pan,
            Follows::From(0) => return 0.,
            Follows::From(first) => return (width(first) - 2. * PITCH).clamp(0., self.reach),
            Follows::Column(column) => column,
        };
        let around = 2.5 * PITCH;
        let (left, right) = (width(column) - PITCH, width(column + 1));
        let (least, most) = (right + around - shown, (left - around).max(0.));
        let goal = if right <= shown - PITCH {
            0.
        } else if least <= most {
            self.pan.clamp(least, most)
        } else {
            // Too narrow for anything around it.
            (left + right - shown) / 2.
        };
        goal.clamp(0., self.reach)
    }

    /// Whether the user scrolled the lanes to where they are.
    pub fn is_users(&self) -> bool {
        matches!(self.follows, Follows::User)
    }

    pub fn show_column(&mut self, column: usize) {
        self.follows = Follows::Column(column);
    }

    /// Scrolls to where most of the commits on screen are, whose columns `nodes` are, unless
    /// the user scrolled the lanes themselves or `nodes` are in view about as well as can be.
    pub fn settle(&mut self, nodes: &[usize]) {
        if matches!(self.follows, Follows::User) || nodes.is_empty() {
            return;
        }
        // The first and the last one in view are at the edges, where a node is out of place.
        let fit = (self.shown() / PITCH) as usize;
        let fit = fit.saturating_sub(3).max(1);
        let from = |first: usize| {
            let seen = |node: &&usize| (first..first + fit).contains(*node);
            nodes.iter().filter(seen).count()
        };
        let best = nodes.iter().copied().max_by_key(|&first| {
            // Further left is nearer to where the user's own branch is.
            (from(first), std::cmp::Reverse(first))
        });
        let best = best.unwrap_or_default();
        let good = |first: usize| from(first) * 3 >= from(best) * 2;
        self.follows = if good(self.first_column() + usize::from(self.pan > 0.)) {
            Follows::Nothing
        } else if good(0) {
            Follows::From(0)
        } else {
            Follows::From(best)
        };
    }

    /// How far the lanes can be scrolled to the right.
    pub fn reach(&self) -> f32 {
        self.reach
    }

    /// The width the last frame showed.
    pub fn shown(&self) -> f32 {
        self.shown.map_or(0., |(shown, _)| shown)
    }

    pub fn pan(&self) -> f32 {
        self.pan
    }

    /// Scrolls the lanes sideways, as far as [`follow`](Self::follow) then allows.
    pub fn pan_by(&mut self, distance: f32) {
        if distance != 0. {
            self.follows = Follows::User;
            self.pan += distance;
        }
    }

    /// The column that is leftmost in view.
    pub fn first_column(&self) -> usize {
        (self.pan / PITCH) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_column_follows_the_lanes_up_to_the_limit() {
        let mut column = LanesColumn::default();
        let now = Instant::now();
        assert_eq!(column.follow(3, 1000., now, true), (width(3), false));
        let (shown, moving) = column.follow(6, 1000., now + Duration::from_millis(8), true);
        assert!(moving && shown > width(3) && shown < width(6));
        assert_eq!(column.follow(6, 1000., now, false), (width(6), false));
        let (shown, _) = column.follow(800, 1000., now, false);
        assert_eq!(shown, width(14));
        let (shown, _) = column.follow(800, 300., now, false);
        assert_eq!(shown, 75., "a narrow view leaves the subject its room");
    }

    #[test]
    fn a_dragged_limit_leaves_some_of_the_subject() {
        let mut column = LanesColumn::default();
        column.set_limit(Some(5000.));
        assert_eq!(column.limit(1000.), 840.);
        column.set_limit(Some(1.));
        assert_eq!(column.limit(1000.), width(2));
    }

    #[test]
    fn lanes_scroll_sideways_only_as_far_as_there_are_any() {
        let mut column = LanesColumn::default();
        let now = Instant::now();
        column.pan_by(1e6);
        column.follow(20, 1000., now, false);
        assert_eq!(column.pan(), width(20) - width(14));
        column.follow(3, 1000., now, false);
        assert_eq!(column.pan(), 0.);
    }

    #[test]
    fn a_column_past_the_limit_is_scrolled_into_view_and_one_before_it_back() {
        let mut column = LanesColumn::default();
        let now = Instant::now();
        let in_view = |column: &LanesColumn, at: usize| {
            let (left, right) = (width(at) - column.pan(), width(at + 1) - column.pan());
            left >= 0. && right <= column.shown()
        };
        for at in [300, 290, 305, 2, 799] {
            column.show_column(at);
            column.follow(800, 1000., now, false);
            assert!(in_view(&column, at), "column {at} at {}", column.pan());
        }
        let before = column.pan();
        column.show_column(797);
        column.follow(800, 1000., now, false);
        assert_eq!(column.pan(), before, "it was in view");
        column.show_column(5);
        column.follow(800, 1000., now, false);
        assert_eq!(column.pan(), 0.);
        // Where the commits on screen are, once nothing else says where to look.
        column.settle(&[2, 300, 301, 302, 302, 305, 640]);
        column.follow(800, 1000., now, false);
        assert!((300..=305).all(|at| in_view(&column, at)));
        let before = column.pan();
        column.settle(&[300, 303, 304, 309]);
        column.follow(800, 1000., now, false);
        assert_eq!(column.pan(), before, "most are in view already");
        column.settle(&[0, 1, 2, 200, 201, 202]);
        column.follow(800, 1000., now, false);
        assert_eq!(column.pan(), 0., "the left edge is as good as elsewhere");
        column.pan_by(50.);
        column.settle(&[300, 303, 304, 309]);
        column.follow(800, 1000., now, false);
        assert_eq!(column.pan(), 50., "the user looked for this");
        // As narrow as it gets.
        for at in 0..9 {
            column.show_column(at);
            column.follow(9, 100., now, false);
            assert!(in_view(&column, at), "column {at} at {}", column.pan());
        }
    }
}
