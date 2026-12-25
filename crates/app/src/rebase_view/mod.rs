//! Interactive rebase: a plan for each commit, in place of the panels until it is carried out or
//! given up. The list has the newest commit on top, as the graph does, so a commit is melded into
//! the one below it.

mod keys;
mod plan;
mod quick;
mod rows;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use cairn_repo::{
    Intent, JobKind, JobSnapshot, JobState, LocalWrite, RebaseFrom, RebaseRange, RebaseSnapshot,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ListAlignment, ListState, ParentElement, Render, SharedString, Styled, Subscription, Window,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{InputEvent, TextareaState};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, h_resizable, resizable_panel,
    v_flex,
};

pub use keys::{COMMANDS, bind_keys};
pub use quick::{Asked, Quick};

use crate::details_panel::DetailsPanel;
use crate::icons::IconName;
use crate::motion::{Glide, SETTLE};
use crate::operations::{Form, Operations, Verdict, count, shown};
use crate::selection::{Selected, Selection};
use crate::settings::Settings;
use crate::theme::ActivePalette;
use plan::{Action, Follows, Plan, Rows};
use quick::Next;

/// How many changes to the plan can be taken back.
const REMEMBERED: usize = 200;

const NOTHING: &str = "Nothing changes yet";

pub struct RebaseView {
    operations: Operations,
    selection: Entity<Selection>,
    /// The focused commit: the same panel the graph has beside it.
    details: Entity<DetailsPanel>,
    focus: FocusHandle,
    list: ListState,
    /// The list has room for who made a commit and when.
    wide: bool,
    open: Option<Open>,
    /// The commit a rebase was last seen to have stopped at for the user.
    editing: Option<cairn_repo::Oid>,
    _subscriptions: Vec<Subscription>,
}

/// A plan being made.
struct Open {
    plan: Plan,
    follows: Follows,
    past: Vec<Rows>,
    future: Vec<Rows>,
    /// Commits are named by [`Plan::key`], which stays theirs when they move.
    cursor: usize,
    /// Where a selection was begun.
    anchor: usize,
    selected: BTreeSet<usize>,
    writing: Option<Writing>,
    /// What is dragged, by the row that was picked up, and where it would go.
    over: Option<Over>,
    /// Where each commit is drawn, by its key, in lines from the top: on its way to its place.
    lines: Vec<Glide>,
    /// When commits were last moved by a key.
    shifted: Option<Instant>,
    /// Stash uncommitted changes, if there are any.
    stash: bool,
    /// Take other branches along, if any point here.
    along: bool,
    /// The Job that carries it out.
    sent: Option<Sent>,
}

/// Commits held over the list.
struct Over {
    key: usize,
    gap: usize,
    /// The rows as they would be if they were let go here, each by where it is now. The list shows
    /// this already.
    order: Vec<usize>,
}

/// The message being written.
struct Writing {
    key: usize,
    field: Entity<TextareaState>,
    _changes: Subscription,
}

struct Sent {
    kind: JobKind,
    progress: Option<String>,
}

/// The plan was opened or closed, so the window's middle and the keyboard go elsewhere.
pub struct Toggled;

/// The user wants to change HEAD's own commit, which takes no rebase.
pub struct AmendHead;

impl EventEmitter<Toggled> for RebaseView {}
impl EventEmitter<AmendHead> for RebaseView {}

impl Focusable for RebaseView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Open {
    /// The selected rows, oldest first.
    fn selected(&self) -> Vec<usize> {
        let rows = 0..self.plan.len();
        rows.filter(|row| self.selected.contains(&self.plan.key(*row)))
            .collect()
    }

    /// The rows that go where the one with this key is dragged to.
    fn held(&self, key: usize) -> Vec<usize> {
        if self.selected.contains(&key) {
            self.selected()
        } else {
            self.plan.row_of(key).into_iter().collect()
        }
    }

    /// The row to draw where `place`, counted from below, is.
    fn row_at(&self, place: usize) -> usize {
        self.over.as_ref().map_or(place, |over| over.order[place])
    }

