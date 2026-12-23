//! When to fetch without being asked.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Calls back every so often, on a thread of its own, until dropped. Off at first.
pub(crate) struct AutoFetch {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Shared {
    timer: Mutex<Timer>,
    changed: Condvar,
}

#[derive(Default)]
struct Timer {
    every: Option<Duration>,
    due: Option<Instant>,
    closed: bool,
}

impl Timer {
    fn restart(&mut self) {
        // No due time either where the interval reaches past the end of time.
        self.due = self
            .every
            .and_then(|every| Instant::now().checked_add(every));
    }
}

impl AutoFetch {
    /// `fetch` is called with no lock held.
    pub(crate) fn new(fetch: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::<Shared>::default();
        let worker = std::thread::Builder::new()
            .name("cairn-auto-fetch".to_owned())
            .spawn({
                let shared = shared.clone();
                move || {
                    while shared.wait() {
                        fetch();
                    }
                }
            })
            .expect("spawn the auto-fetch thread");
        Self {
            shared,
            worker: Some(worker),
        }
    }

    /// Fetches this often from now on, or never.
    pub(crate) fn set(&self, every: Option<Duration>) {
        self.change(|timer| {
            timer.every = every.filter(|every| !every.is_zero());
            timer.restart();
        });
    }

    /// Counts from now again, as after the user fetched.
    pub(crate) fn restart(&self) {
        self.change(Timer::restart);
    }

    /// Never calls back again, though a call that has begun goes on.
    pub(crate) fn close(&self) {
        self.change(|timer| timer.closed = true);
    }

    /// [`close`](Self::close), and waits for a call that has begun.
    pub(crate) fn end(&mut self) {
        self.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn change(&self, change: impl FnOnce(&mut Timer)) {
        change(&mut self.shared.timer.lock().unwrap());
        self.shared.changed.notify_all();
    }
}

impl Shared {
    /// Waits until a fetch is due, and sets when the next one is. False once closed.
    fn wait(&self) -> bool {
        let mut timer = self.timer.lock().unwrap();
        loop {
            if timer.closed {
                return false;
            }
            timer = match timer.due {
                None => self.changed.wait(timer).unwrap(),
                Some(due) => {
                    let left = due.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        timer.restart();
                        return true;
                    }
                    self.changed.wait_timeout(timer, left).unwrap().0
                }
            };
        }
    }
}

impl Drop for AutoFetch {
    fn drop(&mut self) {
        self.end();
    }
}
