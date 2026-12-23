//! The graph Slot: the history walk and its lanes, laid out again whenever a ref moves.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cairn_graph::{Layout, LayoutBuilder};
use cairn_read::WalkOptions;
use cairn_write::Stop;

use crate::scheduler::{JobContext, Lane, Running, Slot};
use crate::{GraphOptions, Head, History, Oid, Outbox, RefName, Refs, SlotSnapshot, fallback};

/// How many rows a repository's first graph shows before its walk has reached everything: a
/// few screens.
const FIRST_ROWS: usize = 1000;
/// How often a first walk publishes the rows it has.
const PUBLISH: Duration = Duration::from_millis(250);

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
    /// From the newest Refs read of the open repository.
    tips: Option<Tips>,
    /// The newest graph of the open repository with every row in it.
    whole: Option<Layout>,
    /// The last walk failed, so none will follow until something moves.
    failed: bool,
}

/// Where a graph starts: the same tips and options give the same graph.
#[derive(Clone, PartialEq, Eq)]
struct Tips {
    head: Option<Oid>,
    refs: Vec<(RefName, Oid)>,
    stashes: Vec<Oid>,
}

impl Tips {
    fn new(refs: &Refs) -> Self {
        let named = [&refs.local, &refs.remote, &refs.tags];
        Self {
            head: match &refs.head {
                Head::Branch { target, .. } => target.clone(),
                Head::Detached { target } => Some(target.clone()),
            },
            refs: named
                .into_iter()
                .flatten()
                .map(|entry| (entry.name.clone(), entry.target.clone()))
                .collect(),
            stashes: refs.stashes.iter().map(|s| s.target.clone()).collect(),
        }
    }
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
        let mut state = self.state.lock().unwrap();
        *state = State {
            open: Some(path.to_path_buf()),
            options: std::mem::take(&mut state.options),
            ..State::default()
        };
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
        let mut state = self.state.lock().unwrap();
        if state.open.as_deref() != Some(path) {
            return;
        }
        let tips = Tips::new(refs);
        if state.tips.as_ref() == Some(&tips) {
            return;
        }
        state.tips = Some(tips);
        // The walk under way finishes: while refs keep moving, as in a rebase, each answer is
        // newer than the one shown.
        self.submit(&state, Running::Finish, "refs", asked);
    }

    /// Shows the graph of these refs from now on.
    pub(crate) fn show(self: &Arc<Self>, options: GraphOptions, asked: &tracing::Span) {
        let mut state = self.state.lock().unwrap();
        if state.options == options {
            return;
        }
        state.options = options;
        state.whole = None;
        self.submit(&state, Running::Supersede, "asked", asked);
    }

    /// Walks again after a failure.
    pub(crate) fn recheck(self: &Arc<Self>, asked: &tracing::Span) {
        let state = self.state.lock().unwrap();
        self.submit(&state, Running::Finish, "recheck", asked);
    }

    /// The whole graph of `path`, waiting for a walk under way. `None` once `job` is Superseded.
    pub(crate) fn whole(&self, path: &Path, job: &JobContext) -> Result<Option<Layout>, String> {
        while job.is_current() {
            {
                let state = self.state.lock().unwrap();
                if state.open.as_deref() != Some(path) {
                    break;
                }
                if let Some(whole) = &state.whole {
                    return Ok(Some(whole.clone()));
                }
                if state.failed {
                    return Err("the history couldn't be read".to_owned());
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(None)
    }

    fn submit(
        self: &Arc<Self>,
        state: &State,
        running: Running,
        cause: &'static str,
        asked: &tracing::Span,
    ) {
        let (Some(path), Some(tips)) = (state.open.clone(), state.tips.clone()) else {
            return;
        };
        let options = state.options.clone();
        let grapher = self.clone();
        let asked = asked.clone();
        let _entered = asked.clone().entered();
        self.slot.submit(running, cause, move |job| {
            grapher.walk(path, options, tips.head, job, asked);
        });
    }

    /// The Read Job: walks, lays out, and publishes.
    fn walk(
        &self,
        path: PathBuf,
        options: GraphOptions,
        head: Option<Oid>,
        job: &JobContext,
        asked: tracing::Span,
    ) {
        let first = self.state.lock().unwrap().whole.is_none();
        let commit_graph = cairn_read::Repo::open(&path)
            .and_then(|repo| repo.has_commit_graph())
            .unwrap_or(false);
        let publish = |result: Result<(Layout, bool), String>| {
            if !job.is_current() {
                return;
            }
            self.outbox.publish_progress(
                |p| &mut p.graph,
                Arc::new(SlotSnapshot {
                    generation: job.generation(),
                    workdir: path.clone(),
                    result: result.map(|(layout, complete)| History {
                        options: options.clone(),
                        layout,
                        complete,
                        commit_graph,
                    }),
                    span: asked.clone(),
                }),
            );
        };
        // Rows on the way to the last only for a graph nobody has seen: one already shown would
        // shrink under the user, and grow back.
        let mut progress = |layout| {
            if first {
                publish(Ok((layout, false)));
            }
        };
        let walked =
            with_gix(&path, &options, head.as_ref(), job, first, &mut progress).or_else(|error| {
                if !job.is_current() {
                    return Err(error);
                }
                tracing::warn!(%error, "gix couldn't walk the history; asking git");
                with_git(&path, &options, head.as_ref(), job.cli_stop())
            });
        if !job.is_current() {
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.open.as_ref() == Some(&path) && state.options == options {
                state.failed = walked.is_err();
                state.whole = walked.as_ref().ok().cloned();
            }
        }
        publish(walked.map(|layout| (layout, true)));
    }
}

fn with_gix(
    path: &Path,
    options: &GraphOptions,
    head: Option<&Oid>,
    job: &JobContext,
    first: bool,
    progress: &mut dyn FnMut(Layout),
) -> Result<Layout, String> {
    let message = |e: cairn_read::ReadError| e.message().to_owned();
    let repo = cairn_read::Repo::open(path).map_err(message)?;
    let options = WalkOptions {
        include_remotes: options.remotes,
        include_tags: options.tags,
        include_stashes: options.stashes,
        only: (!options.only.is_empty()).then(|| options.only.clone()),
    };
    if first {
        let mut builder = start(head);
        repo.first_page(&options, FIRST_ROWS, job.gix_interrupt(), |id, parents| {
            builder.push(id, parents);
            ControlFlow::Continue(())
        })
        .map_err(message)?;
        progress(builder.finish());
    }
    let mut builder = start(head);
    let mut published = Instant::now();
    repo.walk_commits(&options, job.gix_interrupt(), |id, parents| {
        builder.push(id, parents);
        // The clock costs more than a row, so it is read now and then.
        if builder.len().is_multiple_of(4096) && published.elapsed() >= PUBLISH {
            progress(builder.snapshot());
            published = Instant::now();
        }
        ControlFlow::Continue(())
    })
    .map_err(message)?;
    Ok(builder.finish())
}

/// The same through `git rev-list`, for a repository gix can't read, such as one with grafts.
fn with_git(
    path: &Path,
    options: &GraphOptions,
    head: Option<&Oid>,
    stop: &Stop,
) -> Result<Layout, String> {
    let mut builder = start(head);
    if head.is_none() && options.only.is_empty() && !options.remotes && !options.tags {
        return Ok(builder.finish());
    }
    let mut from: Vec<&str> = Vec::new();
    if head.is_some() {
        from.push("HEAD");
    }
    if options.only.is_empty() {
        from.push("--branches");
        from.extend(options.remotes.then_some("--remotes"));
        from.extend(options.tags.then_some("--tags"));
    } else {
        from.extend(options.only.iter().map(RefName::as_str));
    }
    let mut args = vec!["rev-list", "--parents", "--date-order", "--ignore-missing"];
    args.extend(from);
    let out = fallback::run(path, stop, &args)?;
    let mut ids: Vec<Vec<u8>> = Vec::new();
    for line in out.stdout.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
        ids.clear();
        ids.extend(line.split(|&b| b == b' ').map(unhex));
        let parents: Vec<&[u8]> = ids[1..].iter().map(Vec::as_slice).collect();
        builder.push(&ids[0], &parents);
    }
    Ok(builder.finish())
}

/// A layout with its first row, the working tree as a child of HEAD (ADR 0012).
fn start(head: Option<&Oid>) -> LayoutBuilder {
    let head = head.map(|head| unhex(head.as_str().as_bytes()));
    let hash_len = head.as_ref().map_or(20, Vec::len);
    let mut builder = LayoutBuilder::new(hash_len);
    let parents: Vec<&[u8]> = head.iter().map(Vec::as_slice).collect();
    builder.push(&vec![0; hash_len], &parents);
    builder
}

fn unhex(hex: &[u8]) -> Vec<u8> {
    let digit = |b: u8| (b as char).to_digit(16).unwrap_or_default() as u8;
    hex.as_chunks::<2>()
        .0
        .iter()
        .map(|[high, low]| digit(*high) << 4 | digit(*low))
        .collect()
}
