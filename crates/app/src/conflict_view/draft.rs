//! The result as the user edits it. Its text is what goes to disk, git's markers included where a
//! conflict isn't resolved yet, so nothing about a resolution is kept anywhere else: undo, a line
//! typed by hand and a click on a side all come to the same.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use cairn_repo::merge::{Lines, Marker, Merge, Pick, Resolution, Source, marker};
use cairn_repo::{Conflict, ConflictSeen, Span};
use gpui::{App, AppContext as _, Context, Entity, HighlightStyle, Hsla, SharedString, Window};
use gpui_component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputEditsEvent, InputHighlighter,
    LineDecoration, LineDecorationProvider, Rope, RopeExt as _,
};

use super::codec::Codec;
use super::sides::Comparisons;
use crate::theme::{ActivePalette, Palette};

/// What a draft starts from, made off the UI thread.
pub struct Start {
    pub conflict: Arc<Conflict>,
    pub merge: Arc<Merge>,
    pub fresh: Option<Arc<[u8]>>,
    pub comparisons: Arc<Comparisons>,
    pub codec: Codec,
    text: String,
    ranges: Vec<Range<usize>>,
    states: Vec<State>,
}

impl Start {
    /// `None` if the file's bytes can't be edited as text.
    pub fn new(
        conflict: Arc<Conflict>,
        merge: Arc<Merge>,
        fresh: Option<Arc<[u8]>>,
    ) -> Option<Self> {
        let versions = [&merge.base, &merge.ours, &merge.theirs, &merge.file];
        let codec = Codec::new(&versions.map(|lines| &**lines.content()))?;
        let mut text = String::new();
        let mut ranges = Vec::new();
        let mut done = 0;
        for index in 0..merge.conflicts() {
            let at = merge.conflict(index).file.clone();
            text.push_str(&codec.decode(merge.file.slice(done..at.start)));
            let start = text.len();
            text.push_str(&codec.decode(merge.file.slice(at.clone())));
            ranges.push(start..text.len());
            done = at.end;
        }
        text.push_str(&codec.decode(merge.file.slice(done..merge.file.len())));
        let states = (0..merge.conflicts())
            .map(|index| State::open(&merge, merge.file.slice(merge.conflict(index).file.clone())))
            .collect();
        Some(Self {
            comparisons: Arc::new(Comparisons::new(&merge)),
            conflict,
            merge,
            fresh,
            codec,
            text,
            ranges,
            states,
        })
    }
}

/// Where a line of the result comes from, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Marker,
    Of(Source),
    Written,
}

/// What has become of one conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub resolution: Resolution,
    /// Markers are left in it.
    pub open: bool,
    /// By line.
    tints: Vec<Tint>,
}

impl State {
    fn open(merge: &Merge, text: &[u8]) -> Self {
        let mut part = Tint::Written;
        let line = |line: &[u8]| match marker(line, merge.marker_size()) {
            Some(marker) => {
                part = match marker {
                    Marker::Start => Tint::Of(Source::Ours),
                    Marker::Base => Tint::Of(Source::Base),
                    Marker::Separator => Tint::Of(Source::Theirs),
                    Marker::End => Tint::Written,
                };
                Tint::Marker
            }
            None => part,
        };
        Self {
            resolution: Resolution::Open,
            open: true,
            tints: text.split_inclusive(|&b| b == b'\n').map(line).collect(),
        }
    }

    /// `wanted` is what was last chosen, which says more than the text where a line is on both
    /// sides.
    fn of(merge: &Merge, index: usize, text: &[u8], wanted: Option<&Resolution>) -> Self {
        if !merge.markers(&Lines::new(text)).is_empty() {
            return Self::open(merge, text);
        }
        let resolution = match wanted {
            Some(wanted) if *merge.text(index, wanted) == *text => wanted.clone(),
            _ => merge.recognise(index, text),
        };
        let tints = match &resolution {
            Resolution::Lines(picks) => picks.iter().map(|pick| Tint::Of(pick.source)).collect(),
            _ => {
                let lines = text.split_inclusive(|&b| b == b'\n');
                lines.map(|_| Tint::Written).collect()
            }
        };
        Self {
            resolution,
            open: false,
            tints,
        }
    }

