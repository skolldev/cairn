//! A file in conflict, resolved without another tool: both sides above, and the result below them
//! to edit. It takes the diff's place while the open file is in conflict.
//!
//! [`Draft`] is the result, whose text is all there is to a resolution, [`sides`] lays out what
//! is above it and [`panes`] draws that. This module follows the open file, keeps what isn't
//! saved, and holds what the keys and buttons do.

mod change;
mod codec;
mod draft;
mod header;
pub mod keys;
mod panes;
mod sides;
mod special;
#[cfg(test)]
mod tests;

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cairn_diff::Highlighter;
use cairn_repo::merge::{Lines, Merge, Pick, Resolution, Source};
use cairn_repo::{
    Conflict, ConflictKind, ConflictSnapshot, DiffRequest, DiffSource, InProgress, Intent, JobKind,
    JobSnapshot, JobState, LocalWrite, ReopenConflict, RepoPath, ResolveConflict, Span,
};
use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::WindowExt as _;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Editor, InputEditsEvent, Redo, Undo};
use gpui_component::scroll::Scrollbar;
use gpui_component::{resizable_panel, v_resizable};

use crate::diff_view::body::Drawn;
use crate::diff_view::geometry::{Metrics, Scroll};
use crate::operations::Operations;
use crate::selection::{SaveFile, Selected, Selection, WorkOnFile};
use crate::theme::{ActivePalette, Palette};

use change::Change;
use draft::{Draft, Start};
use panes::{Hit, Placed, SidesElement};
use sides::Sides;

/// How long the last file stays while the next one is read.
const LINGER: Duration = Duration::from_millis(180);
/// How long the code's colours wait for the user to stop typing.
const TYPING: Duration = Duration::from_millis(60);
/// A longer text isn't coloured, here as anywhere.
const MOST_COLOURED: usize = 2 * 1024 * 1024;

pub struct ConflictView {
    operations: Operations,
    selection: Entity<Selection>,
    /// Over the two sides. The result has its own.
    focus: FocusHandle,
    open: Option<Open>,
    /// Files left with something not staged, to go on with where the user was, undo included.
    kept: HashMap<RepoPath, Box<Ready>>,

    /// Counts every layout of the sides, so that each is known by its number.
    layouts: u64,
    metrics: Option<Metrics>,
    placed: Placed,
    scroll: Scroll,
    drawn: HashMap<Pick, Rc<Drawn>>,
    goal: Option<Goal>,
    /// The part the user scrolls, which the other follows, and where it was then.
    driver: Pane,
    synced: f64,
    /// The row and the side the keyboard is on.
    cursor: Option<(usize, usize)>,
    hovered: Option<Hit>,
    /// The side a press started on, and whether it takes lines or leaves them out.
    drag: Option<(usize, bool)>,

    /// The last conflict that was resolved here, to go back on.
    undo: Option<Arc<ReopenConflict>>,
    /// A file that is being put back in conflict, to open once it is.
    reopening: Option<RepoPath>,
    /// Conflicts resolved since what is in progress began, and what that is.
    settled: usize,
    during: Option<InProgress>,
    finished: bool,
    _subscriptions: Vec<Subscription>,
}

struct Open {
    path: RepoPath,
    body: Body,
    /// The answer has taken long enough to say so.
    slow: bool,
    _slow_timer: Task<()>,
    /// The answer being made into a [`Ready`].
    preparing: Option<Task<()>>,
}

enum Body {
    Reading,
    /// git's error.
    Failed(SharedString),
    /// Someone else resolved it.
    Gone,
    /// To be taken whole from one side.
    Special(Box<Special>),
    Text(Box<Ready>),
}

struct Special {
    conflict: Arc<Conflict>,
    /// A way out was taken, and git is at it.
    chosen: bool,
    /// What the side that kept the file changed in it, laid out as sides.
    change: Option<Change>,
}

/// Colours by line of ours, theirs and the base.
type Spans = Arc<[Vec<Vec<Span>>; 3]>;

