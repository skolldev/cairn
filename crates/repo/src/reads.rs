//! The Read Job Slots, and which reads a refresh submits to them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::credentials::hide;
use crate::outbox::{Latest, Pending};
use crate::queries::{read_refs, read_staged, read_unstaged, read_untracked, read_untracked_in};
use crate::scheduler::{JobContext, Running, Slot};
use crate::{
    BlameRequest, CommitDetails, Comparison, DiffRequest, DiffSource, FileChange,
    FileHistoryRequest, GraphOptions, Oid, Outbox, RebaseFrom, Refresh, RepoPath, SearchQuery,
    SlotSnapshot, Touched, ahead_behind, blame, commits, compare, conflict, diff, fallback,
    file_history, graph, head_moves, narrow, rebase, state, submodules,
};

/// The Read Job Slots and the outbox, shared with Local write Jobs so they can refresh.
pub(crate) struct Reads {
    pub(crate) refs_slot: Slot,
    pub(crate) staged_slot: Slot,
    pub(crate) unstaged_slot: Slot,
    pub(crate) untracked_slot: Slot,
    pub(crate) untracked_in_slot: Slot,
    pub(crate) head_moves_slot: Slot,
    pub(crate) submodules_slot: Slot,
    /// Where the submodules last shown are, for the files that belong to one.
    pub(crate) submodule_paths: Arc<Mutex<Vec<RepoPath>>>,
    pub(crate) state_slot: Slot,
    pub(crate) commits_slot: Slot,
    pub(crate) commit_slot: Slot,
    pub(crate) diff_slot: Slot,
    pub(crate) rebase_slot: Slot,
    pub(crate) conflict_slot: Slot,
    pub(crate) comparison_slot: Slot,
    /// In the Background lane, as the counts and the graph are.
    pub(crate) search_slot: Slot,
    pub(crate) file_history_slot: Slot,
    pub(crate) blame_slot: Slot,
    pub(crate) last_history: Arc<file_history::Last>,
    pub(crate) last_blame: Arc<blame::Last>,
    pub(crate) grapher: Arc<graph::Grapher>,
    /// What the UI last asked to see of the open repository, to read again when it changes.
    pub(crate) shown: Mutex<Shown>,
    /// How far an External change narrows the Unstaged and Untracked reads.
    pub(crate) unstaged_narrowed: Arc<narrow::Narrowed<FileChange>>,
    pub(crate) untracked_narrowed: Arc<narrow::Narrowed<RepoPath>>,
    /// The counts Slot, in the Background lane.
    pub(crate) counter: Arc<ahead_behind::Counter>,
    pub(crate) outbox: Arc<Outbox>,
    /// The repository the last Open named.
    pub(crate) open: Mutex<Option<PathBuf>>,
    pub(crate) read_mode: Mutex<Arc<fallback::ReadMode>>,
}

/// The questions the UI asked that a refresh or a Recheck asks again.
#[derive(Default)]
pub(crate) struct Shown {
    commits: Vec<Oid>,
    commit: Option<Oid>,
    diff: Option<DiffRequest>,
    conflict: Option<RepoPath>,
    untracked_in: Vec<RepoPath>,
    head_moves: usize,
    submodules: bool,
    search: Option<SearchQuery>,
    file_history: Option<FileHistoryRequest>,
    blame: Option<BlameRequest>,
    comparison: Option<Comparison>,
}

impl Reads {
    /// Forgets what the UI asked of the repository that was open.
    pub(crate) fn opened(&self, path: &Path) {
        self.outbox.opened(path);
        self.counter.opened(path);
        self.grapher.opened(path);
        *self.shown.lock().unwrap() = Shown::default();
        self.last_history.forget();
        self.last_blame.forget();
        for slot in [
            &self.untracked_in_slot,
            &self.head_moves_slot,
            &self.submodules_slot,
            &self.commits_slot,
            &self.commit_slot,
            &self.diff_slot,
            &self.rebase_slot,
            &self.conflict_slot,
            &self.search_slot,
            &self.file_history_slot,
            &self.blame_slot,
            &self.comparison_slot,
        ] {
            slot.drop_jobs();
        }
    }