    pub fn has(&self, pick: Pick) -> bool {
        matches!(&self.resolution, Resolution::Lines(picks) if picks.contains(&pick))
    }
}

/// What the editor asks for as it draws.
#[derive(Default)]
struct Shared {
    /// The rows of each conflict and what is in them.
    regions: Vec<(Range<usize>, Vec<Tint>, bool)>,
    current: Option<usize>,
    /// Colours of the code by row. Rows typed since they were read have none.
    spans: Vec<Arc<[Span]>>,
    palette: Option<Palette>,
}

pub struct Draft {
    pub conflict: Arc<Conflict>,
    pub merge: Arc<Merge>,
    pub comparisons: Arc<Comparisons>,
    pub fresh: Option<Arc<[u8]>>,
    pub codec: Codec,
    pub editor: Entity<EditorState>,
    /// Where each conflict is in the text.
    ranges: Vec<Range<usize>>,
    pub states: Vec<State>,
    /// What was last chosen for each.
    wanted: Vec<Option<Resolution>>,
    /// What the next save is based on.
    pub saw: ConflictSeen,
    /// Whether the file can be run, where the sides disagree and the user has said.
    pub executable: Option<bool>,
    /// Counts the changes to the text. The file on disk has `saved`.
    pub revision: u64,
    pub saved: u64,
    shared: Rc<RefCell<Shared>>,
}

