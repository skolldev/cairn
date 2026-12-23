//! Choosing lines, and staging, unstaging or discarding them or a hunk.

use std::collections::{BTreeMap, BTreeSet};

use cairn_diff::Selection as Selected;
use cairn_repo::{DiffSource, FileDiff, JobKind, JobSnapshot, JobState, LocalWrite, PatchTarget};
use gpui::{Action, Context, InteractiveElement as _, ParentElement as _, Window};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::{DialogEntrance, DialogFooter};
use gpui_component::notification::Notification;

use super::document::{At, Side, text_of};
use super::{Body, DiffView, Picked, keys};

/// What can be done to lines and hunks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Stage,
    Unstage,
    Discard,
}

impl Act {
    pub fn verb(self) -> &'static str {
        match self {
            Act::Stage => "Stage",
            Act::Unstage => "Unstage",
            Act::Discard => "Discard",
        }
    }

    /// The command that does it to what is selected.
    pub fn action(self) -> Box<dyn Action> {
        match self {
            Act::Stage => Box::new(keys::StageSelection),
            Act::Unstage => Box::new(keys::UnstageSelection),
            Act::Discard => Box::new(keys::DiscardSelection),
        }
    }

    fn target(self) -> PatchTarget {
        match self {
            Act::Stage => PatchTarget::Stage,
            Act::Unstage => PatchTarget::Unstage,
            Act::Discard => PatchTarget::Discard,
        }
    }
}

/// What can be done, or why nothing can be right now.
pub type Staging = Result<[Option<Act>; 2], &'static str>;

/// Lines on their way into or out of the index. Until the diff without them is there, nothing
/// else can be chosen from this one.
pub struct Applying {
    /// Where the first of them is, by the side whose numbers stay the same.
    pub side: Side,
    pub number: u32,
    /// How far below the top of the view that is.
    pub y: f64,
}

/// What the keys act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Lines(BTreeSet<At>),
    /// A [`Part`](super::document::Part), when no lines are chosen.
    Hunk(usize),
}

impl DiffView {
    /// What can be done to the diff on screen, and why not, if it can't be done now. `None` when
    /// it never can, as for a commit.
    pub(super) fn staging(&self) -> Option<Staging> {
        let shown = self.shown.as_ref().filter(|_| self.is_current())?;
        let Body::Rows(rows) = &shown.body else {
            return None;
        };
        let acts = acts(&shown.request.source)?;
        Some(if rows.combined {
            return None;
        } else if shown.request.ignore_whitespace {
            Err("Lines can't be staged while whitespace is ignored. Show whitespace changes first.")
        } else if self.applying.is_some() {
            Err("The last change is still being made.")
        } else if self.open.as_ref() != Some(&shown.request) || shown.diff.is_none() {
            Err("The diff is being read again.")
        } else {
            Ok(acts)
        })
    }

    /// Whether picking takes the lines of one side only.
    pub(super) fn one_sided(&self) -> bool {
        self.picked
            .as_ref()
            .is_some_and(|picked| picked.side.is_some())
    }

    /// Chooses the changed lines of a row: alone, or with `more`, beside those chosen before.
    /// Choosing the only chosen ones again gives them up.
    pub(super) fn pick(&mut self, row: usize, side: Option<Side>, more: bool) {
        let Some(document) = self.document() else {
            return;
        };
        let own = document.changed_lines(row..row + 1, side);
        let before = self
            .picked
            .take()
            .map(|picked| picked.lines)
            .unwrap_or_default();
        let there = !own.is_empty() && own.is_subset(&before);
        let mut kept = if more {
            before.clone()
        } else {
            BTreeSet::new()
        };
        let mut lines = kept.clone();
        if there && (more || own == before) {
            lines.retain(|at| !own.contains(at));
            kept = lines.clone();
        } else {
            lines.extend(own);
        }
        self.picked = Some(Picked {
            lines,
            kept,
            anchor: row,
            lead: row,
            side,
        });
    }

