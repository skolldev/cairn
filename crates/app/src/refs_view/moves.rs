//! What moves in the sidebar for a moment: the rows under a folder that was just opened or closed,
//! with its chevron, and the mark of the current branch on its way to another. Each move belongs to
//! something the user did, never to a row, so that none plays again when a row scrolls back in.

use std::time::Instant;

use gpui::{App, Radians, Window, radians};

use super::row::indent;
use super::rows::{Row, Tree};
use super::{ROW_HEIGHT, RefsView};
use crate::motion::Glide;

/// How far the rows under a folder still have to go when it opens or closes. A part of a row, so
/// that no name ever covers another one, however many rows came or went.
const SHIFT: f32 = 6.;

/// A folder or section that was just opened or closed.
pub(super) struct Fold {
    id: String,
    /// How far open it is: 0 to 1.
    open: Glide,
    /// Whether rows came or went with it. An empty section only turns its chevron.
    shifts: bool,
}

impl Fold {
    /// `last` is the one before: the same folder pressed again turns back from where it is.
    pub fn turn(last: Option<Self>, id: &str, opens: bool, shifts: bool, now: Instant) -> Self {
        let goal = f32::from(u8::from(opens));
        let mut open = match last {
            Some(last) if last.id == id => last.open,
            _ => Glide::at(1. - goal),
        };
        open.go(goal, now);
        Self {
            id: id.to_owned(),
            open,
            shifts,
        }
    }

    /// What is left of the way: below 0 while it opens, above while it closes, and 0 at the end.
    fn left(&self, now: Instant) -> f32 {
        self.open.value(now) - self.open.goal()
    }
}

/// The mark of the current branch, on its way from the row of the last one. Both are measured from
/// the top left of the list's first row.
pub(super) struct Mark {
    x: Glide,
    y: Glide,
}

/// Where what moves is in the frame being drawn.
#[derive(Clone, Copy, Default)]
pub(super) struct Moves {
    fold: Option<Folding>,
    /// How far the current branch's mark is from its row.
    pub mark: (f32, f32),
}

#[derive(Clone, Copy)]
struct Folding {
    row: usize,
    left: f32,
    shifts: bool,
}

impl Moves {
    /// How far down row `ix` is from its place.
    pub fn shift(&self, ix: usize) -> f32 {
        match self.fold {
            Some(fold) if fold.shifts && ix > fold.row => SHIFT * fold.left,
            _ => 0.,
        }
    }

    /// How far the chevron of row `ix` is turned from the way it will point.
    pub fn turn(&self, ix: usize) -> Option<Radians> {
        self.fold
            .filter(|fold| fold.row == ix)
            .map(|fold| radians(std::f32::consts::FRAC_PI_2 * fold.left))
    }
}

impl RefsView {
    /// Where things are now, and another frame while any of them moves.
    pub(super) fn moves(&mut self, window: &Window, cx: &App) -> Moves {
        if self.fold.is_none() && self.mark.is_none() {
            return Moves::default();
        }
        let now = cx.background_executor().now();
        self.fold.take_if(|fold| !fold.open.moving(now));
        let to = self.mark.as_ref().and_then(|_| self.mark_place());
        // Rows that came or went on the way leave it nowhere to go, and it is at its row at once.
        self.mark
            .take_if(|mark| !mark.y.moving(now) || to != Some((mark.x.goal(), mark.y.goal())));
        if self.fold.is_some() || self.mark.is_some() {
            window.request_animation_frame();
        }
        Moves {
            fold: self.fold.as_ref().and_then(|fold| {
                Some(Folding {
                    row: self.row_of(&fold.id)?,
                    left: fold.left(now),
                    shifts: fold.shifts,
                })
            }),
            mark: self.mark.as_ref().map_or((0., 0.), |mark| {
                let left = |glide: &Glide| glide.value(now) - glide.goal();
                (left(&mark.x), left(&mark.y))
            }),
        }
    }

    /// Where the mark of the current branch belongs, if that has a row.
    fn mark_place(&self) -> Option<(f32, f32)> {
        let current = |row: &Row| matches!(row, Row::Ref { current: true, .. });
        self.place_of(current)
    }

    fn place_of(&self, is_it: impl Fn(&Row) -> bool) -> Option<(f32, f32)> {
        let ix = self.rows.iter().position(is_it)?;
        Some((indent(&self.rows[ix]), ROW_HEIGHT * ix as f32))
    }

    /// Sends the mark to the current branch from `before`, the one that was current.
    pub(super) fn move_mark(&mut self, before: &cairn_repo::RefName, cx: &App) {
        let same = self.tree.as_ref().and_then(Tree::current) == Some(before);
        if same || cx.reduce_motion() {
            return;
        }
        let now = cx.background_executor().now();
        let from = match self.mark.take() {
            Some(mark) => Some((mark.x.value(now), mark.y.value(now))),
            None => self.place_of(|row| row.name() == Some(before)),
        };
        let (Some((from_x, from_y)), Some((to_x, to_y))) = (from, self.mark_place()) else {
            return;
        };
        // It comes in at the edge of what is on screen, or a far one would only flash by.
        let list = self.scroll.0.borrow().base_handle.clone();
        let top = -f32::from(list.offset().y);
        let bottom = top + f32::from(list.bounds().size.height);
        let mut mark = Mark {
            x: Glide::at(from_x),
            y: Glide::at(from_y.clamp(top - ROW_HEIGHT, bottom)),
        };
        mark.x.go(to_x, now);
        mark.y.go(to_y, now);
        self.mark = Some(mark);
    }
}
