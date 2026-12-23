//! What went wrong: a panel over the bottom of the window with git's whole error, to read,
//! select and copy, and the ways on that the failure offers. It stays until the user dismisses
//! it or takes one.

use cairn_repo::{Intent, JobSnapshot, JobState};
use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::label::Label;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Icon, Sizable};

use super::{JobsView, title};
use crate::actions::DismissFailure;
use crate::icons::IconName;
use crate::theme::ActivePalette;

/// A way on from a failed Job.
pub struct Offer {
    /// Its button is `job:<id>`.
    id: &'static str,
    label: &'static str,
    intent: Intent,
}

/// What a failed Job offers besides dismissing it, the likeliest first.
fn offers(job: &JobSnapshot) -> Vec<Offer> {
    let stash_and_switch = job.stash_and_switch().map(|intent| Offer {
        id: "stash-and-switch",
        label: "Stash and switch",
        intent,
    });
    stash_and_switch.into_iter().collect()
}

pub struct FailurePanel {
    jobs: Entity<JobsView>,
}

impl FailurePanel {
    pub fn new(jobs: Entity<JobsView>, cx: &mut Context<Self>) -> Self {
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        Self { jobs }
    }
}

impl Render for FailurePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(job) = self.jobs.read(cx).failure().cloned() else {
            return div();
        };
        let JobState::Done(Err(error)) = &job.state else {
            return div();
        };
        let error = SharedString::from(error.trim_end().to_owned());
        let width = (window.viewport_size().width - px(48.)).min(px(720.));
        let offers = offers(&job).into_iter().enumerate().map(|(ix, offer)| {
            let Offer { id, label, intent } = offer;
            let button = Button::new(id)
                .debug_selector(move || format!("job:{id}"))
                .small()
                .label(label);
            let button = if ix == 0 { button.primary() } else { button };
            button.on_click(cx.listener(move |this, _, _, cx| {
                let intent = intent.clone();
                this.jobs.update(cx, |jobs, cx| jobs.take_offer(intent, cx));
            }))
        });
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .pl_3()
            .pr_2()
            .h(px(36.))
            .child(
                Icon::new(IconName::CircleAlert)
                    .size(px(15.))
                    .text_color(palette.danger),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{} failed", title(&job.kind))),
            )
            .children(offers)
            .child(
                Clipboard::new("copy-error")
                    .value(error.clone())
                    .tooltip("Copy"),
            )
            .child(
                Button::new("dismiss")
                    .debug_selector(|| "job:dismiss".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip_with_action("Dismiss", &DismissFailure, None)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jobs.update(cx, |jobs, cx| jobs.dismiss_failure(cx));
                    })),
            );
        let words = div()
            .debug_selector(|| "job:failed".to_owned())
            .max_h((window.viewport_size().height * 0.4).min(px(320.)))
            .overflow_y_scrollbar()
            .child(
                div()
                    .px_3()
                    .pb_3()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .line_height(gpui::relative(1.45))
                    .child(Label::new(error).selectable(true)),
            );
        div()
            .absolute()
            .bottom(px(10.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .occlude()
                    .w(width)
                    .bg(palette.raised)
                    .border_1()
                    .border_color(palette.danger.opacity(0.5))
                    .rounded_md()
                    .shadow_lg()
                    .overflow_hidden()
                    .child(head)
                    .child(words),
            )
    }
}
