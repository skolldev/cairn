//! A whole file in the diff's place: the same lines, numbers, colours, selection and keys, for a
//! view that has more to say of each line than what changed, as blame does.
//!
//! That view keeps the strip left of the line numbers to itself, and draws there what it knows,
//! at the places [`rows_on_screen`](DiffView::rows_on_screen) gives.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use cairn_diff::{DiffBody, DiffLine, FileDiff, Highlights, Hunk, LineKind, TextDiff};
use gpui::{App, Context, Entity, Hsla, Pixels, Window, px};
use gpui_component::menu::PopupMenu;

use super::document::{At, Document, Options, Row};
use super::geometry::Numbers;
use super::{Body, DiffRows, DiffView, Goal, Shown, text};
use crate::operations::Operations;
use crate::selection::Selection;
use crate::theme::Palette;

/// What sets the view apart from one that shows a diff.
pub(super) struct Plain {
    /// The key context its keys are bound in.
    pub context: &'static str,
    /// How wide the strip is that isn't this view's.
    pub margin: Pixels,
    pub look: Option<Look>,
    pub menu: Menu,
}

/// How a line looks beyond its text.
pub type Look = Rc<dyn Fn(usize) -> Marks>;
/// Adds to the menu of a right click what can be done with the line it was on.
pub type Menu = Rc<dyn Fn(PopupMenu, usize, &mut Window, &mut App) -> PopupMenu>;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Marks {
    /// Behind the whole line.
    pub behind: Option<Hsla>,
    /// A thin line above it.
    pub above: Option<Hsla>,
}

/// A file's lines, laid out. Making one takes a while for a long file, so it is done off the UI
/// thread.
pub struct FileText(Document);

impl FileText {
    /// `lines` have no line breaks.
    pub fn new(lines: &[Vec<u8>]) -> Self {
        let line = |(at, content): (usize, &Vec<u8>)| DiffLine {
            kind: LineKind::Context,
            old_number: None,
            new_number: Some(at as u32 + 1),
            content: content.clone(),
            no_newline: false,
            changed: Vec::new(),
        };
        let count = lines.len() as u32;
        let hunk = Hunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines: count,
            section: String::new(),
            lines: lines.iter().enumerate().map(line).collect(),
        };
        let columns: Vec<u32> = (lines.iter())
            .map(|line| text::columns(line) as u32)
            .collect();
        let diff = FileDiff {
            old_path: None,
            new_path: None,
            old_mode: None,
            new_mode: None,
            body: DiffBody::Text(TextDiff {
                hunks: vec![hunk],
                highlights: None,
            }),
        };
        let options = Options {
            split: false,
            context: 0,
            asked: 0,
            revealed: Vec::new(),
            noted: Vec::new(),
        };
        let rows = (0..count).map(|line| Row::Line(At { hunk: 0, line }));
        Self(Document::of_file(
            Arc::new(diff),
            options,
            rows.collect(),
            columns,
        ))
    }
}

