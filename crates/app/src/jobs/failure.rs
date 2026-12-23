//! What went wrong: a panel over the bottom of the window with git's whole error, to read,
//! select and copy, and the ways on that the failure offers. It stays until the user dismisses
//! it or takes one.

use cairn_repo::{Intent, JobSnapshot, JobState, LocalWrite};
use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::label::Label;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Icon, Sizable, WindowExt};

use super::{JobsView, title};
use crate::actions::DismissFailure;
use crate::icons::IconName;
use crate::theme::ActivePalette;

/// A way on from a failed Job.
struct Offer {
    /// Its button is `job:<id>`.
    id: &'static str,
    label: &'static str,
    intent: Intent,
    /// What to ask first, when it loses something: the question and what is lost.
    asks: Option<(String, &'static str)>,
}

/// What a failed Job offers besides dismissing it, the likeliest first.
fn offers(jobs: &JobsView, job: &JobSnapshot) -> Vec<Offer> {
    let stash_and_switch = job.stash_and_switch().map(|intent| Offer {
        id: "stash-and-switch",
        label: "Stash and switch",
        intent,
        asks: None,
    });
    let delete = job.unmerged_branch().map(|name| Offer {
        id: "delete-anyway",
        label: "Delete anyway…",
        intent: Intent::Write(LocalWrite::DeleteBranch {
            name: name.to_owned(),
            force: true,
        }),
        asks: Some((
            format!("Delete {name} though it isn't merged?"),
            "Commits that only this branch has will be in no branch any more.",
        )),
    });
    // A discard that left some files alone has still discarded the others.
    let undo = jobs.undo_of(job.id).map(|intent| Offer {
        id: "undo-discard",
        label: "Undo the rest",
        intent,
        asks: None,
    });
    [stash_and_switch, delete, undo]
        .into_iter()
        .flatten()
        .collect()
}

/// Asks before an offer that loses something.
fn ask(
    jobs: Entity<JobsView>,
    (question, loss): (String, &'static str),
    intent: Intent,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (jobs, intent) = (jobs.clone(), intent.clone());
        alert
            .title(question.clone())
            .description(loss)
            .button_props(
                DialogButtonProps::default()
                    .ok_text("Delete")
                    .ok_variant(ButtonVariant::Danger)
                    .show_cancel(true)
                    .on_ok(move |_, _, cx| {
                        jobs.update(cx, |jobs, cx| jobs.take_offer(intent.clone(), cx));
                        true
                    }),
            )
    });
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

impl FailurePanel {
    /// The way back from a discard that went well, for as long as the user is likely to want it.
    fn undo_notice(&self, said: String, intent: Intent, cx: &mut Context<Self>) -> gpui::Div {
        let palette = cx.palette().clone();
        let notice = div()
            .debug_selector(|| "undo".to_owned())
            .occlude()
            .flex()
            .items_center()
            .gap_2()
            .max_w(px(480.))
            .h(px(36.))
            .pl_3()
            .pr_1()
            .bg(palette.raised)
            .border_1()
            .border_color(palette.border)
            .rounded_md()
            .shadow_lg()
            .child(div().min_w_0().truncate().child(said))
            .child(
                Button::new("undo-discard")
                    .debug_selector(|| "undo:undo".to_owned())
                    .small()
                    .label("Undo")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let intent = intent.clone();
                        this.jobs.update(cx, |jobs, cx| jobs.take_undo(intent, cx));
                    })),
            )
            .child(
                Button::new("dismiss-undo")
                    .debug_selector(|| "undo:dismiss".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("Dismiss. The git log can still undo it")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jobs.update(cx, |jobs, cx| jobs.dismiss_undo(cx));
                    })),
            );
        div()
            .absolute()
            .bottom(px(10.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(notice)
    }
}

impl Render for FailurePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(job) = self.jobs.read(cx).failure().cloned() else {
            return match self.jobs.read(cx).undo() {
                Some((said, intent)) => self.undo_notice(said, intent, cx),
                None => div(),
            };
        };
        let JobState::Done(Err(error)) = &job.state else {
            return div();
        };
        let error = SharedString::from(error.trim_end().to_owned());
        let width = (window.viewport_size().width - px(48.)).min(px(720.));
        let offers = offers(self.jobs.read(cx), &job)
            .into_iter()
            .enumerate()
            .map(|(ix, offer)| {
                let Offer {
                    id,
                    label,
                    intent,
                    asks,
                } = offer;
                let button = Button::new(id)
                    .debug_selector(move || format!("job:{id}"))
                    .small()
                    .label(label);
                let button = if ix == 0 { button.primary() } else { button };
                button.on_click(cx.listener(move |this, _, window, cx| {
                    let intent = intent.clone();
                    match asks.clone() {
                        Some(asks) => ask(this.jobs.clone(), asks, intent, window, cx),
                        None => this.jobs.update(cx, |jobs, cx| jobs.take_offer(intent, cx)),
                    }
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