/// A file with its two sides and its result.
struct Ready {
    draft: Draft,
    sides: Rc<Sides>,
    split: bool,
    /// The conflicts whose base is shown.
    bases: BTreeSet<usize>,
    current: Option<usize>,
    spans: Spans,
    /// The file as someone else has changed it meanwhile, where the user has too.
    outside: Option<Arc<Conflict>>,
    /// The writes that are on their way, oldest first, each with the revision it was made of.
    saving: Vec<(Arc<ResolveConflict>, u64)>,
    colouring: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Where the sides should be scrolled to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
    /// This row at the top.
    Row(usize),
    /// This row in view, with as little movement as possible.
    Reveal(usize),
    /// This conflict near the top of both parts.
    Conflict(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pane {
    Sides,
    Result,
}

impl Open {
    fn draft(&self) -> Option<&Ready> {
        match &self.body {
            Body::Text(ready) => Some(ready),
            _ => None,
        }
    }
}

impl Ready {
    /// Whether the text has something in it that isn't on disk, nor on its way there.
    fn unsaved(&self) -> bool {
        let newest = self.saving.last().map(|(_, revision)| *revision);
        newest.unwrap_or(self.draft.saved) != self.draft.revision
    }

    /// The file is about to be staged as it is.
    fn staging(&self) -> bool {
        self.saving.iter().any(|(saving, _)| saving.stage)
    }

    /// Sends the text on its way to disk. Jobs run in order, so it goes over the write before.
    fn write(&mut self, stage: bool, operations: &Operations, cx: &App) {
        let mut saw = self.draft.saw.clone();
        if let Some((before, _)) = self.saving.last() {
            saw.worktree = Some(before.content.clone());
        }
        let request = Arc::new(ResolveConflict {
            path: self.draft.conflict.path.clone(),
            saw,
            content: self.draft.content(cx),
            executable: self.draft.executable,
            stage,
        });
        self.saving.push((request.clone(), self.draft.revision));
        operations.write(LocalWrite::ResolveConflict(request));
    }

    fn spans(&self, pick: Pick) -> &[Span] {
        let version = match pick.source {
            Source::Ours => 0,
            Source::Theirs => 1,
            Source::Base => 2,
        };
        self.spans[version]
            .get(pick.line)
            .map_or(&[], Vec::as_slice)
    }
}

impl ConflictView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_in(&selection, window, |view, _, window, cx| {
                view.follow(window, cx);
            }),
            cx.subscribe_in(&selection, window, |view, _, _: &WorkOnFile, window, cx| {
                if view.is_open() {
                    view.take_focus(window, cx);
                }
            }),
            cx.subscribe(&selection, |view, _, _: &SaveFile, cx| view.save(cx)),
            cx.observe_in(operations.repo(), window, |view, _, window, cx| {
                view.follow(window, cx);
            }),
            cx.observe_global::<Palette>(|view, cx| {
                view.drawn.clear();
                if let Some(ready) = view.draft() {
                    ready.draft.set_palette(cx);
                }
                cx.notify();
            }),
            // An editor or a terminal the user goes to finds what they have resolved so far.
            cx.observe_window_activation(window, |view, window, cx| {
                if !window.is_window_active() {
                    view.save(cx);
                }
            }),
        ];
        Self {
            operations,
            selection,
            focus: cx.focus_handle(),
            open: None,
            kept: HashMap::new(),
            layouts: 0,
            metrics: None,
            placed: Placed::default(),
            scroll: Scroll::default(),
            drawn: HashMap::new(),
            goal: None,
            driver: Pane::Sides,
            synced: 0.,
            cursor: None,
            hovered: None,
            drag: None,
            undo: None,
            reopening: None,
            settled: 0,
            during: None,
            finished: false,
            _subscriptions: subscriptions,
        }
    }

    /// Whether this view stands in the diff's place: the open file is in conflict, or the last
    /// one has just been resolved.
    pub fn is_open(&self) -> bool {
        self.open.is_some() || self.finished
    }

    fn draft(&self) -> Option<&Ready> {
        self.open.as_ref()?.draft()
    }

    fn draft_mut(&mut self) -> Option<&mut Ready> {
        match &mut self.open.as_mut()?.body {
            Body::Text(ready) => Some(ready),
            _ => None,
        }
    }

    fn ready_mut(&mut self, path: &RepoPath) -> Option<&mut Ready> {
        if self.open.as_ref().is_some_and(|open| open.path == *path) {
            return self.draft_mut();
        }
        self.kept.get_mut(path).map(|ready| &mut **ready)
    }

    fn current(&self) -> Option<usize> {
        self.draft()?.current
    }

    /// The open file, or what is known of the repository, has changed.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.operations.repo().read(cx);
        let gone = repo.workdir().is_none();
        let during = repo.in_progress().cloned();
        let left = repo.conflicts();
        let is_conflicted = |file: &&DiffRequest| {
            file.source == DiffSource::Unstaged && repo.is_conflicted(&file.path)
        };
        let selection = self.selection.read(cx);
        let wanted = selection.file().filter(is_conflicted);
        let wanted = wanted.map(|file| file.path.clone());
        let free = selection.file().is_none() && *selection.selected() == Selected::WorkingTree;

        if gone {
            self.kept.clear();
            self.open = None;
            self.undo = None;
            (self.settled, self.finished) = (0, false);
        }
        // Another merge, or the next step of a rebase: its conflicts are others.
        if during != self.during {
            self.kept.retain(|_, ready| !ready.saving.is_empty());
            (self.settled, self.finished) = (0, false);
            self.undo = None;
        }
        self.during = during;

        // Files settled some other way. Before the lists are read nobody can tell.
        let repo = self.operations.repo().read(cx);
        if repo.changes().is_some() {
            self.kept
                .retain(|path, ready| !ready.saving.is_empty() || repo.is_conflicted(path));
        }
        let back = |path: &mut RepoPath| self.operations.repo().read(cx).is_conflicted(path);
        if let Some(path) = self.reopening.take_if(back) {
            // It comes back here as the open file.
            self.selection.update(cx, |selection, cx| {
                selection.open_file(DiffSource::Unstaged, path, None, cx);
            });
            return;
        }

        let same = self.open.as_ref().map(|open| &open.path) == wanted.as_ref();
        if !same {
            self.leave(cx);
            match wanted {
                Some(path) => self.enter(path, window, cx),
                None => self.operations.send(Intent::ShowConflict(None)),
            }
        }
        let finished = self.settled > 0 && left == 0 && free && self.open.is_none();
        if finished != self.finished {
            self.finished = finished;
            cx.notify();
        }
    }

    fn enter(&mut self, path: RepoPath, window: &mut Window, cx: &mut Context<Self>) {
        self.finished = false;
        self.reset();
        self.operations
            .send(Intent::ShowConflict(Some(path.clone())));
        let kept = self.kept.remove(&path);
        let body = kept.map_or(Body::Reading, Body::Text);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LINGER).await;
            let _ = this.update(cx, |view, cx| {
                if let Some(open) = &mut view.open {
                    open.slow = true;
                }
                cx.notify();
            });
        });
        self.open = Some(Open {
            path,
            body,
            slow: false,
            _slow_timer: timer,
            preparing: None,
        });
        if let Some(current) = self.current() {
            self.go_to(current, cx);
        }
        let _ = window;
        cx.notify();
    }

    /// The user goes to another file. What they resolved of this one goes to disk, still in
    /// conflict, and stays here to go on with.
    fn leave(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
        if let Some(Open {
            path,
            body: Body::Text(ready),
            ..
        }) = self.open.take()
        {
            self.kept.insert(path, ready);
        }
        cx.notify();
    }

    /// Forgets everything that was about how the last file was shown.
    fn reset(&mut self) {
        self.layouts += 1;
        self.drawn.clear();
        self.goal = Some(Goal::Row(0));
        self.driver = Pane::Sides;
        self.synced = -1.;
        self.cursor = None;
        self.hovered = None;
        self.drag = None;
    }

    // What the Repo service says.

    pub fn set_conflict(
        &mut self,
        snapshot: Arc<ConflictSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let conflict = match &snapshot.result {
            Ok(answer) if answer.path != open.path => return,
            Ok(answer) => answer.conflict.clone(),
            Err(error) => {
                // What the user has done stays on screen, and a save says what is wrong.
                if open.draft().is_none() {
                    open.body = Body::Failed(error.clone().into());
                    cx.notify();
                }
                return;
            }
        };
        let Some(conflict) = conflict else {
            // What was done here is as good as over, and the next file is on its way.
            let own = match &open.body {
                Body::Text(ready) => !ready.saving.is_empty(),
                Body::Special(special) => special.chosen,
                _ => false,
            };
            if !own {
                open.body = Body::Gone;
                cx.notify();
            }
            return;
        };
        let ConflictKind::Text { merge, fresh } = &conflict.kind else {
            self.set_special(conflict, cx);
            return;
        };
        let (merge, fresh) = (merge.clone(), fresh.clone());
        if let Body::Text(ready) = &mut open.body {
            let draft = &mut ready.draft;
            let same_stages = |seen: &cairn_repo::ConflictSeen| {
                (&seen.base, &seen.ours, &seen.theirs)
                    == (&draft.saw.base, &draft.saw.ours, &draft.saw.theirs)
            };
            if same_stages(&conflict.seen) {
                draft.fresh = fresh.clone().or(draft.fresh.take());
                let on_disk = &conflict.seen.worktree;
                let known = draft.saw.worktree == *on_disk
                    || (ready.saving.iter())
                        .any(|(saving, _)| Some(&saving.content) == on_disk.as_ref());
                if known {
                    cx.notify();
                    return;
                }
                if Some(&draft.content(cx)) == on_disk.as_ref() {
                    draft.saw = conflict.seen.clone();
                    draft.saved = draft.revision;
                    ready.outside = None;
                    cx.notify();
                    return;
                }
                if draft.is_changed() {
                    ready.outside = Some(conflict);
                    cx.notify();
                    return;
                }
            }
        }
        self.prepare(conflict, merge, fresh, false, window, cx);
    }

    /// Makes what the view shows of a conflict, off the UI thread. What the user has done since
    /// is given up only when they `agreed` to that.
    fn prepare(
        &mut self,
        conflict: Arc<Conflict>,
        merge: Arc<Merge>,
        fresh: Option<Arc<[u8]>>,
        agreed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let path = open.path.clone();
        let start = cx.background_spawn({
            let conflict = conflict.clone();
            async move { Start::new(conflict, merge, fresh) }
        });
        open.preparing = Some(cx.spawn_in(window, async move |this, cx| {
            let start = start.await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.open.as_ref().is_none_or(|open| open.path != path) {
                    return;
                }
                if let Some(ready) = view.draft_mut()
                    && ready.draft.is_changed()
                    && !agreed
                {
                    ready.outside = Some(conflict);
                    cx.notify();
                    return;
                }
                match start {
                    Some(start) => view.show(start, window, cx),
                    None => view.set_special(conflict, cx),
                }
            });
        }));
    }

    fn show(&mut self, start: Start, window: &mut Window, cx: &mut Context<Self>) {
        let draft = Draft::new(start, window, cx);
        draft.set_palette(cx);
        // The same file again, as after a change to it on disk: the user stays where they were.
        let again = self.draft().map(|ready| (ready.current, self.scroll.y()));
        let split = self.draft().is_none_or(|ready| ready.split);
        let editor = draft.editor.clone();
        let sides = Rc::new(Sides::new(
            draft.merge.clone(),
            draft.comparisons.clone(),
            split,
            &BTreeSet::new(),
        ));
        let subscriptions = vec![
            cx.subscribe(&editor, |view, editor, event: &InputEditsEvent, cx| {
                view.edited(&editor, event, cx);
            }),
            cx.observe_in(&editor, window, |view, _, window, cx| {
                view.follow_caret(window, cx);
                view.follow_result(cx);
            }),
        ];
        let first = draft.states.iter().position(|state| state.open);
        let current = match again {
            Some((current, _)) => current.filter(|index| *index < draft.states.len()),
            None => None,
        };
        let current = current
            .or(first)
            .or((!draft.states.is_empty()).then_some(0));
        let ready = Ready {
            draft,
            sides,
            split,
            bases: BTreeSet::new(),
            current,
            spans: Arc::default(),
            outside: None,
            saving: Vec::new(),
            colouring: None,
            _subscriptions: subscriptions,
        };
        self.reset();
        if let Some(open) = &mut self.open {
            open.body = Body::Text(Box::new(ready));
            open.preparing = None;
        }
        match (again, current) {
            (Some((_, y)), _) => {
                self.goal = None;
                self.scroll.to(0., y);
            }
            (None, Some(current)) => self.go_to(current, cx),
            (None, None) => {}
        }
        self.colour_sides(cx);
        self.colour_result(Duration::ZERO, cx);
        cx.notify();
    }

    fn set_special(&mut self, conflict: Arc<Conflict>, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if let Body::Special(special) = &open.body
            && special.conflict == conflict
        {
            return;
        }
        let change = match &conflict.kind {
            ConflictKind::Deleted {
                change: Some(change),
                ..
            } => Some(change.clone()),
            _ => None,
        };
        open.body = Body::Special(Box::new(Special {
            conflict,
            chosen: false,
            change: None,
        }));
        if let Some((before, after)) = change {
            let path = open.path.clone();
            // As the sides of a merge in which only the right one changed.
            let made = cx.background_spawn(async move {
                let none = |_: &Lines| Vec::new();
                let colours = |lines: &Lines| {
                    Highlighter::new(&path, lines.content().to_vec()).map_or_else(
                        || none(lines),
                        |mut own| own.advance(lines.len(), &|| false),
                    )
                };
                let spans: Spans = Arc::new([colours(&before), colours(&after), Vec::new()]);
                let file = after.clone();
                let merge = Merge::new(before.clone(), before, after, file, 7);
                let comparisons = Arc::new(sides::Comparisons::new(&merge));
                let merge = Arc::new(merge);
                (merge, comparisons, spans)
            });
            open.preparing = Some(cx.spawn(async move |this, cx| {
                let (merge, comparisons, spans) = made.await;
                let _ = this.update(cx, |view, cx| {
                    if let Some(Open {
                        body: Body::Special(special),
                        ..
                    }) = &mut view.open
                    {
                        let sides = Sides::new(merge, comparisons, true, &BTreeSet::new());
                        special.change = Some(Change::new(sides, spans));
                        cx.notify();
                    }
                });
            }));
        }
        self.reset();
        cx.notify();
    }

    /// Hears of every Job, to know what became of a save.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) {
        let (JobKind::Write(write), JobState::Done(result)) = (&job.kind, &job.state) else {
            return;
        };
        match write {
            LocalWrite::ResolveConflict(request) => self.saved(request, result.is_ok(), cx),
            LocalWrite::ReopenConflict(_) if result.is_ok() => {
                self.settled = self.settled.saturating_sub(1);
                self.undo = None;
                cx.notify();
            }
            LocalWrite::TakeSide { .. }
            | LocalWrite::MarkResolved(_)
            | LocalWrite::OpenMergetool(_)
                if result.is_ok() =>
            {
                self.settled += 1;
                self.undo = None;
            }
            LocalWrite::ReopenConflict(_) => self.reopening = None,
            LocalWrite::TakeSide { .. } | LocalWrite::MarkResolved(_) => {
                if let Some(Open {
                    body: Body::Special(special),
                    ..
                }) = &mut self.open
                {
                    special.chosen = false;
                    cx.notify();
                }
            }
            LocalWrite::Continue { .. } | LocalWrite::Abort | LocalWrite::Skip => {
                self.undo = None;
                cx.notify();
            }
            _ => {}
        }
    }

    fn saved(&mut self, request: &Arc<ResolveConflict>, well: bool, cx: &mut Context<Self>) {
        let head = self.operations.repo().read(cx).head().cloned();
        let Some(ready) = self.ready_mut(&request.path) else {
            return;
        };
        let is = |saving: &Arc<ResolveConflict>| Arc::ptr_eq(saving, request);
        let Some(at) = ready.saving.iter().position(|(saving, _)| is(saving)) else {
            return;
        };
        let (_, revision) = ready.saving.remove(at);
        if well {
            ready.draft.saw.worktree = Some(request.content.clone());
            ready.draft.saved = revision;
            if request.stage {
                self.undo = Some(Arc::new(ReopenConflict {
                    path: request.path.clone(),
                    saw: request.saw.clone(),
                    content: request.content.clone(),
                    head,
                }));
                self.settled += 1;
                self.kept.remove(&request.path);
            }
        }
        cx.notify();
    }

    // Colours.

    fn colour_sides(&mut self, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let merge = ready.draft.merge.clone();
        let path = ready.draft.conflict.path.clone();
        let spans = cx.background_spawn(async move {
            let spans: [Vec<Vec<Span>>; 3] =
                [&merge.ours, &merge.theirs, &merge.base].map(|lines| {
                    Highlighter::new(&path, lines.content().to_vec())
                        .map(|mut own| own.advance(lines.len(), &|| false))
                        .unwrap_or_default()
                });
            (merge, Arc::new(spans))
        });
        let task = cx.spawn(async move |this, cx| {
            let (merge, spans) = spans.await;
            let _ = this.update(cx, |view, cx| {
                if let Some(ready) = view.draft_mut()
                    && Arc::ptr_eq(&ready.draft.merge, &merge)
                {
                    ready.spans = spans;
                    view.drawn.clear();
                    cx.notify();
                }
            });
        });
        task.detach();
    }

    fn colour_result(&mut self, after: Duration, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let path = ready.draft.conflict.path.clone();
        let editor = ready.draft.editor.clone();
        if editor.read(cx).text().len() > MOST_COLOURED {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            if !after.is_zero() {
                cx.background_executor().timer(after).await;
            }
            let text = this.read_with(cx, |view, cx| {
                let ready = view.draft().filter(|ready| ready.draft.editor == editor)?;
                Some((ready.draft.revision, ready.draft.code(cx)))
            });
            let Ok(Some((revision, text))) = text else {
                return;
            };
            let spans = cx.background_spawn(async move {
                let lines = text.split('\n').count();
                let mut own = Highlighter::new(&path, text.into_bytes())?;
                let spans = own.advance(lines, &|| false);
                let mut spans: Vec<Arc<[Span]>> = spans.into_iter().map(Into::into).collect();
                spans.resize(lines, Arc::default());
                Some(spans)
            });
            let Some(spans) = spans.await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if let Some(ready) = view.draft_mut()
                    && ready.draft.editor == editor
                {
                    ready.draft.set_spans(revision, spans, cx);
                }
            });
        });
        if let Some(ready) = self.draft_mut() {
            ready.colouring = Some(task);
        }
    }

    // The result.

    fn edited(
        &mut self,
        editor: &Entity<gpui_component::input::EditorState>,
        event: &InputEditsEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(ready) = self.draft_mut().filter(|r| r.draft.editor == *editor) else {
            return;
        };
        ready.draft.edited(event, cx);
        self.colour_result(TYPING, cx);
        cx.notify();
    }

    /// Resolves these conflicts so, as one step to undo.
    fn resolve(
        &mut self,
        choices: Vec<(usize, Resolution)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        ready.draft.resolve(choices, window, cx);
        // The result stays beside its conflict, however long it has become.
        self.driver = Pane::Sides;
        self.synced = -1.;
        cx.notify();
    }

    /// Takes these versions of the current conflict, and nothing else.
    fn take(&mut self, sources: &[Source], window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.current() {
            self.take_in(index, sources, window, cx);
        }
    }

    fn take_in(
        &mut self,
        index: usize,
        sources: &[Source],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        ready.current = Some(index);
        let resolution = ready.draft.merge.take(index, sources);
        self.resolve(vec![(index, resolution)], window, cx);
    }

    /// Both sides, and asked again, the other way round.
    fn take_both(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let both = [Source::Ours, Source::Theirs];
        let is_so = ready.draft.states[index].resolution == ready.draft.merge.take(index, &both);
        let turned = [Source::Theirs, Source::Ours];
        self.take_in(index, if is_so { &turned } else { &both }, window, cx);
    }

    fn leave_open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve(vec![(index, Resolution::Open)], window, cx);
    }

    /// Takes one side of every conflict that isn't resolved yet.
    fn take_everywhere(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let draft = &ready.draft;
        let choices = (0..draft.states.len())
            .filter(|index| draft.states[*index].open)
            .map(|index| (index, draft.merge.take(index, &[source])))
            .collect();
        self.resolve(choices, window, cx);
    }

    /// Takes these lines of a conflict, or leaves them out. With the last one left out it is
    /// open again: neither side is a choice of its own.
    fn set_lines(
        &mut self,
        index: usize,
        picks: &[Pick],
        taking: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        ready.current = Some(index);
        let draft = &ready.draft;
        let state = &draft.states[index];
        let mut resolution = state.resolution.clone();
        for pick in picks.iter().filter(|pick| state.has(**pick) != taking) {
            resolution = draft.merge.toggle(index, &resolution, *pick);
        }
        if matches!(&resolution, Resolution::Lines(picks) if picks.is_empty()) {
            resolution = Resolution::Open;
        }
        if resolution != state.resolution {
            self.resolve(vec![(index, resolution)], window, cx);
        }
        cx.notify();
    }

    fn toggle_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((row, slot)) = self.cursor else {
            return;
        };
        let Some((index, pick)) = self.conflict_line(Hit { row, slot }) else {
            return;
        };
        let has = self
            .draft()
            .is_some_and(|ready| ready.draft.states[index].has(pick));
        self.set_lines(index, &[pick], !has, window, cx);
    }

    /// Goes back to git's own merge of the file, which it was before anyone touched it.
    fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        let Some(fresh) = ready.draft.fresh.clone() else {
            return;
        };
        let mut conflict = (*ready.draft.conflict).clone();
        conflict.seen = ready.draft.saw.clone();
        let old = ready.draft.merge.clone();
        let merge = cx.background_spawn(async move {
            let versions = (old.base.clone(), old.ours.clone(), old.theirs.clone());
            let file = Lines::new(fresh.clone());
            let (base, ours, theirs) = versions;
            let merge = Merge::new(base, ours, theirs, file, old.marker_size());
            Start::new(Arc::new(conflict), Arc::new(merge), Some(fresh))
        });
        let path = ready.draft.conflict.path.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let Some(start) = merge.await else {
                return;
            };
            let _ = this.update_in(cx, |view, window, cx| {
                if view.open.as_ref().is_some_and(|open| open.path == path) {
                    view.show(start, window, cx);
                    // It differs from the file on disk, which a save then replaces.
                    if let Some(ready) = view.draft_mut() {
                        ready.draft.revision += 1;
                    }
                }
            });
        });
        if let Some(open) = &mut self.open {
            open.preparing = Some(task);
        }
    }

    fn ask_to_start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title("Start over with this file?")
                .description(
                    "Everything resolved or edited in it is replaced with git's own merge, \
                     conflicts and all. The file on disk stays as it is until you save.",
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Start over")
                        .cancel_text("Keep")
                        .show_cancel(true)
                        .on_ok(move |_, window, cx| {
                            let _ = view.update(cx, |view, cx| view.start_over(window, cx));
                            true
                        }),
                )
        });
    }

    // Saving.

    fn write(&mut self, stage: bool, cx: &mut Context<Self>) {
        let operations = self.operations.clone();
        if let Some(ready) = self.draft_mut() {
            ready.write(stage, &operations, cx);
            cx.notify();
        }
    }

    /// Writes what is resolved so far to disk, if there is anything new. The files stay in
    /// conflict. One changed by someone else is left for the user to decide about.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let operations = self.operations.clone();
        let open = self.open.as_mut().and_then(|open| match &mut open.body {
            Body::Text(ready) => Some(ready),
            _ => None,
        });
        for ready in self.kept.values_mut().chain(open) {
            if ready.unsaved() && ready.outside.is_none() {
                ready.write(false, &operations, cx);
            }
        }
        cx.notify();
    }

    /// Stages the file as resolved, and asks first when markers would go in with it.
    fn mark_resolved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        if ready.outside.is_some() || ready.staging() {
            return;
        }
        let open = ready.draft.open();
        if open == 0 && !ready.draft.has_markers(&ready.draft.content(cx)) {
            self.write(true, cx);
            return;
        }
        let title = match open {
            0 => "Git's markers are still in this file".to_owned(),
            1 => "One conflict isn't resolved".to_owned(),
            n => format!("{n} conflicts aren't resolved"),
        };
        let view = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            alert
                .title(title.clone())
                .description(
                    "The lines with <<<<<<< and >>>>>>> would go into your commit as they are.",
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Mark as resolved anyway")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Keep resolving")
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            let _ = view.update(cx, |view, cx| view.write(true, cx));
                            true
                        }),
                )
        });
    }

    /// Puts the last file resolved back in conflict, and opens it.
    fn reopen_last(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.undo.take() else {
            return;
        };
        self.reopening = Some(last.path.clone());
        self.operations.write(LocalWrite::ReopenConflict(last));
        cx.notify();
    }

    /// Takes the file as it is on disk now, or goes on with what is here in its place.
    fn settle_outside(&mut self, load: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        let Some(outside) = ready.outside.take() else {
            return;
        };
        if !load {
            ready.draft.saw = outside.seen.clone();
            cx.notify();
            return;
        }
        if let ConflictKind::Text { merge, fresh } = &outside.kind {
            let (merge, fresh) = (merge.clone(), fresh.clone());
            self.prepare(outside, merge, fresh, true, window, cx);
        }
    }

    // Getting around.

    fn go_to(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        ready.current = Some(index);
        ready.draft.set_current(Some(index), cx);
        let slot = self.cursor.map_or(0, |(_, slot)| slot);
        let row = self.draft().and_then(|ready| ready.sides.first_line(index));
        self.cursor = row.map(|row| (row, slot));
        self.goal = Some(Goal::Conflict(index));
        cx.notify();
    }

    fn go_on(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let last = ready.draft.states.len().checked_sub(1);
        let to = match (ready.current, last) {
            (_, None) => return,
            (None, _) => 0,
            (Some(current), Some(last)) if next => (current + 1).min(last),
            (Some(current), _) => current.saturating_sub(1),
        };
        self.go_to(to, cx);
    }

    /// To the next conflict with markers left, round the end if need be.
    fn go_to_open(&mut self, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let states = &ready.draft.states;
        let from = ready.current.map_or(0, |current| current + 1);
        let order = (from..states.len()).chain(0..from.min(states.len()));
        if let Some(index) = order.into_iter().find(|index| states[*index].open) {
            self.go_to(index, cx);
        }
    }

    fn move_cursor(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let rows = &ready.sides.rows;
        let has_line = |row: &usize| rows[*row].line(0).or(rows[*row].line(1)).is_some();
        let (from, slot) = self.cursor.unwrap_or((0, 0));
        let to = from.saturating_add_signed(by).min(rows.len() - 1);
        let found = if by < 0 {
            (0..=to).rev().find(has_line)
        } else {
            (to..rows.len()).find(has_line)
        };
        let Some(row) = found else {
            return;
        };
        let conflict = ready.sides.conflict_at(row);
        self.cursor = Some((row, slot));
        if let Some(conflict) = conflict
            && let Some(ready) = self.draft_mut()
        {
            ready.current = Some(conflict);
            ready.draft.set_current(Some(conflict), cx);
        }
        self.driver = Pane::Sides;
        self.goal = Some(Goal::Reveal(row));
        cx.notify();
    }

    fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let line = self
            .metrics
            .as_ref()
            .map_or(20., |m| f64::from(f32::from(m.line)));
        let by = (self.scroll.height() - 2. * line).max(line);
        self.scroll.by(0., if down { by } else { -by });
        let rows = (by / line) as isize;
        self.move_cursor(if down { rows } else { -rows }, cx);
    }

    fn move_side(&mut self, slot: usize, cx: &mut Context<Self>) {
        if let Some((row, _)) = self.cursor {
            self.cursor = Some((row, slot));
            cx.notify();
        }
    }

    fn toggle_base(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        if !ready.bases.remove(&index) {
            ready.bases.insert(index);
        }
        ready.current = Some(index);
        self.lay_out_again();
        cx.notify();
    }

    fn set_split(&mut self, split: bool) {
        if let Some(ready) = self.draft_mut() {
            ready.split = split;
        }
        self.lay_out_again();
        if let Some(current) = self.current() {
            self.goal = Some(Goal::Conflict(current));
        }
    }

    fn lay_out_again(&mut self) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        ready.sides = Rc::new(Sides::new(
            ready.draft.merge.clone(),
            ready.draft.comparisons.clone(),
            ready.split,
            &ready.bases,
        ));
        self.layouts += 1;
        self.cursor = None;
        self.hovered = None;
    }

    // Scrolling the two parts together.

    /// Where the same place is in both parts: from the top of the sides, and of the result.
    fn anchors(&self, line: f64, cx: &App) -> Vec<(f64, f64)> {
        let Some(ready) = self.draft() else {
            return Vec::new();
        };
        let text = ready.draft.editor.read(cx).text();
        let rows = gpui_component::input::RopeExt::lines_len(text);
        let mut anchors = vec![(0., 0.)];
        for (index, own) in ready.sides.conflicts.iter().enumerate() {
            let below = ready.draft.rows(index, cx);
            anchors.push((self.placed.top(own.start), below.start as f64 * line));
            anchors.push((self.placed.top(own.end), below.end as f64 * line));
        }
        let end = ready.sides.rows.len() - 1;
        anchors.push((self.placed.top(end), rows as f64 * line));
        anchors
    }

    /// Scrolls the result to what the sides show, when it is the sides that were scrolled.
    fn follow_sides(&mut self, cx: &mut Context<Self>) {
        let y = self.scroll.y();
        if self.driver != Pane::Sides || y == self.synced || !self.placed.is_ready() {
            return;
        }
        let Some(editor) = self.draft().map(|ready| ready.draft.editor.clone()) else {
            return;
        };
        let Some((line, height)) = view_of(&editor, cx) else {
            return;
        };
        self.synced = y;
        let anchors = self.anchors(line, cx);
        let all = anchors.last().map_or(0., |last| last.1);
        let own = (self.placed.height(), self.scroll.height());
        let to = across(&anchors, y, own, (all, height), false);
        editor.update(cx, |editor, cx| editor.set_scroll_y_f64(-to, cx));
    }

    /// The conflict the user is typing in is the current one.
    fn follow_caret(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let typing = ready.draft.editor.focus_handle(cx).is_focused(window);
        let at = ready.draft.at_caret(cx).filter(|_| typing);
        if let Some(at) = at.filter(|at| ready.current != Some(*at))
            && let Some(ready) = self.draft_mut()
        {
            ready.current = Some(at);
            cx.notify();
        }
    }

    /// The other way round.
    fn follow_result(&mut self, cx: &mut Context<Self>) {
        if self.driver != Pane::Result || !self.placed.is_ready() {
            return;
        }
        let Some(editor) = self.draft().map(|ready| ready.draft.editor.clone()) else {
            return;
        };
        let Some((line, height)) = view_of(&editor, cx) else {
            return;
        };
        let y = -editor.read(cx).scroll_y_f64();
        if y == self.synced {
            return;
        }
        self.synced = y;
        let anchors = self.anchors(line, cx);
        let all = anchors.last().map_or(0., |last| last.1);
        let own = (self.placed.height(), self.scroll.height());
        let to = across(&anchors, y, (all, height), own, true);
        if self.scroll.to(self.scroll.x(), to) {
            self.goal = None;
            cx.notify();
        }
    }

    // Focus.

    pub fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    /// Puts the caret into the result, at the current conflict.
    fn edit_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let at = ready.current.map(|index| ready.draft.start_of(index));
        let editor = ready.draft.editor.clone();
        self.driver = Pane::Result;
        editor.update(cx, |editor, cx| {
            if let Some(at) = at {
                let y = editor.scroll_y_f64();
                editor.set_selected_range(at..at, cx);
                editor.set_scroll_y_f64(y, cx);
            }
            editor.focus(window, cx);
        });
        cx.notify();
    }

    /// Undo and redo are the result's own, wherever they were asked for.
    fn undo(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let handle = ready.draft.editor.focus_handle(cx);
        if back {
            handle.dispatch_action(&Undo, window, cx);
        } else {
            handle.dispatch_action(&Redo, window, cx);
        }
    }

    fn copy(&self, cx: &mut Context<Self>) {
        let Some((row, slot)) = self.cursor else {
            return;
        };
        let Some(ready) = self.draft() else {
            return;
        };
        if let Some(pick) = ready.sides.rows[row].line(slot) {
            let line = ready.draft.merge.version(pick.source).line(pick.line);
            let text = String::from_utf8_lossy(line).into_owned();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.finished = false;
        self.settled = 0;
        self.selection
            .update(cx, |selection, cx| selection.close_file(cx));
        cx.notify();
    }
}

