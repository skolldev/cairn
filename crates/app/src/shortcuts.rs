//! The keys that give a command, as a person reads them: on the shortcuts page and beside a
//! command wherever one is listed.

use gpui::{App, IntoElement, Keystroke, ParentElement, SharedString, Styled, div, prelude::*, px};
use gpui_component::kbd::Kbd;

use crate::actions::{COMMANDS, Command, Section};
use crate::conflict_view;
use crate::theme::ActivePalette;

/// `keys` as the platform writes them, such as `Ctrl+Shift+P` or `⇧⌘P`.
pub fn written(keys: &str, cx: &App) -> Option<SharedString> {
    let stroke = Keystroke::parse_with_os(keys, cx.platform_info().os).ok()?;
    Some(Kbd::format(&stroke).into())
}

/// The keys shown for a command, muted, if it has any.
pub fn keys_of(command: &Command, cx: &App) -> Option<impl IntoElement + use<>> {
    let keys = written(command.keys.first()?, cx)?;
    Some(
        div()
            .flex_none()
            .text_size(px(11.))
            .text_color(cx.palette().muted)
            .child(keys),
    )
}

/// Every command and its keys, by section.
pub fn list(cx: &App) -> impl IntoElement + use<> {
    let palette = cx.palette().clone();
    let of = |section: Section| {
        let own = COMMANDS.iter().filter(move |c| c.section == section);
        let own = own.map(|command| (command.title, command.keys.to_vec()));
        (section.title(), own.collect::<Vec<_>>())
    };
    let conflicts = conflict_view::keys::COMMANDS
        .iter()
        .map(|command| (command.title, [command.keys, command.anywhere].concat()));
    let sections = Section::ALL
        .into_iter()
        .map(of)
        .chain([("While resolving a conflict", conflicts.collect())]);
    let sections = sections.map(|(section, commands)| {
        let rows = commands
            .into_iter()
            .filter(|(_, keys)| !keys.is_empty())
            .map(|(title, keys)| {
                let keys = keys.into_iter().filter_map(|keys| written(keys, cx));
                div()
                    .debug_selector(|| format!("shortcut:{title}"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(26.))
                    .child(title)
                    .child(div().flex().gap_1().children(keys.map(|keys| {
                        div()
                            .px(px(6.))
                            .rounded_sm()
                            .bg(palette.button)
                            .text_size(px(11.))
                            .line_height(px(18.))
                            .child(keys)
                    })))
            })
            .collect::<Vec<_>>();
        div()
            .pb_4()
            .child(
                div()
                    .pb_1()
                    .mb_1()
                    .border_b_1()
                    .border_color(palette.border)
                    .text_color(palette.muted)
                    .child(section),
            )
            .children(rows)
    });
    div()
        .flex()
        .flex_col()
        .children(sections.collect::<Vec<_>>())
}