impl Draft {
    pub fn new(start: Start, window: &mut Window, cx: &mut App) -> Self {
        let shared = Rc::new(RefCell::new(Shared::default()));
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .soft_wrap(false)
                .indent_guides(false)
                .folding(false)
                // It is a merge of two texts that are done, not a place to write new ones.
                .auto_close(false)
                .scroll_beyond_last_line(None);
            let highlighter = shared.clone();
            state.set_highlighter_factory(
                Rc::new(move |_| {
                    Some(Box::new(Colours {
                        shared: highlighter.clone(),
                        text: Rope::default(),
                    }))
                }),
                cx,
            );
            state.set_value(SharedString::from(start.text), window, cx);
            state.create_line_decorations_collection(Rc::new(Tints(shared.clone())), cx);
            state
        });
        let count = start.ranges.len();
        let mut draft = Self {
            saw: start.conflict.seen.clone(),
            executable: None,
            conflict: start.conflict,
            merge: start.merge,
            comparisons: start.comparisons,
            fresh: start.fresh,
            codec: start.codec,
            editor,
            ranges: start.ranges,
            states: start.states,
            wanted: vec![None; count],
            revision: 0,
            saved: 0,
            shared,
        };
        draft.share(cx);
        draft
    }

    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_string()
    }

    /// What a save writes.
    pub fn content(&self, cx: &App) -> Arc<[u8]> {
        self.codec.encode(&self.text(cx)).into()
    }

    pub fn is_changed(&self) -> bool {
        self.revision != self.saved
    }

    /// How many conflicts have markers left.
    pub fn open(&self) -> usize {
        self.states.iter().filter(|state| state.open).count()
    }

    /// Whether markers are left anywhere, those pasted outside a conflict too.
    pub fn has_markers(&self, content: &Arc<[u8]>) -> bool {
        !self.merge.markers(&Lines::new(content.clone())).is_empty()
    }

    /// The rows of a conflict in the text.
    pub fn rows(&self, index: usize, cx: &App) -> Range<usize> {
        let text = self.editor.read(cx).text();
        rows(text, &self.ranges[index])
    }

    pub fn start_of(&self, index: usize) -> usize {
        self.ranges[index].start
    }

    /// The conflict the caret is in.
    pub fn at_caret(&self, cx: &App) -> Option<usize> {
        let offset = self.editor.read(cx).cursor();
        let within = |range: &Range<usize>| range.start <= offset && offset < range.end.max(1);
        self.ranges.iter().position(within)
    }

    /// Puts what these resolutions come to in place of their conflicts, as one step to undo.
    pub fn resolve(
        &mut self,
        mut choices: Vec<(usize, Resolution)>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // From the end, so that no replacement moves a later one.
        choices.sort_by_key(|(index, _)| std::cmp::Reverse(*index));
        let (merge, codec) = (self.merge.clone(), self.codec);
        let changes: Vec<_> = choices
            .into_iter()
            .map(|(index, resolution)| {
                let text = codec.decode(&merge.text(index, &resolution));
                self.wanted[index] = Some(resolution);
                (self.ranges[index].clone(), text)
            })
            .collect();
        self.editor.update(cx, |editor, cx| {
            let scroll = editor.scroll_y_f64();
            editor.begin_undo_group();
            for (range, text) in changes {
                editor.set_selected_range(range.clone(), cx);
                editor.replace(SharedString::from(text), window, cx);
                // Out of the way of the next one, and where the user finds it.
                editor.set_selected_range(range.start..range.start, cx);
            }
            editor.end_undo_group();
            // Replacing text brings the caret into view, which nobody asked for.
            editor.set_scroll_y_f64(scroll, cx);
        });
    }

    /// The text has changed: finds the conflicts again, and what they are now.
    pub fn edited(&mut self, event: &InputEditsEvent, cx: &mut App) {
        self.revision += 1;
        let mut touched = vec![false; self.ranges.len()];
        for (edit, _) in event.edits() {
            follow(&mut self.ranges, edit, &mut touched);
        }
        let text = self.editor.read(cx).text().clone();
        for index in (0..self.ranges.len()).filter(|index| touched[*index]) {
            let own = text.slice(self.ranges[index].clone()).to_string();
            let own = self.codec.encode(&own);
            self.states[index] = State::of(&self.merge, index, &own, self.wanted[index].as_ref());
        }
        self.share(cx);
    }

    /// Hands the editor what it draws behind the text.
    fn share(&mut self, cx: &mut App) {
        let text = self.editor.read(cx).text().clone();
        let mut shared = self.shared.borrow_mut();
        shared.regions = self
            .ranges
            .iter()
            .zip(&self.states)
            .map(|(range, state)| (rows(&text, range), state.tints.clone(), state.open))
            .collect();
    }

    pub fn set_current(&mut self, current: Option<usize>, cx: &mut App) {
        let mut shared = self.shared.borrow_mut();
        if shared.current != current {
            shared.current = current;
            drop(shared);
            self.editor.update(cx, |_, cx| cx.notify());
        }
    }

    /// The code's colours, by row of the text as it was at `revision`.
    pub fn set_spans(&mut self, revision: u64, spans: Vec<Arc<[Span]>>, cx: &mut App) {
        if revision == self.revision {
            self.shared.borrow_mut().spans = spans;
            self.editor.update(cx, |_, cx| cx.notify());
        }
    }

    pub fn set_palette(&self, cx: &mut App) {
        self.shared.borrow_mut().palette = Some(cx.palette().clone());
    }

    /// The text to read the colours from: without the markers, which are no code.
    pub fn code(&self, cx: &App) -> String {
        let text = self.text(cx);
        if self.open() == 0 {
            return text;
        }
        let mut code = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            match marker(line.as_bytes(), self.merge.marker_size()) {
                Some(_) => code.push('\n'),
                None => code.push_str(line),
            }
        }
        code
    }
}

