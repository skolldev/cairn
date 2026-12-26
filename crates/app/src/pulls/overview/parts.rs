//! The small pieces the parts of the overview share.

use cairn_forge::Problem;
use gpui::{
    AnyElement, App, Div, ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, SharedString, Stateful, StatefulInteractiveElement as _, Styled, div,
    px, rems,
};
use gpui_component::h_flex;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::tooltip::Tooltip;

use crate::icons::IconName;
use crate::pulls::kit;
use crate::theme::{ActivePalette, figures};
use crate::when;

/// Beside what is said: who said it, and the line that joins it all.
pub const GUTTER: Pixels = px(40.);
/// A face, and the room an icon has in its place.
pub const FACE: f32 = 24.;

/// Text that supports other text.
pub fn small(cx: &App) -> Div {
    div().text_size(rems(0.8)).text_color(cx.palette().muted)
}

/// How long ago, with the exact time under the pointer.
pub fn ago(id: impl Into<ElementId>, at: i64, cx: &App) -> Stateful<Div> {
    small(cx)
        .id(id)
        .flex_none()
        .whitespace_nowrap()
        .child(when::relative(at, when::now()))
        .tooltip(move |window, cx| Tooltip::new(when::exact(at)).build(window, cx))
}

/// How long something took, in its two largest units.
pub fn lasted(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// Why something wasn't done, in the forge's words.
pub fn problem(selector: &'static str, problem: &Problem, cx: &App) -> AnyElement {
    let color = cx.palette().danger;
    h_flex()
        .debug_selector(move || selector.to_owned())
        .items_start()
        .gap(px(6.))
        .text_size(rems(0.86))
        .text_color(color)
        .child(
            div()
                .pt(px(2.))
                .child(kit::icon(IconName::CircleAlert, color)),
        )
        .child(div().min_w_0().child(problem.to_string()))
        .into_any_element()
}

/// The name of a part of the column beside.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(figures())
        .child(text.into())
}

/// A row that something opens from: a check, a thread, a commit. It reads as an object under the
/// pointer, set in from what is around it.
pub fn row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let palette = cx.palette();
    let (hover, focus) = (palette.row_hover, palette.row_selected);
    h_flex()
        .id(id)
        .tab_index(0)
        .mx(px(-8.))
        .px(px(8.))
        .min_h(px(28.))
        .gap(px(8.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |row| row.bg(hover))
        .focus_visible(move |row| row.bg(focus))
        .active(move |row| row.bg(focus))
}

/// One line of text that gives way to what is beside it.
pub fn line(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text.into())
}

/// A field for several lines.
pub fn area(state: &Entity<TextareaState>, cx: &App) -> Textarea {
    let field = state.clone();
    Textarea::new(state)
        .bg(cx.palette().background)
        .on_paste(move |clipboard, window, cx| {
            // The field keeps a `\r` as a character of its own.
            let Some(text) = clipboard.text().filter(|text| text.contains('\r')) else {
                return false;
            };
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            field.update(cx, |field, cx| field.replace(text, window, cx));
            true
        })
}