impl DiffView {
    /// A view of whole files, which follows nothing: whoever makes it says what it shows.
    pub fn plain(
        operations: Operations,
        selection: Entity<Selection>,
        context: &'static str,
        menu: Menu,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_global::<crate::settings::Settings>(|view, cx| view.settings_changed(cx)),
            cx.observe_global::<Palette>(|view, cx| {
                view.drawn.clear();
                cx.notify();
            }),
        ];
        let mut view = Self::empty(operations, selection, subscriptions, cx);
        view.plain = Some(Plain {
            context,
            margin: px(0.),
            look: None,
            menu,
        });
        view
    }

    /// Shows a file, with the line `at` as far below the top of the view as said, or from its top.
    /// `cursor` is the line the keyboard is on.
    pub fn show_text(
        &mut self,
        FileText(document): FileText,
        at: Option<(usize, f64)>,
        cursor: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let last = document.rows.len().checked_sub(1);
        self.reset();
        self.drawn.clear();
        self.marks.clear();
        self.layouts += 1;
        // Only a diff's answer is told from another by its request.
        self.shown = Some(Shown {
            request: super::no_request(),
            diff: None,
            body: Body::Rows(Box::new(DiffRows {
                id: self.layouts,
                document,
                numbers: Numbers::One,
                combined: false,
            })),
        });
        self.cursor = last.map(|last| cursor.unwrap_or(0).min(last));
        self.goal = Some(match (at, last) {
            (Some((row, y)), Some(last)) => Goal::Hold {
                row: row.min(last),
                y,
            },
            _ => Goal::Top,
        });
        cx.notify();
    }

    pub fn clear_text(&mut self, cx: &mut Context<Self>) {
        self.shown = None;
        self.reset();
        self.drawn.clear();
        cx.notify();
    }

    /// Colours the file on screen, as far down as they are known.
    pub fn set_colors(&mut self, highlights: Arc<Highlights>, cx: &mut Context<Self>) {
        let Some(Shown {
            body: Body::Rows(rows),
            ..
        }) = &mut self.shown
        else {
            return;
        };
        if let Some(diff) = Arc::get_mut(&mut rows.document.diff)
            && let DiffBody::Text(text) = &mut diff.body
        {
            text.highlights = Some(highlights);
            self.drawn.clear();
            cx.notify();
        }
    }

    pub fn set_margin(&mut self, margin: Pixels) {
        if let Some(plain) = &mut self.plain {
            plain.margin = margin;
        }
    }

    pub fn set_look(&mut self, look: Look) {
        if let Some(plain) = &mut self.plain {
            plain.look = Some(look);
        }
    }

    pub(super) fn margin(&self) -> Pixels {
        self.plain.as_ref().map_or(px(0.), |plain| plain.margin)
    }

    /// The lines on screen as of the last layout, each with how far below the view's top it
    /// starts, and its height.
    pub fn rows_on_screen(&self) -> Vec<(usize, Pixels, Pixels)> {
        if self.document().is_none() || !self.geometry.is_ready() {
            return Vec::new();
        }
        let y = self.scroll.y();
        let place = |row| {
            let top = self.geometry.top(row);
            let height = self.geometry.top(row + 1) - top;
            (row, px((top - y) as f32), px(height as f32))
        };
        let rows: Range<usize> = self.geometry.visible(y, self.scroll.height());
        rows.map(place).collect()
    }

    /// The line at this height of the window, if the pointer is over one.
    pub fn line_at(&self, y: Pixels) -> Option<usize> {
        let bounds = self.scroll.viewport();
        self.document()?;
        if y < bounds.top() || y >= bounds.bottom() || !self.geometry.is_ready() {
            return None;
        }
        let y = f64::from(f32::from(y - bounds.top())) + self.scroll.y();
        self.geometry.row_at(y)
    }

    /// The line the keyboard is on.
    pub fn cursor_line(&self) -> Option<usize> {
        self.cursor
    }

    /// How far below the top of the view a line starts.
    pub fn top_of(&self, line: usize) -> f64 {
        self.geometry.top(line) - self.scroll.y()
    }

    /// The line at the top of the view, and how far below it that starts.
    pub fn position(&self) -> Option<(usize, f64)> {
        self.document()?;
        let row = self.top_row()?;
        Some((row, self.top_of(row)))
    }

    /// Puts the keyboard on a line, and scrolls as little as it takes to show it.
    pub fn go_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        self.cursor = Some(line);
        self.goal = Some(Goal::GlideTo(line..line + 1));
        cx.notify();
    }

    /// The number of the line the keyboard is on in the newer side, counted from 0.
    pub fn line_in_file(&self) -> Option<usize> {
        let document = self.document()?;
        let number = document.number_of(super::Side::New, self.cursor?)?;
        Some(number as usize - 1)
    }
}