    /// Sends each commit to the line it belongs on now. Says whether any is still on its way.
    fn settle(&mut self, now: Instant, still: bool) -> bool {
        let last = self.plan.len() - 1;
        let mut moving = false;
        for place in 0..=last {
            let key = self.plan.key(self.row_at(place));
            let glide = &mut self.lines[key];
            let line = (last - place) as f32;
            if still {
                glide.jump(line);
            }
            glide.go(line, now);
            moving |= glide.moving(now);
        }
        moving
    }

    fn cursor_row(&self) -> usize {
        self.plan.row_of(self.cursor).unwrap_or(0)
    }

    /// Makes a change that can be taken back.
    fn change(&mut self, change: impl FnOnce(&mut Plan)) {
        let before = self.plan.rows();
        change(&mut self.plan);
        if self.plan.rows() != before {
            self.past.push(before);
            if self.past.len() > REMEMBERED {
                self.past.remove(0);
            }
            self.future.clear();
        }
    }
}

impl RebaseView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        details: Entity<DetailsPanel>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(operations.repo(), |view, _, cx| view.repo_changed(cx)),
            cx.observe(&selection, |_, _, cx| cx.notify()),
        ];
        Self {
            operations,
            selection,
            details,
            focus: cx.focus_handle().tab_stop(true),
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            wide: false,
            open: None,
            editing: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Another repository is opening.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.editing = None;
        self.operations.set_planning(false);
        cx.notify();
    }

    /// Opens a plan from the selected commit on, or of what isn't pushed yet when the working
    /// tree is selected.
    pub fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open() {
            window.focus(&self.focus, cx);
            return;
        }
        let from = match self.selection.read(cx).selected() {
            Selected::Commit(commit) => RebaseFrom::Commit(commit.clone()),
            Selected::WorkingTree | Selected::Comparison(_) => RebaseFrom::Unpushed,
        };
        self.operations.clone().plan_rebase(from, window, cx);
    }

    /// Takes the commits that were asked for, for a plan or for one change.
    pub fn set_range(
        &mut self,
        read: &RebaseSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let operations = self.operations.clone();
        match operations.rebase_read(read, window, cx) {
            Next::Plan(range) => self.plan(range, window, cx),
            Next::AmendHead => cx.emit(AmendHead),
            Next::Nothing => {}
        }
    }

    fn plan(&mut self, range: Arc<RebaseRange>, window: &mut Window, cx: &mut Context<Self>) {
        let plan = Plan::new(range.clone());
        // The one the user chose, which is the oldest unless a merge brought in others.
        let chosen = match &range.from {
            RebaseFrom::Commit(id) | RebaseFrom::Parent(id) => plan.row_of_id(id),
            _ => None,
        };
        let row = chosen.unwrap_or(plan.len() - 1);
        let key = plan.key(row);
        self.list.reset_with_uniform_height(plan.len(), rows::ROW);
        self.open = Some(Open {
            past: Vec::new(),
            future: Vec::new(),
            cursor: key,
            anchor: key,
            selected: BTreeSet::from([key]),
            writing: None,
            over: None,
            // The newest one, which has the last key, is on the first line.
            lines: (0..plan.len())
                .rev()
                .map(|line| Glide::at(line as f32))
                .collect(),
            shifted: None,
            stash: true,
            along: range.update_refs.unwrap_or(false),
            sent: None,
            follows: plan.follows(),
            plan,
        });
        self.operations.set_planning(true);
        self.show_details(cx);
        self.reveal_cursor();
        window.focus(&self.focus, cx);
        cx.emit(Toggled);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.operations.set_planning(false);
        self.operations.send(Intent::ShowRebase(None));
        self.selection
            .update(cx, |selection, cx| selection.close_file(cx));
        cx.emit(Toggled);
        cx.notify();
    }

    /// Goes to the working tree when a rebase has stopped: to change a commit's files, or to
    /// resolve a conflict.
    fn repo_changed(&mut self, cx: &mut Context<Self>) {
        let editing = {
            let state = self.operations.repo().read(cx).state();
            state.and_then(|state| state.editing.clone())
        };
        if editing != self.editing {
            self.editing = editing;
            if self.editing.is_some() {
                self.show_working_tree(cx);
            }
        }
        let stopped = self.operations.repo().read(cx).in_progress().is_some();
        if stopped
            && let Some(open) = &self.open
            && open.sent.is_none()
        {
            self.close(cx);
            self.show_working_tree(cx);
        }
        cx.notify();
    }

    fn show_working_tree(&self, cx: &mut Context<Self>) {
        self.selection.update(cx, |selection, cx| {
            selection.select(Selected::WorkingTree, cx);
        });
    }

    /// Follows the Job that carries out the plan. A refusal leaves the plan as it was, for the
    /// user to change it or try again.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let Some(sent) = open.sent.as_mut().filter(|sent| sent.kind == job.kind) else {
            return;
        };
        match &job.state {
            JobState::Queued | JobState::Running => sent.progress = job.progress.clone(),
            JobState::Done(Ok(())) => {
                self.close(cx);
                self.show_working_tree(cx);
            }
            JobState::Done(Err(_)) | JobState::Stopped => {
                open.sent = None;
                // The state may have been read already.
                if self.operations.repo().read(cx).in_progress().is_some() {
                    self.close(cx);
                    self.show_working_tree(cx);
                }
            }
        }
        cx.notify();
    }

    /// Changes the plan, unless it is being carried out.
    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Open)) {
        if let Some(open) = self.open.as_mut().filter(|open| open.sent.is_none()) {
            change(open);
            open.follows = open.plan.follows();
            self.list.remeasure_items(0..open.plan.len());
            cx.notify();
        }
    }

    fn set_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_message(window, cx);
        self.change(cx, |open| {
            let rows = open.selected();
            open.change(|plan| plan.set_action(&rows, action));
        });
        let one = self.open.as_ref().is_some_and(|o| o.selected.len() == 1);
        if action == Action::Reword && one {
            self.write_message(window, cx);
        }
    }

    fn next_action(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |open| {
            let rows = open.selected();
            open.change(|plan| plan.cycle(&rows));
        });
    }

    fn shift(&mut self, up: bool, cx: &mut Context<Self>) {
        self.change(cx, |open| {
            let rows = open.selected();
            open.change(|plan| {
                plan.shift(&rows, up);
            });
        });
        // A key held down leaves no row behind.
        let now = cx.background_executor().now();
        if let Some(open) = &mut self.open {
            let again = open.shifted.is_some_and(|last| now - last < SETTLE);
            open.settle(now, again);
            open.shifted = Some(now);
        }
        self.reveal_cursor();
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_message(window, cx);
        self.change(cx, |open| {
            if let Some(rows) = open.past.pop() {
                open.future.push(open.plan.rows());
                open.plan.restore(rows);
            }
        });
    }

    fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_message(window, cx);
        self.change(cx, |open| {
            if let Some(rows) = open.future.pop() {
                open.past.push(open.plan.rows());
                open.plan.restore(rows);
            }
        });
    }

    /// Goes this many lines down the list, and takes what is on the way along if it `extends` the
    /// selection.
    fn go_by(&mut self, lines: isize, extends: bool, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let last = open.plan.len() - 1;
        let line = last - open.cursor_row();
        let line = line.saturating_add_signed(lines).min(last);
        self.go_to(last - line, extends, cx);
    }

    fn go_to(&mut self, row: usize, extends: bool, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        open.cursor = open.plan.key(row);
        if extends {
            let anchor = open.plan.row_of(open.anchor).unwrap_or(row);
            let between = anchor.min(row)..=anchor.max(row);
            open.selected = between.map(|row| open.plan.key(row)).collect();
        } else {
            open.anchor = open.cursor;
            open.selected = BTreeSet::from([open.cursor]);
        }
        self.show_details(cx);
        self.reveal_cursor();
        cx.notify();
    }

    /// Adds the row to the selection, or takes it out.
    fn toggle(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let key = open.plan.key(row);
        if !open.selected.remove(&key) || open.selected.is_empty() {
            open.selected.insert(key);
        }
        open.cursor = key;
        open.anchor = key;
        self.show_details(cx);
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.selected = (0..open.plan.len()).collect();
            cx.notify();
        }
    }

    fn show_details(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        let id = open.plan.commit(open.cursor_row()).summary.id.clone();
        self.selection.update(cx, |selection, cx| {
            selection.select(Selected::Commit(id), cx)
        });
    }

    fn reveal_cursor(&self) {
        if let Some(open) = &self.open {
            let line = open.plan.len() - 1 - open.cursor_row();
            self.list.scroll_to_reveal_item(line);
        }
    }

    /// Opens the message of the focused commit, or of the one it is melded into. A commit that is
    /// only picked is reworded then.
    fn write_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut target = None;
        self.change(cx, |open| {
            let row = open.cursor_row();
            let row = open.plan.target(row).unwrap_or(row);
            let action = open.plan.action(row);
            if action == Action::Drop || action.melds() {
                return;
            }
            if !open.plan.has_message(row) {
                open.change(|plan| plan.set_action(&[row], Action::Reword));
            }
            target = Some((open.plan.key(row), open.plan.message(row)));
        });
        let Some((key, message)) = target else { return };
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 12)
                .placeholder("Commit message")
                .default_value(message.clone())
        });
        field.update(cx, |field, cx| {
            // Behind the subject, which is what is changed most.
            let end = message.find('\n').unwrap_or(message.len());
            field.set_selected_range(end..end, cx);
        });
        let changes = cx.subscribe(&field, move |view, field, event, cx| {
            if let InputEvent::Change = event {
                let message = field.read(cx).value().to_string();
                view.change(cx, |open| {
                    if let Some(row) = open.plan.row_of(key) {
                        // One step back for the whole message, not for each letter.
                        open.plan.set_message(row, message);
                    }
                });
            }
        });
        window.focus(&field.focus_handle(cx), cx);
        if let Some(open) = &mut self.open {
            let before = open.plan.rows();
            if open.past.last() != Some(&before) {
                open.past.push(before);
                open.future.clear();
            }
            open.writing = Some(Writing {
                key,
                field,
                _changes: changes,
            });
            self.list.remeasure_items(0..open.plan.len());
        }
        cx.notify();
    }

    /// Closes the message being written, if there is one, and goes back to the list.
    fn leave_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && open.writing.take().is_some()
        {
            // Nothing was changed after all.
            if open.past.last() == Some(&open.plan.rows()) {
                open.past.pop();
            }
            self.list.remeasure_items(0..open.plan.len());
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn drag_over(&mut self, held: usize, gap: usize, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && let Some(row) = open.plan.row_of(held)
        {
            let gap = open.plan.gap_for(row, gap);
            if (open.over.as_ref()).is_none_or(|over| (over.key, over.gap) != (held, gap)) {
                let order = open.plan.order_after(&open.held(held), row, gap);
                open.over = Some(Over {
                    key: held,
                    gap,
                    order,
                });
                cx.notify();
            }
        }
    }

    fn drop_at_gap(&mut self, held: usize, cx: &mut Context<Self>) {
        self.change(cx, |open| {
            let (Some(over), Some(row)) = (open.over.take(), open.plan.row_of(held)) else {
                return;
            };
            let rows = open.held(held);
            open.change(|plan| plan.move_to(&rows, row, over.gap));
        });
    }

    /// What is wrong with the plan itself.
    fn problem(&self, open: &Open) -> Option<String> {
        let first = open.plan.range().base.is_none();
        match open.follows.problems[..] {
            [] => (first && open.follows.outcome.is_empty())
                .then(|| "That would leave no commit at all.".to_owned()),
            [row] => {
                let id = open.plan.commit(row).summary.id.short(7);
                let problem = open.plan.problem(row).unwrap_or_default();
                Some(format!("{id}: {problem}."))
            }
            [_, _, ..] => {
                let n = open.follows.problems.len();
                Some(format!("{n} commits can't be done as planned."))
            }
        }
    }

    /// Why the plan can't be carried out now.
    fn refusal(&self, open: &Open, cx: &App) -> Option<SharedString> {
        let repo = self.operations.repo().read(cx);
        if let Some(busy) = self.operations.busy(cx) {
            return Some(busy.into());
        }
        if repo.head() != Some(&open.plan.range().head) {
            return Some("HEAD has moved since these commits were read".into());
        }
        if let Some(problem) = self.problem(open) {
            return Some(problem.into());
        }
        open.follows.idle.then(|| NOTHING.into())
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        if open.sent.is_some() || self.refusal(open, cx).is_some() {
            return;
        }
        let stash = open.stash && quick::is_dirty(self.operations.repo().read(cx));
        let along = open.along && !open.follows.moved.is_empty();
        let write = LocalWrite::RebasePlan(open.plan.to_write(stash, along));
        if let Some(open) = &mut self.open {
            open.writing = None;
            open.sent = Some(Sent {
                kind: JobKind::Write(write.clone()),
                progress: None,
            });
        }
        self.operations.write(write);
        cx.notify();
    }

    /// Gives up the plan, and asks first where that would lose any work.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else { return };
        if open.sent.is_some() {
            return;
        }
        if !open.plan.is_edited() {
            self.close(cx);
            return;
        }
        let this = cx.weak_entity();
        Form::new("Discard this plan?")
            .check(|_, _| {
                Verdict::ready("Discard plan")
                    .danger()
                    .lose("What you planned for these commits is lost. The commits stay.")
            })
            .open(self.operations.repo(), window, cx, move |_, _, cx| {
                let _ = this.update(cx, |view, cx| view.close(cx));
            });
    }

    fn read_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.take() else { return };
        let from = open.plan.range().from.clone();
        self.operations.set_planning(false);
        cx.emit(Toggled);
        self.operations.clone().plan_rebase(from, window, cx);
    }

    fn header(&self, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let range = open.plan.range();
        let branch = self.operations.repo().read(cx).head_name();
        let commits = count(open.plan.len(), "commit");
        let about = match (&range.from, &range.base) {
            (RebaseFrom::Onto(onto), _) => format!("{commits}, onto {}", shown(onto)),
            (_, Some(base)) => {
                let subject = &range.base_subject;
                format!("{commits}, on top of {} {subject}", base.short(7))
            }
            (_, None) => format!("{commits}, from the first one on"),
        };
        let busy = open.sent.is_some();
        h_flex()
            .flex_none()
            .h(px(40.))
            .px_3()
            .gap_2()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(
                Icon::new(IconName::ListOrdered)
                    .size(px(15.))
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format!("Rebase {branch}")),
            )
            .child(
                div()
                    .debug_selector(|| "rebase:about".to_owned())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.muted)
                    .child(about),
            )
            .child(
                Button::new("rebase-undo")
                    .debug_selector(|| "rebase:undo".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Undo2)
                    .disabled(busy || open.past.is_empty())
                    .tooltip_with_action("Undo", &keys::UndoChange, Some(keys::LIST))
                    .on_click(cx.listener(|view, _, window, cx| view.undo(window, cx))),
            )
            .child(
                Button::new("rebase-redo")
                    .debug_selector(|| "rebase:redo".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Redo2)
                    .disabled(busy || open.future.is_empty())
                    .tooltip_with_action("Redo", &keys::RedoChange, Some(keys::LIST))
                    .on_click(cx.listener(|view, _, window, cx| view.redo(window, cx))),
            )
            .into_any_element()
    }

    /// What the user should know before starting.
    fn warnings(&self, open: &Open, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let palette = cx.palette().clone();
        let range = open.plan.range();
        let effect = open.follows.effect;
        let line = |selector: &'static str, icon, color, text: String| {
            h_flex()
                .debug_selector(move || format!("rebase:{selector}"))
                .items_start()
                .gap_2()
                .child(
                    div()
                        .pt(px(2.))
                        .child(Icon::new(icon).size(px(14.)).text_color(color)),
                )
                .child(div().flex_1().min_w_0().child(text))
        };
        let mut lines = Vec::new();
        if open.sent.is_none()
            && let Some(problem) = self.problem(open)
        {
            let icon = IconName::CircleAlert;
            lines.push(line("impossible", icon, palette.danger, problem).into_any_element());
        }
        if self.operations.repo().read(cx).head() != Some(&range.head) && open.sent.is_none() {
            let text = "HEAD has moved since these commits were read.".to_owned();
            lines.push(
                line("moved", IconName::TriangleAlert, palette.danger, text)
                    .items_center()
                    .child(
                        Button::new("rebase-again")
                            .debug_selector(|| "rebase:again".to_owned())
                            .xsmall()
                            .label("Read them again")
                            .tooltip("Starts a new plan")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.read_again(window, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        if effect.pushed > 0 {
            let text = quick::pushed(effect.pushed);
            let icon = IconName::TriangleAlert;
            lines.push(line("pushed", icon, palette.warning, text).into_any_element());
        }
        let rewritten = &open.follows.rewritten;
        let merges = (0..open.plan.len())
            .filter(|row| rewritten[*row] && open.plan.commit(*row).is_merge())
            .count();
        let made_again = match merges {
            0 => None,
            1 => Some("1 merge is made again. Conflicts you resolved in it can come back."),
            _ => Some("Merges are made again. Conflicts you resolved in them can come back."),
        };
        if let Some(text) = made_again {
            let icon = IconName::GitMerge;
            lines.push(line("merges", icon, palette.warning, text.to_owned()).into_any_element());
        }
        if range.merges_left_out > 0 {
            let text = format!(
                "{} left out: the commits go there in one line.",
                match range.merges_left_out {
                    1 => "1 merge is".to_owned(),
                    n => format!("{n} merges are"),
                }
            );
            lines.push(line("flat", IconName::Info, palette.muted, text).into_any_element());
        }
        let there = range.commits.iter().filter(|c| c.already_there).count();
        if there > 0 {
            let text = format!(
                "{} there already with the same changes, and dropped here.",
                match there {
                    1 => "1 commit is".to_owned(),
                    n => format!("{n} commits are"),
                }
            );
            lines.push(line("there", IconName::Info, palette.muted, text).into_any_element());
        }
        lines
    }

    /// The choices, and the button that does it.
    fn footer(&self, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let effect = open.follows.effect;
        let busy = open.sent.is_some();
        let refusal = self.refusal(open, cx);
        let warnings = self.warnings(open, cx);
        let dirty = quick::is_dirty(self.operations.repo().read(cx));
        let stash = dirty.then(|| {
            div().debug_selector(|| "rebase:stash".to_owned()).child(
                Checkbox::new("rebase-stash")
                    .small()
                    .label("Stash uncommitted changes meanwhile")
                    .checked(open.stash)
                    .disabled(busy)
                    .tooltip(if open.stash {
                        quick::STASHED
                    } else {
                        "git refuses to start with uncommitted changes"
                    })
                    .on_click(cx.listener(|view, on: &bool, _, cx| {
                        let on = *on;
                        view.change(cx, |open| open.stash = on);
                    })),
            )
        });
        let moved = &open.follows.moved;
        let along = (open.plan.range().update_refs.is_some() && !moved.is_empty()).then(|| {
            let names = match &moved[..] {
                [one] => one.clone(),
                [one, two] => format!("{one} and {two}"),
                more => count(more.len(), "other branch"),
            };
            div().debug_selector(|| "rebase:along".to_owned()).child(
                Checkbox::new("rebase-along")
                    .small()
                    .label(format!("Move {names} along"))
                    .checked(open.along)
                    .disabled(busy)
                    .tooltip(format!(
                        "They point at commits that change: {}. Otherwise they stay at the old \
                         ones.",
                        moved.join(", ")
                    ))
                    .on_click(cx.listener(|view, on: &bool, _, cx| {
                        let on = *on;
                        view.change(cx, |open| open.along = on);
                    })),
            )
        });
        let choices = [stash, along].into_iter().flatten().collect::<Vec<_>>();
        let mut does = Vec::new();
        for (n, what) in [
            (effect.rewritten, "rewrites"),
            (effect.melded, "melds"),
            (effect.dropped, "drops"),
        ] {
            if n > 0 {
                let unit = if does.is_empty() {
                    count(n, "commit")
                } else {
                    n.to_string()
                };
                does.push(format!("{what} {unit}"));
            }
        }
        let label = match &open.sent {
            Some(sent) => progress(sent.progress.as_deref()),
            None if does.is_empty() => "Start rebase".to_owned(),
            None => format!("Start rebase: {}", does.join(", ")),
        };
        let said = label.clone();
        let start = Button::new("rebase-start")
            .debug_selector(move || format!("rebase:start:{said}"))
            .primary()
            .small()
            .label(label)
            .loading(busy)
            .disabled(refusal.is_some() || busy)
            .on_click(cx.listener(|view, _, _, cx| view.start(cx)));
        let start = match &refusal {
            Some(reason) => start.tooltip(reason.clone()),
            None => start.tooltip_with_action(
                "Carry out the plan",
                &keys::StartRebase,
                Some(keys::LIST),
            ),
        };
        v_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.border)
            .children(warnings)
            .when(!choices.is_empty(), |footer| {
                footer.child(h_flex().flex_wrap().gap_x_4().gap_y_1().children(choices))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "rebase:refusal".to_owned())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.muted)
                            // Anything else that is in the way has a line above.
                            .when(!busy && open.follows.idle, |line| line.child(NOTHING)),
                    )
                    .child(
                        Button::new("rebase-cancel")
                            .debug_selector(|| "rebase:cancel".to_owned())
                            .small()
                            .label("Cancel")
                            .disabled(busy)
                            .tooltip_with_action(
                                "Leave every commit as it is",
                                &keys::CancelRebase,
                                Some(keys::LIST),
                            )
                            .on_click(cx.listener(|view, _, window, cx| view.cancel(window, cx))),
                    )
                    .child(start),
            )
            .into_any_element()
    }
}

