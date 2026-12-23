//! How one row of the sidebar looks, and what the mouse does to it.

use cairn_repo::{Count, RefName};
use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, ElementId, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};

use super::rows::{Row, Section};
use super::{ROW_HEIGHT, RefsView};
use crate::icons::IconName;
use crate::settings::Settings;
use crate::theme::ActivePalette;

const INDENT: f32 = 14.;

/// A branch being dragged onto another.
struct DraggedRef(RefName);

/// What follows the pointer while a branch is dragged.
struct DragChip {
    name: SharedString,
    /// Where in the row it was grabbed.
    grabbed: Point<Pixels>,
}

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette();
        div()
            .pl(self.grabbed.x + px(12.))
            .pt(self.grabbed.y + px(4.))
            .child(
                h_flex()
                    .h(px(22.))
                    .px_2()
                    .gap_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(palette.accent)
                    .bg(palette.raised)
                    .text_size(px(12.))
                    .text_color(palette.text)
                    .child(Icon::new(IconName::GitBranch).size(px(12.)))
                    .child(self.name.clone()),
            )
    }
}

impl RefsView {
    /// How far a branch is from its upstream, when it isn't level with it and both are still
    /// where they were counted.
    fn divergence(&self, row: &Row) -> Option<&Count> {
        let Row::Ref {
            name,
            target,
            upstream: Some(upstream),
            ..
        } = row
        else {
            return None;
        };
        let counts = self.counts.as_ref()?.result.as_ref().ok()?;
        counts.branches.get(name).filter(|count| {
            count.local == *target && Some(&count.upstream) == upstream.target.as_ref()
        })
    }

