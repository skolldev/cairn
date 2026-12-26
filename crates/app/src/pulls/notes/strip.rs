//! Above the lines: what was said of the file and is on none of them, because they have changed
//! since, or because it was about the whole file.

use cairn_forge::{LineSide, Thread};
use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px,
};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex};

use super::{Key, Notes};
use crate::icons::IconName;
use crate::pulls::kit;
use crate::theme::ActivePalette;

impl Notes {
    /// The threads of the open file that are on no line of the diff.
    fn on_no_line<'a>(&self, cx: &'a App) -> Vec<&'a Thread> {
        let Some(file) = &self.file else {
            return Vec::new();
        };
        let threads = self.details(cx).map_or(&[][..], |details| &details.threads);
        let nowhere = |thread: &&Thread| {
            let side = thread.anchor.lines.as_ref().map(|lines| lines.side);
            thread.outdated
                || side.is_none()
                || (file.since && side == Some(LineSide::Old))
                || self.elsewhere.contains(&Key::Thread(thread.id.clone()))
        };
        (threads.iter())
            .filter(|thread| thread.anchor.path == file.path)
            .filter(nowhere)
            .collect()
    }

    /// Says that there are some, and shows them once it is pressed.
    pub fn strip(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let threads = self.on_no_line(cx);
        let own = |key: &&Key| !matches!(key, Key::Thread(_));
        let astray = self.astray(cx);
        // Where the user is writing is always in view.
        if self.field().is_some_and(|field| astray.contains(&field)) {
            self.unfolded = true;
        }
        let own: Vec<Key> = (self.elsewhere.iter().filter(own).cloned())
            .chain(astray)
            .collect();
        if threads.is_empty() && own.is_empty() {
            return None;
        }
        let count = |of: &dyn Fn(&Thread) -> bool| threads.iter().filter(|t| of(t)).count();
        let older = count(&|thread| thread.outdated);
        let whole = count(&|thread| !thread.outdated && thread.anchor.lines.is_none());
        let rest = threads.len() - older - whole;
        let mut said = Vec::new();
        for (count, one, many) in [
            (
                whole,
                "1 thread on the whole file",
                "threads on the whole file",
            ),
            (
                older,
                "1 thread on an older version",
                "threads on older versions",
            ),
            (
                rest,
                "1 thread on a line that isn't here",
                "threads on lines that aren't here",
            ),
            (
                own.len(),
                "1 draft on a line that isn't here",
                "drafts on lines that aren't here",
            ),
        ] {
            match count {
                0 => {}
                1 => said.push(one.to_owned()),
                n => said.push(format!("{n} {many}")),
            }
        }
        let open = count(&|thread| !thread.resolved);
        let state = match open {
            0 if threads.is_empty() => String::new(),
            0 if threads.len() == 1 => "Resolved".to_owned(),
            0 => "All resolved".to_owned(),
            n => format!("{n} open"),
        };
        let keys: Vec<Key> = (threads.iter())
            .map(|thread| Key::Thread(thread.id.clone()))
            .chain(own)
            .collect();
        let palette = cx.palette().clone();
        let unfolded = self.unfolded;
        let line = h_flex()
            .id("notes-elsewhere")
            .debug_selector(|| "notes-elsewhere".to_owned())
            .flex_none()
            .h(px(28.))
            .px_3()
            .gap_2()
            .text_size(px(12.))
            .cursor_pointer()
            .hover(|line| line.bg(palette.row_hover))
            .child(kit::icon(
                match unfolded {
                    true => IconName::ChevronDown,
                    false => IconName::ChevronRight,
                },
                palette.muted,
            ))
            .child(div().min_w_0().truncate().child(said.join(" \u{b7} ")))
            .child(div().flex_none().text_color(palette.muted).child(state))
            .on_click(cx.listener(|notes, _, _, cx| {
                notes.unfolded = !notes.unfolded;
                cx.notify();
            }));
        let cards = unfolded.then(|| {
            let cards: Vec<_> = keys.iter().map(|key| self.card(key, window, cx)).collect();
            div()
                .debug_selector(|| "notes-elsewhere-cards".to_owned())
                .max_h(px(320.))
                .overflow_y_scrollbar()
                .child(
                    v_flex()
                        .max_w(px(crate::diff_view::notes::WIDEST))
                        .px_3()
                        .pt_1()
                        .pb_3()
                        .gap_2()
                        .children(cards),
                )
        });
        Some(
            v_flex()
                .flex_none()
                .bg(palette.panel)
                .border_b_1()
                .border_color(palette.border)
                .child(line)
                .children(cards)
                .into_any_element(),
        )
    }
}
