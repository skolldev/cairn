//! What one side changed in a file that the other deleted: before and after, side by side.

use std::rc::Rc;

use cairn_repo::merge::{ChunkKind, Pick, Source};
use gpui::{
    AnyElement, Context, HighlightStyle, IntoElement, ParentElement, ScrollStrategy, SharedString,
    Styled, StyledText, UniformListScrollHandle, div, prelude::*, px, uniform_list,
};
use gpui_component::ActiveTheme as _;
use gpui_component::scroll::Scrollbar;

use super::sides::Sides;
use super::{ConflictView, Spans};
use crate::diff_view::text::Display;
use crate::theme::{ActivePalette, Palette};

pub struct Change {
    sides: Rc<Sides>,
    spans: Spans,
    scroll: UniformListScrollHandle,
}

impl Change {
    pub fn new(sides: Sides, spans: Spans) -> Self {
        let scroll = UniformListScrollHandle::new();
        let changed = |row: &super::sides::Row| {
            row.chunk()
                .is_some_and(|chunk| sides.merge.chunks[chunk].kind != ChunkKind::Same)
        };
        if let Some(first) = sides.rows.iter().position(changed) {
            scroll.scroll_to_item(first.saturating_sub(3), ScrollStrategy::Top);
        }
        Self {
            sides: Rc::new(sides),
            spans,
            scroll,
        }
    }
}

pub fn view(change: &Change, cx: &mut Context<ConflictView>) -> AnyElement {
    let palette = cx.palette().clone();
    let theme = cx.theme();
    let (mono, size) = (theme.mono_font_family.clone(), theme.mono_font_size);
    let line = (size * 1.54).round();
    let digits = change.sides.last_number().ilog10() as usize + 1;
    let (sides, spans) = (change.sides.clone(), change.spans.clone());
    let heading = |text: &'static str| {
        div()
            .flex_1()
            .px_2()
            .text_size(px(12.))
            .text_color(palette.muted)
            .child(text)
    };
    div()
        .debug_selector(|| "conflict-change".to_owned())
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(palette.border)
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(26.))
                .bg(palette.panel)
                .border_b_1()
                .border_color(palette.border)
                .child(heading("Before"))
                .child(heading("With the change")),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .font_family(mono)
                .text_size(size)
                .line_height(line)
                .child(
                    uniform_list("change-lines", sides.rows.len() - 1, move |rows, _, cx| {
                        let palette = cx.palette().clone();
                        rows.map(|row| {
                            let cell = |slot| cell(&sides, &spans, row, slot, digits, &palette);
                            div().w_full().flex().h(line).child(cell(0)).child(cell(1))
                        })
                        .collect()
                    })
                    .track_scroll(&change.scroll)
                    .size_full(),
                )
                .child(Scrollbar::vertical(&change.scroll)),
        )
        .into_any_element()
}

fn cell(
    sides: &Sides,
    spans: &Spans,
    row: usize,
    slot: usize,
    digits: usize,
    palette: &Palette,
) -> gpui::Div {
    let cell = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .flex()
        .gap_3()
        .px_2()
        .when(slot == 1, |this| {
            this.border_l_1().border_color(palette.border)
        });
    let row = sides.rows[row];
    let (Some(pick), Some(chunk)) = (row.line(slot), row.chunk()) else {
        return cell.bg(palette.panel);
    };
    let Pick { source, line } = pick;
    let display = Display::new(sides.merge.version(source).line(line));
    let (color, word) = match source {
        Source::Theirs => (palette.added_line, palette.added_word),
        _ => (palette.removed_line, palette.removed_word),
    };
    let compared = sides.compared(chunk, pick);
    let version = usize::from(source == Source::Theirs);
    let own = spans[version].get(line).map_or(&[][..], Vec::as_slice);
    let colours = own.iter().filter_map(|span| {
        let range = display.range(&span.range);
        let style = HighlightStyle::from(palette.token(span.token));
        (!range.is_empty()).then_some((range, style))
    });
    let words = compared.into_iter().flat_map(|compared| &compared.words);
    let words = words.map(|range| {
        let style = HighlightStyle {
            background_color: Some(word),
            ..HighlightStyle::default()
        };
        (display.range(range), style)
    });
    let styles: Vec<_> = gpui::combine_highlights(colours, words).collect();
    let text = SharedString::from(display.text.clone());
    cell.when(compared.is_some(), |this| this.bg(color))
        .child(
            div()
                .flex_none()
                .text_color(palette.muted)
                .child(format!("{:>digits$}", line + 1)),
        )
        .child(StyledText::new(text).with_highlights(styles))
}