    /// Chooses the changed lines from where choosing began, or from `from`, to this row.
    pub(super) fn pick_to(&mut self, from: usize, to: usize) {
        let picked = self.picked.take().unwrap_or(Picked {
            anchor: from,
            ..Picked::default()
        });
        let Some(document) = self.document() else {
            return;
        };
        let rows = picked.anchor.min(to)..picked.anchor.max(to) + 1;
        let mut lines = picked.kept.clone();
        lines.extend(document.changed_lines(rows, picked.side));
        self.chars = None;
        self.picked = Some(Picked {
            lines,
            lead: to,
            ..picked
        });
    }

    pub(super) fn toggle_line(&mut self, cx: &mut Context<Self>) {
        if self.staging().is_none() {
            return;
        }
        if let Some(row) = self.cursor {
            self.chars = None;
            self.pick(row, None, true);
            cx.notify();
        }
    }

    /// The chosen lines, or the changed ones that selected text spans, or else the hunk the
    /// current line is in.
    pub(super) fn target(&self) -> Option<Target> {
        let document = self.document()?;
        if let Some(picked) = &self.picked
            && !picked.lines.is_empty()
        {
            return Some(Target::Lines(picked.lines.clone()));
        }
        // A word selected in one line is to be copied, not staged.
        if let Some(chars) = &self.chars
            && chars.start.row != chars.end.row
        {
            let side = self.geometry.split.then_some(chars.side);
            let rows = chars.start.row..chars.end.row + 1;
            let lines = document.changed_lines(rows, side);
            return (!lines.is_empty()).then_some(Target::Lines(lines));
        }
        document.part_of(self.cursor?).map(Target::Hunk)
    }

    pub(super) fn act_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.shown.as_ref().map(|shown| &shown.request.source);
        if let Some([Some(act), _]) = source.and_then(acts) {
            self.act(act, window, cx);
        }
    }

    /// Does this to what the user chose.
    pub(super) fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.target() {
            self.act_on(act, target, window, cx);
        }
    }

    pub(super) fn act_on(
        &mut self,
        act: Act,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.staging() {
            Some(Ok(acts)) if acts.contains(&Some(act)) => {}
            // Pressed again before the first one is done: once is enough.
            Some(Err(_)) if self.applying.is_some() => return,
            Some(Err(reason)) => {
                let note = Notification::warning(reason).id::<Act>();
                window.push_notification(note, cx);
                return;
            }
            _ => return,
        }
        let Some(document) = self.document() else {
            return;
        };
        let lines = match &target {
            Target::Lines(lines) => lines.clone(),
            Target::Hunk(part) => match document.parts.get(*part) {
                Some(part) => document.changed_lines(part.rows.clone(), None),
                None => return,
            },
        };
        if lines.is_empty() {
            return;
        }
        if act != Act::Discard {
            self.apply(act, &lines, cx);
            return;
        }
        let whole = lines.len() == document.added + document.removed;
        let new = document.diff.old_path.is_none();
        let (title, place) = match &target {
            Target::Hunk(_) => ("Discard this hunk?".to_owned(), "in this hunk".to_owned()),
            Target::Lines(lines) if lines.len() == 1 => {
                ("Discard this line?".to_owned(), "at this line".to_owned())
            }
            Target::Lines(lines) => {
                let lines = count(lines.len());
                (format!("Discard {lines}?"), format!("at these {lines}"))
            }
        };
        let name = self.name();
        let text = if whole && new {
            format!("This deletes {name}. It can't be undone.")
        } else {
            format!("{name} goes back to how it was {place}. It can't be undone.")
        };
        let view = cx.weak_entity();
        // What is asked about is what the diff showed. If it changed while the question was open,
        // the lines are other ones.
        let asked = self.layouts;
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (view, lines) = (view.clone(), lines.clone());
            let discard = Button::new("discard-confirm")
                .debug_selector(|| "discard-confirm".to_owned())
                .danger()
                .label("Discard")
                .on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    let _ = view.update(cx, |view, cx| {
                        if view.layouts == asked && matches!(view.staging(), Some(Ok(_))) {
                            view.apply(act, &lines, cx);
                        }
                    });
                });
            let cancel = Button::new("discard-cancel")
                .label("Cancel")
                .on_click(|_, window, cx| window.close_dialog(cx));
            dialog
                .entrance(DialogEntrance::None)
                .title(title.clone())
                .description(text.clone())
                .footer(DialogFooter::new().child(cancel).child(discard))
        });
    }

    fn apply(&mut self, act: Act, lines: &BTreeSet<At>, cx: &mut Context<Self>) {
        let Some(shown) = &self.shown else {
            return;
        };
        let (Some(diff), Some(document)) = (shown.diff.clone(), self.document()) else {
            return;
        };
        let request = shown.request.clone();
        let part = selection(&diff, lines);
        // Discarding changes the working tree, and staging and unstaging leave it alone.
        let side = match act {
            Act::Stage => Side::New,
            Act::Unstage | Act::Discard => Side::Old,
        };
        let row = lines.first().and_then(|first| {
            let holds = |row: &super::document::Row| row.lines().any(|at| at == *first);
            document.rows.iter().position(holds)
        });
        let Some(row) = row else {
            return;
        };
        let line = self
            .metrics
            .as_ref()
            .map_or(0., |m| f64::from(f32::from(m.line)));
        let y = self.geometry.top(row) - self.scroll.y();
        let lowest = (self.scroll.height() - 6. * line).max(0.);
        self.applying = Some(Applying {
            side,
            number: document.number_of(side, row).unwrap_or(1),
            // Out of view, as after a hunk scrolled past: then the next one comes into it.
            y: y.clamp(2. * line, lowest.max(2. * line)),
        });
        self.operations.write(LocalWrite::ApplyPart {
            request,
            saw: diff,
            part,
            to: act.target(),
        });
        cx.notify();
    }

    /// Follows the Jobs that stage. Lines that couldn't be staged can be chosen again, and the
    /// error is shown where every Job's is.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) {
        let JobKind::Write(write) = &job.kind else {
            return;
        };
        match &job.state {
            JobState::Done(Err(_)) if matches!(write, LocalWrite::ApplyPart { .. }) => {
                if self.applying.take().is_some() {
                    cx.notify();
                }
            }
            JobState::Done(Ok(())) => self.now_tracked(write, cx),
            _ => {}
        }
    }

    /// Once some of an untracked file is staged, what is left of it is an unstaged change.
    fn now_tracked(&mut self, write: &LocalWrite, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let staged = match write {
            LocalWrite::ApplyPart { request, to, .. } => {
                *to == PatchTarget::Stage && request.path == open.path
            }
            LocalWrite::Stage(paths) => paths.contains(&open.path),
            LocalWrite::StageAll => true,
            _ => false,
        };
        if staged && open.source == DiffSource::Untracked {
            let mut request = open.clone();
            request.source = DiffSource::Unstaged;
            self.selection
                .update(cx, |selection, cx| selection.request(request, cx));
        }
    }

    /// The file's name without its directory, for a sentence.
    pub(super) fn name(&self) -> String {
        let path = self.open.as_ref().map(|open| open.path.to_string());
        let path = path.unwrap_or_default();
        path.rsplit('/').next().unwrap_or_default().to_owned()
    }
}

