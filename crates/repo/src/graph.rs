//! The graph Slot: the history walk and its lanes, laid out again whenever a ref moves.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::scheduler::{Lane, Slot};
use crate::{GraphOptions, Outbox, Refs};

pub(crate) struct Grapher {
    slot: Slot,
    outbox: Arc<Outbox>,
    /// Every submission happens under this lock, so a [`close`](Self::close) leaves none.
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The repository the last Open named, until a Quit closes it.
    open: Option<PathBuf>,
    options: GraphOptions,
}

impl Grapher {
    pub(crate) fn new(lane: &Lane, outbox: Arc<Outbox>) -> Arc<Self> {
        Arc::new(Self {
            slot: Slot::new("graph", lane),
            outbox,
            state: Mutex::default(),
        })
    }

    /// Forgets the repository that was open and stops walking it.
    pub(crate) fn opened(&self, path: &Path) {
        self.state.lock().unwrap().open = Some(path.to_path_buf());
        self.slot.drop_jobs();
    }

    /// Stops walking, and starts nothing more until the next Open.
    pub(crate) fn close(&self) {
        self.state.lock().unwrap().open = None;
        self.slot.drop_jobs();
    }

    pub(crate) fn drop_jobs(&self) {
        self.slot.drop_jobs();
    }

    /// Takes what a Refs read of `path` found, and walks again if any tip the graph starts
    /// from has moved. `asked` is the span of what asked for the Refs read.
    pub(crate) fn refs_read(self: &Arc<Self>, path: &Path, refs: &Refs, asked: &tracing::Span) {
        let _ = (path, refs, asked, &self.outbox);
    }

    /// Shows the graph of these refs from now on.
    pub(crate) fn show(self: &Arc<Self>, options: GraphOptions, asked: &tracing::Span) {
        self.state.lock().unwrap().options = options;
        let _ = asked;
    }

    /// Walks again after a failure.
    pub(crate) fn recheck(self: &Arc<Self>, asked: &tracing::Span) {
        let _ = asked;
    }
}