/// `Rebasing (3/7)`, which git ends with a carriage return, as a button says it.
fn progress(said: Option<&str>) -> String {
    let step = said.and_then(|said| said.strip_prefix("Rebasing (")?.strip_suffix(')'));
    match step.and_then(|step| step.split_once('/')) {
        Some((at, of)) => format!("Rebasing, {at} of {of}"),
        None => "Rebasing".to_owned(),
    }
}

impl Render for RebaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Not while the list draws its rows, when it is busy with itself.
        self.wide = self.list.viewport_bounds().size.width >= rows::WIDE;
        if let Some(open) = &mut self.open {
            // Let go outside the list, or given up.
            if !cx.has_active_drag() {
                open.over = None;
            }
            if open.settle(cx.background_executor().now(), cx.reduce_motion()) {
                window.request_animation_frame();
            }
        }
        let Some(open) = &self.open else {
            return div().into_any_element();
        };
        let palette = cx.palette().clone();
        let left = v_flex()
            .size_full()
            .child(self.header(open, cx))
            .child(self.commits(open, window, cx))
            .child(self.footer(open, cx));
        let right = v_flex()
            .size_full()
            .bg(palette.panel)
            .child(self.result(open, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(self.details.clone()),
            );
        let width = Settings::get(cx).details_width;
        div()
            .id("rebase")
            .debug_selector(|| "rebase".to_owned())
            .size_full()
            .bg(palette.background)
            .text_color(palette.text)
            .font_family(cx.theme().font_family.clone())
            .child(
                h_resizable("rebase-panels")
                    .child(resizable_panel().child(left))
                    .child(
                        resizable_panel()
                            .size(px(width))
                            .size_range(px(240.)..px(800.))
                            .child(right),
                    ),
            )
            .into_any_element()
    }
}
