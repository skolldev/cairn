//! How one row of the sidebar looks, and what the mouse does to it.

use std::ops::Range;

use cairn_repo::{Count, RefName};
use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, Div, ElementId, FontWeight, HighlightStyle,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Radians, Render,
    SharedString, Styled, StyledText, Window, div, prelude::*, px, rems,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _, WindowExt as _, h_flex, v_flex};

use super::moves::Moves;
use super::rows::{Row, Section, matched};
use super::{INSET, ROW_HEIGHT, RefsView};
use crate::icons::IconName;
use crate::settings::Settings;
use crate::theme;
use crate::theme::ActivePalette;

/// One step in. A chevron takes one too, so an icon stands right under the icon of its folder, and
/// everything in a section under the section's title.
const STEP: f32 = 16.;
/// From the edge of a row's highlight to what is in it.
const PAD: f32 = 4.;
/// How much of a section's row is space above its title, which sets it off from the rows before.
const ABOVE_SECTION: f32 = 4.;

/// How far in the first thing in a row starts, from the edge of its highlight.
pub(super) fn indent(row: &Row) -> f32 {
    PAD + STEP * row.depth().map_or(0., |depth| depth as f32 + 1.)
}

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
                    .gap(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.raised)
                    .shadow_md()
                    .text_size(rems(0.8))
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
        needle: &str,
        moves: Moves,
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
        let is_section = matches!(row, Row::Section { .. });
        // Selected rows that touch are one block, rounded only where it ends.
        let many = selected && self.selected.len() > 1 && !is_section;
        let joins = |ix: Option<usize>| {
            let beside = ix.and_then(|ix| self.rows.get(ix));
            many && beside.is_some_and(|row| {
                !matches!(row, Row::Section { .. }) && self.selected.contains(&row.id())
            })
        };
        let (joins_above, joins_below) = (joins(ix.checked_sub(1)), joins(Some(ix + 1)));
        let element = h_flex()
            .id(ElementId::Name(SharedString::from(id)))
            .debug_selector(|| selector)
            .size_full()
            .top(px(moves.shift(ix)))
            // Its border has the other pixel.
            .pl(px(indent(row) - 1.))
            .pr(px(PAD - 1.))
            .gap(px(6.))
            .when(!joins_above, |row| row.rounded_t(px(6.)))
            .when(!joins_below, |row| row.rounded_b(px(6.)))
            .border_1()
            .border_color(gpui::transparent_black())
            .whitespace_nowrap()
            .when(!selected, |row| {
                row.hover(|row| row.bg(palette.row_hover))
                    .active(|row| row.bg(palette.button))
            })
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
            } => {
                let chevron = chevron(*open, moves.turn(ix), cx);
                self.section_row(element, *section, *count, chevron, cx)
            }
            Row::Folder {
                prefix,
                label,
                open,
                count,
                ..
            } => {
                let remote = self.remote_of(row).is_some();
                let element = element
                    .child(chevron(*open, moves.turn(ix), cx))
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
                    .child(marked_label(label, short_prefix(prefix), needle, cx));
                if *open {
                    element
                } else {
                    element.child(aside(count.to_string(), cx))
                }
            }
            Row::Ref { .. } => self.ref_row(element, row, needle, moves, cx),
            Row::Worktree(worktree) => self.worktree_row(element, worktree, needle, cx),
            Row::Submodule(submodule) => self.submodule_row(element, submodule, needle, cx),
            Row::Stash { index, message, .. } => element
                .child(icon(IconName::Archive, palette.muted))
                .child(marked_label(message, message, needle, cx))
                .child(aside(index.to_string(), cx))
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
            .px(px(INSET))
            .when(is_section, |row| row.pt(px(ABOVE_SECTION)))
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

    fn section_row(
        &self,
        element: gpui::Stateful<gpui::Div>,
        section: Section,
        count: usize,
        chevron: impl IntoElement,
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
        let group = SharedString::from(format!("section:{title}"));
        element
            .group(group.clone())
            .text_color(palette.muted)
            .child(chevron)
            .child(
                div()
                    .flex_none()
                    .text_size(rems(0.8))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(rems(0.73))
                    .font_features(theme::figures())
                    .child(count.to_string()),
            )
            .children(hidden.then(|| {
                div()
                    .id("hidden")
                    .debug_selector(move || format!("sidebar:hidden:{title}"))
                    .child(icon(IconName::EyeOff, palette.muted))
                    .tooltip(|window, cx| Tooltip::new("Hidden in the graph").build(window, cx))
            }))
            .child(
                // Quiet until the pointer is near. Where there is nothing yet, adding the first is
                // what the row is for.
                div()
                    .flex_none()
                    .when(count > 0, |button| {
                        button
                            .opacity(0.55)
                            .group_hover(group, |button| button.opacity(1.))
                    })
                    .child(button),
            )
    }

    fn ref_row(
        &self,
        element: gpui::Stateful<gpui::Div>,
        row: &Row,
        needle: &str,
        moves: Moves,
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
                    .pr(px(PAD))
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
                    h_flex()
                        .debug_selector(|| selector)
                        .flex_none()
                        .h(px(16.))
                        .min_w(px(22.))
                        .justify_center()
                        .px(px(5.))
                        .rounded(px(8.))
                        // A tint, because the row behind it can be selected.
                        .bg(palette.muted.opacity(0.14))
                        .text_size(rems(0.73))
                        .font_weight(FontWeight::NORMAL)
                        .font_features(theme::figures())
                        .text_color(palette.text.opacity(0.8))
                        .child(text)
                        .into_any_element()
                })
            })
        };
        let element = if *current {
            let marker = format!("sidebar:current:{name}");
            let (left, top) = moves.mark;
            element
                .text_color(palette.accent)
                .font_weight(FontWeight::SEMIBOLD)
                .child(
                    div()
                        .debug_selector(|| marker)
                        .left(px(left))
                        .top(px(top))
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
                .when(badge.is_none(), |mark| mark.pr(px(PAD)))
                .child(icon(IconName::FolderTree, palette.muted))
        });
        let lines = [
            Some(name.short().to_owned()),
            elsewhere.map(|worktree| format!("Checked out in {}", worktree.path.display())),
            tracking,
            Some(format!("At {}", commit.short(10))),
        ];
        let element = element
            .child(marked_label(label, name.short(), needle, cx))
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

