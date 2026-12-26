//! What the pull request would contain: its commits and its files, as git compares the two branches,
//! or why there are none.

use cairn_forge::{Person, Size};
use gpui::{
    AnyElement, App, Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::*, px, relative,
};
use gpui_component::label::Label;
use gpui_component::tooltip::Tooltip;
use gpui_component::{h_flex, v_flex};

use super::page::{answer, nothing};
use super::{NewPullView, Page, Plan};
use crate::file_list::{self, files};
use crate::operations::count;
use crate::pulls::kit;
use crate::theme::ActivePalette;
use crate::when;

const COMMIT: f32 = 28.;

impl NewPullView {
    fn commits(&self, page: &Page, cx: &App) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette().clone();
        let Some(Ok(outgoing)) = &page.commits else {
            return None;
        };
        let now = when::now();
        let rows: Vec<AnyElement> =
            (outgoing.commits.iter().enumerate())
                .map(|(ix, commit)| {
                    let summary = &commit.summary;
                    let subject = SharedString::from(summary.subject.clone());
                    let person = Person {
                        name: summary.author.name.clone(),
                        ..Default::default()
                    };
                    let about = format!(
                        "{} by {}, {}",
                        summary.id.short(7),
                        summary.author.name,
                        when::exact(summary.author.time)
                    );
                    let selector = format!("new-pull:commit:{subject}");
                    let whole = subject.clone();
                    h_flex()
                        .id(("commit", ix))
                        .debug_selector(move || selector)
                        .h(px(COMMIT))
                        .gap_2()
                        .tooltip(move |window, cx| {
                            let (whole, about) = (whole.clone(), about.clone());
                            Tooltip::element(move |_, cx| {
                                v_flex().max_w(px(420.)).gap_1().child(whole.clone()).child(
                                    div().text_color(cx.palette().muted).child(about.clone()),
                                )
                            })
                            .build(window, cx)
                        })
                        .child(kit::face(&person, 18., cx))
                        .child(div().flex_1().min_w_0().truncate().child(subject))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(palette.muted)
                                .child(when::relative(summary.author.time, now)),
                        )
                        .into_any_element()
                })
                .collect();
        let named = match (rows.len(), outgoing.more) {
            (n, true) => format!("The last {n} commits"),
            (n, false) => count(n, "commit"),
        };
        Some(
            v_flex()
                .flex_none()
                .max_h(relative(0.45))
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .debug_selector({
                            let count = rows.len();
                            move || format!("new-pull:commits:{count}")
                        })
                        .flex_none()
                        .px_3()
                        .pt_3()
                        .pb_1()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(named),
                )
                .child(
                    div()
                        .id("new-pull:commits")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_3()
                        .pb_2()
                        .children(rows),
                ),
        )
    }

    /// What it would contain, as git compares the two.
    pub(super) fn contents(&self, plan: Option<&Plan>, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let panel = v_flex()
            .debug_selector(|| "new-pull:contents".to_owned())
            .size_full()
            .bg(palette.panel);
        let (Some(page), Some(plan)) = (self.page(), plan) else {
            return panel.into_any_element();
        };
        let (into, name) = (
            format!("{}/{}", plan.into.remote, plan.target),
            &plan.route.name,
        );
        if plan.from.is_none() {
            let fetch = answer("new-pull:fetch", "Fetch").mt_3().on_click(
                cx.listener(|view, _, _, _| view.operations.send(cairn_repo::Intent::Fetch)),
            );
            let help = "The files can't be compared before it is.";
            return panel
                .child(
                    nothing(
                        "new-pull:unfetched",
                        format!("{into} isn't fetched yet"),
                        help,
                        cx,
                    )
                    .child(fetch),
                )
                .into_any_element();
        }
        if self.is_itself(plan) {
            let title = format!("{name} can't go into itself");
            let help = "Choose another branch for it to go into, or start one for your work.";
            return panel
                .child(nothing("new-pull:itself", title, help, cx))
                .into_any_element();
        }
        if let Some(Ok(outgoing)) = &page.commits
            && outgoing.commits.is_empty()
        {
            let title = "Nothing to compare";
            let help = format!("{into} has every commit of {name} already.");
            return panel
                .child(nothing("new-pull:nothing", title, help, cx))
                .into_any_element();
        }
        let error = [
            page.files.as_ref().and_then(|files| files.as_ref().err()),
            page.commits
                .as_ref()
                .and_then(|commits| commits.as_ref().err()),
        ];
        if let Some(error) = error.into_iter().flatten().next().cloned() {
            return panel
                .child(
                    v_flex()
                        .debug_selector(|| "new-pull:error".to_owned())
                        .p_3()
                        .gap_1()
                        .child(
                            div()
                                .text_color(palette.danger)
                                .child("The two couldn't be compared"),
                        )
                        .child(Label::new(error).selectable(true)),
                )
                .into_any_element();
        }
        let panel = panel.children(self.commits(page, cx));
        let Some(compared) = self.compared() else {
            // Within the first moment there is nothing to tell.
            let waiting = page.slow.is_none().then_some("Comparing…");
            return panel
                .child(div().p_3().text_color(palette.muted).children(waiting))
                .into_any_element();
        };
        let lines = compared.files.iter().filter_map(|file| file.lines);
        let size = lines.fold(Size::default(), |size, lines| Size {
            added: size.added + lines.added,
            removed: size.removed + lines.removed,
            ..size
        });
        let changed = compared.files.len();
        panel
            .child(
                h_flex()
                    .debug_selector(move || {
                        format!("new-pull:files:{changed}:+{}:-{}", size.added, size.removed)
                    })
                    .flex_none()
                    .h(px(36.))
                    .pl_3()
                    .pr_2()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(files(changed)),
                    )
                    .child(kit::lines(size, cx))
                    .child(div().flex_1())
                    .child(file_list::tree_button("new-pull-tree", cx)),
            )
            .child(div().flex_1().min_h_0().child(self.files.clone()))
            .into_any_element()
    }
}
