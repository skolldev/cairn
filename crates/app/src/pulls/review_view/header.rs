//! The bar above a review: which pull request it is, and what can be done with all of it.

use cairn_forge::{Pull, PullState};
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, IntoElement, ParentElement, Pixels, Styled,
    Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};

use super::{ReviewView, keys, kit};
use crate::actions::PullRequests;
use crate::icons::IconName;
use crate::theme::ActivePalette;
use crate::when;

/// How high the bar is.
pub const HEIGHT: f32 = 56.;
/// Below this width the buttons say less.
const LABELS_FIT: Pixels = px(1040.);

impl ReviewView {
    pub(super) fn header(
        &self,
        pull: Option<&Pull>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let number = self.review.read(cx).id().map_or(0, |id| id.number);
        let title = match pull {
            Some(pull) => self.title(pull, cx),
            None => div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("#{number}"))
                .into_any_element(),
        };
        h_flex()
            .debug_selector(|| "review:header".to_owned())
            .flex_none()
            .h(px(HEIGHT))
            .pl_2()
            .pr_3()
            .gap_2()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(
                Button::new("review-back")
                    .debug_selector(|| "review:back".to_owned())
                    .ghost()
                    .small()
                    .tab_stop(false)
                    .icon(IconName::ArrowLeft)
                    .tooltip_with_action("All pull requests", &PullRequests, None)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(PullRequests), cx)),
            )
            .children(pull.map(|pull| kit::stones(pull, 28., cx)))
            .child(title)
            .child(self.deeds(pull, window, cx))
    }

    /// Its title, and below it who wants what to go where.
    fn title(&self, pull: &Pull, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let (icon, color, state) = kit::state_sign(pull, &palette);
        let own = pull.title.clone();
        let from = match &pull.source.fork {
            Some(fork) => format!("{fork}:{}", pull.source.name),
            None => pull.source.name.clone(),
        };
        let branch = |name: String| {
            div()
                .min_w(px(24.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                .text_color(palette.quiet())
                .child(name)
        };
        let dot = || div().flex_none().child("·");
        v_flex()
            .flex_1()
            .min_w_0()
            .pl_1()
            .gap(px(2.))
            .child(
                h_flex()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .id("review-title")
                            .debug_selector(|| "review:title".to_owned())
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .tooltip(move |window, cx| Tooltip::new(own.clone()).build(window, cx))
                            .child(pull.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(palette.muted)
                            .child(format!("#{}", pull.id.number)),
                    )
                    // An open one needs no word for it.
                    .when(pull.state != PullState::Open || pull.draft, |line| {
                        let selector = format!("review:state:{state}");
                        line.child(
                            h_flex()
                                .debug_selector(move || selector)
                                .flex_none()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(palette.quiet())
                                .child(kit::icon(icon, color))
                                .child(state),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(kit::face(&pull.author, 16., cx))
                    .child(div().flex_none().child(kit::name_of(&pull.author)))
                    .child(dot())
                    .child(branch(pull.target.name.clone()))
                    .child(
                        gpui_component::Icon::new(IconName::ArrowLeft)
                            .size(px(12.))
                            .flex_none(),
                    )
                    .child(branch(from))
                    .child(dot())
                    .child(
                        div()
                            .flex_none()
                            .child(when::relative(pull.updated, when::now())),
                    ),
            )
            .into_any_element()
    }

    fn deeds(
        &self,
        pull: Option<&Pull>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let review = self.review.read(cx);
        let checked_out = review.is_checked_out(cx);
        let drafts = review.drafts().len();
        let wide = window.viewport_size().width >= LABELS_FIT;
        let site = review.id().map(|id| id.repository.site.name());
        let page = review.id().map(|id| id.repository.web_pull(id.number));
        // One that is in or closed asks for nothing any more, and one's own is to be merged.
        let main = pull.is_some_and(|pull| pull.state == PullState::Open && !pull.mine);
        let branch = pull.map(|pull| pull.source.name.clone());
        let label = match drafts {
            0 => "Finish review".to_owned(),
            drafts => format!("Finish review · {drafts}"),
        };
        h_flex()
            .flex_none()
            .gap_2()
            .child(
                Button::new("review-check-out")
                    .debug_selector(move || {
                        let state = if checked_out {
                            "checked-out"
                        } else {
                            "check-out"
                        };
                        format!("review:{state}")
                    })
                    .small()
                    .ghost()
                    .icon(if checked_out {
                        IconName::Check
                    } else {
                        IconName::GitBranch
                    })
                    .when(wide || checked_out, |button| {
                        button.label(if checked_out {
                            "Checked out"
                        } else {
                            "Check out"
                        })
                    })
                    .disabled(checked_out || pull.is_none())
                    .tooltip(match (branch, checked_out) {
                        (Some(branch), true) => format!("You are on {branch}"),
                        (Some(branch), false) => format!("Switch to {branch}, to try it here"),
                        (None, _) => "Switch to its branch".to_owned(),
                    })
                    .on_click(cx.listener(|view, _, window, cx| {
                        (view.review).update(cx, |review, cx| review.check_out(window, cx));
                    })),
            )
            .child(
                Button::new("review-web")
                    .debug_selector(|| "review:web".to_owned())
                    .small()
                    .ghost()
                    .icon(IconName::ExternalLink)
                    .tooltip(format!("Open on {}", site.unwrap_or("the web")))
                    .on_click(move |_, _, cx| {
                        if let Some(page) = &page {
                            cx.open_url(page);
                        }
                    }),
            )
            .child(
                div()
                    .relative()
                    .child(
                        Button::new("review-finish")
                            .debug_selector(|| "review:finish".to_owned())
                            .small()
                            .when(main || drafts > 0, |button| button.primary())
                            .label(label)
                            .tooltip_with_action(
                                "Say what you think of it",
                                &keys::FinishReview,
                                Some(keys::CONTEXT),
                            )
                            .disabled(pull.is_none())
                            .on_click(cx.listener(|view, event: &ClickEvent, window, cx| {
                                let closed = view.pressed.take();
                                let same = |at| match event {
                                    ClickEvent::Mouse(event) => event.down.position == at,
                                    _ => false,
                                };
                                if !closed.is_some_and(same) {
                                    view.open_finish(window, cx);
                                }
                            })),
                    )
                    .children(self.finish_panel(window, cx)),
            )
    }

    /// The panel that finishes the review, hanging from its button.
    fn finish_panel(
        &self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        self.finish.read(cx).is_open().then(|| {
            div().absolute().right_0().bottom(px(-6.)).child(
                gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .snap_to_window_with_margin(px(8.))
                        .child(self.finish.clone()),
                )
                .with_priority(1),
            )
        })
    }
}