/// Points down while what it stands for is open. `turn` is how far it still has to turn there.
fn chevron(open: bool, turn: Option<Radians>, cx: &App) -> Div {
    let name = if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let mut chevron = Icon::new(name).size(px(12.)).text_color(cx.palette().muted);
    if let Some(turn) = turn {
        chevron = chevron.rotate(turn);
    }
    // With the row's gap, one step.
    div().flex_none().w(px(STEP - 6.)).child(chevron)
}

/// A number or a word at the end of a row. What is in a pill ends at the same place.
pub(super) fn aside(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .flex_none()
        .pr(px(5.))
        .text_size(rems(0.73))
        .font_features(theme::figures())
        .text_color(cx.palette().muted)
        .child(text.into())
}

/// A folder's part of the names in it, as the filter sees them: `origin/claude/`.
fn short_prefix(prefix: &str) -> &str {
    ["refs/heads/", "refs/remotes/", "refs/tags/"]
        .iter()
        .find_map(|root| prefix.strip_prefix(root))
        .unwrap_or(prefix)
}

/// A name that gives way when the row is too narrow, in its middle: branches often differ
/// only at the end.
pub(super) fn label_of(text: impl IntoElement) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_ellipsis_middle()
        .child(text)
}

/// A name with the part marked that the filter found. `whole` is what the filter looked in, and
/// `label` the end of it that the row shows.
pub(super) fn marked_label(label: &str, whole: &str, needle: &str, cx: &App) -> AnyElement {
    let text = SharedString::from(label.to_owned());
    match matched(label, whole, needle) {
        Some(found) => label_of(marked(text, found, cx)).into_any_element(),
        None => label_of(text).into_any_element(),
    }
}

/// `text` with a mark behind the part in `found`, no taller than the text needs.
pub(super) fn marked(text: SharedString, found: Range<usize>, cx: &App) -> Div {
    let palette = cx.palette();
    let mark = HighlightStyle {
        color: Some(palette.text),
        background_color: Some(palette.accent.opacity(0.28)),
        ..Default::default()
    };
    div()
        .line_height(px(18.))
        .child(StyledText::new(text).with_highlights([(found, mark)]))
}