    /// Drops every Read Job and keeps new ones from starting: with no repository open,
    /// a finishing Job's refresh and a late watcher event are both skipped. New submissions
    /// check `open` under its lock, so none can slip in after the Slots are emptied.
    pub(crate) fn close(&self) {
        *self.open.lock().unwrap() = None;
        self.drop_jobs();
        self.counter.close();
        self.grapher.close();
    }

    /// Stops every running Read Job, and drops those that wait.
    pub(crate) fn drop_jobs(&self) {
        for slot in [
            &self.refs_slot,
            &self.staged_slot,
            &self.unstaged_slot,
            &self.untracked_slot,
            &self.untracked_in_slot,
            &self.head_moves_slot,
            &self.submodules_slot,
            &self.state_slot,
            &self.commits_slot,
            &self.commit_slot,
            &self.diff_slot,
            &self.rebase_slot,
            &self.conflict_slot,
            &self.search_slot,
            &self.file_history_slot,
            &self.blame_slot,
            &self.comparison_slot,
        ] {
            slot.drop_jobs();
        }
        self.counter.drop_jobs();
        self.grapher.drop_jobs();
    }

    /// Refreshes what a finished Job can change, unless an Open has named another
    /// repository since: that refresh would replace the newer repo's Snapshots in the
    /// shared Slots. Called before the Job publishes its outcome, so that by the time the
    /// UI sees the outcome, the Read Jobs that show its effect are already queued.
    ///
    /// It asks the same questions again, so a read already running finishes and publishes.
    pub(crate) fn refresh_if_open(&self, path: &Path, what: Refresh, span: &tracing::Span) {
        let open = self.open.lock().unwrap();
        if open.as_deref() == Some(path) {
            let asked = Asked {
                running: Running::Finish,
                cause: what.name(),
                span,
            };
            if !matches!(what, Refresh::Worktree(_)) {
                self.submit_state(path, asked);
            }
            match what {
                Refresh::State => {}
                Refresh::RefsAndStatus => {
                    self.refresh_refs(path, asked);
                    self.refresh_status(path, asked);
                }
                Refresh::Refs => self.refresh_refs(path, asked),
                Refresh::Status => self.refresh_status(path, asked),
                Refresh::Worktree(touched) => self.refresh_worktree(path, touched, asked),
                Refresh::Index(touched) => self.refresh_index(path, touched, asked),
                Refresh::RefsAndIndex(touched) => {
                    self.refresh_refs(path, asked);
                    self.refresh_index(path, touched, asked);
                }
            }
        } else {
            tracing::debug!(path = %path.display(), "repository no longer open; refresh skipped");
        }
    }

    /// Reads everything an Open of `path` shows, unless another has come since.
    pub(crate) fn first(&self, path: &Path, span: &tracing::Span) {
        // Held across the submits, as `close` requires.
        let open = self.open.lock().unwrap();
        if open.as_deref() != Some(path) {
            return;
        }
        let _entered = span.enter();
        let asked = Asked {
            running: Running::Supersede,
            cause: "open",
            span,
        };
        self.refresh_refs(path, asked);
        self.refresh_status(path, asked);
        self.submit_state(path, asked);
    }

    pub(crate) fn refresh_refs(&self, path: &Path, asked: Asked) {
        let head_moves = self.shown.lock().unwrap().head_moves;
        if head_moves > 0 {
            self.submit_head_moves(path, head_moves, asked);
        }
        let mode = self.read_mode.lock().unwrap().clone();
        let counter = self.counter.clone();
        let grapher = self.grapher.clone();
        let span = asked.span.clone();
        self.submit(
            &self.refs_slot,
            path,
            asked,
            move |path, job| {
                let refs = read_refs(path, job, &mode);
                if let Ok(refs) = &refs
                    && job.is_current()
                {
                    counter.refs_read(path, job.generation(), refs, &span);
                    grapher.refs_read(path, refs, &span);
                }
                refs
            },
            |p| &mut p.refs,
        );
    }

