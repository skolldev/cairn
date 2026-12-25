//! The one dialog every question is asked in: a few lines on what will happen, the fields it
//! needs, and a button that names the deed. It checks the answers as they are typed, Enter gives
//! them and Escape leaves everything as it was. A button that destroys something is never what
//! Enter presses: the user goes to it on purpose.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, BoxShadow, ClipboardItem, Context, ElementId, Entity, FocusHandle,
    Focusable as _, Hsla, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Subscription, Window, div, point, prelude::*, px, rems,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::{AlertDialog, Dialog, DialogEntrance};
use gpui_component::input::{
    IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};
use gpui_component::radio::{Radio, RadioGroup};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};

use crate::actions::Commit;
use crate::icons::IconName;
use crate::motion::{SETTLE, ease_out};
use crate::repo_model::RepoModel;
use crate::theme::{ActivePalette, Palette};

/// How many names a dialog lists before it only counts the rest.
const LISTED: usize = 8;

/// How far a dialog rises as it opens, in logical pixels.
const RISE: f32 = 8.;
/// How far below the top of the window a dialog is.
const FROM_TOP: f32 = 96.;

/// What every dialog of Cairn's own has in common: where it is, its surface, and how it opens. It
/// is there to be read and answered in the first frame, and only rises the last few pixels. It
/// closes at once.
#[derive(Default)]
pub struct Opening(Cell<Option<Instant>>);

impl Opening {
    /// Whether the dialog hasn't been drawn yet, which is when to focus something in it.
    pub fn is_first(&self) -> bool {
        self.0.get().is_none()
    }

    pub fn frame(&self, dialog: Dialog, window: &Window, cx: &App) -> Dialog {
        let dialog = dialog
            .margin_top(px(FROM_TOP))
            .entrance(DialogEntrance::None)
            .close_button(false);
        self.surface(dialog, window, cx)
    }

    /// The same for a question that is only answered yes or no.
    pub fn question(
        &self,
        alert: AlertDialog,
        heading: impl Into<SharedString>,
        detail: &'static str,
        window: &Window,
        cx: &App,
    ) -> AlertDialog {
        let heading: SharedString = heading.into();
        let alert = alert
            .margin_top(px(FROM_TOP))
            .entrance(DialogEntrance::None)
            .title(title(heading))
            .description(div().pt(px(8.)).pb(px(4.)).child(detail));
        self.surface(alert, window, cx)
    }

    fn surface<D: Styled>(&self, dialog: D, window: &Window, cx: &App) -> D {
        let now = Instant::now();
        let since = self.0.get().unwrap_or(now);
        self.0.set(Some(since));
        let left = if cx.reduce_motion() {
            0.
        } else {
            left_to_rise(now - since)
        };
        if left > 0. {
            window.request_animation_frame();
        }
        let palette = cx.palette();
        dialog
            .p(px(20.))
            .top(px(left))
            .bg(palette.raised)
            .shadow(vec![BoxShadow {
                color: gpui::black().opacity(if palette.dark { 0.4 } else { 0.16 }),
                offset: point(px(0.), px(12.)),
                blur_radius: px(36.),
                spread_radius: px(-8.),
                inset: false,
            }])
            .text_sm()
    }
}

/// How far below its place a dialog still is, `after` it opened.
fn left_to_rise(after: Duration) -> f32 {
    RISE * (1. - ease_out(after.as_secs_f32() / SETTLE.as_secs_f32()))
}

/// What a dialog is about, above everything else in it.
pub fn title(title: impl Into<SharedString>) -> impl IntoElement {
    div().text_size(rems(1.)).child(title.into())
}

/// One of the buttons at the end of a dialog, a little larger than those in a panel.
pub fn answer(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id).label(label).small().h(px(28.)).px(px(12.))
}

/// The buttons at the end of a dialog, the one that does it last.
pub fn answers() -> gpui::Div {
    h_flex().justify_end().gap_2()
}

/// A field under its name.
pub fn field(label: &'static str, cx: &App) -> gpui::Div {
    v_flex()
        .gap(px(6.))
        .child(div().text_color(cx.palette().muted).child(label))
}

/// What is typed into a dialog's field, on a ground that shows where the field is.
pub fn input(state: &Entity<InputState>, cx: &App) -> Input {
    Input::new(state)
        .small()
        .min_h(px(28.))
        .bg(cx.palette().background)
}

