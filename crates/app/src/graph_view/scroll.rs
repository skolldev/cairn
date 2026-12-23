//! Where the graph is scrolled to.
//!
//! GPUI's own lists keep that as an `f32` of pixels, which past row 700,000 only moves in steps
//! of 2 px and past row 1,400,000 in steps of 4. So the graph keeps it as an `f64`, and hands
//! GPUI nothing larger than a distance inside the viewport.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{Bounds, Pixels, Point, Size, point, px, size};
use gpui_component::scroll::ScrollbarHandle;

/// Every row is this high, in logical pixels.
pub const ROW: f32 = 26.;

/// How fast a turn of the mouse wheel glides to where it goes: the time in which the distance
/// left falls to a third.
const GLIDE: Duration = Duration::from_millis(28);

/// Cheap to clone: the scrollbar holds the same one the view does.
#[derive(Clone, Default)]
pub struct Scroll(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    /// How far the top of the viewport is below the top of row 0.
    top: f64,
    /// Where a glide under way ends, and when it last moved.
    glide: Option<(f64, Instant)>,
    /// The last move went down.
    down: bool,
    rows: usize,
    viewport: Bounds<Pixels>,
}

impl State {
    fn height(&self) -> f64 {
        f64::from(f32::from(self.viewport.size.height))
    }

    fn max(&self) -> f64 {
        (self.rows as f64 * f64::from(ROW) - self.height()).max(0.)
    }

    fn go(&mut self, top: f64) {
        let top = top.clamp(0., self.max());
        if top != self.top {
            self.down = top > self.top;
            self.top = top;
        }
    }
}

impl Scroll {
    pub fn set_rows(&self, rows: usize) {
        let mut state = self.0.borrow_mut();
        state.rows = rows;
        let top = state.top;
        state.top = top.clamp(0., state.max());
    }

    pub fn set_viewport(&self, viewport: Bounds<Pixels>) {
        let mut state = self.0.borrow_mut();
        state.viewport = viewport;
        let top = state.top;
        state.top = top.clamp(0., state.max());
    }

    pub fn viewport(&self) -> Bounds<Pixels> {
        self.0.borrow().viewport
    }

    pub fn top(&self) -> f64 {
        self.0.borrow().top
    }

    pub fn is_at_top(&self) -> bool {
        self.top() == 0.
    }

    /// Whether the last move went down the list.
    pub fn went_down(&self) -> bool {
        self.0.borrow().down
    }

    /// Goes there at once, ending any glide.
    pub fn set_top(&self, top: f64) {
        let mut state = self.0.borrow_mut();
        state.glide = None;
        state.go(top);
    }

    pub fn by(&self, distance: f64) {
        self.set_top(self.top() + distance);
    }

    /// Glides this much further than where a glide under way would end.
    pub fn glide_by(&self, distance: f64, now: Instant) {
        let mut state = self.0.borrow_mut();
        let (from, since) = state.glide.unwrap_or((state.top, now));
        let to = (from + distance).clamp(0., state.max());
        state.glide = Some((to, since));
    }

    /// Moves a glide on to `now`, and returns whether it goes on after that.
    pub fn advance(&self, now: Instant) -> bool {
        let mut state = self.0.borrow_mut();
        let Some((to, since)) = state.glide else {
            return false;
        };
        // The frame that starts a glide moves it too, by about what one frame does.
        let passed = (now - since).max(Duration::from_millis(8));
        let to = to.clamp(0., state.max());
        let left = (to - state.top) * (-passed.as_secs_f64() / GLIDE.as_secs_f64()).exp();
        if left.abs() < 0.5 {
            state.glide = None;
            state.go(to);
            return false;
        }
        state.glide = Some((to, now));
        state.go(to - left);
        true
    }

    /// The rows with any part in the viewport.
    pub fn visible(&self) -> Range<usize> {
        let state = self.0.borrow();
        let row = f64::from(ROW);
        let first = (state.top / row).floor() as usize;
        let last = ((state.top + state.height()) / row).ceil() as usize;
        first.min(state.rows)..last.min(state.rows)
    }

    /// The top of `row`, down from the top of the viewport.
    pub fn row_top(&self, row: usize) -> f32 {
        (row as f64 * f64::from(ROW) - self.top()) as f32
    }

    /// The row this far down from the top of the viewport.
    pub fn row_at(&self, y: Pixels) -> Option<usize> {
        let state = self.0.borrow();
        let y = f64::from(f32::from(y));
        if y < 0. || y >= state.height() {
            return None;
        }
        let row = ((state.top + y) / f64::from(ROW)) as usize;
        (row < state.rows).then_some(row)
    }