    pub(super) fn render_row(
        &self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[ix];
        let palette = cx.palette().clone();
        let id = row.id();
        let selector = format!("sidebar:{id}");
        let selected = self.selected.contains(&id);
        let focused = self.focus.contains_focused(window, cx) || self.menu.is_some();
        let has_cursor = self.cursor.as_ref() == Some(&id);
        let depth = row.depth().map_or(0., |depth| depth as f32 + 1.);
        let element = h_flex()
            .id(ElementId::Name(SharedString::from(id)))
            .debug_selector(|| selector)
            .size_full()
            .pl(px(4. + INDENT * depth))
            .pr_1()
            .gap(px(6.))
            .rounded_sm()
            .border_1()
            .border_color(gpui::transparent_black())
            .whitespace_nowrap()
            .when(!selected, |row| row.hover(|row| row.bg(palette.row_hover)))
            .when(selected && focused, |row| row.bg(palette.row_selected))
            .when(selected && !focused, |row| row.bg(palette.button))
            .when(has_cursor && focused && self.selected.len() > 1, |row| {
                row.border_color(palette.accent)
            });
        let element = match row {
            Row::Section {
                section,
                count,
                open,
            } => self.section_row(element, *section, *count, *open, cx),
            Row::Folder {
                label, open, count, ..
            } => {
                let remote = self.remote_of(row).is_some();
                let element = element
                    .child(self.chevron(*open, cx))
                    .child(icon(
                        if remote {
                            IconName::Cloud
                        } else if *open {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        },
                        palette.muted,
                    ))
                    .child(label_of(label.clone()));
                if *open {
                    element
                } else {
                    element.child(
                        div()
                            .flex_none()
                            .pr_1()
                            .text_size(px(11.))
                            .text_color(palette.muted)
                            .child(count.to_string()),
                    )
                }
            }
            Row::Ref { .. } => self.ref_row(element, row, cx),
            Row::Worktree(worktree) => self.worktree_row(element, worktree, cx),
            Row::Submodule(submodule) => self.submodule_row(element, submodule, cx),
            Row::Stash { index, message, .. } => element
                .child(icon(IconName::Archive, palette.muted))
                .child(label_of(message.clone()))
                .child(
                    div()
                        .flex_none()
                        .pr_1()
                        .text_size(px(11.))
                        .text_color(palette.muted)
                        .child(index.to_string()),
                )
                .when(self.menu.is_none(), |row| {
                    let text = format!("stash@{{{index}}}: {message}");
                    row.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
                }),
        };
        // By its id, because the refs can have been read again since this frame was drawn, and
        // another branch be in this place.
        let (clicked, pressed) = (row.id(), row.id());
        let element = element
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                if let Some(ix) = view.row_of(&clicked) {
                    view.clicked(ix, event, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(ix) = view.row_of(&pressed) {
                        view.open_row_menu(ix, event.position, window, cx);
                    }
                }),
            );
        div()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_1()
            .child(element)
            .into_any_element()
    }

    fn clicked(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let modifiers = event.modifiers();
        if modifiers.shift {
            self.extend_to(ix, cx);
        } else if modifiers.secondary(cx) {
            self.toggle_selected(ix, cx);
        } else if self.rows.get(ix).is_some_and(Row::toggles) {
            self.go_to(ix, cx);
            self.activate(ix, window, cx);
        } else if event.click_count() == 2 {
            // Only a branch is worth a dialog-free double-click, and a stash has none.
            self.activate(ix, window, cx);
        } else {
            self.go_to(ix, cx);
        }
    }

    fn chevron(&self, open: bool, cx: &Context<Self>) -> impl IntoElement {
        let chevron = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        Icon::new(chevron)
            .size(px(12.))
            .flex_none()
            .text_color(cx.palette().muted)
    }

    fn section_row(
        &self,
        element: gpui::Stateful<gpui::Div>,
        section: Section,
        count: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let palette = cx.palette().clone();
        let graph = &Settings::get(cx).graph;
        let hidden = match section {
            Section::Local => false,
            Section::Remotes => !graph.remotes,
            Section::Tags => !graph.tags,
            Section::Stashes => !graph.stashes,
            Section::Worktrees | Section::Submodules => false,
        };
        let add = match section {
            Section::Local => "Create branch",
            Section::Remotes => "Add remote",
            Section::Tags => "Create tag",
            Section::Stashes => "Stash changes",
            Section::Worktrees => "Add worktree",
            Section::Submodules => "Update submodules",
        };
        let sign = match section {
            Section::Submodules => IconName::RefreshCw,
            _ => IconName::Plus,
        };
        let title = section.title();
        let operations = self.operations.clone();
        let button = Button::new(SharedString::from(format!("add:{title}")))
            .debug_selector(move || format!("sidebar:add:{title}"))
            .icon(Icon::new(sign).text_color(palette.muted))
            .xsmall()
            .ghost()
            .tab_stop(false)
            .tooltip(add)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                match section {
                    Section::Local => operations.create_branch(None, window, cx),
                    Section::Remotes => operations.add_remote(window, cx),
                    Section::Tags => operations.create_tag(None, window, cx),
                    Section::Stashes => operations.stash(window, cx),
                    Section::Worktrees => operations.add_worktree(None, window, cx),
                    Section::Submodules => operations.update_submodules(Vec::new(), window, cx),
                }
            });
        element
            .text_color(palette.muted)
            .child(self.chevron(open, cx))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1().text_size(px(11.)).child(count.to_string()))
            .children(hidden.then(|| {
                div()
                    .id("hidden")
                    .debug_selector(move || format!("sidebar:hidden:{title}"))
                    .child(icon(IconName::EyeOff, palette.muted))
                    .tooltip(|window, cx| Tooltip::new("Hidden in the graph").build(window, cx))
            }))
            .child(button)
    }

    fn ref_row(
        &self,
        element: gpui::Stateful<gpui::Div>,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let Row::Ref {
            name,
            label,
            current,
            upstream,
            commit,
            ..
        } = row
        else {
            return element;
        };
        let palette = cx.palette().clone();
        let kind = if name.is_local_branch() || name.is_remote_branch() {
            IconName::GitBranch
        } else {
            IconName::Tag
        };
        let count = self.divergence(row);
        let tracking = upstream.as_ref().map(|up| {
            let there = up.name.short();
            match (&up.target, count) {
                (None, _) => format!("Its upstream {there} is gone"),
                (_, Some(count)) if count.ahead + count.behind == 0 => {
                    format!("Level with {there}")
                }
                (_, Some(count)) => {
                    format!("{} ahead of {there}, {} behind", count.ahead, count.behind)
                }
                _ => format!("Tracks {there}"),
            }
        });
        let badge = if upstream.as_ref().is_some_and(|up| up.target.is_none()) {
            let selector = format!("sidebar:gone:{name}");
            Some(
                div()
                    .debug_selector(|| selector)
                    .flex_none()
                    .pr_1()
                    .child(icon(IconName::CloudOff, palette.muted))
                    .into_any_element(),
            )
        } else {
            count.and_then(|count| {
                let text = [("↑", count.ahead), ("↓", count.behind)]
                    .iter()
                    .filter(|(_, n)| *n > 0)
                    .map(|(arrow, n)| format!("{arrow}{n}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let selector = format!("sidebar:counts:{name}:{text}");
                (!text.is_empty()).then(|| {
                    div()
                        .debug_selector(|| selector)
                        .flex_none()
                        .px_1()
                        .rounded_sm()
                        .bg(palette.button)
                        .text_size(px(11.))
                        .text_color(palette.muted)
                        .child(text)
                        .into_any_element()
                })
            })
        };
        let element = if *current {
            let marker = format!("sidebar:current:{name}");
            element
                .text_color(palette.accent)
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    div()
                        .debug_selector(|| marker)
                        .child(icon(IconName::CircleDot, palette.accent)),
                )
        } else {
            element.child(icon(kind, palette.muted))
        };
        // git refuses to switch to it here, so it says so before the user tries.
        let elsewhere = (self.worktrees.iter())
            .find(|worktree| !worktree.is_current && worktree.branch.as_ref() == Some(name));
        let mark = elsewhere.map(|_| {
            let selector = format!("sidebar:elsewhere:{name}");
            div()
                .debug_selector(|| selector)
                .flex_none()
                .child(icon(IconName::FolderTree, palette.muted))
        });
        let lines = [
            Some(name.short().to_owned()),
            elsewhere.map(|worktree| format!("Checked out in {}", worktree.path.display())),
            tracking,
            Some(format!("At {}", commit.short(10))),
        ];
        let element = element
            .child(label_of(label.clone()))
            .children(mark)
            .children(badge)
            // Over an open menu it would cover the menu's items.
            .when(self.menu.is_none(), |row| {
                row.tooltip(described(lines.iter().flatten().cloned().collect()))
            });
        if name.is_local_branch() || name.is_remote_branch() {
            self.draggable(element, name, cx)
        } else {
            element
        }
    }

    /// Lets a branch be dragged, and a local one take what is dropped on it.
    fn draggable(
        &self,
        element: gpui::Stateful<gpui::Div>,
        name: &RefName,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let element = element.on_drag(DraggedRef(name.clone()), |dragged, grabbed, _, cx| {
            let name = dragged.0.short().to_owned().into();
            cx.new(|_| DragChip { name, grabbed })
        });
        if !name.is_local_branch() {
            return element;
        }
        let onto = name.clone();
        let itself = name.clone();
        element
            .can_drop(move |dragged, _, _| {
                dragged
                    .downcast_ref::<DraggedRef>()
                    .is_some_and(|dragged| dragged.0 != itself)
            })
            .drag_over::<DraggedRef>(|style, _, _, cx| {
                let palette = cx.palette();
                style.bg(palette.row_selected).border_color(palette.accent)
            })
            .on_drop(cx.listener(move |view, dragged: &DraggedRef, window, cx| {
                let (operations, dragged) = (view.operations.clone(), dragged.0.clone());
                let onto = onto.clone();
                view.open_menu(window.mouse_position(), window, cx, move |menu, _, cx| {
                    operations.drop_menu(menu, &dragged, &onto, cx)
                });
            }))
    }
}

pub(super) fn icon(name: IconName, color: gpui::Hsla) -> impl IntoElement {
    Icon::new(name).size(px(14.)).flex_none().text_color(color)
}

/// A tooltip of a name, and under it what else there is to say.
pub(super) fn described(lines: Vec<String>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        // A double-click can have opened a dialog by now, which this would cover.
        if window.has_active_dialog(cx) {
            return cx.new(|_| gpui::Empty).into();
        }
        let lines = lines.clone();
        Tooltip::element(move |_, cx| {
            let muted = cx.palette().muted;
            v_flex().children(lines.iter().enumerate().map(|(ix, line)| {
                div()
                    .when(ix > 0, |line| line.text_color(muted))
                    .child(line.clone())
            }))
        })
        .build(window, cx)
    }
}

/// A name that gives way when the row is too narrow, in its middle: branches often differ
/// only at the end.
pub(super) fn label_of(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_ellipsis_middle()
        .child(text.into())
}