    /// Reads Staged, Unstaged and Untracked again, in full.
    pub(crate) fn refresh_status(&self, path: &Path, asked: Asked) {
        self.submit_staged(path, asked);
        self.unstaged_narrowed.everything();
        self.untracked_narrowed.everything();
        self.submit_unstaged_and_untracked(path, asked);
        self.refresh_untracked_in(path, None, asked);
        self.refresh_submodules(path, None, asked);
        self.refresh_file(path, None, asked);
    }

    /// Reads Unstaged and Untracked again, narrowed to the files an External change touched.
    pub(crate) fn refresh_worktree(&self, path: &Path, touched: Touched, asked: Asked) {
        self.refresh_file(path, Some(&touched), asked);
        self.refresh_untracked_in(path, Some(&touched), asked);
        self.refresh_submodules(path, Some(&touched), asked);
        self.submit_worktree(path, touched, asked);
    }

    fn submit_worktree(&self, path: &Path, touched: Touched, asked: Asked) {
        self.unstaged_narrowed.touch(touched.paths.iter().cloned());
        self.untracked_narrowed.touch(touched.paths);
        if touched.excludes {
            self.untracked_narrowed.everything();
        }
        self.submit_unstaged_and_untracked(path, asked);
    }

    /// Reads Staged again in full, and Unstaged and Untracked narrowed to the files an
    /// External change touched and the entries the index changed.
    pub(crate) fn refresh_index(&self, path: &Path, touched: Touched, asked: Asked) {
        self.submit_staged(path, asked);
        self.unstaged_narrowed.index();
        self.untracked_narrowed.index();
        self.submit_worktree(path, touched, asked);
        self.refresh_untracked_in(path, None, asked);
        self.refresh_submodules(path, None, asked);
        self.refresh_file(path, None, asked);
    }

    /// Reads the submodules shown again, unless only the worktree changed and `touched` names
    /// nothing in one of them.
    fn refresh_submodules(&self, path: &Path, touched: Option<&Touched>, asked: Asked) {
        if !self.shown.lock().unwrap().submodules {
            return;
        }
        let submodules = self.submodule_paths.lock().unwrap().clone();
        let touches = |touched: &Touched| {
            touched.paths.iter().any(|path| {
                path == b".gitmodules"
                    || submodules.iter().any(|submodule| {
                        let inside = path.strip_prefix(submodule.as_bytes());
                        inside.is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
                    })
            })
        };
        if touched.is_none_or(touches) {
            self.submit_submodules(path, asked);
        }
    }

    /// Reads the directories shown file by file again, unless only the worktree changed and
    /// `touched` names nothing in one of them.
    fn refresh_untracked_in(&self, path: &Path, touched: Option<&Touched>, asked: Asked) {
        let shown = self.shown.lock().unwrap().untracked_in.clone();
        if shown.is_empty() {
            return;
        }
        let touches = |touched: &Touched| {
            let mut paths = touched.paths.iter();
            touched.excludes
                || paths.any(|path| {
                    let path = [path, &b"/"[..]].concat();
                    shown.iter().any(|dir| {
                        // One above the directory too: it may have moved, or be gone.
                        path.starts_with(dir.as_bytes()) || dir.as_bytes().starts_with(&path)
                    })
                })
        };
        if touched.is_none_or(touches) {
            self.submit_untracked_in(path, shown, asked);
        }
    }

