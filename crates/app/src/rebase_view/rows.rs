//! The commits of the plan, one row each, and the history they will make.

use gpui::{
    AnyElement, App, Context, DragMoveEvent, FontWeight, Hsla, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Render, SharedString, Styled, Window, div, list,
    prelude::*, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Textarea;
use gpui_component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};

use super::keys::{self, letter};
use super::plan::Action;
use super::{Open, RebaseView};
use crate::icons::IconName;
use crate::operations::count;
use crate::theme::{ActivePalette, Palette};
use crate::when;

pub(super) const ROW: Pixels = px(28.);
/// The line of history down the left, and where it runs in its column.
const RAIL: Pixels = px(32.);
const RAIL_AT: Pixels = px(15.);
/// A list at least this wide has room for who made a commit and when.
pub(super) const WIDE: Pixels = px(720.);

/// Rows being dragged, by the one that was picked up.
struct Dragged {
    key: usize,
}

/// What follows the pointer.
struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette();
        div()
            .max_w(px(420.))
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(palette.accent)
            .bg(palette.raised)
            .text_color(palette.text)
            .text_size(px(13.))
            .truncate()
            .child(self.0.clone())
    }
}

fn color(action: Action, palette: &Palette) -> Hsla {
    match action {
        Action::Pick => palette.muted,
        Action::Reword => palette.accent,
        Action::Edit => palette.warning,
        Action::Squash | Action::Fixup => palette.success,
        Action::Drop => palette.danger,
    }
}

