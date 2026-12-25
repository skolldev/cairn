//! What the user makes of the conflicts: resolving them, saving that, and going back on it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use cairn_repo::merge::{Lines, Merge, Pick, Resolution, Source};
use cairn_repo::{ConflictKind, LocalWrite, RepoPath, ResolveConflict};
use gpui::{App, AppContext as _, Context, Entity, Window};
use gpui_component::WindowExt as _;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{EditorState, InputEditsEvent};

use super::draft::Start;
use super::panes::Hit;
use super::{Body, ConflictView, Pane, Ready, TYPING};
use crate::drafts;
use crate::motion::Glide;
use crate::operations::Opening;
use crate::operations::Operations;

impl ConflictView {
    pub(super) fn edited(
        &mut self,
        editor: &Entity<EditorState>,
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
    pub(super) fn resolve(
        &mut self,
        choices: Vec<(usize, Resolution)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        let mut settled: Vec<usize> = choices.iter().map(|(index, _)| *index).collect();
        settled.retain(|index| ready.draft.states[*index].open);
        ready.draft.resolve(choices, window, cx);
        settled.retain(|index| !ready.draft.states[*index].open);
        self.settle(settled, cx);
        // The result stays beside its conflict, however long it has become.
        self.driver = Pane::Sides;
        self.synced = -1.;
        self.result_way = None;
        cx.notify();
    }

    /// Lets what has just been resolved show for a moment that it is.
    fn settle(&mut self, conflicts: Vec<usize>, cx: &App) {
        if !conflicts.is_empty() && !cx.reduce_motion() {
            let mut left = Glide::at(1.);
            left.go(0., cx.background_executor().now());
            self.settling = Some((conflicts, left));
        }
    }

    /// How much more of its colour a conflict has than when it has settled, from 1 to 0.
    pub(super) fn settling(&self, index: usize, now: Instant) -> f32 {
        let own = self.settling.as_ref();
        let own = own.filter(|(conflicts, _)| conflicts.contains(&index));
        // The root, because a colour is seen later than a movement.
        own.map_or(0., |(_, left)| left.value(now).sqrt())
    }

    /// Lets the line under the file's name grow to how much is resolved. Another file starts with
    /// what it has.
    pub(super) fn follow_progress(&mut self, window: &Window, cx: &App) {
        let resolved = self.open.as_ref().and_then(|open| {
            let states = &open.draft()?.draft.states;
            let done = states.iter().filter(|state| !state.open).count();
            Some((open.path.clone(), done as f32 / states.len().max(1) as f32))
        });
        let Some((path, part)) = resolved else {
            self.progress = None;
            return;
        };
        let now = cx.background_executor().now();
        match &mut self.progress {
            Some((own, glide)) if *own == path && !cx.reduce_motion() => glide.go(part, now),
            progress => *progress = Some((path, Glide::at(part))),
        }
        if self
            .progress
            .as_ref()
            .is_some_and(|(_, own)| own.moving(now))
        {
            window.request_animation_frame();
        }
    }

    /// Takes these versions of the current conflict, and nothing else.
    pub(super) fn take(&mut self, sources: &[Source], window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.current() {
            self.take_in(index, sources, window, cx);
        }
    }

    pub(super) fn take_in(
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
    pub(super) fn take_both(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let both = [Source::Ours, Source::Theirs];
        let is_so = ready.draft.states[index].resolution == ready.draft.merge.take(index, &both);
        let turned = [Source::Theirs, Source::Ours];
        self.take_in(index, if is_so { &turned } else { &both }, window, cx);
    }

    pub(super) fn leave_open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve(vec![(index, Resolution::Open)], window, cx);
    }

    /// Takes one side of every conflict that isn't resolved yet.
    pub(super) fn take_everywhere(
        &mut self,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
    pub(super) fn set_lines(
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

    pub(super) fn toggle_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn ask_to_start_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let opening = Opening::default();
        window.open_alert_dialog(cx, move |alert, window, cx| {
            let view = view.clone();
            let detail = "Everything resolved or edited in it is replaced with git's own merge, \
                          conflicts and all. The file on disk stays as it is until you save.";
            opening
                .question(alert, "Start over with this file?", detail, window, cx)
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

    pub(super) fn write(&mut self, stage: bool, cx: &mut Context<Self>) {
        let operations = self.operations.clone();
        if let Some(ready) = self.draft_mut() {
            ready.write(stage, &operations, cx);
            cx.notify();
        }
    }

    /// Writes what is resolved so far to disk, if there is anything new. The files stay in
    /// conflict. One changed by someone else is left for the user to decide about, and a copy of
    /// what they did here is kept in Cairn's own folder, in case they never do.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let operations = self.operations.clone();
        let open = self.open.as_mut().and_then(|open| match &mut open.body {
            Body::Text(ready) => Some(ready),
            _ => None,
        });
        for ready in self.kept.values_mut().chain(open) {
            if !ready.unsaved() {
                continue;
            }
            if ready.outside.is_none() {
                ready.write(false, &operations, cx);
            } else if let Some(file) = kept_at(&operations, &ready.draft.conflict.path, cx) {
                drafts::keep_resolution(&file, &ready.draft.content(cx));
            }
        }
        cx.notify();
    }

    /// Stages the file as resolved, and asks first when markers would go in with it.
    pub(super) fn mark_resolved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let opening = Opening::default();
        window.open_alert_dialog(cx, move |alert, window, cx| {
            let view = view.clone();
            let detail =
                "The lines with <<<<<<< and >>>>>>> would go into your commit as they are.";
            opening
                .question(alert, title.clone(), detail, window, cx)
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
    pub(super) fn reopen_last(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.undo.take() else {
            return;
        };
        self.reopening = Some(last.path.clone());
        self.operations.write(LocalWrite::ReopenConflict(last));
        cx.notify();
    }

    /// Takes the file as it is on disk now, or goes on with what is here in its place.
    pub(super) fn settle_outside(
        &mut self,
        load: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let mine = ready.draft.content(cx);
        if let Some(file) = kept_at(&self.operations, &outside.path, cx) {
            drafts::keep_resolution(&file, &mine);
        }
        if let ConflictKind::Text { merge, fresh } = &outside.kind {
            let (merge, fresh) = (merge.clone(), fresh.clone());
            self.prepare(outside, merge, fresh, true, window, cx);
        }
    }
}

/// Where a copy of the user's version of this file goes when another program changed the file.
pub(super) fn kept_at(operations: &Operations, path: &RepoPath, cx: &App) -> Option<PathBuf> {
    let workdir = operations.repo().read(cx).workdir()?;
    drafts::resolution(workdir, Path::new(&*path.to_str_lossy()), cx)
}

impl Ready {
    /// Whether the text has something in it that isn't on disk, nor on its way there.
    pub(super) fn unsaved(&self) -> bool {
        let newest = self.saving.last().map(|(_, revision)| *revision);
        newest.unwrap_or(self.draft.saved) != self.draft.revision
    }

    /// The file is about to be staged as it is.
    pub(super) fn staging(&self) -> bool {
        self.saving.iter().any(|(saving, _)| saving.stage)
    }

    /// Sends the text on its way to disk. Jobs run in order, so it goes over the write before.
    pub(super) fn write(&mut self, stage: bool, operations: &Operations, cx: &App) {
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
}
