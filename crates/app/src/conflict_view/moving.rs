//! Going from conflict to conflict and from line to line, and scrolling the two sides and the
//! result together.

use std::rc::Rc;

use gpui::{App, Context, Entity, Focusable as _, Window};
use gpui_component::input::{EditorState, RopeExt as _};

use super::sides::Sides;
use super::{ConflictView, Goal, Pane};

impl ConflictView {
    pub(super) fn go_to(&mut self, index: usize, glide: bool, cx: &mut Context<Self>) {
        let Some(ready) = self.draft_mut() else {
            return;
        };
        ready.current = Some(index);
        ready.draft.set_current(Some(index), cx);
        let slot = self.cursor.map_or(0, |(_, slot)| slot);
        let row = self.draft().and_then(|ready| ready.sides.first_line(index));
        self.cursor = row.map(|row| (row, slot));
        self.goal = Some(if glide {
            Goal::GlideTo(index)
        } else {
            Goal::Conflict(index)
        });
        cx.notify();
    }

    pub(super) fn go_on(&mut self, next: bool, cx: &mut Context<Self>) {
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
        self.go_to(to, true, cx);
    }

    /// To the next conflict with markers left, round the end if need be.
    pub(super) fn go_to_open(&mut self, cx: &mut Context<Self>) {
        let Some(ready) = self.draft() else {
            return;
        };
        let states = &ready.draft.states;
        let from = ready.current.map_or(0, |current| current + 1);
        let order = (from..states.len()).chain(0..from.min(states.len()));
        if let Some(index) = order.into_iter().find(|index| states[*index].open) {
            self.go_to(index, true, cx);
        }
    }

    pub(super) fn move_cursor(&mut self, by: isize, cx: &mut Context<Self>) {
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

    pub(super) fn page(&mut self, down: bool, cx: &mut Context<Self>) {
        let line = self
            .metrics
            .as_ref()
            .map_or(20., |m| f64::from(f32::from(m.line)));
        let by = (self.scroll.height() - 2. * line).max(line);
        self.scroll.by(0., if down { by } else { -by });
        let rows = (by / line) as isize;
        self.move_cursor(if down { rows } else { -rows }, cx);
    }

    pub(super) fn move_side(&mut self, slot: usize, cx: &mut Context<Self>) {
        if let Some((row, _)) = self.cursor {
            self.cursor = Some((row, slot));
            cx.notify();
        }
    }

    pub(super) fn toggle_base(&mut self, index: usize, cx: &mut Context<Self>) {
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

    pub(super) fn set_split(&mut self, split: bool) {
        if let Some(ready) = self.draft_mut() {
            ready.split = split;
        }
        self.lay_out_again();
        if let Some(current) = self.current() {
            self.goal = Some(Goal::Conflict(current));
        }
    }

    pub(super) fn lay_out_again(&mut self) {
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

    /// Takes the result along while the sides glide to another conflict, `left` of the way from it.
    pub(super) fn glide_result(&mut self, left: f64, cx: &mut Context<Self>) {
        let Some((from, to)) = self.result_way else {
            return;
        };
        if left == 0. {
            self.result_way = None;
        }
        if let Some(ready) = self.draft() {
            let y = (to + (from - to) * left).round();
            let editor = ready.draft.editor.clone();
            editor.update(cx, |editor, cx| editor.set_scroll_y_f64(-y, cx));
        }
        self.synced = self.scroll.y();
    }

    /// Where the same place is in both parts: from the top of the sides, and of the result.
    pub(super) fn anchors(&self, line: f64, cx: &App) -> Vec<(f64, f64)> {
        let Some(ready) = self.draft() else {
            return Vec::new();
        };
        let text = ready.draft.editor.read(cx).text();
        let rows = text.lines_len();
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
    pub(super) fn follow_sides(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn follow_caret(&mut self, window: &Window, cx: &mut Context<Self>) {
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
    pub(super) fn follow_result(&mut self, cx: &mut Context<Self>) {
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
}

/// The height of the editor's lines and of what it shows. `None` before it was drawn.
fn view_of(editor: &Entity<EditorState>, cx: &App) -> Option<(f64, f64)> {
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