/// The height of the editor's lines and of what it shows. `None` before it was drawn.
fn view_of(editor: &Entity<gpui_component::input::EditorState>, cx: &App) -> Option<(f64, f64)> {
    let editor = editor.read(cx);
    let line = f64::from(f32::from(editor.line_height()?));
    let height = f64::from(f32::from(editor.input_bounds().size.height));
    Some((line, height))
}

/// Where the second part is to be scrolled for it to show what the first does at `y`. The place
/// compared moves down the view with the scroll position, so that both reach their top and their
/// end together. Each part is given as the height of all of it and of what shows.
fn across(
    anchors: &[(f64, f64)],
    y: f64,
    (all, shown): (f64, f64),
    (other_all, other_shown): (f64, f64),
    backwards: bool,
) -> f64 {
    let turn = |&(a, b): &(f64, f64)| if backwards { (b, a) } else { (a, b) };
    let part = (y / (all - shown).max(1.)).clamp(0., 1.);
    let at = y + part * shown;
    let next = anchors.partition_point(|anchor| turn(anchor).0 <= at);
    let place = match (
        next.checked_sub(1).map(|i| turn(&anchors[i])),
        anchors.get(next),
    ) {
        (Some((from, to)), Some(next)) => {
            let next = turn(next);
            to + (at - from) / (next.0 - from).max(1.) * (next.1 - to)
        }
        (Some((from, to)), None) => to + (at - from),
        (None, _) => 0.,
    };
    (place - part * other_shown)
        .min(other_all - other_shown)
        .max(0.)
        .round()
}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ConflictView {
    /// Both parts of a text conflict.
    fn parts(&mut self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let ready = self.draft()?;
        let editor = ready.draft.editor.clone();
        let sides = div()
            .key_context(keys::SIDES)
            .track_focus(&self.focus)
            .debug_selector(|| "conflict-sides".to_owned())
            .relative()
            .flex_1()
            .min_h_0()
            .child(SidesElement::new(cx.entity()))
            .child(Scrollbar::vertical(&self.scroll).id("conflict-scroll"))
            .child(Scrollbar::horizontal(&self.scroll).id("conflict-scroll-x"));
        let result = div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.result_bar(cx))
            .child(
                div()
                    .debug_selector(|| "conflict-result".to_owned())
                    .flex_1()
                    .min_h_0()
                    .on_mouse_move(cx.listener(|view, _, _, cx| {
                        if view.driver != Pane::Result && view.drag.is_none() {
                            view.driver = Pane::Result;
                            view.synced = view
                                .draft()
                                .map_or(0., |ready| -ready.draft.editor.read(cx).scroll_y_f64());
                        }
                    }))
                    .child(
                        Editor::new(&editor)
                            .appearance(false)
                            .bordered(false)
                            .size_full(),
                    ),
            );
        Some(
            v_resizable("conflict-parts")
                .child(
                    resizable_panel()
                        .size_range(px(120.)..gpui::Pixels::MAX)
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .children(self.names(cx))
                                .child(sides),
                        ),
                )
                .child(
                    resizable_panel()
                        .size_range(px(100.)..gpui::Pixels::MAX)
                        .child(result),
                )
                .into_any_element(),
        )
    }
}

