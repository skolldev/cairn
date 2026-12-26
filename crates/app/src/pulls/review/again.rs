//! While somebody looks at a pull request, how it stands is read again every so often.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_forge::{Details, Merging, Problem, PullState};
use gpui::{Context, Task};

use super::Review;
use crate::pulls::EVERY;
use crate::when;

/// How often a pull request that has news soon is read again, such as one whose checks run.
const SOON: Duration = Duration::from_secs(20);
/// The same after it had none a few times.
const LATER: Duration = Duration::from_secs(60);

/// How often the open pull request is read again.
pub(super) struct AskedAgain {
    last: Instant,
    /// What was known then.
    knew: Option<Arc<Details>>,
    every: Duration,
}

impl AskedAgain {
    /// It was asked for just now.
    pub fn new(now: Instant) -> Self {
        Self {
            last: now,
            knew: None,
            every: SOON,
        }
    }
}

impl Review {
    /// While the page is open, how the pull request stands is read again every so often.
    pub(super) fn keep_reading(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SOON).await;
                if this.update(cx, |review, cx| review.read_again(cx)).is_err() {
                    break;
                }
            }
        })
    }

    /// Reads it again if somebody is looking, and it is time. Checks that run, and a forge that is
    /// still trying the merge, have news soon.
    fn read_again(&mut self, cx: &mut Context<Self>) {
        if cx.active_window().is_none() || !self.operations.is_on_screen(cx) {
            return;
        }
        let waits = self.pull(cx).is_some_and(|pull| {
            pull.state == PullState::Open
                && (pull.checks.is_some_and(|checks| checks.running > 0)
                    || pull.merging == Merging::Unknown
                    || self.merging.contains(&pull.id))
        });
        let own = self.id().and_then(|id| self.pulls.read(cx).details(id));
        let (knows, reading) = own.map_or((None, false), |own| (own.details.clone(), own.reading));
        let limited = own.is_some_and(|own| {
            matches!(own.problem, Some(Problem::Limited { until: Some(until) }) if until > when::now())
        });
        let now = cx.background_executor().now();
        let Some(open) = self.open.as_mut().filter(|_| !reading && !limited) else {
            return;
        };
        let again = &mut open.asked_again;
        let every = if waits { again.every } else { EVERY };
        // The timer is never early, but the clock may be read a moment before.
        if now.saturating_duration_since(again.last) + Duration::from_secs(1) < every {
            return;
        }
        again.every = match again.knew == knows {
            true => (again.every + SOON).min(LATER),
            false => SOON,
        };
        (again.last, again.knew) = (now, knows);
        let id = open.id.clone();
        (self.pulls).update(cx, |pulls, cx| pulls.ask_details(&id, cx));
    }
}