    /// How many whole rows fit.
    pub fn page(&self) -> usize {
        ((self.0.borrow().height() / f64::from(ROW)) as usize).max(1)
    }

    /// Whether all of `row` is in the viewport.
    pub fn shows(&self, row: usize) -> bool {
        let top = f64::from(self.row_top(row));
        top >= -0.5 && top + f64::from(ROW) <= self.0.borrow().height() + 0.5
    }

    /// Moves no more than it takes to show `row`, or puts it in the middle when it is more than
    /// a page away.
    pub fn reveal(&self, row: usize) {
        let height = self.0.borrow().height();
        // Before the first frame nobody knows how high the viewport is.
        if self.shows(row) || height == 0. {
            return;
        }
        let row_height = f64::from(ROW);
        let top = row as f64 * row_height;
        let now = self.top();
        if top < now - height || top > now + 2. * height {
            self.center(row);
        } else if top < now {
            self.set_top(top);
        } else {
            self.set_top(top + row_height - height);
        }
    }

    pub fn center(&self, row: usize) {
        let height = self.0.borrow().height();
        self.set_top((row as f64 + 0.5) * f64::from(ROW) - height / 2.);
    }
}

/// The scrollbar works in `f32`, which is far finer than the rows one pixel of it stands for.
impl ScrollbarHandle for Scroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.viewport()
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.), px(-self.top() as f32))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let top = -f64::from(f32::from(offset.y));
        let max = self.0.borrow().max();
        // An `f32` can fall short of the last pixels of a long list.
        self.set_top(if max - top < 4. { max } else { top });
    }

    fn content_size(&self) -> Size<Pixels> {
        let state = self.0.borrow();
        size(
            state.viewport.size.width,
            px((state.rows as f64 * f64::from(ROW)) as f32),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: usize = 1_500_000;

    /// A viewport 800 px high over this many rows.
    fn over(rows: usize) -> Scroll {
        let scroll = Scroll::default();
        scroll.set_viewport(Bounds::new(point(px(0.), px(0.)), size(px(600.), px(800.))));
        scroll.set_rows(rows);
        scroll
    }

    #[test]
    fn a_pixel_moves_the_end_of_a_long_history_by_a_pixel() {
        let scroll = over(LINUX);
        scroll.reveal(LINUX - 1);
        assert_eq!(scroll.visible().end, LINUX);
        assert_eq!(
            scroll.row_top(LINUX - 1),
            800. - ROW,
            "the last row ends the viewport"
        );
        // An `f32` offset can't hold this: it would stay where it is or jump 4 px.
        scroll.by(-1.);
        assert_eq!(scroll.row_top(LINUX - 1), 801. - ROW);
        assert_eq!(scroll.row_at(px(799.)), Some(LINUX - 1));
        assert_eq!(scroll.row_at(px(774.)), Some(LINUX - 2));
    }

    #[test]
    fn dragging_the_scrollbar_to_its_end_shows_the_last_row() {
        let scroll = over(LINUX);
        let end = scroll.content_size().height - px(800.);
        scroll.set_offset(point(px(0.), -end));
        assert!(scroll.shows(LINUX - 1));
    }

    #[test]
    fn revealing_a_row_moves_as_little_as_it_can() {
        let scroll = over(1000);
        scroll.reveal(10);
        assert_eq!(scroll.top(), 0., "it is in view already");
        scroll.reveal(31);
        assert_eq!(scroll.row_top(31), 800. - ROW);
        scroll.reveal(0);
        assert_eq!(scroll.top(), 0.);
        scroll.reveal(500);
        assert_eq!(
            scroll.row_top(500),
            400. - ROW / 2.,
            "far away goes to the middle"
        );
    }

    #[test]
    fn a_list_shorter_than_the_viewport_stays_at_its_top() {
        let scroll = over(3);
        scroll.by(500.);
        assert_eq!(scroll.top(), 0.);
        assert_eq!(scroll.visible(), 0..3);
        assert_eq!(scroll.row_at(px(79.)), None, "below the last row");
    }

    #[test]
    fn turns_of_the_wheel_add_up_and_the_glide_ends_exactly_there() {
        let scroll = over(1000);
        let mut now = Instant::now();
        scroll.glide_by(78., now);
        scroll.glide_by(78., now);
        let mut last = 0.;
        while scroll.advance(now) {
            assert!(scroll.top() > last, "it only moves on");
            last = scroll.top();
            now += Duration::from_millis(8);
        }
        assert_eq!(scroll.top(), 156.);
    }
}