    /// Reads what is shown of one file again, its diff, conflict, blame and history, if it is of a
    /// file being worked on, and `touched`, when only the worktree changed, names that file.
    fn refresh_file(&self, path: &Path, touched: Option<&Touched>, asked: Asked) {
        let shown = self.shown.lock().unwrap();
        let history = shown.file_history.as_ref();
        // Only HEAD can change it, and that is never the worktree alone.
        if let Some(request) = history.filter(|h| h.from.is_none() && touched.is_none()) {
            self.submit_file_history(path, request.clone(), asked);
        }
        let blame = shown.blame.as_ref().filter(|blame| blame.at.is_none());
        if let Some(request) = blame
            && touched.is_none_or(|touched| touched.paths.contains(request.path.as_bytes()))
        {
            self.submit_blame(path, request.clone(), asked);
        }
        if let Some(file) = &shown.conflict
            && touched.is_none_or(|touched| touched.paths.contains(file.as_bytes()))
        {
            self.submit_conflict(path, file.clone(), asked);
        }
        let Some(request) = shown.diff.clone() else {
            return;
        };
        let changed = match (&request.source, touched) {
            (DiffSource::Commit(_) | DiffSource::Between { .. }, _) => false,
            (DiffSource::Staged, Some(_)) => false,
            (_, Some(touched)) => touched.paths.contains(request.path.as_bytes()),
            (_, None) => true,
        };
        if changed {
            self.submit_diff(path, request, asked);
        }
    }

    /// Reads again, in full, each Slot whose last Snapshot was an error (ADR 0009). Counts never
    /// publish one.
    pub(crate) fn recheck(&self) {
        // Held across the submits, as `close` requires.
        let open = self.open.lock().unwrap();
        let Some(path) = open.as_deref() else {
            tracing::debug!("no repository is open; recheck ignored");
            return;
        };
        let span = tracing::info_span!("intent", kind = "recheck", path = %path.display());
        let _entered = span.enter();
        let failed = {
            let pending = self.outbox.pending.lock().unwrap();
            [
                pending.refs.failed,
                pending.staged.failed,
                pending.unstaged.failed,
                pending.untracked.failed,
                pending.untracked_in.failed,
                pending.head_moves.failed,
                pending.submodules.failed,
                pending.state.failed,
                pending.graph.failed,
                pending.commits.failed,
                pending.commit.failed,
                pending.diff.failed,
                pending.conflict.failed,
                pending.file_history.failed,
                pending.blame.failed,
                pending.comparison.failed,
            ]
        };
        let [
            refs,
            staged,
            unstaged,
            untracked,
            untracked_in,
            head_moves,
            submodules,
            state,
            graph,
            commits,
            commit,
            diff,
            conflict,
            file_history,
            blame,
            comparison,
        ] = failed;
        if !failed.contains(&true) {
            tracing::debug!("no Slot shows an error; nothing to recheck");
            return;
        }
        let asked = Asked {
            running: Running::Finish,
            cause: "recheck",
            span: &span,
        };
        if refs {
            self.refresh_refs(path, asked);
        }
        if staged {
            self.submit_staged(path, asked);
        }
        if unstaged {
            self.unstaged_narrowed.everything();
            self.submit_unstaged(path, asked);
        }
        if untracked {
            self.untracked_narrowed.everything();
            self.submit_untracked(path, asked);
        }
        if state {
            self.submit_state(path, asked);
        }
        if graph {
            self.grapher.recheck(&span);
        }
        let shown = self.shown.lock().unwrap();
        if untracked_in {
            self.submit_untracked_in(path, shown.untracked_in.clone(), asked);
        }
        // A read of the refs has asked for these again already.
        if head_moves && !refs {
            self.submit_head_moves(path, shown.head_moves, asked);
        }
        if submodules {
            self.submit_submodules(path, asked);
        }
        if commits {
            self.submit_commits(path, shown.commits.clone(), asked);
        }
        if let Some(id) = shown.commit.clone().filter(|_| commit) {
            self.submit_commit(path, id, asked);
        }
        if let Some(request) = shown.diff.clone().filter(|_| diff) {
            self.submit_diff(path, request, asked);
        }
        if let Some(file) = shown.conflict.clone().filter(|_| conflict) {
            self.submit_conflict(path, file, asked);
        }
        if let Some(request) = shown.file_history.clone().filter(|_| file_history) {
            self.submit_file_history(path, request, asked);
        }
        if let Some(request) = shown.blame.clone().filter(|_| blame) {
            self.submit_blame(path, request, asked);
        }
        if let Some(compared) = shown.comparison.clone().filter(|_| comparison) {
            self.submit_comparison(path, compared, asked);
        }
    }