fn rows(text: &Rope, range: &Range<usize>) -> Range<usize> {
    let start = text.offset_to_point(range.start.min(text.len())).row;
    let end = text.offset_to_point(range.end.min(text.len()));
    // A last line without a line ending is a row too.
    let end = if end.column > 0 { end.row + 1 } else { end.row };
    start..end.max(start)
}

/// Moves the conflicts along with an edit. What is typed inside one is its own, and an empty one
/// takes what is typed at its place. At the start of its first line only a whole line is outside.
fn follow(ranges: &mut [Range<usize>], edit: &InputEdit, touched: &mut [bool]) {
    let (start, old, new) = (edit.start_byte, edit.old_end_byte, edit.new_end_byte);
    let moved = |offset: usize| offset - old + new;
    for (range, touched) in ranges.iter_mut().zip(touched) {
        let inserts = start == old;
        let before = if inserts {
            let whole_line = edit.new_end_position.column == 0;
            old < range.start || (old == range.start && range.start < range.end && whole_line)
        } else {
            old <= range.start
        };
        let after = if inserts {
            start > range.end || (start == range.end && range.start < range.end)
        } else {
            start >= range.end
        };
        if before {
            *range = moved(range.start)..moved(range.end);
        } else if !after {
            *range = range.start.min(start)..moved(range.end.max(old));
            *touched = true;
        }
    }
}

struct Tints(Rc<RefCell<Shared>>);

impl LineDecorationProvider for Tints {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let palette = cx.palette();
        let shared = self.0.borrow();
        let mut decorations = Vec::new();
        for (index, (own, tints, open)) in shared.regions.iter().enumerate() {
            if own.end <= rows.start || own.start >= rows.end {
                continue;
            }
            let strong = if shared.current == Some(index) {
                1.6
            } else {
                1.
            };
            for row in own.start.max(rows.start)..own.end.min(rows.end) {
                let tint = tints.get(row - own.start).unwrap_or(&Tint::Written);
                let color = tint_color(*tint, *open, palette, strong);
                decorations.push(LineDecoration::new(row).with_background(color));
            }
        }
        decorations
    }
}

fn tint_color(tint: Tint, open: bool, palette: &Palette, strong: f32) -> Hsla {
    let alpha = if palette.dark { 0.11 } else { 0.10 };
    match tint {
        Tint::Marker => palette.conflicted.opacity(alpha * 1.4 * strong),
        Tint::Of(source) => source_color(source, palette).opacity(alpha * strong),
        Tint::Written if open => palette.conflicted.opacity(alpha * strong),
        Tint::Written => palette.success.opacity(alpha * strong),
    }
}

/// The colour a version is known by all over the view.
pub fn source_color(source: Source, palette: &Palette) -> Hsla {
    match source {
        Source::Ours => palette.ours,
        Source::Theirs => palette.theirs,
        Source::Base => palette.muted,
    }
}

/// Gives the editor the colours read elsewhere, and keeps them in place while the user types.
struct Colours {
    shared: Rc<RefCell<Shared>>,
    text: Rope,
}