/// Behind what git is told and what is listed, a step into the dialog's surface.
fn well(palette: &Palette) -> Hsla {
    if palette.dark {
        palette.background
    } else {
        palette.panel
    }
}

type Check = Rc<dyn Fn(&Answers, &App) -> Verdict>;
type Submit = Rc<dyn Fn(&Answers, &mut Window, &mut App)>;
type Suggest = Rc<dyn Fn(&App) -> Vec<String>>;

/// What the user has filled in, by each field's key.
#[derive(Clone, Default)]
pub struct Answers {
    texts: HashMap<&'static str, String>,
    toggles: HashMap<&'static str, bool>,
    choices: HashMap<&'static str, usize>,
}

impl Answers {
    /// A text field, without the spaces around it.
    pub fn text(&self, key: &str) -> &str {
        self.texts.get(key).map_or("", |text| text.trim())
    }

    /// The same, or `None` when it is empty.
    pub fn given(&self, key: &str) -> Option<String> {
        Some(self.text(key).to_owned()).filter(|text| !text.is_empty())
    }

    /// Whether a toggle is on. One the dialog doesn't have is off.
    pub fn on(&self, key: &str) -> bool {
        self.toggles.get(key).copied().unwrap_or(false)
    }

    /// The index of the option chosen.
    pub fn choice(&self, key: &str) -> usize {
        self.choices.get(key).copied().unwrap_or(0)
    }
}

/// What the dialog makes of the answers so far.
#[derive(Default)]
pub struct Verdict {
    problem: Option<Problem>,
    notes: Vec<(Tone, SharedString)>,
    /// What is about to go, by name.
    list: Vec<SharedString>,
    /// How many more go that aren't in the list.
    unlisted: usize,
    button: SharedString,
    danger: bool,
    command: Option<String>,
}

enum Problem {
    /// Something still has to be filled in, which nobody needs to be told.
    Missing,
    /// What is wrong with this field, or with the whole when it names none.
    With(Option<&'static str>, SharedString),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Warning,
    Danger,
}

impl Verdict {
    /// The button does it, and says so: "Delete branch".
    pub fn ready(button: impl Into<SharedString>) -> Self {
        Self {
            button: button.into(),
            ..Self::default()
        }
    }

    /// It destroys something.
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    /// The command that does the same.
    pub fn command(mut self, command: impl Into<Option<String>>) -> Self {
        self.command = command.into();
        self
    }

    pub fn missing(mut self, missing: bool) -> Self {
        if missing && self.problem.is_none() {
            self.problem = Some(Problem::Missing);
        }
        self
    }

    /// What is wrong with `field`, when something is.
    pub fn problem(
        mut self,
        field: &'static str,
        problem: Option<impl Into<SharedString>>,
    ) -> Self {
        if let Some(problem) = problem {
            self.problem = Some(Problem::With(Some(field), problem.into()));
        }
        self
    }

    /// Why none of it can happen now, when it can't.
    pub fn refusal(mut self, reason: Option<impl Into<SharedString>>) -> Self {
        if let Some(reason) = reason {
            self.problem = Some(Problem::With(None, reason.into()));
        }
        self
    }

    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.notes.push((Tone::Plain, note.into()));
        self
    }

    pub fn warn(mut self, warning: impl Into<SharedString>) -> Self {
        self.notes.push((Tone::Warning, warning.into()));
        self
    }

    /// What will be gone for good.
    pub fn lose(mut self, loss: impl Into<SharedString>) -> Self {
        self.notes.push((Tone::Danger, loss.into()));
        self
    }

    pub fn list(mut self, names: impl IntoIterator<Item = impl Into<SharedString>>) -> Self {
        self.list = names.into_iter().map(Into::into).collect();
        self
    }

    pub fn and_more(mut self, unlisted: usize) -> Self {
        self.unlisted = unlisted;
        self
    }
}

enum Field {
    Text {
        key: &'static str,
        label: &'static str,
        value: String,
        placeholder: SharedString,
        suggest: Option<Suggest>,
        /// It is a folder, which the system's own dialog can choose.
        folder: bool,
        /// It has more than one line, and Enter starts the next.
        several_lines: bool,
    },
    Toggle {
        key: &'static str,
        label: SharedString,
        on: bool,
    },
    Choice {
        key: &'static str,
        /// Each option, and a line that says what it does.
        options: Vec<(SharedString, SharedString)>,
        chosen: usize,
    },
}

