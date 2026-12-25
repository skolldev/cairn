//! Asks who the user is, in the commit box and before the first commit rather than after git
//! has refused it.

use cairn_repo::{JobKind, JobSnapshot, JobState, LocalWrite};
use gpui::{
    App, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::radio::{Radio, RadioGroup};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};

use crate::operations::Operations;
use crate::theme::ActivePalette;

pub struct IdentityForm {
    operations: Operations,
    name: Entity<InputState>,
    email: Entity<InputState>,
    everywhere: bool,
    /// It has been sent, and git's config hasn't been read since.
    saving: bool,
    _subscriptions: Vec<Subscription>,
}

impl IdentityForm {
    pub fn new(operations: Operations, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let name = field("Ada Lovelace", window, cx);
        let email = field("ada@example.com", window, cx);
        let on = |form: &mut Self, _, event: &InputEvent, cx: &mut Context<Self>| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => form.save(cx),
            _ => {}
        };
        Self {
            _subscriptions: vec![cx.subscribe(&name, on), cx.subscribe(&email, on)],
            operations,
            name,
            email,
            everywhere: true,
            saving: false,
        }
    }

    /// git knows nobody to commit as, here.
    pub fn is_needed(&self, cx: &App) -> bool {
        let state = self.operations.repo().read(cx).state();
        state.is_some_and(|state| !state.has_identity)
    }

    /// Fills in what git does know, when the form comes up.
    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.operations.repo().read(cx).state() else {
            return;
        };
        let known = [
            (self.name.clone(), state.user_name.clone()),
            (self.email.clone(), state.user_email.clone()),
        ];
        for (field, value) in known {
            if let Some(value) = value
                && field.read(cx).value().is_empty()
            {
                field.update(cx, |field, cx| field.set_value(value, window, cx));
            }
        }
    }

    /// The Job this form sent has ended.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) {
        let ended = matches!(job.state, JobState::Done(_));
        if ended && matches!(job.kind, JobKind::Write(LocalWrite::SetIdentity { .. })) {
            self.saving = false;
            cx.notify();
        }
    }

    fn typed(&self, cx: &App) -> (String, String) {
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_owned();
        (text(&self.name), text(&self.email))
    }

    /// git takes these out of a name without a word.
    fn problem(&self, cx: &App) -> Option<&'static str> {
        let (name, email) = self.typed(cx);
        let odd = name.contains(['<', '>']) || email.contains(['<', '>']);
        odd.then_some("Neither can have < or > in it")
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let (name, email) = self.typed(cx);
        if name.is_empty() || email.is_empty() || self.problem(cx).is_some() || self.saving {
            return;
        }
        self.saving = true;
        self.operations.write(LocalWrite::SetIdentity {
            name,
            email,
            global: self.everywhere,
        });
        cx.notify();
    }
}

impl Render for IdentityForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let (name, email) = self.typed(cx);
        let problem = self.problem(cx);
        let field = |label: &'static str, selector: &'static str, input: &Entity<InputState>| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(40.))
                        .flex_none()
                        .text_color(palette.muted)
                        .child(label),
                )
                .child(
                    div()
                        .debug_selector(move || selector.to_owned())
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).small()),
                )
        };
        v_flex()
            .debug_selector(|| "identity".to_owned())
            .key_context("Identity")
            .p_3()
            .gap_2()
            .rounded(px(6.))
            .border_1()
            .border_color(palette.accent.opacity(0.4))
            .bg(palette.background)
            .child(
                v_flex()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Who is committing?"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child("git puts this on every commit you make."),
                    ),
            )
            .child(field("Name", "identity:name", &self.name))
            .child(field("Email", "identity:email", &self.email))
            .children(
                problem.map(|problem| div().text_xs().text_color(palette.danger).child(problem)),
            )
            .child(
                // On one line, since a small window has little room above the message.
                h_flex()
                    .items_end()
                    .justify_between()
                    .child(
                        RadioGroup::vertical("identity-scope")
                            .selected_index(Some(usize::from(!self.everywhere)))
                            .on_click(cx.listener(|form, chosen: &usize, _, cx| {
                                form.everywhere = *chosen == 0;
                                cx.notify();
                            }))
                            .children(
                                ["For all repositories", "For this repository only"]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(ix, label)| {
                                        Radio::new(("identity-scope", ix)).small().child(
                                            div()
                                                .debug_selector(move || {
                                                    format!("identity:scope:{ix}")
                                                })
                                                .child(label),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        Button::new("save-identity")
                            .debug_selector(|| "identity:save".to_owned())
                            .small()
                            .primary()
                            .label("Save")
                            .loading(self.saving)
                            .disabled(name.is_empty() || email.is_empty() || problem.is_some())
                            .on_click(cx.listener(|form, _, _, cx| form.save(cx))),
                    ),
            )
    }
}
