//! The signs a Job gives of itself, wherever it shows: what moves while git runs, and how what is
//! new comes to rest. An idle window draws no frame for any of them.
//!
//! What runs for as long as a Job does is a [`TimedTransformation`]: the picture is painted once,
//! and GPUI moves it in the scene it already has, so that a long fetch redraws nothing. What happens
//! once is timed from the event itself (see `motion::settled`), so that coming back to a tab replays
//! nothing.

use std::time::{Duration, Instant};

use gpui::{
    App, Easing, Hsla, IntoElement, Pixels, RenderOnce, Styled, Svg, TimedTransformation,
    Transformation, Window, percentage, size, svg,
};

use crate::icons::IconName;
use crate::motion::{QUICK, SETTLE, ease_out, settled};

/// How long a whole turn takes.
const TURN: Duration = Duration::from_millis(1000);

/// More frames than this show nothing more of something so small.
const FRAMES: f32 = 60.;

/// git is running: a ring that turns. Without motion it stands still, and the words beside it say
/// the same.
pub fn running(across: impl Into<Pixels>, color: Hsla) -> Svg {
    picture(IconName::LoaderCircle, across, color)
        .with_timed_transformation(turning_from(Transformation::default()))
}

pub fn picture(icon: IconName, across: impl Into<Pixels>, color: Hsla) -> Svg {
    svg()
        .path(icon.path())
        .flex_none()
        .size(across.into())
        .text_color(color)
}

/// `start`, and round from there at a steady rate.
pub fn turning_from(start: Transformation) -> TimedTransformation {
    TimedTransformation::rotation(TURN, start).with_max_fps(FRAMES)
}

/// Again and again from `far`, where it is faint, to its place.
pub fn arriving_from(far: Transformation) -> TimedTransformation {
    TimedTransformation::new(TURN)
        .from(far.with_alpha(0.3))
        .to(Transformation::default())
        .with_easing(Easing::EaseInOut)
        .alternate()
        .with_max_fps(FRAMES)
}

/// The icon of how something ended, which grows the last bit into its place.
#[derive(IntoElement)]
pub struct Landing {
    pub icon: IconName,
    pub across: Pixels,
    pub color: Hsla,
    pub at: Instant,
}

impl RenderOnce for Landing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let part = settled(self.at, QUICK, window, cx);
        let across = 0.6 + 0.4 * part;
        picture(self.icon, self.across, self.color)
            .with_transformation(Transformation::scale(size(across, across)).with_alpha(part))
    }
}

/// The turning of an icon that looks the same after half a turn, by how much of a whole one it has
/// made. It stops with the Job, and comes to rest looking as it did before.
#[derive(Clone, Copy, Debug)]
pub struct Turn {
    since: Instant,
    stopped: Option<Instant>,
}

impl Turn {
    pub fn start(now: Instant) -> Self {
        Self {
            since: now,
            stopped: None,
        }
    }

    pub fn stop(&mut self, now: Instant) {
        self.stopped.get_or_insert(now);
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some()
    }

    /// Where it is, in whole turns since it began.
    pub fn made(&self, now: Instant) -> f32 {
        let steadily = |until: Instant| (until - self.since).as_secs_f32() / TURN.as_secs_f32();
        let Some(stopped) = self.stopped else {
            return steadily(now);
        };
        let from = steadily(stopped);
        let rest = (from * 2.).ceil() / 2.;
        let part = (now - stopped).as_secs_f32() / SETTLE.as_secs_f32();
        from + (rest - from) * ease_out(part)
    }

    /// Whether it still moves after the frame at `now`.
    pub fn moving(&self, now: Instant) -> bool {
        self.stopped.is_none_or(|stopped| now - stopped < SETTLE)
    }

    /// `turns` as a transformation, which wants less than one.
    pub fn by(turns: f32) -> Transformation {
        Transformation::rotate(percentage(turns.rem_euclid(1.).min(1.)))
    }
}

/// A steady animation that never moves anything itself: it only tells an element how far the
/// app's clock, which every [`TimedTransformation`] keeps to, is through a turn.
pub fn clock() -> gpui::Animation {
    // As rarely as it lets us, for each of its frames would redraw the window.
    gpui::Animation::new(TURN).repeat_synced().with_max_fps(0.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_that_stops_goes_on_to_the_next_half_and_rests_there() {
        let start = Instant::now();
        let mut turn = Turn::start(start);
        let stop = start + Duration::from_millis(600);
        assert!((turn.made(stop) - 0.6).abs() < 1e-5);
        assert!(turn.moving(stop));
        turn.stop(stop);
        // It sets off from where it is: seen red with a turn that rests at once.
        assert!((turn.made(stop) - 0.6).abs() < 1e-5);
        let mut last = turn.made(stop);
        for ms in (0..180).step_by(10) {
            let now = stop + Duration::from_millis(ms);
            assert!(turn.moving(now) && turn.made(now) >= last);
            last = turn.made(now);
        }
        let end = stop + SETTLE;
        assert!(!turn.moving(end));
        assert_eq!(turn.made(end), 1.);
        // A second end of the same Job is no news.
        turn.stop(end);
        assert_eq!(turn.made(end), 1.);
    }
}