/// A dialog to be opened.
pub struct Form {
    title: SharedString,
    about: Vec<SharedString>,
    fields: Vec<Field>,
    check: Check,
}

impl Form {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            about: Vec::new(),
            fields: Vec::new(),
            check: Rc::new(|_, _| Verdict::ready("OK")),
        }
    }

    pub fn about(mut self, line: impl Into<SharedString>) -> Self {
        self.about.push(line.into());
        self
    }

    pub fn text(
        mut self,
        key: &'static str,
        label: &'static str,
        value: impl Into<String>,
        placeholder: impl Into<SharedString>,
    ) -> Self {
        self.fields.push(Field::Text {
            key,
            label,
            value: value.into(),
            placeholder: placeholder.into(),
            suggest: None,
            folder: false,
            several_lines: false,
        });
        self
    }

    /// Lets the text field added last have several lines.
    pub fn several_lines(mut self) -> Self {
        if let Some(Field::Text { several_lines, .. }) = self.fields.last_mut() {
            *several_lines = true;
        }
        self
    }

    /// Offers these under the text field added last, those that hold what was typed.
    pub fn suggest(mut self, names: impl Fn(&App) -> Vec<String> + 'static) -> Self {
        if let Some(Field::Text { suggest, .. }) = self.fields.last_mut() {
            *suggest = Some(Rc::new(names));
        }
        self
    }

    /// Offers to choose a folder for the text field added last.
    pub fn browse(mut self) -> Self {
        if let Some(Field::Text { folder, .. }) = self.fields.last_mut() {
            *folder = true;
        }
        self
    }

    pub fn toggle(mut self, key: &'static str, label: impl Into<SharedString>, on: bool) -> Self {
        self.fields.push(Field::Toggle {
            key,
            label: label.into(),
            on,
        });
        self
    }

    pub fn choice(
        mut self,
        key: &'static str,
        options: impl IntoIterator<Item = (SharedString, SharedString)>,
        chosen: usize,
    ) -> Self {
        self.fields.push(Field::Choice {
            key,
            options: options.into_iter().collect(),
            chosen,
        });
        self
    }

    /// Judges the answers each time one changes.
    pub fn check(mut self, check: impl Fn(&Answers, &App) -> Verdict + 'static) -> Self {
        self.check = Rc::new(check);
        self
    }

    /// Opens the dialog, with its first text field focused. `submit` gets the answers once the
    /// dialog has closed.
    pub fn open(
        self,
        repo: &Entity<RepoModel>,
        window: &mut Window,
        cx: &mut App,
        submit: impl Fn(&Answers, &mut Window, &mut App) + 'static,
    ) {
        let repo = repo.clone();
        // Deferred: a menu that was clicked gives the focus back first, and that is where it goes
        // again when the dialog closes.
        window.defer(cx, move |window, cx| {
            self.open_now(&repo, window, cx, submit)
        });
    }

    fn open_now(
        self,
        repo: &Entity<RepoModel>,
        window: &mut Window,
        cx: &mut App,
        submit: impl Fn(&Answers, &mut Window, &mut App) + 'static,
    ) {
        let heading = self.title.clone();
        let has_text = (self.fields.iter()).any(|field| matches!(field, Field::Text { .. }));
        // Wide enough for the 72 characters of a message's lines.
        let width = match self.fields.first() {
            Some(Field::Text {
                several_lines: true,
                ..
            }) => px(620.),
            _ => px(460.),
        };
        let submit: Submit = Rc::new(submit);
        let view = cx.new(|cx| FormView::new(self, repo, submit, window, cx));
        let opening = Opening::default();
        window.open_dialog(cx, move |dialog, window, cx| {
            if opening.is_first() {
                view.update(cx, |view, cx| view.focus_first(window, cx));
            }
            let footer = view.update(cx, |view, cx| view.footer(cx));
            opening
                .frame(dialog, window, cx)
                .title(title(heading.clone()))
                .w(width)
                // What was typed shouldn't go with a stray click.
                .overlay_closable(!has_text)
                .child(view.clone())
                .footer(footer)
                .on_ok({
                    let view = view.clone();
                    move |_, window, cx| {
                        view.update(cx, |view, cx| view.enter(window, cx));
                        // It closes itself, before what follows can open another.
                        false
                    }
                })
        });
    }
}

