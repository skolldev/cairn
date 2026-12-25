//! How things move: the few durations and the one curve that every view shares, so that Cairn moves
//! as one thing. `DESIGN.md` says what may move, and why.
//!
//! Nothing here holds anything up: what the user asked for is on screen in the first frame, and only
//! where it sits or how strong it is still settles. Nothing moves when the user wants less motion:
//! GPUI's `with_animation` sees to that by itself, and what is painted by hand asks
//! [`App::reduce_motion`].
//!
//! What happens once is timed from the event itself, which a view keeps, and never from when it was
//! first drawn: `with_animation` plays again whenever its element comes back.

use std::time::{Duration, Instant};

use gpui::{App, Div, IntoElement, RenderOnce, Styled, Window, px};

use crate::settings::{MotionChoice, Settings};

/// An answer to a press or to the pointer.
pub const QUICK: Duration = Duration::from_millis(120);
/// Something goes from one place to another: a selection, a row, a panel.
pub const SETTLE: Duration = Duration::from_millis(180);
/// A stone is put on the cairn: a commit lands. Nothing else that moves takes this long.
pub const PLACE: Duration = Duration::from_millis(420);
/// A trace of colour on what has just come fades. It moves nothing and hides nothing.
pub const TRACE: Duration = Duration::from_millis(500);

/// How far what appears rises, in logical pixels.
const RISE: f32 = 4.;
/// How strong it is in its first frame, which has to be read already.
const FIRST: f32 = 0.6;

/// Fast at first, and then it settles. Everything moves this way.
pub fn ease_out(part: f32) -> f32 {
    1. - (1. - part.clamp(0., 1.)).powi(4)
}

/// How far a change made at `since` has settled, from 0 to 1. Asks for the next frame until it has.
pub fn settled(since: Instant, lasts: Duration, window: &Window, cx: &App) -> f32 {
    let part = (cx.background_executor().now() - since).as_secs_f32() / lasts.as_secs_f32();
    if part >= 1. || cx.reduce_motion() {
        return 1.;
    }
    window.request_animation_frame();
    ease_out(part)
}

/// An element that something new brought: it gains the last of its strength, and rises the last few
/// pixels if it [`rises`]. It can be read in its first frame.
#[derive(IntoElement)]
pub struct Arriving {
    element: Div,
    since: Option<Instant>,
    lasts: Duration,
    rise: f32,
}

/// `element` as it came up at `since`. `None` if it was there from the start.
pub fn rises(element: Div, since: Option<Instant>) -> Arriving {
    Arriving {
        element,
        since,
        lasts: SETTLE,
        rise: RISE,
    }
}

/// The same, in its place.
pub fn appears(element: Div, since: Option<Instant>) -> Arriving {
    Arriving {
        element,
        since,
        lasts: QUICK,
        rise: 0.,
    }
}

impl RenderOnce for Arriving {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let since = self.since;
        let part = since.map_or(1., |since| settled(since, self.lasts, window, cx));
        if part < 1. {
            let strength = FIRST + (1. - FIRST) * part;
            self.element
                .top(px(self.rise * (1. - part)))
                .opacity(strength)
        } else {
            self.element
        }
    }
}

/// A number on its way to another, for what a view places or paints by hand. A new goal in the middle
/// of the way starts from where it is, so that quick changes never jump.
#[derive(Clone, Copy, Debug)]
pub struct Glide {
    from: f32,
    to: f32,
    since: Option<Instant>,
}

impl Glide {
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            since: None,
        }
    }

    pub fn goal(&self) -> f32 {
        self.to
    }

    /// Sets off to `to`, unless that is where it is going already.
    pub fn go(&mut self, to: f32, now: Instant) {
        if to != self.to {
            self.from = self.value(now);
            self.to = to;
            self.since = Some(now);
        }
    }

    /// Is at `to` at once.
    pub fn jump(&mut self, to: f32) {
        *self = Self::at(to);
    }

    pub fn value(&self, now: Instant) -> f32 {
        let part = self.since.map_or(1., |since| {
            (now - since).as_secs_f32() / SETTLE.as_secs_f32()
        });
        self.from + (self.to - self.from) * ease_out(part)
    }

    /// Whether it needs another frame after the one at `now`.
    pub fn moving(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| now - since < SETTLE)
    }
}

/// Moves as much as the settings and the OS ask for: before the first view draws, when the user
/// changes it, and when they come back to the window, because no OS tells GPUI of a change.
pub fn follow_settings(cx: &mut App) {
    let reduce = match Settings::get(cx).motion {
        MotionChoice::System => os_reduces_motion(),
        MotionChoice::Full => false,
        MotionChoice::Reduced => true,
    };
    cx.set_reduce_motion(reduce);
}

/// Not in a test, whose result the developer's own preference must not change.
#[cfg(all(target_os = "macos", not(test)))]
fn os_reduces_motion() -> bool {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    let Some(class) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    // SAFETY: both are documented AppKit calls without arguments, of these return types, and this
    // runs on the main thread, as everything with an `App` does.
    unsafe {
        let workspace: *mut AnyObject = msg_send![class, sharedWorkspace];
        if workspace.is_null() {
            return false;
        }
        let reduces: Bool = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
        reduces.as_bool()
    }
}

#[cfg(all(windows, not(test)))]
fn os_reduces_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut animates: i32 = 1;
    // SAFETY: this parameter writes one `BOOL`, which `animates` is, and keeps no pointer to it.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            std::ptr::from_mut(&mut animates).cast(),
            0,
        )
    };
    read != 0 && animates == 0
}

#[cfg(any(test, not(any(target_os = "macos", windows))))]
fn os_reduces_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_ends_exactly_at_its_goal_and_only_moves_towards_it() {
        let start = Instant::now();
        let mut glide = Glide::at(10.);
        assert!(!glide.moving(start));
        glide.go(110., start);
        let mut last = 10.;
        for ms in (0..180).step_by(10) {
            let now = start + Duration::from_millis(ms);
            assert!(glide.moving(now));
            assert!(glide.value(now) >= last);
            last = glide.value(now);
        }
        assert!(!glide.moving(start + SETTLE));
        assert_eq!(glide.value(start + SETTLE), 110.);
    }

    #[test]
    fn a_new_goal_on_the_way_starts_from_where_the_glide_is() {
        let start = Instant::now();
        let mut glide = Glide::at(0.);
        glide.go(100., start);
        let midway = start + Duration::from_millis(60);
        let there = glide.value(midway);
        assert!(there > 0. && there < 100.);
        glide.go(0., midway);
        // Seen red: `go` setting off from the old goal.
        assert_eq!(glide.value(midway), there);
    }
}
