//! How the page looks: the form, what stands in its way, and what the pull request would contain.

use cairn_forge::Pull;
use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, FocusHandle, Focusable, FontWeight, IntoElement,
    ParentElement, Render, SharedString, Styled, Window, div, prelude::*, px, relative, rems, svg,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{IndentInline, Input, OutdentInline, Textarea};
use gpui_component::label::Label;
use gpui_component::popover::Popover;
use gpui_component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex,
};

use super::route::{Nowhere, Push};
use super::{NewPullView, NoPlan, Page, Plan, Step};
use crate::actions;
use crate::icons::{self, IconName};
use crate::pulls::kit;
use crate::theme::ActivePalette;
use crate::when;

/// How wide the form gets, so that a line of the description stays one that can be read.
const FORM: f32 = 720.;

/// Something the user should know, beside an icon.
fn note(
    selector: &'static str,
    icon: IconName,
    text: impl Into<SharedString>,
    cx: &App,
) -> gpui::Div {
    let palette = cx.palette();
    h_flex()
        .debug_selector(move || selector.to_owned())
        .items_start()
        .gap_2()
        .text_color(palette.muted)
        .child(div().pt(px(3.)).child(kit::icon(icon, palette.muted)))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// A button as high as those of a dialog.
pub(super) fn answer(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .debug_selector(move || id.to_owned())
        .label(label)
        .small()
        .h(px(28.))
        .px(px(12.))
}

fn label(text: &'static str, cx: &App) -> gpui::Div {
    div().text_color(cx.palette().muted).child(text)
}

/// The still mark over a sentence, where there is nothing else to show.
pub(super) fn nothing(
    selector: &'static str,
    title: impl Into<SharedString>,
    help: impl Into<SharedString>,
    cx: &App,
) -> gpui::Div {
    let palette = cx.palette();
    let help = help.into();
    v_flex()
        .debug_selector(move || selector.to_owned())
        .size_full()
        .items_center()
        .justify_center()
        .gap_1()
        .p_6()
        .text_center()
        .child(
            svg()
                .path(icons::CAIRN)
                .size(px(28.))
                .mb_2()
                .text_color(palette.muted.opacity(0.6)),
        )
        .child(title.into())
        .when(!help.is_empty(), |nothing| {
            nothing.child(div().max_w(px(380.)).text_color(palette.muted).child(help))
        })
}

impl NewPullView {
    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        h_flex()
            .h(px(28.))
            .justify_between()
            .child(
                div()
                    .text_size(rems(1.15))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("New pull request"),
            )
            .child(
                Button::new("new-pull:close")
                    .debug_selector(|| "new-pull:close".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip_with_action(
                        "Back to the graph. What you typed stays",
                        &actions::CloseFile,
                        None,
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.leave(cx))),
            )
    }

    /// Where it goes: `target ← source`, and which repository that is in.
    fn ends(&self, plan: &Plan, busy: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let repository = plan.into.repository.clone();
        let own = plan.into.repository == plan.route.from.repository;
        let branch = self.branch().unwrap_or_default();
        let mut source = branch.to_owned();
        if plan.route.name != branch {
            source = format!("{branch} as {}", plan.route.name);
        }
        if !own {
            source = format!("{}:{source}", plan.route.from.repository.owner);
        }
        let this = cx.weak_entity();
        let (target, targets) = (plan.target.clone(), self.targets.clone());
        let choice = Popover::new("new-pull:targets")
            .p(px(6.))
            .track_focus(&targets.focus_handle(cx))
            .open(self.choosing_target)
            .on_open_change(move |open, window, cx| {
                let _ = this.update(cx, |view, cx| view.open_targets(*open, window, cx));
            })
            .trigger(
                Button::new("new-pull:into")
                    .debug_selector(|| "new-pull:into".to_owned())
                    .small()
                    .h(px(28.))
                    .max_w(px(260.))
                    .icon(IconName::GitBranch)
                    .label(target)
                    .dropdown_caret(true)
                    .disabled(busy)
                    .tooltip("The branch it goes into"),
            )
            .content(move |_, _, _| targets.clone());
        h_flex()
            .gap_2()
            .child(choice)
            .child(kit::icon(IconName::ArrowLeft, palette.muted))
            .child(
                h_flex()
                    .debug_selector({
                        let source = source.clone();
                        move || format!("new-pull:from:{source}")
                    })
                    .min_w_0()
                    .gap(px(6.))
                    .child(kit::icon(IconName::GitBranch, palette.muted))
                    .child(div().min_w_0().truncate().child(source)),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .debug_selector({
                        let name = repository.full_name();
                        move || format!("new-pull:repository:{name}")
                    })
                    .flex_none()
                    .gap(px(6.))
                    .text_color(palette.muted)
                    .child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(kit::repository_color(&repository, cx)),
                    )
                    .child(repository.full_name()),
            )
    }

    /// What the user should know before they press the button, and doesn't stop them.
    fn notes(&self, plan: &Plan, cx: &App) -> Vec<gpui::Div> {
        let repo = self.operations.repo().read(cx);
        let mut notes = Vec::new();
        let changed = (repo.changes()).map_or(0, |changes| {
            changes.staged.max(changes.unstaged) + changes.untracked + changes.conflicted
        });
        if repo.branch() == self.branch() && changed > 0 {
            let uncommitted = repo.uncommitted().map_or(0, |paths| paths.len());
            let all = uncommitted + repo.untracked().len();
            let text = match all {
                1 => "1 file has uncommitted changes, which won't be in it.".to_owned(),
                n => format!("{n} files have uncommitted changes, which won't be in it."),
            };
            notes.push(note(
                "new-pull:uncommitted",
                IconName::CircleDashed,
                text,
                cx,
            ));
        }
        if plan.push == Push::Behind {
            let there = format!("{}/{}", plan.route.from.remote, plan.route.name);
            notes.push(note(
                "new-pull:behind",
                IconName::ArrowDownToLine,
                format!("{there} has commits your branch doesn't. They are part of it."),
                cx,
            ));
        }
        notes
    }

    /// The pull request that is there already.
    fn existing_card(&self, pull: &Pull, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let id = pull.id.clone();
        let who = kit::name_of(&pull.author);
        let about = format!(
            "#{}, opened by {who} {}",
            pull.id.number,
            when::relative(pull.created, when::now())
        );
        v_flex()
            .debug_selector(|| "new-pull:existing".to_owned())
            .gap_4()
            .p_4()
            .rounded(px(10.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .child(div().text_color(palette.muted).child(format!(
                "{} is a pull request into {} already.",
                pull.source.name, pull.target.name
            )))
            .child(
                h_flex()
                    .gap_3()
                    .child(kit::stones(pull, 28., cx))
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(pull.title.clone()),
                            )
                            .child(div().text_color(palette.muted).truncate().child(about)),
                    )
                    .child(
                        answer("new-pull:show", format!("Show #{}", pull.id.number))
                            .primary()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.operations.show_pull(id.clone(), cx);
                            })),
                    ),
            )
    }

    /// Nobody is signed in to the forge, and how to be.
    fn sign_in(&self, plan: &Plan, said: Option<String>, cx: &mut Context<Self>) -> gpui::Div {
        let palette = cx.palette().clone();
        let repository = &plan.into.repository;
        let url = repository.clone_url();
        h_flex()
            .debug_selector(|| "new-pull:sign-in".to_owned())
            .gap_3()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .child(kit::icon(IconName::KeyRound, palette.warning))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(format!(
                        "Cairn isn't signed in to {}",
                        repository.site.name()
                    ))
                    .child(
                        div()
                            .text_color(palette.muted)
                            .child(said.unwrap_or_else(|| {
                                "It needs a token that may read and write pull requests.".to_owned()
                            })),
                    ),
            )
            .child(
                answer("new-pull:add-token", "Add a token…")
                    .flex_none()
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.operations.ask_for_token(&url, window, cx);
                    })),
            )
    }

    fn fields(
        &self,
        page: &Page,
        busy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let preview = page.preview;
        let view_as = |id: &'static str, text: &'static str, on: bool, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.to_owned())
                .ghost()
                .xsmall()
                .label(text)
                .selected(preview == on)
                .on_click(cx.listener(move |view, _, window, cx| {
                    if let Some(page) = view.page_mut() {
                        page.preview = on;
                        if !on {
                            window.focus(&page.body.focus_handle(cx), cx);
                        }
                    }
                    cx.notify();
                }))
        };
        let title = Input::new(&page.title)
            .h(px(36.))
            .bg(palette.background)
            .readonly(busy);
        let body: AnyElement = if preview {
            let text = page.body.read(cx).value().to_string();
            div()
                .id("new-pull:preview")
                .debug_selector(|| "new-pull:preview".to_owned())
                .size_full()
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .rounded(px(6.))
                .border_1()
                .border_color(palette.border)
                .child(match text.trim().is_empty() {
                    true => div()
                        .text_color(palette.muted)
                        .child("There is no description.")
                        .into_any_element(),
                    false => kit::markdown("new-pull:markdown", &text, window, cx),
                })
                .into_any_element()
        } else {
            Textarea::new(&page.body)
                .h(relative(1.))
                .bg(palette.background)
                .readonly(busy)
                .into_any_element()
        };
        v_flex()
            .flex_1()
            .min_h(px(170.))
            .gap_4()
            .child(
                v_flex()
                    .debug_selector(|| "new-pull:title".to_owned())
                    .gap(px(6.))
                    .child(label("Title", cx))
                    .child(title),
            )
            .child(
                // Upside down, so that Tab goes from the title to the text and not to its buttons.
                div()
                    .flex()
                    .flex_col_reverse()
                    .flex_1()
                    .min_h_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .debug_selector(|| "new-pull:body".to_owned())
                            .flex_1()
                            .min_h_0()
                            .child(body),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .child(label("Description", cx))
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(view_as("new-pull:write", "Write", false, cx))
                                    .child(view_as("new-pull:read", "Preview", true, cx)),
                            ),
                    ),
            )
    }

    fn reviewers(
        &self,
        page: &Page,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let chips: Vec<AnyElement> = (page.reviewers.iter())
            .map(|person| {
                let (name, own) = (person.name.clone(), person.clone());
                h_flex()
                    .debug_selector({
                        let name = name.clone();
                        move || format!("new-pull:reviewer:{name}")
                    })
                    .h(px(28.))
                    .pl(px(5.))
                    .pr(px(3.))
                    .gap(px(6.))
                    .rounded(px(6.))
                    .bg(palette.button)
                    .child(kit::face(person, 18., cx))
                    .child(div().max_w(px(180.)).truncate().child(name.clone()))
                    .child(
                        Button::new(SharedString::from(format!("not-{}", person.id)))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .accessibility_label(format!("Don't ask {name}"))
                            .disabled(busy)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(page) = view.page_mut() {
                                    page.reviewers.retain(|other| *other != own);
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        let this = cx.weak_entity();
        let people = self.people.clone();
        // Upwards, because the button that makes the pull request is below.
        let choice = Popover::new("new-pull:people")
            .anchor(Anchor::BottomLeft)
            .p(px(6.))
            .track_focus(&people.focus_handle(cx))
            .open(self.choosing_people)
            .on_open_change(move |open, window, cx| {
                let _ = this.update(cx, |view, cx| view.open_people(*open, window, cx));
            })
            .trigger(
                Button::new("new-pull:ask")
                    .debug_selector(|| "new-pull:ask".to_owned())
                    .small()
                    .h(px(28.))
                    .icon(IconName::Plus)
                    .label(if chips.is_empty() {
                        "Ask for a review"
                    } else {
                        "Add"
                    })
                    .disabled(busy),
            )
            .content(move |_, _, _| people.clone());
        v_flex()
            .flex_none()
            .gap(px(6.))
            .child(label("Reviewers", cx))
            .child(h_flex().flex_wrap().gap_2().children(chips).child(choice))
    }

    fn failure(&self, page: &Page, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette().clone();
        let failure = page.failure.clone()?;
        let mono = cx.theme().mono_font_family.clone();
        let token = failure.token_for.clone().map(|url| {
            answer("new-pull:add-token", "Add a token…")
                .flex_none()
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.operations.ask_for_token(&url, window, cx);
                }))
        });
        Some(
            v_flex()
                .debug_selector(|| "new-pull:failure".to_owned())
                .flex_none()
                .gap_2()
                .p_3()
                .rounded(px(6.))
                .bg(palette.danger.opacity(0.08))
                .child(
                    h_flex()
                        .gap_2()
                        .child(kit::icon(IconName::CircleAlert, palette.danger))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::MEDIUM)
                                .child(failure.title),
                        )
                        .children(token),
                )
                .child(
                    div()
                        .id("new-pull:said")
                        .max_h(px(110.))
                        .overflow_y_scroll()
                        .pl(px(22.))
                        .font_family(mono)
                        .text_xs()
                        .text_color(palette.quiet())
                        .child(
                            Label::new(failure.said)
                                .text_color(palette.quiet())
                                .selectable(true),
                        ),
                ),
        )
    }

    fn footer(&self, page: &Page, plan: &Plan, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let refusal = self.refusal(plan, cx);
        let busy = page.going.is_some();
        let said: Option<SharedString> = match page.going.as_ref().map(|going| &going.step) {
            Some(Step::Pushing { progress, .. }) => {
                Some((progress.clone()).unwrap_or_else(|| "Waiting for git…".into()))
            }
            Some(Step::Opening(_)) => {
                Some(format!("Waiting for {}…", plan.into.repository.site.name()).into())
            }
            None => refusal.clone(),
        };
        let label = match (&page.going, plan.push) {
            (Some(going), _) if matches!(going.step, Step::Pushing { .. }) => "Pushing…",
            (Some(_), _) => "Creating pull request…",
            (None, Push::Needed) => "Push and create pull request",
            _ => "Create pull request",
        };
        h_flex()
            .flex_none()
            .gap_4()
            .child(
                div()
                    .flex_none()
                    .debug_selector(|| "new-pull:draft".to_owned())
                    .child(
                        Checkbox::new("new-pull-draft")
                            .small()
                            .label("Draft")
                            .checked(page.draft)
                            .disabled(busy)
                            .tooltip("Opens it without asking anybody for a review yet")
                            .on_click(cx.listener(|view, draft: &bool, _, cx| {
                                if let Some(page) = view.page_mut() {
                                    page.draft = *draft;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "new-pull:status".to_owned())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_color(palette.muted)
                    .font_features(crate::theme::figures())
                    .children(said),
            )
            .child(
                answer("new-pull:create", label)
                    .debug_selector(move || format!("new-pull:create:{label}"))
                    .primary()
                    .flex_none()
                    .icon(IconName::GitPullRequestCreateArrow)
                    .loading(busy)
                    .disabled(refusal.is_some())
                    .tooltip_with_action(
                        match (plan.push, &plan.route) {
                            (Push::Needed, route) => format!(
                                "Pushes to {}/{}, then opens it",
                                route.from.remote, route.name
                            ),
                            _ => "Opens it for everybody to see".to_owned(),
                        },
                        &actions::Commit,
                        None,
                    )
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| view.create(cx))),
            )
    }

    fn form(&self, plan: &Plan, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.page()?;
        let busy = page.going.is_some();
        let existing = self.existing(plan, cx).cloned();
        let signed_out = self.signed_out(&plan.into.repository, cx);
        let notes = self.notes(plan, cx);
        // In a small window what is above the button scrolls, before there is no room to write in.
        let needed = 390. + 36. * notes.len() as f32 + if signed_out.is_some() { 76. } else { 0. };
        let column = |padded: gpui::Div| padded.w_full().max_w(px(FORM)).mx_auto().px_6().gap_4();
        let form = column(v_flex())
            .h_full()
            .min_h(px(needed))
            .pt_4()
            .child(self.header(cx))
            .child(self.ends(plan, busy, cx));
        let (form, foot) = match existing {
            Some(pull) => (form.child(self.existing_card(&pull, cx)), None),
            None => (
                form.children(notes)
                    .children(signed_out.map(|said| self.sign_in(plan, said, cx)))
                    .child(self.fields(page, busy, window, cx))
                    .child(self.reviewers(page, busy, cx)),
                Some(
                    column(v_flex())
                        .flex_none()
                        .pt_4()
                        .pb_5()
                        .children(self.failure(page, cx))
                        .child(self.footer(page, plan, cx)),
                ),
            ),
        };
        let page = v_flex()
            .size_full()
            .child(
                div()
                    .id("new-pull:form")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(form),
            )
            .children(foot);
        Some(page.into_any_element())
    }

    /// Why there is no form at all.
    fn no_form(&self, why: &NoPlan, cx: &mut Context<Self>) -> AnyElement {
        let branch = self.branch().unwrap_or_default().to_owned();
        let (title, help) = match why {
            NoPlan::Nowhere(Nowhere::Asking) => (String::new(), String::new()),
            NoPlan::Nowhere(Nowhere::NoRemote) => (
                "There is no remote".to_owned(),
                "A pull request goes to a repository on GitHub, Azure DevOps or Forgejo. Add it as \
                 a remote first."
                    .to_owned(),
            ),
            NoPlan::Nowhere(Nowhere::NotAForge(remote)) => (
                format!("{remote} isn't on a forge Cairn speaks to"),
                "Cairn makes pull requests on GitHub, Azure DevOps and Forgejo.".to_owned(),
            ),
            NoPlan::BranchGone => (
                format!("{branch} isn't there any more"),
                "It was renamed or deleted. What you typed for it stays, should it come back."
                    .to_owned(),
            ),
            NoPlan::NoTarget => (
                "There is nothing to go into".to_owned(),
                "The remote has no other branch yet. Push the one that others build on first."
                    .to_owned(),
            ),
        };
        let content = match title.is_empty() {
            // Most often it is known by the next frame.
            true => div().size_full(),
            false => nothing("new-pull:nowhere", title, help, cx),
        };
        v_flex()
            .size_full()
            .max_w(px(FORM))
            .mx_auto()
            .px_6()
            .pt_4()
            .pb_5()
            .child(self.header(cx))
            .child(content)
            .into_any_element()
    }
}

impl Focusable for NewPullView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NewPullView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        // The page itself has no use for the keyboard, and gets it when the user comes here.
        if self.focus.is_focused(window) {
            cx.defer_in(window, |view, window, cx| {
                if view.focus.is_focused(window) {
                    view.focus_first(window, cx);
                }
            });
        }
        let plan = self.plan(cx);
        let open = self.selection.read(cx).file().is_some();
        let beside = (f32::from(window.viewport_size().width) * 0.34).clamp(300., 460.);
        let main: AnyElement = match &plan {
            _ if open => self.diff.clone().into_any_element(),
            Ok(plan) => self
                .form(plan, window, cx)
                .unwrap_or_else(|| div().into_any_element()),
            Err(why) => self.no_form(why, cx),
        };
        let plan = plan.ok();
        div()
            .debug_selector(|| "new-pull".to_owned())
            .key_context("NewPull")
            .track_focus(&self.focus)
            // Where Enter starts a line, this presses the button.
            .on_action(cx.listener(|view, _: &actions::Commit, _, cx| view.create(cx)))
            // Tab goes on to the next field, also from the description.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .size_full()
            .flex()
            .bg(palette.background)
            .child(div().flex_1().min_w_0().h_full().child(main))
            .children(plan.is_some().then(|| {
                div()
                    .flex_none()
                    .w(px(beside))
                    .h_full()
                    .border_l_1()
                    .border_color(palette.border)
                    .child(self.contents(plan.as_ref(), cx))
            }))
    }
}