struct FormView {
    form: Form,
    inputs: HashMap<&'static str, Entity<InputState>>,
    /// The fields with several lines.
    areas: HashMap<&'static str, Entity<TextareaState>>,
    answers: Answers,
    /// The user has changed something, so that problems are worth pointing out.
    touched: bool,
    /// The answers have been given. The button is on screen until the next frame, and a second
    /// click of it would do everything twice.
    submitted: bool,
    submit: Submit,
    cancel_focus: FocusHandle,
    submit_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl FormView {
    fn new(
        form: Form,
        repo: &Entity<RepoModel>,
        submit: Submit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut answers = Answers::default();
        let mut inputs = HashMap::new();
        let mut areas = HashMap::new();
        // What the answers are checked against can change under an open dialog.
        let mut subscriptions = vec![cx.observe(repo, |_, _, cx| cx.notify())];
        for field in &form.fields {
            match field {
                Field::Text {
                    key,
                    value,
                    placeholder,
                    several_lines: true,
                    ..
                } => {
                    let key = *key;
                    let area = cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .auto_grow(3, 8)
                            .placeholder(placeholder.clone())
                            .default_value(value.clone())
                    });
                    subscriptions.push(cx.subscribe(
                        &area,
                        move |view: &mut Self, area, event, cx| {
                            if let InputEvent::Change = event {
                                let value = area.read(cx).value().to_string();
                                view.answers.texts.insert(key, value);
                                view.touched = true;
                                cx.notify();
                            }
                        },
                    ));
                    answers.texts.insert(key, value.clone());
                    areas.insert(key, area);
                }
                Field::Text {
                    key,
                    value,
                    placeholder,
                    ..
                } => {
                    let key = *key;
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(placeholder.clone())
                            .default_value(value.clone())
                    });
                    subscriptions.push(cx.subscribe(
                        &input,
                        move |view: &mut Self, input, event, cx| {
                            if let InputEvent::Change = event {
                                let value = input.read(cx).value().to_string();
                                view.answers.texts.insert(key, value);
                                view.touched = true;
                                cx.notify();
                            }
                        },
                    ));
                    answers.texts.insert(key, value.clone());
                    inputs.insert(key, input);
                }
                Field::Toggle { key, on, .. } => {
                    answers.toggles.insert(key, *on);
                }
                Field::Choice { key, chosen, .. } => {
                    answers.choices.insert(key, *chosen);
                }
            }
        }
        Self {
            form,
            inputs,
            areas,
            answers,
            touched: false,
            submitted: false,
            submit,
            cancel_focus: cx.focus_handle(),
            submit_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn verdict(&self, cx: &App) -> Verdict {
        (self.form.check)(&self.answers, cx)
    }

    /// The first text field, with what is in it selected. Without one, the button Enter may
    /// press: the safe one when the other destroys something.
    fn focus_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.form.fields.iter().find_map(|field| match field {
            Field::Text { key, .. } => self.inputs.get(key),
            _ => None,
        });
        // A message is changed, not replaced: the cursor goes behind its subject.
        let area = match self.form.fields.first() {
            Some(Field::Text { key, .. }) => self.areas.get(key),
            _ => None,
        };
        if let Some(area) = area {
            area.update(cx, |area, cx| {
                let text = area.value();
                let end = text.find('\n').unwrap_or(text.len());
                area.set_selected_range(end..end, cx);
            });
            window.focus(&area.focus_handle(cx), cx);
        } else if let Some(input) = first {
            input.update(cx, |input, cx| input.select_all(window, cx));
            window.focus(&input.focus_handle(cx), cx);
        } else if self.verdict(cx).danger {
            window.focus(&self.cancel_focus, cx);
        } else {
            window.focus(&self.submit_focus, cx);
        }
    }

    /// Enter, from a field or from nowhere in particular.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.verdict(cx).danger {
            self.submit(window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.verdict(cx).problem.is_some() {
            self.touched = true;
            cx.notify();
            return;
        }
        if std::mem::replace(&mut self.submitted, true) {
            return;
        }
        let (submit, answers) = (self.submit.clone(), self.answers.clone());
        window.defer(cx, move |window, cx| {
            window.close_dialog(cx);
            submit(&answers, window, cx);
        });
    }

    /// Asks the system for a folder, and puts it in this field.
    fn choose_folder(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |view, window, cx| {
                    view.fill(key, path.display().to_string(), window, cx);
                });
            }
        })
        .detach();
    }

    fn fill(
        &mut self,
        key: &'static str,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inputs[key].update(cx, |input, cx| {
            input.set_value(value.clone(), window, cx);
        });
        self.answers.texts.insert(key, value);
        cx.notify();
    }

    fn footer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let verdict = self.verdict(cx);
        let submit = answer("submit", verdict.button.clone())
            .debug_selector(|| "dialog:submit".to_owned())
            .track_focus(&self.submit_focus)
            .disabled(verdict.problem.is_some())
            .on_click(cx.listener(|view, _, window, cx| view.submit(window, cx)));
        answers()
            .child(
                answer("cancel", "Cancel")
                    .debug_selector(|| "dialog:cancel".to_owned())
                    .track_focus(&self.cancel_focus)
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .child(if verdict.danger {
                submit.danger()
            } else {
                submit.primary()
            })
            .into_any_element()
    }

    fn field(
        &self,
        field: &Field,
        problem: Option<&Problem>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        match field {
            Field::Text {
                key,
                label,
                suggest,
                folder,
                ..
            } => {
                let key = *key;
                let wrong = match problem {
                    Some(Problem::With(Some(field), text)) if *field == key && self.touched => {
                        Some(text.clone())
                    }
                    _ => None,
                };
                let suggestions = suggest.as_ref().map(|suggest| {
                    let typed = self.answers.text(key).to_lowercase();
                    let names: Vec<String> = suggest(cx)
                        .into_iter()
                        .filter(|name| name.to_lowercase().contains(&typed))
                        .take(6)
                        .collect();
                    // Nothing to offer once it is written out.
                    let done = names.len() == 1 && names[0] == self.answers.text(key);
                    if done { Vec::new() } else { names }
                });
                self::field(label, cx)
                    .child(
                        h_flex()
                            .gap_2()
                            .debug_selector(move || format!("dialog:field:{key}"))
                            .map(|this| match self.areas.get(key) {
                                Some(area) => {
                                    this.child(Textarea::new(area).small().bg(palette.background))
                                }
                                None => this.child(
                                    self::input(&self.inputs[key], cx)
                                        .when(wrong.is_some(), |input| {
                                            input.border_color(palette.danger)
                                        }),
                                ),
                            })
                            .children(folder.then(|| {
                                answer((key, 0_usize), "Choose…").on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.choose_folder(key, window, cx);
                                    },
                                ))
                            })),
                    )
                    .children(wrong.map(|text| {
                        div()
                            .debug_selector(|| "dialog:problem".to_owned())
                            .text_size(rems(0.8))
                            .text_color(palette.danger)
                            .child(text)
                    }))
                    .children(suggestions.filter(|names| !names.is_empty()).map(|names| {
                        v_flex().children(names.into_iter().enumerate().map(|(ix, name)| {
                            let selector = format!("dialog:suggestion:{name}");
                            h_flex()
                                .id(("suggestion", ix))
                                .debug_selector(move || selector)
                                .h(px(24.))
                                .px_2()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_color(palette.muted)
                                .hover(|row| row.bg(palette.row_hover).text_color(palette.text))
                                .on_click(cx.listener({
                                    let name = name.clone();
                                    move |view, _, window, cx| {
                                        view.fill(key, name.clone(), window, cx);
                                    }
                                }))
                                .child(div().min_w_0().truncate().child(name))
                        }))
                    }))
                    .into_any_element()
            }
            Field::Toggle { key, label, .. } => {
                let key = *key;
                div()
                    .debug_selector(move || format!("dialog:toggle:{key}"))
                    .child(
                        Checkbox::new(key)
                            .label(label.clone())
                            .small()
                            .checked(self.answers.on(key))
                            .on_click(cx.listener(move |view, on: &bool, _, cx| {
                                view.answers.toggles.insert(key, *on);
                                view.touched = true;
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            Field::Choice { key, options, .. } => {
                let key = *key;
                RadioGroup::vertical(key)
                    .selected_index(Some(self.answers.choice(key)))
                    .on_click(cx.listener(move |view, chosen: &usize, _, cx| {
                        view.answers.choices.insert(key, *chosen);
                        view.touched = true;
                        cx.notify();
                    }))
                    .children(options.iter().enumerate().map(|(ix, (label, does))| {
                        Radio::new((key, ix)).small().label(label.clone()).child(
                            div()
                                .debug_selector(move || format!("dialog:choice:{key}:{ix}"))
                                .text_size(rems(0.8))
                                .text_color(palette.muted)
                                .child(does.clone()),
                        )
                    }))
                    .into_any_element()
            }
        }
    }
}

impl Render for FormView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let verdict = self.verdict(cx);
        let palette = cx.palette().clone();
        let mono = cx.theme().mono_font_family.clone();
        let fields: Vec<AnyElement> = (self.form.fields.iter())
            .map(|field| self.field(field, verdict.problem.as_ref(), cx))
            .collect();
        let notes = verdict.notes.iter().map(|(tone, text)| {
            let (icon, color) = match tone {
                Tone::Plain => (None, palette.muted),
                Tone::Warning => (Some(IconName::TriangleAlert), palette.warning),
                Tone::Danger => (Some(IconName::TriangleAlert), palette.danger),
            };
            let selector = format!("dialog:note:{text}");
            h_flex()
                .debug_selector(move || selector)
                .items_start()
                .gap_2()
                .children(icon.map(|icon| {
                    div()
                        .pt(px(2.))
                        .child(Icon::new(icon).size(px(14.)).text_color(color))
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(if *tone == Tone::Plain {
                            palette.muted
                        } else {
                            palette.text
                        })
                        .child(text.clone()),
                )
        });
        let refusal = match &verdict.problem {
            Some(Problem::With(None, reason)) => Some(reason.clone()),
            _ => None,
        };
        let more = verdict.list.len().saturating_sub(LISTED) + verdict.unlisted;
        let list = (!verdict.list.is_empty()).then(|| {
            v_flex()
                .debug_selector(|| "dialog:list".to_owned())
                .rounded(px(6.))
                .bg(well(&palette))
                .px_3()
                .py_2()
                .children(verdict.list.iter().take(LISTED).map(|name| {
                    div()
                        .h(px(22.))
                        .truncate()
                        .text_ellipsis_middle()
                        .child(name.clone())
                }))
                .when(more > 0, |list| {
                    list.child(
                        div()
                            .text_color(palette.muted)
                            .child(format!("and {more} more")),
                    )
                })
        });
        let command = verdict
            .command
            .clone()
            .filter(|_| verdict.problem.is_none())
            .map(|command| {
                let copied = command.clone();
                h_flex()
                    .id("command")
                    .debug_selector(|| "dialog:command".to_owned())
                    .justify_between()
                    .gap_3()
                    .h(px(28.))
                    .px_3()
                    .rounded(px(6.))
                    .bg(well(&palette))
                    .cursor_pointer()
                    .text_color(palette.muted)
                    .hover(|row| row.text_color(palette.text))
                    .tooltip(|window, cx| Tooltip::new("Copy the command").build(window, cx))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_size(rems(0.8))
                            // On one line, as it is only there to be recognised.
                            .child(command.replace('\n', "↵ ")),
                    )
                    .child(Icon::new(IconName::Copy).size(px(12.)).flex_none())
            });
        v_flex()
            // Where Enter starts a line, this gives the answers.
            .on_action(cx.listener(|view, _: &Commit, window, cx| view.enter(window, cx)))
            // Tab goes on to the next field, also from one with several lines.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            // Enter gives the answers from a checkbox too, where Space changes it.
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                let writing = (view.inputs.values().map(|input| input.focus_handle(cx)))
                    .chain(view.areas.values().map(|area| area.focus_handle(cx)))
                    .any(|focus| focus.is_focused(window));
                let key = &event.keystroke;
                if !writing && key.key == "enter" && !key.modifiers.modified() {
                    cx.stop_propagation();
                    view.enter(window, cx);
                }
            }))
            .gap_4()
            // Words belong to the title above them. A field is something new.
            .when(self.form.about.is_empty(), |form| form.pt_2())
            .children(
                (self.form.about.iter())
                    .map(|line| div().text_color(palette.muted).child(line.clone())),
            )
            .children(fields)
            .children(list)
            .children(notes)
            .children(refusal.map(|reason| {
                div()
                    .debug_selector(|| "dialog:refusal".to_owned())
                    .text_color(palette.danger)
                    .child(reason)
            }))
            .children(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_only_rises_and_is_in_its_place_when_the_time_is_up() {
        let mut last = left_to_rise(Duration::ZERO);
        assert_eq!(last, RISE);
        for ms in (10..180).step_by(10) {
            let left = left_to_rise(Duration::from_millis(ms));
            assert!(left > 0. && left < last);
            last = left;
        }
        // Seen red: without `ease_out`'s clamp it would go on rising.
        assert_eq!(left_to_rise(SETTLE), 0.);
        assert_eq!(left_to_rise(SETTLE * 3), 0.);
    }
}