    /// Runs `ask` on the open repository and what the UI has asked to see of it. Held across
    /// the submit, as [`close`](Self::close) requires.
    fn ask(&self, span: &tracing::Span, ask: impl FnOnce(&Path, &mut Shown, Asked)) {
        let open = self.open.lock().unwrap();
        let Some(path) = open.as_deref() else {
            tracing::debug!("no repository is open; nothing to show");
            return;
        };
        let _entered = span.enter();
        let asked = Asked {
            running: Running::Supersede,
            cause: "asked",
            span,
        };
        ask(path, &mut self.shown.lock().unwrap(), asked);
    }

    pub(crate) fn show_graph(&self, options: GraphOptions, span: &tracing::Span) {
        let _open = self.open.lock().unwrap();
        self.grapher.show(options, span);
    }

    pub(crate) fn show_commits(&self, ids: Vec<Oid>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.commits = ids.clone();
            self.submit_commits(path, ids, asked);
        });
    }

    pub(crate) fn show_commit(&self, id: Oid, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.commit = Some(id.clone());
            self.submit_commit(path, id, asked);
        });
    }

    pub(crate) fn show_diff(&self, request: Option<DiffRequest>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.diff = request.clone();
            match request {
                Some(request) => self.submit_diff(path, request, asked),
                None => self.diff_slot.drop_jobs(),
            }
        });
    }

    pub(crate) fn show_rebase(&self, from: Option<RebaseFrom>, span: &tracing::Span) {
        self.ask(span, |path, _, asked| match from {
            Some(from) => self.submit(
                &self.rebase_slot,
                path,
                asked,
                move |path, job| rebase::read(path, job, &from),
                |p| &mut p.rebase,
            ),
            None => self.rebase_slot.drop_jobs(),
        });
    }

    pub(crate) fn show_conflict(&self, file: Option<RepoPath>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.conflict = file.clone();
            match file {
                Some(file) => self.submit_conflict(path, file, asked),
                None => self.conflict_slot.drop_jobs(),
            }
        });
    }

    pub(crate) fn show_untracked_in(&self, directories: Vec<RepoPath>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.untracked_in = directories.clone();
            if directories.is_empty() {
                self.untracked_in_slot.drop_jobs();
            } else {
                self.submit_untracked_in(path, directories, asked);
            }
        });
    }

    pub(crate) fn show_file_history(
        &self,
        request: Option<FileHistoryRequest>,
        span: &tracing::Span,
    ) {
        self.ask(span, |path, shown, asked| {
            shown.file_history = request.clone();
            // Asking again reads again, and fills in from nothing.
            self.last_history.forget();
            match request {
                Some(request) => self.submit_file_history(path, request, asked),
                None => self.file_history_slot.drop_jobs(),
            }
        });
    }

    pub(crate) fn show_head_moves(&self, most: usize, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.head_moves = most;
            if most == 0 {
                self.head_moves_slot.drop_jobs();
            } else {
                self.submit_head_moves(path, most, asked);
            }
        });
    }

    pub(crate) fn show_blame(&self, request: Option<BlameRequest>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.blame = request.clone();
            self.last_blame.forget();
            match request {
                Some(request) => self.submit_blame(path, request, asked),
                None => self.blame_slot.drop_jobs(),
            }
        });
    }

    pub(crate) fn show_submodules(&self, show: bool, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.submodules = show;
            if show {
                self.submit_submodules(path, asked);
            } else {
                self.submodules_slot.drop_jobs();
            }
        });
    }

    pub(crate) fn show_comparison(&self, comparison: Option<Comparison>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.comparison = comparison.clone();
            match comparison {
                Some(comparison) => self.submit_comparison(path, comparison, asked),
                None => self.comparison_slot.drop_jobs(),
            }
        });
    }

    pub(crate) fn search(&self, query: Option<SearchQuery>, span: &tracing::Span) {
        self.ask(span, |path, shown, asked| {
            shown.search = query.clone();
            let Some(query) = query else {
                self.search_slot.drop_jobs();
                return;
            };
            let grapher = self.grapher.clone();
            self.submit_publishing(
                &self.search_slot,
                path,
                asked,
                move |path, job, publish| match grapher.whole(path, job)? {
                    Some(layout) => commits::search(path, job, &layout, &query, publish),
                    None => Err("superseded".to_owned()),
                },
                |p| &mut p.search,
            );
        });
    }

    fn submit_state(&self, path: &Path, asked: Asked) {
        self.submit(&self.state_slot, path, asked, state::read, |p| &mut p.state);
    }

    fn submit_untracked_in(&self, path: &Path, directories: Vec<RepoPath>, asked: Asked) {
        let mode = self.read_mode.lock().unwrap().clone();
        self.submit(
            &self.untracked_in_slot,
            path,
            asked,
            move |path, job| read_untracked_in(path, job, &mode, &directories),
            |p| &mut p.untracked_in,
        );
    }

    fn submit_head_moves(&self, path: &Path, most: usize, asked: Asked) {
        self.submit(
            &self.head_moves_slot,
            path,
            asked,
            move |path, job| head_moves::read(path, job, most),
            |p| &mut p.head_moves,
        );
    }

    fn submit_submodules(&self, path: &Path, asked: Asked) {
        let paths = self.submodule_paths.clone();
        self.submit(
            &self.submodules_slot,
            path,
            asked,
            move |path, job| {
                let read = submodules::read(path, job)?;
                *paths.lock().unwrap() = read.iter().map(|s| s.path.clone()).collect();
                Ok(read)
            },
            |p| &mut p.submodules,
        );
    }

    fn submit_commits(&self, path: &Path, ids: Vec<Oid>, asked: Asked) {
        self.submit(
            &self.commits_slot,
            path,
            asked,
            move |path, job| commits::summaries(path, job, &ids),
            |p| &mut p.commits,
        );
    }

    fn submit_commit(&self, path: &Path, id: Oid, asked: Asked) {
        self.submit(
            &self.commit_slot,
            path,
            asked,
            move |path, job| -> Result<CommitDetails, String> { commits::details(path, job, &id) },
            |p| &mut p.commit,
        );
    }

    fn submit_diff(&self, path: &Path, request: DiffRequest, asked: Asked) {
        self.submit_publishing(
            &self.diff_slot,
            path,
            asked,
            move |path, job, publish| diff::read(path, job, &request, publish),
            |p| &mut p.diff,
        );
    }

    fn submit_conflict(&self, path: &Path, file: RepoPath, asked: Asked) {
        self.submit_publishing(
            &self.conflict_slot,
            path,
            asked,
            move |path, job, publish| conflict::read(path, job, &file, publish),
            |p| &mut p.conflict,
        );
    }

    fn submit_file_history(&self, path: &Path, request: FileHistoryRequest, asked: Asked) {
        let last = self.last_history.clone();
        self.submit_publishing(
            &self.file_history_slot,
            path,
            asked,
            move |path, job, publish| file_history::read(path, job, &request, &last, publish),
            |p| &mut p.file_history,
        );
    }

    fn submit_blame(&self, path: &Path, request: BlameRequest, asked: Asked) {
        let last = self.last_blame.clone();
        self.submit_publishing(
            &self.blame_slot,
            path,
            asked,
            move |path, job, publish| blame::read(path, job, &request, &last, publish),
            |p| &mut p.blame,
        );
    }

    fn submit_comparison(&self, path: &Path, comparison: Comparison, asked: Asked) {
        self.submit(
            &self.comparison_slot,
            path,
            asked,
            move |path, job| compare::read(path, job, &comparison),
            |p| &mut p.comparison,
        );
    }

    pub(crate) fn submit_staged(&self, path: &Path, asked: Asked) {
        self.submit(&self.staged_slot, path, asked, read_staged, |p| {
            &mut p.staged
        });
    }

    pub(crate) fn submit_unstaged_and_untracked(&self, path: &Path, asked: Asked) {
        self.submit_unstaged(path, asked);
        self.submit_untracked(path, asked);
    }

    pub(crate) fn submit_unstaged(&self, path: &Path, asked: Asked) {
        let narrowed = self.unstaged_narrowed.clone();
        self.submit(
            &self.unstaged_slot,
            path,
            asked,
            move |path, job| read_unstaged(path, job, &narrowed),
            |p| &mut p.unstaged,
        );
    }

    pub(crate) fn submit_untracked(&self, path: &Path, asked: Asked) {
        let mode = self.read_mode.lock().unwrap().clone();
        let narrowed = self.untracked_narrowed.clone();
        self.submit(
            &self.untracked_slot,
            path,
            asked,
            move |path, job| read_untracked(path, job, &mode, &narrowed),
            |p| &mut p.untracked,
        );
    }

    /// Submits a Read Job to `slot` that runs `read` on the repository at `path` and
    /// publishes its answer into the outbox cell `cell` picks.
    pub(crate) fn submit<T: Send + Sync + 'static>(
        &self,
        slot: &Slot,
        path: &Path,
        asked: Asked,
        read: impl Fn(&Path, &JobContext) -> Result<T, String> + Send + 'static,
        cell: fn(&mut Pending) -> &mut Latest<T>,
    ) {
        let outbox = self.outbox.clone();
        let path = path.to_path_buf();
        let span = asked.span.clone();
        slot.submit(asked.running, asked.cause, move |job| {
            let result = read(&path, job).map_err(|error| hide(&error).into_owned());
            if !job.is_current() {
                tracing::debug!("superseded while running; result dropped");
                return;
            }
            outbox.publish(
                cell,
                Arc::new(SlotSnapshot {
                    generation: job.generation(),
                    workdir: path,
                    result,
                    span,
                }),
            );
        });
    }

    /// Like [`submit`](Self::submit), for a `read` that also publishes answers on the way to
    /// its last one, all of one generation.
    fn submit_publishing<T: Send + Sync + 'static>(
        &self,
        slot: &Slot,
        path: &Path,
        asked: Asked,
        read: impl Fn(&Path, &JobContext, &mut dyn FnMut(T)) -> Result<T, String> + Send + 'static,
        cell: fn(&mut Pending) -> &mut Latest<T>,
    ) {
        let outbox = self.outbox.clone();
        let path = path.to_path_buf();
        let span = asked.span.clone();
        slot.submit(asked.running, asked.cause, move |job| {
            let publish = |result| {
                if !job.is_current() {
                    tracing::debug!("superseded while running; result dropped");
                    return;
                }
                outbox.publish_progress(
                    cell,
                    Arc::new(SlotSnapshot {
                        generation: job.generation(),
                        workdir: path.clone(),
                        result,
                        span: span.clone(),
                    }),
                );
            };
            let result = read(&path, job, &mut |answer| publish(Ok(answer)));
            publish(result.map_err(|error| hide(&error).into_owned()));
        });
    }
}

/// Who asked for a refresh, and what it does to a read already running.
#[derive(Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub(crate) running: Running,
    /// Names what asked, in each Read Job's span: `open`, or a [`Refresh`].
    pub(crate) cause: &'static str,
    /// The span of the Intent, Job or External change that asked.
    pub(crate) span: &'a tracing::Span,
}