impl Render for ConflictView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        if let Some(ready) = self.draft_mut() {
            let current = ready.current;
            ready.draft.set_current(current, cx);
        }
        let content = match self.parts(cx) {
            Some(parts) => parts,
            None => self.other(cx),
        };
        macro_rules! on {
            ($root:expr, $($action:ident => |$view:ident, $window:ident, $cx:ident| $do:expr),* $(,)?) => {
                $root$(.on_action(cx.listener(
                    |$view: &mut Self, _: &keys::$action, $window, $cx| $do,
                )))*
            };
        }
        let root = div()
            .id("conflict")
            .debug_selector(|| "conflict".to_owned())
            .key_context(keys::VIEW)
            .on_action(
                cx.listener(|view, _: &crate::actions::CloseFile, window, cx| {
                    // Out of the result first, and then out of the file.
                    let typing = view.draft().is_some_and(|ready| {
                        ready.draft.editor.focus_handle(cx).is_focused(window)
                    });
                    if typing {
                        view.take_focus(window, cx);
                    } else if view.finished {
                        view.close(cx);
                    } else {
                        cx.propagate();
                    }
                }),
            );
        on!(root,
            TakeLeft => |view, window, cx| if !view.choose(0, cx) {
                view.take(&[Source::Ours], window, cx);
            },
            TakeRight => |view, window, cx| if !view.choose(1, cx) {
                view.take(&[Source::Theirs], window, cx);
            },
            TakeBoth => |view, window, cx| if !view.choose(2, cx)
                && let Some(index) = view.current()
            {
                view.take_both(index, window, cx);
            },
            TakeNeither => |view, window, cx| view.take(&[], window, cx),
            LeaveOpen => |view, window, cx| if let Some(index) = view.current() {
                view.leave_open(index, window, cx);
            },
            ToggleBase => |view, _w, cx| if let Some(index) = view.current() {
                view.toggle_base(index, cx);
            },
            NextConflict => |view, _w, cx| view.go_on(true, cx),
            PreviousConflict => |view, _w, cx| view.go_on(false, cx),
            LineDown => |view, _w, cx| view.move_cursor(1, cx),
            LineUp => |view, _w, cx| view.move_cursor(-1, cx),
            SideLeft => |view, _w, cx| view.move_side(0, cx),
            SideRight => |view, _w, cx| view.move_side(1, cx),
            ToggleLine => |view, window, cx| view.toggle_line(window, cx),
            CopyLines => |view, _w, cx| view.copy(cx),
            PageDown => |view, _w, cx| view.page(true, cx),
            PageUp => |view, _w, cx| view.page(false, cx),
            EditResult => |view, window, cx| view.edit_result(window, cx),
            UndoChoice => |view, window, cx| view.undo(true, window, cx),
            RedoChoice => |view, window, cx| view.undo(false, window, cx),
            Save => |view, _w, cx| view.save(cx),
            MarkResolved => |view, window, cx| view.mark_resolved(window, cx),
        )
        .size_full()
        .flex()
        .flex_col()
        .bg(palette.background)
        .child(self.header(cx))
        .children(self.notices(cx))
        .child(div().flex_1().min_h_0().child(content))
    }
}
