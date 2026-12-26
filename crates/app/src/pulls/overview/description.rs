//! The title and the description, which their author can change in place.

use std::sync::Arc;

use cairn_forge::{Change, Details, Problem};
use gpui::{
    AnyElement, Context, Focusable as _, IntoElement, ParentElement, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{IndentInline, Input, OutdentInline};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};

use super::timeline::{face, on_line};
use super::{BODY, Editing, Overview, Spot, TITLE, parts, said_by};
use crate::actions;
use crate::icons::IconName;
use crate::pulls::kit;
use crate::theme::ActivePalette;

impl Overview {
    pub(super) fn description(
        &mut self,
        details: &Arc<Details>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        if page.editing.is_some() {
            let form = self.edit_form(cx);
            let face = face(&details.pull.author, cx);
            return on_line(face, 0., form, &cx.palette().clone()).into_any_element();
        }
        let palette = cx.palette().clone();
        let pull = &details.pull;
        let body = details.body.trim();
        let can = details.permissions.edit;
        let edit = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || format!("pull:{id}"))
                .ghost()
                .xsmall()
                .label(label)
                .on_click(cx.listener(|view, _, window, cx| view.edit(window, cx)))
        };
        let content = v_flex()
            .debug_selector(|| "pull:description".to_owned())
            .gap(px(8.))
            .child(
                h_flex()
                    .h(px(parts::FACE))
                    .gap(px(8.))
                    .child(
                        parts::line(kit::name_first(&pull.author))
                            .font_weight(gpui::FontWeight::MEDIUM),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(palette.muted)
                            .child("opened this"),
                    )
                    .child(parts::ago("opened", pull.created, cx))
                    .child(div().flex_1())
                    .when(can, |line| {
                        line.child(edit("edit", "Edit", cx).icon(IconName::Pencil))
                    }),
            )
            .child(match body.is_empty() {
                true => h_flex()
                    .gap(px(8.))
                    .text_color(palette.muted)
                    .child("It has no description.")
                    .when(can, |line| line.child(edit("describe", "Write one", cx)))
                    .into_any_element(),
                false => reading(kit::markdown("pull-body", body, window, cx)).into_any_element(),
            });
        on_line(face(&pull.author, cx), 0., content, &palette).into_any_element()
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, details)) = self.shown(cx) else {
            return;
        };
        let editing = Editing::new(
            said_by(details),
            &details.pull.title.clone(),
            &details.body.clone(),
            window,
            cx,
        );
        window.focus(&editing.body.focus_handle(cx), cx);
        if let Some(page) = self.page(cx) {
            page.editing = Some(editing);
        }
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let editing = |view: &Self| {
            let (page, details) = view.shown(cx)?;
            let editing = page.editing.as_ref()?;
            let title = editing.title.read(cx).value().trim().to_owned();
            let body = editing.body.read(cx).value().to_string();
            let same = title == details.pull.title && body == details.body;
            Some((title, body, same))
        };
        let Some((title, body, same)) = editing(self).filter(|(title, ..)| !title.is_empty())
        else {
            return;
        };
        let now = self.shown(cx).map(|(_, details)| said_by(details));
        if let Some(page) = self.page(cx) {
            if let (Some(now), Some(editing)) = (now, &mut page.editing)
                && now != editing.of
                && !same
            {
                // Once told, the user can still have it their way.
                editing.of = now;
                let theirs = "somebody else edited it. Saving again replaces what they wrote";
                let problem = Problem::Conflict(Some(theirs.to_owned()));
                page.problems.insert(Spot::Description, problem);
                cx.notify();
                return;
            }
            page.editing = None;
        }
        if same {
            self.forget_edit(cx);
            cx.notify();
        } else {
            self.send(Change::Edit { title, body }, cx);
        }
    }

    pub(super) fn forget_edit(&mut self, cx: &mut Context<Self>) {
        self.keep(TITLE, "", cx);
        self.keep(BODY, "", cx);
    }

    fn edit_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let editing = |view: &Self| {
            let (page, _) = view.shown(cx)?;
            let editing = page.editing.as_ref()?;
            let problem = page.problems.get(&Spot::Description).cloned();
            Some((editing.title.clone(), editing.body.clone(), problem))
        };
        let Some((title, body, problem)) = editing(self) else {
            return div().into_any_element();
        };
        let untitled = title.read(cx).value().trim().is_empty();
        v_flex()
            .debug_selector(|| "pull:editing".to_owned())
            .gap(px(12.))
            .on_action(cx.listener(|view, _: &actions::Commit, _, cx| view.save(cx)))
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .child(Input::new(&title).font_weight(gpui::FontWeight::SEMIBOLD))
            .child(parts::area(&body, cx))
            .children(problem.map(|problem| parts::problem("pull:edit:problem", &problem, cx)))
            .child(
                h_flex()
                    .gap(px(8.))
                    .when(untitled, |line| {
                        line.child(parts::small(cx).child("It needs a title"))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("edit-cancel")
                            .debug_selector(|| "pull:edit:cancel".to_owned())
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(page) = view.page(cx) {
                                    page.editing = None;
                                    page.problems.remove(&Spot::Description);
                                }
                                view.forget_edit(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("edit-save")
                            .debug_selector(|| "pull:edit:save".to_owned())
                            .primary()
                            .small()
                            .label("Save")
                            .disabled(untitled)
                            .on_click(cx.listener(|view, _, _, cx| view.save(cx))),
                    ),
            )
            .into_any_element()
    }
}

/// How text is set that is there to be read.
pub(super) fn reading(text: impl IntoElement) -> gpui::Div {
    div()
        .text_size(gpui::rems(14. / 15.))
        .line_height(gpui::relative(1.55))
        .child(text)
}
