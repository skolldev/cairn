//! The strip above the rows: which branches the graph shows, and finding a commit in it.

use cairn_repo::{Head, RefName};
use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _};

use super::GraphView;
use crate::actions::{FindCommit, GoToHead};
use crate::icons::IconName;
use crate::settings::Settings;
use crate::theme::ActivePalette;

/// Narrower than this, a search takes all of the strip.
const ROOMY: f32 = 520.;

/// Whether the graph shows the current branch alone. By this name it stays the current one after
/// a switch.
fn only_current(only: &[RefName]) -> bool {
    only.first().is_some_and(|first| first.as_str() == "HEAD")
}

impl GraphView {
    /// HEAD, and what there is to pull into it.
    fn current(&self, cx: &App) -> Vec<RefName> {
        let mut only = vec![RefName::new("HEAD")];
        if let Some(refs) = self.operations.repo().read(cx).refs()
            && let Head::Branch { name, .. } = &refs.head
            && let Some(branch) = refs.local.iter().find(|entry| entry.name == *name)
            && let Some(upstream) = &branch.upstream
        {
            only.push(upstream.name.clone());
        }
        only
    }

    /// Goes on showing the current branch alone when that is another branch now.
    pub(super) fn follow_current_branch(&self, cx: &mut Context<Self>) {
        let only = &Settings::get(cx).graph.only;
        let current = self.current(cx);
        if only_current(only) && *only != current {
            self.operations.show_only(current, cx);
        }
    }

    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let searching = self.search.is_some();
        let roomy = f32::from(self.scroll.viewport().size.width) >= ROOMY;
        let branch: SharedString = match self.operations.repo().read(cx).branch() {
            Some(branch) => format!("Only {branch}").into(),
            None => "Only HEAD".into(),
        };
        let only = Settings::get(cx).graph.only.clone();
        let choice = |id: &'static str, label: SharedString, tip: &'static str, chosen: bool| {
            div()
                .id(id)
                .debug_selector(|| id.to_owned())
                .h(px(22.))
                .px_2()
                .flex()
                .items_center()
                .min_w_0()
                .rounded(px(4.))
                .text_color(if chosen { palette.text } else { palette.muted })
                .when(chosen, |choice| choice.bg(palette.button))
                .when(!chosen, |choice| {
                    choice
                        .cursor_pointer()
                        .hover(|choice| choice.bg(palette.row_hover))
                })
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(div().truncate().child(label))
        };
        // Some other refs, chosen in the sidebar.
        let others = (!only.is_empty() && !only_current(&only)).then(|| match &only[..] {
            [one] => format!("Only {}", one.short()),
            [first, rest @ ..] => format!("Only {} and {} more", first.short(), rest.len()),
            [] => String::new(),
        });
        div()
            .flex_none()
            .w_full()
            .h(px(32.))
            .px_2()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .border_b_1()
            .border_color(palette.border)
            .when(roomy || !searching, |bar| {
                bar.child(
                    div()
                        .flex()
                        .min_w_0()
                        .gap_1()
                        .child(
                            choice(
                                "graph-all",
                                "All branches".into(),
                                "Show the history of every branch",
                                only.is_empty(),
                            )
                            .flex_none()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.operations.show_only(Vec::new(), cx);
                            })),
                        )
                        .child(
                            choice(
                                "graph-only-current",
                                branch,
                                "Show the history of the current branch and its upstream alone",
                                only_current(&only),
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.operations.show_only(view.current(cx), cx);
                            })),
                        )
                        .children(others.map(|others| {
                            choice(
                                "graph-only-others",
                                others.into(),
                                "Chosen in the sidebar",
                                true,
                            )
                        })),
                )
            })
            .children(self.search_bar(cx))
            .when(!searching, |bar| {
                bar.child(
                    div()
                        .flex()
                        .flex_none()
                        .gap_1()
                        .child(
                            Button::new("graph-head")
                                .small()
                                .ghost()
                                .icon(Icon::new(IconName::CircleDot))
                                .tooltip_with_action("Go to HEAD", &GoToHead, None)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.go_to_head(window, cx);
                                })),
                        )
                        .child(
                            Button::new("graph-find")
                                .small()
                                .ghost()
                                .icon(Icon::new(IconName::Search))
                                .tooltip_with_action("Find a commit", &FindCommit, None)
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.find_commit(window, cx);
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}