impl RebaseView {
    /// The actions a commit can have, each with what it does and its key.
    fn action_menu(&self, menu: PopupMenu, key: usize, cx: &mut Context<Self>) -> PopupMenu {
        let Some(open) = &self.open else { return menu };
        let Some(row) = open.plan.row_of(key) else {
            return menu;
        };
        let chosen = open.plan.action(row);
        let this = cx.weak_entity();
        let menu = Action::ALL.into_iter().fold(menu, |menu, action| {
            let this = this.clone();
            let refused = open.plan.refuses(row, action);
            menu.item(
                PopupMenuItem::element(move |_, cx| {
                    let palette = cx.palette();
                    h_flex()
                        .flex_1()
                        .gap_3()
                        .child(
                            div()
                                .w(px(52.))
                                .when(refused.is_some(), |name| name.text_color(palette.muted))
                                .child(action.name()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(palette.muted)
                                .child(action.does()),
                        )
                        .child(key_cap(letter(action), palette))
                })
                .accessibility_label(action.name())
                .checked(action == chosen)
                .disabled(refused.is_some())
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        view.hold(key, cx);
                        view.set_action(action, window, cx);
                    });
                }),
            )
        });
        let stretch = open.plan.stretch(row);
        let move_item = |label: &'static str, up: bool, can: bool| {
            let this = cx.weak_entity();
            PopupMenuItem::new(label)
                .action(if up {
                    Box::new(keys::MoveUp)
                } else {
                    Box::new(keys::MoveDown)
                })
                .disabled(!can)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |view, cx| {
                        view.hold(key, cx);
                        view.shift(up, cx);
                    });
                })
        };
        menu.separator()
            .item(move_item("Move up", true, row + 1 < stretch.end))
            .item(move_item("Move down", false, row > stretch.start))
    }

    /// Selects the row alone, unless it is one of those selected.
    fn hold(&mut self, key: usize, cx: &mut Context<Self>) {
        if let Some(open) = &self.open
            && !open.selected.contains(&key)
            && let Some(row) = open.plan.row_of(key)
        {
            self.go_to(row, false, cx);
        }
    }

    pub(super) fn commits(
        &self,
        open: &Open,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let rows = list(
            self.list.clone(),
            cx.processor(|view, line, window, cx| view.row(line, window, cx)),
        )
        .size_full();
        let hint = |keys: &'static str, does: &'static str| {
            h_flex()
                .flex_none()
                .gap_1()
                .child(key_cap(keys, &palette))
                .child(does)
        };
        let sort = open.plan.len() > 1;
        let area = div()
            .id("rebase-list")
            .debug_selector(|| "rebase:list".to_owned())
            .flex_1()
            .min_h_0()
            .relative()
            .child(rows)
            .vertical_scrollbar(&self.list)
            // Where nothing is below the pointer, the drop goes to the nearest end.
            .on_drop(cx.listener(|view, dragged: &Dragged, _, cx| {
                view.drop_at_gap(dragged.key, cx);
            }));
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(24.))
                    .px_3()
                    .gap_2()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(div().min_w_0().truncate().child(
                        "Newest on top, as in the graph. Squash and Fixup go into the \
                                    commit below.",
                    )),
            )
            .child(self.on_keys(area, window, cx))
            .child(
                h_flex()
                    .flex_none()
                    .h(px(26.))
                    .px_3()
                    .when(self.wide, |hints| hints.gap_3())
                    .when(!self.wide, |hints| hints.gap_2())
                    .overflow_hidden()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .children(Action::ALL.map(|action| hint(letter(action), action.name())))
                    .when(sort, |hints| {
                        hints.child(hint(
                            if cfg!(target_os = "macos") {
                                "⌥ ↑ ↓"
                            } else {
                                "Alt ↑ ↓"
                            },
                            "Move",
                        ))
                    })
                    .child(hint("Enter", "Message"))
                    .when(self.wide, |hints| hints.child(hint("Space", "Next action"))),
            )
            .into_any_element()
    }

    /// The row on this line, counted from the top.
    fn row(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = &self.open else {
            return div().into_any_element();
        };
        let Some(row) = open.plan.len().checked_sub(line + 1) else {
            return div().into_any_element();
        };
        let palette = cx.palette().clone();
        let mono = cx.theme().mono_font_family.clone();
        let plan = &open.plan;
        let (key, commit, action) = (plan.key(row), plan.commit(row), plan.action(row));
        let id = commit.summary.id.clone();
        let problem = plan.problem(row);
        let dropped = action == Action::Drop;
        let selected = open.selected.contains(&key);
        let focused = self.focus.is_focused(window);
        let at_cursor = open.cursor == key && focused;
        let rewritten = open.follows.rewritten[row];
        let new_message = plan.has_message(row) && plan.message(row) != commit.message;
        let dragging = cx.has_active_drag();
        let gap = open.gap.filter(|_| dragging);
        let line_at = |top: bool| {
            div()
                .debug_selector(|| "rebase:gap".to_owned())
                .absolute()
                .left_0()
                .right_0()
                .h(px(2.))
                .bg(palette.accent)
                .when(top, |line| line.top_0())
                .when(!top, |line| line.bottom_0())
        };

        let chip = {
            let this = cx.weak_entity();
            let color = color(action, &palette);
            Button::new(("rebase-action", key))
                .debug_selector({
                    let (id, name) = (id.short(7).to_owned(), action.name());
                    move || format!("rebase:action:{id}:{name}")
                })
                .ghost()
                .xsmall()
                .w(px(74.))
                .disabled(open.sent.is_some())
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .text_color(color)
                        .child(action.name())
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(11.))
                                .text_color(palette.muted),
                        ),
                )
                .tooltip(action.does())
                .dropdown_menu(move |menu, _, cx| {
                    let this = this.clone();
                    match this.upgrade() {
                        Some(view) => view.update(cx, |view, cx| view.action_menu(menu, key, cx)),
                        None => menu,
                    }
                })
        };
        let subject = if commit.is_merge() && !new_message {
            commit.summary.subject.clone()
        } else {
            plan.subject(row)
        };
        let melded = plan.target(row).is_some();
        let subject = div()
            .id(("rebase-subject", key))
            .debug_selector({
                let subject = subject.clone();
                move || format!("rebase:subject:{subject}")
            })
            .flex_1()
            .min_w_0()
            .truncate()
            .when(dropped, |text| {
                text.line_through().text_color(palette.muted)
            })
            .when(melded, |text| text.pl_3().text_color(palette.muted))
            .child(if subject.is_empty() {
                "No message".to_owned()
            } else {
                subject
            });
        let badge = |label: String| {
            div()
                .flex_none()
                .max_w(px(140.))
                .px_1()
                .rounded_sm()
                .border_1()
                .border_color(palette.success.opacity(0.5))
                .text_size(px(11.))
                .text_color(palette.success)
                .truncate()
                .child(label)
        };
        let mark = |name: &'static str, icon: IconName, color: Hsla, tip: SharedString| {
            div()
                .id((name, key))
                .debug_selector(move || format!("rebase:{name}:{key}"))
                .flex_none()
                .child(Icon::new(icon).size(px(13.)).text_color(color))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        };
        let who = commit.summary.author.name.clone();
        let time = commit.summary.author.time;
        let label = SharedString::from(if open.selected.len() > 1 && selected {
            count(open.selected.len(), "commit")
        } else {
            commit.summary.subject.clone()
        });
        let body = h_flex()
            .id(("rebase-row", key))
            .debug_selector({
                let id = id.short(7).to_owned();
                move || format!("rebase:row:{id}")
            })
            .h(ROW)
            .w_full()
            .pr_3()
            .gap_2()
            .cursor_pointer()
            .hover(|row| row.bg(palette.row_hover))
            .when(selected, |row| row.bg(palette.row_selected))
            .child(self.rail(open, row, rewritten, &palette))
            .child(chip)
            .child(
                div()
                    .flex_none()
                    .w(px(54.))
                    .font_family(mono)
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .when(dropped, |id| id.line_through())
                    .child(id.short(7).to_owned()),
            )
            .child(subject)
            .children(problem.map(|problem| {
                mark(
                    "problem",
                    IconName::CircleAlert,
                    palette.danger,
                    problem.into(),
                )
            }))
            .when(new_message, |row| {
                row.child(mark(
                    "message",
                    IconName::Pencil,
                    palette.accent,
                    "It gets a new message. Enter opens it.".into(),
                ))
            })
            .when(commit.is_merge(), |row| {
                row.child(mark(
                    "merge",
                    IconName::GitMerge,
                    palette.muted,
                    "A merge stays in its place, and commits don't move past it".into(),
                ))
            })
            .children(
                (commit.branches.iter())
                    .take(2)
                    .map(|name| badge(name.short().to_owned())),
            )
            .when(commit.pushed, |row| {
                row.child(mark(
                    "pushed",
                    IconName::Cloud,
                    if rewritten {
                        palette.warning
                    } else {
                        palette.muted
                    },
                    "It is on a remote already".into(),
                ))
            })
            .when(self.wide, |row| {
                let small = || {
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(palette.muted)
                        .truncate()
                };
                row.child(small().w(px(110.)).child(who))
                    .child(small().w(px(88.)).child(when::relative(time, when::now())))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    let Some(open) = &mut view.open else { return };
                    open.writing = None;
                    let Some(row) = open.plan.row_of(key) else {
                        return;
                    };
                    if event.modifiers.shift {
                        view.go_to(row, true, cx);
                    } else if event.modifiers.secondary(cx) {
                        view.toggle(row, cx);
                    } else if !view
                        .open
                        .as_ref()
                        .is_some_and(|o| o.selected.contains(&key))
                    {
                        view.go_to(row, false, cx);
                    }
                }),
            )
            // Only on letting go, or several rows couldn't be dragged by one of them.
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    if event.modifiers().modified() {
                        return;
                    }
                    if let Some(row) = view.open.as_ref().and_then(|open| open.plan.row_of(key)) {
                        view.go_to(row, false, cx);
                    }
                    if event.click_count() == 2 {
                        view.write_message(window, cx);
                    }
                }),
            )
            .when(open.sent.is_none() && !commit.is_merge(), |row| {
                row.on_drag(Dragged { key }, move |_, _, _, cx| {
                    let label = label.clone();
                    cx.new(|_| DragPreview(label))
                })
            });
        let above = row + 1;
        let writing = (open.writing.as_ref()).filter(|writing| writing.key == key);
        let writing = writing.map(|writing| self.message_field(open, row, writing, &palette));
        let this = cx.weak_entity();
        div()
            .id(("rebase-line", key))
            .relative()
            .w_full()
            .child(body)
            .when(at_cursor, |line| {
                line.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h(ROW)
                        .w(px(2.))
                        .bg(palette.accent),
                )
            })
            .children(writing)
            .when(gap == Some(row), |line| line.child(line_at(false)))
            .when(gap == Some(above) && line == 0, |row| {
                row.child(line_at(true))
            })
            .on_drag_move(
                cx.listener(move |view, event: &DragMoveEvent<Dragged>, _, cx| {
                    let (at, bounds) = (event.event.position, event.bounds);
                    if !bounds.contains(&at) {
                        return;
                    }
                    let held = event.drag(cx).key;
                    let gap = if at.y < bounds.center().y { above } else { row };
                    view.drag_over(held, gap, cx);
                }),
            )
            .context_menu(move |menu, _, cx| match this.upgrade() {
                Some(view) => view.update(cx, |view, cx| view.action_menu(menu, key, cx)),
                None => menu,
            })
            .into_any_element()
    }

    /// The line of history past a row: a dot for a commit there will be, a bend into the one
    /// below for one that goes into it, and nothing for one that is dropped.
    fn rail(&self, open: &Open, row: usize, rewritten: bool, palette: &Palette) -> AnyElement {
        let plan = &open.plan;
        let action = plan.action(row);
        let color = if rewritten {
            palette.accent
        } else {
            palette.muted
        };
        let line = |top: Pixels, height: Pixels| {
            div()
                .absolute()
                .left(RAIL_AT)
                .top(top)
                .h(height)
                .w(px(2.))
                .bg(color.opacity(0.6))
        };
        let dot = |size: Pixels, filled: bool| {
            div()
                .absolute()
                .left(RAIL_AT + px(1.) - size / 2.)
                .top((ROW - size) / 2.)
                .size(size)
                .rounded_full()
                .border_2()
                .border_color(color)
                .when(filled, |dot| dot.bg(color))
                .when(!filled, |dot| dot.bg(palette.background))
        };
        let rail = div().flex_none().relative().w(RAIL).h(ROW);
        let half = ROW / 2.;
        let above = row + 1 < plan.len() && plan.goes_on_below(row + 1);
        let rail = rail
            .when(above, |rail| rail.child(line(px(0.), half)))
            .when(plan.goes_on_below(row), |rail| rail.child(line(half, half)));
        match action {
            Action::Drop => rail,
            action if action.melds() => rail.child(
                div().absolute().left(RAIL_AT + px(3.)).top(px(8.)).child(
                    Icon::new(IconName::CornerLeftDown)
                        .size(px(12.))
                        .text_color(palette.success),
                ),
            ),
            _ => rail.child(dot(px(9.), !plan.commit(row).is_merge())),
        }
        .into_any_element()
    }

    fn message_field(
        &self,
        open: &Open,
        row: usize,
        writing: &super::Writing,
        palette: &Palette,
    ) -> AnyElement {
        let melded = (row + 1..open.plan.stretch(row).end)
            .filter(|above| open.plan.target(*above) == Some(row))
            .count();
        let label = match melded {
            0 => "The new message".to_owned(),
            n => format!("The message of {} in one", count(n + 1, "commit")),
        };
        let field = writing.field.clone();
        let done = if cfg!(target_os = "macos") {
            "⌘ Enter or Esc goes back to the list"
        } else {
            "Ctrl Enter or Esc goes back to the list"
        };
        v_flex()
            .debug_selector(|| "rebase:message-field".to_owned())
            .relative()
            .child(
                div()
                    .absolute()
                    .left(RAIL_AT)
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .bg(palette.accent.opacity(0.6)),
            )
            // Its own row's, not the list's: a click here is no click on the commit.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .pl(RAIL + px(6.))
            .pr_3()
            .pt_1()
            .pb_2()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child(label)
                    .child(done),
            )
            .child(
                Textarea::new(&writing.field)
                    .small()
                    .on_paste(move |clipboard, window, cx| {
                        // The field keeps a `\r` as a character of its own.
                        let Some(text) = clipboard.text().filter(|text| text.contains('\r')) else {
                            return false;
                        };
                        let text = text.replace("\r\n", "\n").replace('\r', "\n");
                        field.update(cx, |field, cx| field.replace(text, window, cx));
                        true
                    }),
            )
            .into_any_element()
    }

    /// The history as it will be.
    pub(super) fn result(&self, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let outcome = open.follows.outcome.clone();
        let base = open.plan.range().base.as_ref().map(|base| {
            let id = base.short(7).to_owned();
            (id, open.plan.range().base_subject.clone())
        });
        let made = outcome.len();
        let lines = made + usize::from(base.is_some());
        let rows = uniform_list(
            "rebase-outcome",
            lines,
            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|line| view.outcome_row(&outcome, base.as_ref(), line, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        v_flex()
            .flex_none()
            .max_h(gpui::relative(0.4))
            .child(
                h_flex()
                    .flex_none()
                    .h(px(30.))
                    .px_3()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Result"))
                    .child(
                        div()
                            .debug_selector(move || format!("rebase:result:{made}"))
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .child(count(made, "commit")),
                    ),
            )
            .child(
                div()
                    .min_h_0()
                    .h(px(22. * lines as f32 + 6.))
                    .pb(px(6.))
                    .child(rows),
            )
            .into_any_element()
    }

    fn outcome_row(
        &self,
        outcome: &[super::plan::Outcome],
        base: Option<&(String, String)>,
        line: usize,
        cx: &App,
    ) -> AnyElement {
        let palette = cx.palette();
        let mono = cx.theme().mono_font_family.clone();
        let row = h_flex()
            .h(px(22.))
            .w_full()
            .px_3()
            .gap_2()
            .overflow_hidden();
        let dot = |color: Hsla| div().flex_none().size(px(7.)).rounded_full().bg(color);
        let id = |text: String, color: Hsla| {
            div()
                .flex_none()
                .w(px(52.))
                .font_family(mono.clone())
                .text_size(px(12.))
                .text_color(color)
                .child(text)
        };
        let Some(made) = outcome.len().checked_sub(line + 1).map(|at| &outcome[at]) else {
            let (short, subject) = base.cloned().unwrap_or_default();
            return row
                .text_color(palette.muted)
                .child(dot(palette.border))
                .child(id(short, palette.muted))
                .child(div().min_w_0().truncate().child(subject))
                .into_any_element();
        };
        let old = self.open.as_ref().map(|open| open.plan.commit(made.row));
        let old = old.map_or(String::new(), |old| old.summary.id.short(7).to_owned());
        let (color, name) = if made.rewritten {
            (palette.accent, "new".to_owned())
        } else {
            (palette.muted, old)
        };
        let subject = made.subject.clone();
        row.debug_selector({
            let subject = subject.clone();
            let kind = if made.rewritten { "new" } else { "same" };
            move || format!("rebase:made:{line}:{kind}:{subject}")
        })
        .child(dot(color))
        .child(id(name, color))
        .child(div().flex_1().min_w_0().truncate().child(subject))
        .when(made.melded > 0, |row| {
            row.child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child(format!("{} in one", made.melded + 1)),
            )
        })
        .into_any_element()
    }
}

/// A key, as the hints show it.
fn key_cap(keys: &'static str, palette: &Palette) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .px_1()
        .rounded_sm()
        .border_1()
        .border_color(palette.border)
        .text_size(px(10.))
        .text_color(palette.text)
        .child(keys)
}
