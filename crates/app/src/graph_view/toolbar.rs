//! The strip above the rows: which branches the graph shows, and finding a commit in it.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use cairn_repo::{Head, RefName};
use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, ParentElement, Pixels, SharedString, Styled,
    canvas, div, fill, point, prelude::*, px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _};

use super::GraphView;
use crate::actions::{FindCommit, GoToHead};
use crate::icons::IconName;
use crate::motion::Glide;
use crate::settings::Settings;
use crate::theme::ActivePalette;

/// Between the choices and the edge of what they lie on.
const TRACK: f32 = 2.;
/// Narrower than this, a search takes all of the strip.
const ROOMY: f32 = 520.;
/// Narrower than this, no word of the choices can be read beside the buttons.
const LEAST: f32 = 180.;

/// Whether the graph shows the current branch alone. By this name it stays the current one after
/// a switch.
fn only_current(only: &[RefName]) -> bool {
    only.first().is_some_and(|first| first.as_str() == "HEAD")
}

/// What marks the chosen one of the choices beside each other. It slides to another that the user
/// chooses.
#[derive(Clone, Default)]
pub struct Thumb(Rc<RefCell<Placed>>);

struct Placed {
    /// Where the chosen one is in the frame being drawn: only that knows how wide it is.
    chosen: Option<(&'static str, Bounds<Pixels>)>,
    /// The one it lies under, or slides to.
    under: Option<&'static str>,
    /// From the left edge of them all.
    left: Glide,
    width: Glide,
}

impl Default for Placed {
    fn default() -> Self {
        Self {
            chosen: None,
            under: None,
            left: Glide::at(0.),
            width: Glide::at(0.),
        }
    }
}

impl Thumb {
    /// Paints it. It is the first child of what holds the choices, which are laid out before
    /// anything is painted, so that it is under them from the first frame.
    fn element(&self, cx: &App) -> impl IntoElement + use<> {
        let placed = self.0.clone();
        let palette = cx.palette();
        // A step towards the light from the track, in either theme.
        let color = if palette.dark {
            palette.button_hover
        } else {
            palette.raised
        };
        canvas(
            |_, _, _| {},
            move |track, _, window, cx| {
                let mut placed = placed.borrow_mut();
                let Some((_, chosen)) = placed.chosen else {
                    return;
                };
                let left = f32::from(chosen.left() - track.left());
                let now = cx.background_executor().now();
                let width = f32::from(chosen.size.width);
                let (left, width, moving) = placed.follow(left, width, now, !cx.reduce_motion());
                let thumb = Bounds::new(
                    point(track.left() + px(left), chosen.top()),
                    size(px(width), chosen.size.height),
                );
                window.paint_quad(fill(thumb, color).corner_radii(px(4.)));
                if moving {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

impl Placed {
    /// Its left edge and its width in the frame at `now`, and whether it goes on after that. It
    /// slides only for another choice: one that became wider, as with another branch, is under it
    /// at once.
    fn follow(&mut self, left: f32, width: f32, now: Instant, ease: bool) -> (f32, f32, bool) {
        let chosen = self.chosen.map(|(id, _)| id);
        if self.under != chosen && self.under.is_some() && ease {
            self.left.go(left, now);
            self.width.go(width, now);
        } else if (self.left.goal(), self.width.goal()) != (left, width) || !ease {
            self.left.jump(left);
            self.width.jump(width);
        }
        self.under = chosen;
        let moving = self.left.moving(now) || self.width.moving(now);
        (self.left.value(now), self.width.value(now), moving)
    }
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
        let width = f32::from(self.scroll.viewport().size.width);
        let roomy = width >= ROOMY;
        // Nobody knows the width before the first frame.
        let fits = width == 0. || width >= LEAST;
        let branch: SharedString = match self.operations.repo().read(cx).branch() {
            Some(branch) => format!("Only {branch}").into(),
            None => "Only HEAD".into(),
        };
        let only = Settings::get(cx).graph.only.clone();
        let thumb = &self.thumb;
        let choice = |id: &'static str, label: SharedString, tip: &'static str, chosen: bool| {
            let placed = thumb.0.clone();
            div()
                .id(id)
                .debug_selector(|| id.to_owned())
                .relative()
                .h_full()
                .px(px(10.))
                .flex()
                .items_center()
                .min_w_0()
                .text_color(if chosen { palette.text } else { palette.muted })
                .when(!chosen, |choice| {
                    choice
                        .cursor_pointer()
                        .hover(|choice| choice.text_color(palette.text))
                })
                .when(chosen, |choice| {
                    let place = move |bounds, _: &mut _, _: &mut _| {
                        placed.borrow_mut().chosen = Some((id, bounds));
                    };
                    choice.child(canvas(place, |_, _, _, _| {}).absolute().inset_0())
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
            .when(fits, |bar| bar.justify_between())
            .when(!fits, |bar| bar.justify_end())
            .gap_2()
            .border_b_1()
            .border_color(palette.border)
            .when(roomy || (fits && !searching), |bar| {
                bar.child(
                    div()
                        .flex()
                        .min_w_0()
                        .overflow_hidden()
                        .h(px(24.))
                        .p(px(TRACK))
                        .rounded(px(6.))
                        .bg(palette.button.opacity(0.6))
                        .child(self.thumb.element(cx))
                        .child(
                            choice(
                                "graph-all",
                                "All branches".into(),
                                "Show the history of every branch",
                                only.is_empty(),
                            )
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::SETTLE;

    #[test]
    fn the_thumb_slides_to_another_choice_and_stays_under_one_that_grows() {
        let mut placed = Placed::default();
        let now = Instant::now();
        let mut choose = |id, left, width, now, ease| {
            placed.chosen = Some((id, Bounds::default()));
            placed.follow(left, width, now, ease)
        };
        assert_eq!(choose("all", 2., 90., now, true), (2., 90., false));
        assert_eq!(choose("only", 92., 70., now, true), (2., 90., true));
        let (left, width, moving) = choose("only", 92., 70., now + SETTLE / 2, true);
        assert!(moving && left > 2. && left < 92. && width < 90.);
        let then = now + SETTLE;
        assert_eq!(choose("only", 92., 70., then, true), (92., 70., false));
        // Another branch is checked out. Seen red: `follow` sliding there too.
        assert_eq!(choose("only", 92., 120., then, true), (92., 120., false));
        assert_eq!(choose("all", 2., 90., then, false), (2., 90., false));
    }
}
