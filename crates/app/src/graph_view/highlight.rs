//! Where the highlight of the selected row is: on its row, or on the short way there from the one
//! selected before.

use std::time::{Duration, Instant};

use super::scroll::Scroll;
use crate::motion::{Glide, SETTLE};

/// A selection drawn later than this after it changed was made while the graph wasn't on screen.
const NEWS: Duration = Duration::from_millis(100);
/// The frame that starts a glide moves it too, by about what one frame does.
const FRAME: Duration = Duration::from_millis(8);

pub struct Highlight {
    row: Option<usize>,
    /// One row was selected in the last frame, not two to compare.
    alone: bool,
    /// Where the last frame was scrolled to.
    top: f64,
    /// How many rows below `row` it is. Counted from the row, so that it scrolls with the list.
    away: Glide,
    changed: Option<Instant>,
    /// The selection changed again before the highlight could settle.
    hurries: bool,
}

impl Default for Highlight {
    fn default() -> Self {
        Self {
            row: None,
            alone: false,
            top: 0.,
            away: Glide::at(0.),
            changed: None,
            hurries: false,
        }
    }
}

impl Highlight {
    /// Something else was selected.
    pub fn selection_changed(&mut self, now: Instant) {
        self.hurries = self.changed.is_some_and(|last| now - last < SETTLE);
        self.changed = Some(now);
    }

    /// The selected commit is on another row in a new graph. It hasn't moved, so nor does this.
    pub fn forget(&mut self) {
        self.row = None;
    }

    /// How many rows below `row`, the selected one, the highlight is in the frame at `now`, and
    /// whether it goes on after that. `alone` says that no other row is compared with it.
    pub fn follow(
        &mut self,
        row: Option<usize>,
        alone: bool,
        scroll: &Scroll,
        now: Instant,
        ease: bool,
    ) -> (f32, bool) {
        if row != self.row || !ease {
            let is_news = self.changed.is_some_and(|at| now - at < NEWS) && !self.hurries;
            let glides = ease && is_news && alone && self.alone && scroll.top() == self.top;
            let way = match (self.row, row) {
                (Some(from), Some(to)) if glides && scroll.shows(from) && scroll.shows(to) => {
                    from as f32 - to as f32
                }
                _ => 0.,
            };
            self.away.jump(way);
            self.away.go(0., now.checked_sub(FRAME).unwrap_or(now));
        }
        self.row = row;
        self.alone = alone;
        self.top = scroll.top();
        (self.away.value(now), self.away.moving(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Bounds, point, px, size};

    struct Fixture {
        highlight: Highlight,
        scroll: Scroll,
        now: Instant,
    }

    impl Fixture {
        /// 20 rows in view of a thousand, and the highlight on row 5.
        fn new() -> Self {
            let scroll = Scroll::default();
            scroll.set_viewport(Bounds::new(point(px(0.), px(0.)), size(px(600.), px(520.))));
            scroll.set_rows(1000);
            let mut fixture = Self {
                highlight: Highlight::default(),
                scroll,
                now: Instant::now(),
            };
            assert_eq!(fixture.select(5), 0., "there was none to come from");
            fixture.wait(1000);
            fixture
        }

        fn wait(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
        }

        fn draw(&mut self, row: usize) -> f32 {
            let (scroll, now) = (&self.scroll, self.now);
            self.highlight.follow(Some(row), true, scroll, now, true).0
        }

        /// Selects `row`, and returns how far away the highlight is in the next frame.
        fn select(&mut self, row: usize) -> f32 {
            self.highlight.selection_changed(self.now);
            self.draw(row)
        }
    }

    #[test]
    fn it_glides_to_a_row_in_view_and_stays_with_it_while_the_list_scrolls() {
        let mut f = Fixture::new();
        let away = f.select(7);
        assert!(away < 0. && away > -2., "on its way from two rows above");
        f.wait(40);
        f.scroll.by(100.);
        let later = f.draw(7);
        assert!(later < 0. && later > away);
        f.wait(180);
        assert_eq!(f.draw(7), 0.);
    }

    #[test]
    fn it_jumps_where_a_glide_would_lag_or_lead_from_nowhere() {
        let mut f = Fixture::new();
        // A held arrow key: only the first step has time to settle.
        assert_ne!(f.select(6), 0.);
        for row in 7..12 {
            f.wait(33);
            // Seen red: `hurries` set only while a glide is under way, so that every other one
            // glides.
            assert_eq!(f.select(row), 0.);
        }
        f.wait(1000);
        assert_eq!(f.select(400), 0., "out of view");
        f.scroll.center(400);
        f.draw(400);
        f.wait(1000);
        f.scroll.by(26.);
        assert_eq!(f.select(401), 0., "the list scrolled to it");

        f.wait(1000);
        let (scroll, now) = (f.scroll.clone(), f.now);
        f.highlight.selection_changed(now);
        let compared = f.highlight.follow(Some(402), false, &scroll, now, true);
        assert_eq!(compared, (0., false), "two rows are compared");
        f.wait(1000);
        assert_eq!(f.select(403), 0., "and then one of them is selected");

        f.wait(1000);
        f.highlight.selection_changed(f.now);
        f.wait(100);
        assert_eq!(f.draw(404), 0., "the graph wasn't on screen");

        f.wait(1000);
        f.highlight.selection_changed(f.now);
        let less = f.highlight.follow(Some(405), true, &f.scroll, f.now, false);
        assert_eq!(less, (0., false), "with less motion");
    }
}