impl InputHighlighter for Colours {
    fn language(&self) -> SharedString {
        "code".into()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _: bool,
        _: &mut Window,
        _: &mut Context<EditorState>,
    ) {
        self.text = text.clone();
        let mut shared = self.shared.borrow_mut();
        let Some(edit) = edit else {
            return;
        };
        let spans = &mut shared.spans;
        let (first, last) = (edit.start_position.row, edit.old_end_position.row);
        if last >= spans.len() {
            return;
        }
        // Within one line its colours stay, and move with the text behind the edit.
        let new = edit.new_end_position.row;
        let rows = new - first + 1;
        if first == last && rows == 1 {
            let (from, old, new) = (
                edit.start_position.column,
                edit.old_end_position.column,
                edit.new_end_position.column,
            );
            let moved = |at: usize| match at {
                at if at <= from => at,
                at if at >= old => at - old + new,
                _ => new,
            };
            let own = spans[first].iter().map(|span| Span {
                range: moved(span.range.start)..moved(span.range.end),
                token: span.token,
            });
            spans[first] = own.filter(|span| !span.range.is_empty()).collect();
            return;
        }
        spans.splice(first..=last, std::iter::repeat_n(Arc::default(), rows));
    }

    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let shared = self.shared.borrow();
        let plain = HighlightStyle::default();
        let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut done = range.start;
        let palette = shared.palette.as_ref();
        let first = self
            .text
            .offset_to_point(range.start.min(self.text.len()))
            .row;
        let last = self
            .text
            .offset_to_point(range.end.min(self.text.len()))
            .row;
        for row in first..=last {
            let (Some(spans), Some(palette)) = (shared.spans.get(row), palette) else {
                continue;
            };
            let start = self.text.line_start_offset(row);
            let end = self.text.line_end_offset(row);
            for span in spans.iter() {
                let from = (start + span.range.start).max(done);
                let to = (start + span.range.end).min(end).min(range.end);
                if from >= to
                    || !self.text.is_char_boundary(from)
                    || !self.text.is_char_boundary(to)
                {
                    continue;
                }
                if from > done {
                    runs.push((done..from, plain));
                }
                let color = palette.token(span.token);
                runs.push((from..to, HighlightStyle::from(color)));
                done = to;
            }
        }
        if done < range.end {
            runs.push((done..range.end, plain));
        }
        runs
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::input::Point;

    fn edit(start: usize, old: usize, new: usize) -> InputEdit {
        let nowhere = Point::new(0, 0);
        InputEdit {
            start_byte: start,
            old_end_byte: old,
            new_end_byte: new,
            start_position: nowhere,
            old_end_position: nowhere,
            new_end_position: nowhere,
        }
    }

    fn after(edits: &[(usize, usize, usize)]) -> (Vec<Range<usize>>, Vec<bool>) {
        let mut ranges = vec![10..20, 30..40];
        let mut touched = vec![false; 2];
        for &(start, old, new) in edits {
            follow(&mut ranges, &edit(start, old, new), &mut touched);
        }
        (ranges, touched)
    }

    #[test]
    fn conflicts_move_with_the_text_before_them_and_grow_with_the_text_in_them() {
        assert_eq!(after(&[(0, 0, 5)]), (vec![15..25, 35..45], vec![false; 2]));
        assert_eq!(
            after(&[(12, 14, 13)]),
            (vec![10..19, 29..39], vec![true, false])
        );
        assert_eq!(after(&[(25, 28, 25)]).0, [10..20, 27..37]);
        // Right before one and right behind it is outside.
        assert_eq!(after(&[(10, 10, 12)]).0, [12..22, 32..42]);
        assert_eq!(
            after(&[(20, 20, 22)]),
            (vec![10..20, 32..42], vec![false; 2])
        );
        // Less than a line is part of the first one.
        let (mut ranges, mut touched) = (vec![10..20, 30..40], [false; 2]);
        let mut typed = edit(10, 10, 11);
        typed.new_end_position = Point::new(3, 1);
        follow(&mut ranges, &typed, &mut touched);
        assert_eq!((ranges, touched), (vec![10..21, 31..41], [true, false]));
    }

    #[test]
    fn a_conflict_emptied_and_brought_back_is_where_it_was() {
        let (ranges, touched) = after(&[(10, 20, 10)]);
        assert_eq!((ranges, touched), (vec![10..10, 20..30], vec![true, false]));
        // Undo, and redo.
        assert_eq!(after(&[(10, 20, 10), (10, 10, 20)]).0, [10..20, 30..40]);
        assert_eq!(
            after(&[(10, 20, 10), (10, 10, 20), (10, 20, 10)]).0,
            [10..10, 20..30]
        );
        // An edit across the end of one takes what is behind it in.
        assert_eq!(after(&[(15, 25, 16)]).0, [10..16, 21..31]);
    }
}
