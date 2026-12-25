//! The active tab's shape: a tab of the same stone as what lies under the strip. It is painted
//! behind the names, so that it can slide from one to the next while they stay where they are.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    BorderStyle, Bounds, Corners, Edges, IntoElement, Pixels, Styled, bounds, canvas, fill, point,
    px, quad, size,
};

use crate::motion::Glide;
use crate::quit::TabId;
use crate::theme::ActivePalette;

const RADIUS: f32 = 6.;

#[derive(Default)]
pub struct Highlight {
    /// Where the active tab was laid out in this frame.
    active: Rc<Cell<Option<Bounds<Pixels>>>>,
    at: Rc<RefCell<Option<Slide>>>,
}

/// Where the highlight is between two tabs.
#[derive(Clone, Copy, Debug)]
struct Slide {
    tab: TabId,
    left: Glide,
    width: Glide,
}

impl Slide {
    fn on(tab: TabId, left: f32, width: f32) -> Self {
        Self {
            tab,
            left: Glide::at(left),
            width: Glide::at(width),
        }
    }

    /// Follows the active tab. It slides to another tab, unless it is still on its way to the one
    /// before, as when the keys are held down. A tab that only moves, as when one beside it
    /// closes, takes it along.
    fn follow(self, tab: TabId, left: f32, width: f32, now: Instant) -> Self {
        if self.tab == tab {
            if self.left.goal() == left && self.width.goal() == width {
                return self;
            }
            return Self::on(tab, left, width);
        }
        if self.left.moving(now) {
            return Self::on(tab, left, width);
        }
        let mut next = Self { tab, ..self };
        next.left.go(left, now);
        next.width.go(width, now);
        next
    }
}

impl Highlight {
    /// For the active tab, which it measures.
    pub fn measure(&self) -> impl IntoElement + use<> {
        let active = self.active.clone();
        canvas(
            move |bounds, _, _| active.set(Some(bounds)),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// For the strip, before its tabs: the line under it, which the highlight on `tab` breaks.
    pub fn paint(&self, tab: TabId) -> impl IntoElement + use<> {
        let (active, at) = (self.active.clone(), self.at.clone());
        canvas(
            |_, _, _| {},
            move |strip, (), window, cx| {
                let palette = cx.palette().clone();
                let line = bounds(
                    point(strip.left(), strip.bottom() - px(1.)),
                    size(strip.size.width, px(1.)),
                );
                window.paint_quad(fill(line, palette.border));
                let Some(goal) = active.take() else {
                    return;
                };
                let now: Instant = cx.background_executor().now();
                let (left, width) = (
                    f32::from(goal.left() - strip.left()),
                    f32::from(goal.size.width),
                );
                let slide = match *at.borrow() {
                    Some(slide) if !cx.reduce_motion() => slide.follow(tab, left, width, now),
                    _ => Slide::on(tab, left, width),
                };
                *at.borrow_mut() = Some(slide);
                if slide.left.moving(now) {
                    window.request_animation_frame();
                }
                let shape = bounds(
                    point(strip.left() + px(slide.left.value(now)), goal.top()),
                    size(px(slide.width.value(now)), strip.bottom() - goal.top()),
                );
                let edge = Edges {
                    bottom: px(0.),
                    ..Edges::all(px(1.))
                };
                let round = Corners {
                    top_left: px(RADIUS),
                    top_right: px(RADIUS),
                    ..Corners::default()
                };
                window.paint_quad(quad(
                    shape,
                    round,
                    palette.panel,
                    edge,
                    palette.border,
                    BorderStyle::default(),
                ));
            },
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::motion::SETTLE;

    const A: TabId = TabId(1);
    const B: TabId = TabId(2);

    #[test]
    fn the_highlight_slides_to_another_tab_and_goes_along_with_its_own() {
        let start = Instant::now();
        let on_a = Slide::on(A, 0., 120.);
        let to_b = on_a.follow(B, 120., 200., start);
        assert_eq!(to_b.left.value(start), 0.);
        assert!(to_b.left.moving(start));
        // The frames on the way have the same goal, and don't start again.
        let midway = start + Duration::from_millis(60);
        let there = to_b.follow(B, 120., 200., midway);
        assert!(there.left.value(midway) > 0. && there.left.value(midway) < 120.);
        assert_eq!(there.left.value(start + SETTLE), 120.);
        assert_eq!(there.width.value(start + SETTLE), 200.);

        // Seen red: a resized window that leaves the highlight sliding after its tab.
        let later = start + SETTLE;
        let moved = there.follow(B, 60., 200., later);
        assert!(!moved.left.moving(later));
        assert_eq!(moved.left.value(later), 60.);
    }

    #[test]
    fn keys_held_down_leave_no_highlight_behind() {
        let start = Instant::now();
        let to_b = Slide::on(A, 0., 120.).follow(B, 120., 120., start);
        let soon = start + Duration::from_millis(60);
        // Seen red: a new tab that is always slid to.
        let back = to_b.follow(A, 0., 120., soon);
        assert!(!back.left.moving(soon));
        assert_eq!(back.left.value(soon), 0.);
    }
}