/// What can be done to lines of a diff between these sides, the first being what Enter does.
fn acts(source: &DiffSource) -> Option<[Option<Act>; 2]> {
    match source {
        DiffSource::Unstaged | DiffSource::Untracked => {
            Some([Some(Act::Stage), Some(Act::Discard)])
        }
        DiffSource::Staged => Some([Some(Act::Unstage), None]),
        DiffSource::Commit(_) | DiffSource::Between { .. } => None,
    }
}

/// The lines as `cairn_diff` takes them: whole hunks by their number.
fn selection(diff: &FileDiff, lines: &BTreeSet<At>) -> Selected {
    let mut by_hunk: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for at in lines {
        by_hunk
            .entry(at.hunk as usize)
            .or_default()
            .insert(at.line as usize);
    }
    let hunks = &text_of(diff).hunks;
    let whole = by_hunk.iter().all(|(hunk, lines)| {
        let changed = |line: &&cairn_repo::DiffLine| line.kind != cairn_diff::LineKind::Context;
        hunks[*hunk].lines.iter().filter(changed).count() == lines.len()
    });
    if whole {
        Selected::Hunks(by_hunk.into_keys().collect())
    } else {
        Selected::Lines(by_hunk)
    }
}

/// `1 line`, `3 lines`.
pub fn count(lines: usize) -> String {
    match lines {
        1 => "1 line".to_owned(),
        lines => format!("{} lines", super::body::thousands(lines)),
    }
}
