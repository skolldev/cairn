//! A list to choose from by typing a part of a name: the branch a pull request goes into, or the
//! people who are asked to review it.

use cairn_forge::Person;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Render, Role, ScrollStrategy, SharedString, Styled, Subscription,
    UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{Icon, h_flex, v_flex};

use crate::icons::IconName;
use crate::pulls::kit;
use crate::theme::ActivePalette;

actions!(pull_picker, [Next, Previous, Choose]);

const CONTEXT: &str = "PullPicker";
const ROW: f32 = 28.;
/// How many rows show at once.
const SHOWN: usize = 9;

/// The keys that move in the list while a name is being typed.
pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", Next, context),
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("enter", Choose, context),
    ]);
}

/// Something to choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: SharedString,
    /// Said after the label, muted.
    pub detail: SharedString,
    /// Drawn before the label, in place of a branch's icon.
    pub person: Option<Person>,
    pub chosen: bool,
}

/// The user chose the item at this place of those given.
pub struct Picked(pub usize);

pub struct Picker {
    /// In `debug_selector`s.
    name: &'static str,
    input: Entity<InputState>,
    items: Vec<Item>,
    /// Those that hold what was typed.
    found: Vec<usize>,
    at: usize,
    /// Said when there is nothing to choose from.
    empty: SharedString,
    scroll: UniformListScrollHandle,
    _typed: Subscription,
}

impl EventEmitter<Picked> for Picker {}

impl Picker {
    pub fn new(
        name: &'static str,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let typed = cx.subscribe(&input, |picker, _, event, cx| {
            if let InputEvent::Change = event {
                picker.at = 0;
                picker.search(cx);
                picker.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        });
        Self {
            name,
            input,
            items: Vec::new(),
            found: Vec::new(),
            at: 0,
            empty: SharedString::default(),
            scroll: UniformListScrollHandle::new(),
            _typed: typed,
        }
    }

    /// Lists these from the top, with nothing typed yet and the chosen one under the cursor.
    pub fn begin(
        &mut self,
        items: Vec<Item>,
        empty: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.at = items.iter().position(|item| item.chosen).unwrap_or(0);
        self.empty = empty.into();
        self.items = items;
        self.search(cx);
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Center);
    }

    /// The same list, after one of it was chosen or while more of it is read.
    pub fn set_items(
        &mut self,
        items: Vec<Item>,
        empty: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let empty = empty.into();
        if self.items != items || self.empty != empty {
            self.items = items;
            self.empty = empty;
            self.search(cx);
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().to_lowercase();
        let holds = |item: &Item| {
            let (label, detail) = (item.label.to_lowercase(), item.detail.to_lowercase());
            (typed.split_whitespace()).all(|part| label.contains(part) || detail.contains(part))
        };
        self.found = (self.items.iter().enumerate())
            .filter(|(_, item)| holds(item))
            .map(|(ix, _)| ix)
            .collect();
        self.at = self.at.min(self.found.len().saturating_sub(1));
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if !self.found.is_empty() {
            self.at = (self.at as isize + by).rem_euclid(self.found.len() as isize) as usize;
            self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let ix = self.found[row];
        let item = self.items[ix].clone();
        let here = row == self.at;
        let quiet = if here { palette.quiet() } else { palette.muted };
        let selector = format!("{}:{}", self.name, item.label);
        h_flex()
            .id(ix)
            .debug_selector(move || selector)
            .role(Role::ListBoxOption)
            .aria_label(item.label.clone())
            .aria_selected(item.chosen)
            .h(px(ROW))
            .w_full()
            .px_2()
            .gap_2()
            .rounded(px(6.))
            .cursor_pointer()
            .when(here, |row| row.bg(palette.row_selected))
            .on_hover(cx.listener(move |picker, hovered: &bool, _, cx| {
                if *hovered && picker.at != row {
                    picker.at = row;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Picked(ix))))
            .child(match &item.person {
                Some(person) => kit::face(person, 18., cx).into_any_element(),
                None => kit::icon(IconName::GitBranch, quiet).into_any_element(),
            })
            .child(div().min_w_0().truncate().child(item.label))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_xs()
                    .text_color(quiet)
                    .child(item.detail),
            )
            .child(div().flex_none().w(px(14.)).when(item.chosen, |mark| {
                mark.child(kit::icon(IconName::Check, palette.accent))
            }))
    }
}

impl Focusable for Picker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let rows = self.found.len();
        let nothing = (rows == 0).then(|| {
            let text = match self.items.is_empty() {
                true => self.empty.clone(),
                false => "Nothing by that name".into(),
            };
            div().px_2().py_2().text_color(palette.muted).child(text)
        });
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|picker, _: &Next, _, cx| picker.step(1, cx)))
            .on_action(cx.listener(|picker, _: &Previous, _, cx| picker.step(-1, cx)))
            .on_action(cx.listener(|picker, _: &Choose, _, cx| {
                if let Some(ix) = picker.found.get(picker.at) {
                    cx.emit(Picked(*ix));
                }
            }))
            .w(px(320.))
            .gap_1()
            .text_sm()
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        Input::new(&self.input)
                            .appearance(false)
                            .p_0()
                            .h(px(28.))
                            .prefix(
                                Icon::new(IconName::Search)
                                    .size(px(14.))
                                    .text_color(palette.muted),
                            ),
                    ),
            )
            .children(nothing)
            .when(rows > 0, |list| {
                list.child(
                    div()
                        .relative()
                        .h(px(ROW * rows.min(SHOWN) as f32))
                        .child(
                            uniform_list(
                                "found",
                                rows,
                                cx.processor(|picker, range: std::ops::Range<usize>, _, cx| {
                                    range.map(|row| picker.row(row, cx)).collect::<Vec<_>>()
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
            })
    }
}
