//! The bar above the diff, the heading of each hunk, and what floats beside chosen lines.

use crate::file_list;
use crate::icons::IconName;
use cairn_repo::{DiffRequest, DiffSource, FileDiff};
use gpui::{
    Action, AnyElement, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels,
    SharedString, Styled, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::PopupMenu;
use gpui_component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _};

use super::document::{Gap, STEP};
use super::geometry::HEADING;
use super::keys::{self, CONTEXT};
use super::staging::{Act, Staging, Target, count};
use super::{CONTEXTS, DiffView, WHOLE_FILE};
use crate::actions::{BlameFile, CloseFile, FileHistory, ToggleDiffLayout, ToggleWhitespace};
use crate::motion;
use crate::selection::Selected;
use crate::settings::DiffLayout;
use crate::theme::{ActivePalette, Palette};

/// A quiet button with an icon alone, named by its tooltip.
fn tool(id: &'static str, icon: IconName, action: &dyn Action) -> Button {
    Button::new(id)
        .debug_selector(move || id.to_owned())
        .ghost()
        .small()
        .icon(icon)
        .tab_stop(false)
        .tooltip_with_action(keys::title(action), action, Some(CONTEXT))
}

impl DiffView {
    pub(super) fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let own = self.shown.as_ref().filter(|_| self.is_current());
        let diff = own.and_then(|shown| shown.diff.as_deref());
        div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .px_2()
            .min_h(px(36.))
            .py(px(3.))
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .children(
                self.open
                    .as_ref()
                    .map(|open| self.title(open, diff, self.is_of_pull(cx), &palette)),
            )
            .child(self.tools(cx))
    }

    /// Whether git knows the file, so that there is something to say of who changed it.
    fn is_tracked(&self) -> bool {
        let source = self.open.as_ref().map(|open| &open.source);
        source.is_some_and(|source| *source != DiffSource::Untracked)
    }

    /// Whether the file is there to be blamed, and not deleted.
    pub fn can_be_blamed(&self) -> bool {
        let deleted = |shown: &super::Shown| {
            let diff = shown.diff.as_deref();
            diff.is_some_and(|diff| diff.new_path.is_none())
        };
        self.is_tracked() && !(self.is_current() && self.shown.as_ref().is_some_and(deleted))
    }

    /// Whether it shows one version of the file whose history is open.
    fn in_history(&self, cx: &gpui::App) -> bool {
        self.selection.read(cx).history().is_some()
    }

    /// Whether it is a file of a pull request, and the one on disk isn't at the pull request's head:
    /// opening it in an editor would show something else.
    pub(super) fn is_off_disk(&self, cx: &gpui::App) -> bool {
        let head = match self.open.as_ref().map(|open| &open.source) {
            Some(DiffSource::Between { to, .. }) if self.is_of_pull(cx) => to,
            _ => return false,
        };
        self.operations.repo().read(cx).head() != Some(head)
    }

    fn is_of_pull(&self, cx: &gpui::App) -> bool {
        matches!(self.selection.read(cx).selected(), Selected::Pull(_))
    }

    /// The file, what happened to it, and what is compared.
    fn title(
        &self,
        open: &DiffRequest,
        diff: Option<&FileDiff>,
        of_pull: bool,
        palette: &Palette,
    ) -> AnyElement {
        let path = open.path.to_string();
        let (directory, name) = match path.rfind('/') {
            Some(slash) => path.split_at(slash + 1),
            None => ("", path.as_str()),
        };
        let (letter, color, word) = status(open, diff, palette);
        let counts = self.document().filter(|_| diff.is_some());
        let counts = counts.map(|document| (document.added, document.removed));
        let mode = diff.and_then(|diff| {
            let (old, new) = (diff.old_mode.as_ref()?, diff.new_mode.as_ref()?);
            (old != new).then(|| format!("mode {old} \u{2192} {new}"))
        });
        let from = open.from.as_ref().filter(|from| **from != open.path);
        let quiet = |text: String| div().flex_none().text_color(palette.muted).child(text);
        div()
            .flex_1()
            .min_w(px(220.))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap_2()
            .child(
                file_list::status_mark(letter, color, palette)
                    .id("diff-status")
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(word).build(window, cx)
                    }),
            )
            .child(
                div()
                    .id("diff-path")
                    .flex()
                    .min_w_0()
                    .tooltip({
                        let whole: SharedString = match from {
                            Some(from) => format!("{from} \u{2192} {path}").into(),
                            None => path.clone().into(),
                        };
                        move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(whole.clone()).build(window, cx)
                        }
                    })
                    .when(!directory.is_empty(), |this| {
                        this.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_start()
                                .text_color(palette.muted)
                                .child(directory.to_owned()),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(name.to_owned()),
                    ),
            )
            .children(counts.map(|(added, removed)| {
                let count = |sign, count: usize, color: Hsla| {
                    let text = format!("{sign}{}", super::body::thousands(count));
                    (count > 0).then(|| div().text_color(color).child(text))
                };
                div()
                    .debug_selector(|| format!("diff-counts:+{added}-{removed}"))
                    .flex_none()
                    .flex()
                    .gap_1()
                    .text_size(px(12.))
                    .children(count("+", added, palette.added))
                    .children(count("\u{2212}", removed, palette.removed))
            }))
            // The page around it says which commits a review is of.
            .when(!of_pull, |title| {
                title.child(quiet(compared(&open.source)).text_size(px(12.)))
            })
            .children(mode.map(|mode| quiet(mode).text_size(px(12.))))
            .into_any_element()
    }

    fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let settings = &self.settings;
        let split = settings.diff_layout == DiffLayout::SideBySide;
        let changes = self.document().map_or(0, |document| document.changes.len());
        let current = self.current_change();
        let has_rows = self.document().is_some() && self.is_current();
        let plain = has_rows && !self.is_combined();
        let whole = self.context == WHOLE_FILE;
        let gap = || {
            div()
                .flex_none()
                .w(px(1.))
                .h(px(16.))
                .mx_1()
                .bg(palette.border)
        };
        let place = match current {
            Some(current) => format!("{}/{changes}", current + 1),
            None => changes.to_string(),
        };
        // As wide as the last one's will be, so that no button moves on the way there.
        let widest = 2 * changes.to_string().len() + 1;
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(1.))
            .child(
                tool("diff-previous", IconName::ChevronUp, &keys::PreviousChange)
                    .disabled(!has_rows || current.is_none_or(|current| current == 0))
                    .on_click(cx.listener(|view, _, _, cx| view.go_to_change(false, cx))),
            )
            .child(
                div()
                    .debug_selector(|| format!("diff-change:{place}"))
                    .min_w(px((7 * widest + 7).max(28) as f32))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .when(has_rows && changes > 0, |this| this.child(place.clone())),
            )
            .child(
                tool("diff-next", IconName::ChevronDown, &keys::NextChange)
                    .disabled(!has_rows || current.is_some_and(|current| current + 1 >= changes))
                    .on_click(cx.listener(|view, _, _, cx| view.go_to_change(true, cx))),
            )
            .child(gap())
            .child(
                tool("diff-less", IconName::FoldVertical, &keys::LessContext)
                    .disabled(!plain || self.context <= CONTEXTS[0])
                    .on_click(cx.listener(|view, _, _, cx| view.change_context(false, cx))),
            )
            .child(
                tool("diff-more", IconName::UnfoldVertical, &keys::MoreContext)
                    .disabled(!plain || whole)
                    .on_click(cx.listener(|view, _, _, cx| view.change_context(true, cx))),
            )
            .child(gap())
            .child(
                tool("diff-split", IconName::Columns2, &ToggleDiffLayout)
                    .selected(split)
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_layout(cx))),
            )
            .child(
                tool("diff-whitespace", IconName::Pilcrow, &ToggleWhitespace)
                    .selected(settings.ignore_whitespace)
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_whitespace(cx))),
            )
            .child(
                tool("diff-wrap", IconName::TextWrap, &keys::ToggleWrap)
                    .selected(settings.wrap_lines)
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_wrap(cx))),
            )
            .child(gap())
            .when(!self.in_history(cx), |tools| {
                tools.child(
                    tool("diff-history", IconName::FileClock, &FileHistory)
                        .disabled(!self.is_tracked())
                        .on_click({
                            let focus = self.focus.clone();
                            move |_, window, cx| focus.dispatch_action(&FileHistory, window, cx)
                        }),
                )
            })
            .child(
                tool("diff-blame", IconName::UserSearch, &BlameFile)
                    .disabled(!self.can_be_blamed())
                    .on_click({
                        let focus = self.focus.clone();
                        move |_, window, cx| focus.dispatch_action(&BlameFile, window, cx)
                    }),
            )
            .when(!self.is_off_disk(cx), |tools| {
                tools.child(
                    tool("diff-edit", IconName::SquarePen, &keys::OpenInEditor).on_click(
                        cx.listener(|view, _, window, cx| view.open_in_editor(window, cx)),
                    ),
                )
            })
            // The history around it has one of its own.
            .when(!self.in_history(cx), |tools| {
                tools.child(
                    tool("diff-close", IconName::X, &CloseFile).on_click(cx.listener(
                        |view, _, _, cx| {
                            view.selection
                                .update(cx, |selection, cx| selection.close_file(cx));
                        },
                    )),
                )
            })
    }

    /// The row above a hunk: what was left out, git's `@@` line, and what can be done to it.
    pub(super) fn heading(
        &self,
        index: usize,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let mono = cx.theme().mono_font_family.clone();
        let small = cx.theme().mono_font_size * 0.92;
        let Some(part) = self
            .document()
            .and_then(|document| document.parts.get(index))
        else {
            return div().into_any_element();
        };
        let ranges = if self.is_combined() {
            format!("@@ +{},{} @@", part.new.0, part.new.1)
        } else {
            let (old, new) = (part.old, part.new);
            format!("@@ -{},{} +{},{} @@", old.0, old.1, new.0, new.1)
        };
        let gap = part.above.clone().filter(|_| !self.is_combined());
        let hidden = gap
            .as_ref()
            // Where there is little room, what the hunk is in matters more.
            .filter(|_| width > px(560.))
            .map(|gap| format!("{} hidden", count(gap.len() as usize)));
        let current = self.cursor.is_some_and(|row| part.rows.contains(&row));
        let buttons = match self.target() {
            // The lines' own buttons are beside them.
            Some(Target::Lines(_)) => None,
            _ => Some(self.act_buttons(("hunk", index), "hunk", current, Target::Hunk(index), cx)),
        };
        div()
            .debug_selector(|| format!("hunk:{index}"))
            .occlude()
            .w(width)
            .h(px(HEADING))
            .flex()
            .items_center()
            .overflow_hidden()
            .bg(palette.panel)
            .child(
                div()
                    .flex_none()
                    .min_w(self.geometry.gutter)
                    .px(px(4.))
                    .flex()
                    .justify_center()
                    .children(gap.map(|gap| self.expanders(index, gap, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap_3()
                    .pr_3()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(mono)
                    .text_size(small)
                    .text_color(palette.muted)
                    .child(div().flex_none().child(ranges))
                    .when(!part.section.is_empty(), |this| {
                        this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(palette.text)
                                .child(part.section.clone()),
                        )
                    })
                    .children(hidden.map(|hidden| div().flex_none().child(hidden))),
            )
            .children(buttons.map(|buttons| div().flex_none().pr(px(8.)).child(buttons)))
            .into_any_element()
    }

    /// Shows the lines above a hunk: a few from either end, or all of them.
    fn expanders(&self, index: usize, gap: Gap, cx: &mut Context<Self>) -> AnyElement {
        let lines = gap.lines.clone();
        let muted = cx.palette().muted;
        let button = |name: &'static str, icon, tooltip: String, part: std::ops::Range<u32>| {
            let context = gap.context_for(&part);
            Button::new((name, index))
                .debug_selector(move || format!("{name}:{index}"))
                .ghost()
                .xsmall()
                .icon(icon)
                .text_color(muted)
                .tab_stop(false)
                .tooltip(tooltip)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.reveal(part.clone(), context, cx);
                }))
        };
        let all = format!("Show {}", count(gap.len() as usize));
        let row = div().flex().gap(px(1.));
        if gap.len() <= STEP {
            return row
                .child(button("show-all", IconName::UnfoldVertical, all, lines))
                .into_any_element();
        }
        // Down from the hunk above, up from this one, and everything.
        row.when(index > 0, |this| {
            let part = lines.start..lines.start + STEP;
            let text = format!("Show {STEP} lines below the last hunk");
            this.child(button("show-down", IconName::ArrowDown, text, part))
        })
        .child(button(
            "show-up",
            IconName::ArrowUp,
            format!("Show {STEP} lines above this hunk"),
            lines.end - STEP..lines.end,
        ))
        .child(button(
            "show-all",
            IconName::UnfoldVertical,
            all,
            lines.clone(),
        ))
        .into_any_element()
    }

    /// The row below the last hunk, where the file goes on.
    pub(super) fn tail(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let Some(gap) = self.document().and_then(|document| document.below.clone()) else {
            return div().into_any_element();
        };
        let part = gap.lines.start..gap.lines.end.min(gap.lines.start + STEP);
        let context = gap.context_for(&part);
        div()
            .occlude()
            .w(width)
            .h(px(HEADING))
            .flex()
            .items_center()
            .bg(palette.panel)
            .child(
                div()
                    .flex_none()
                    .w(self.geometry.gutter)
                    .flex()
                    .justify_center()
                    .child(
                        Button::new("show-below")
                            .debug_selector(|| "show-below".to_owned())
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowDown)
                            .text_color(palette.muted)
                            .tab_stop(false)
                            .tooltip(format!("Show {STEP} more lines"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.reveal(part.clone(), context, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The menu of a right click.
    pub(super) fn menu(&self, menu: PopupMenu, cx: &gpui::App) -> PopupMenu {
        let mut menu = menu
            .action_context(self.focus.clone())
            .menu("Copy", Box::new(keys::CopySelection));
        if self.plain.is_some() {
            return menu;
        }
        if let (Some(staging), Some(target)) = (self.staging(), self.target()) {
            let what = match &target {
                Target::Lines(lines) => count(lines.len()),
                Target::Hunk(_) => "hunk".to_owned(),
            };
            menu = menu.separator();
            for act in self.possible_acts(&staging) {
                let label = format!("{} {what}", act.verb());
                menu = menu.menu_with_enable(label, act.action(), staging.is_ok());
            }
        }
        if self.in_review() {
            menu = menu.separator().menu("Comment", Box::new(keys::Comment));
        }
        let tracked = self.is_tracked();
        menu.separator()
            .menu_with_enable("File history", Box::new(FileHistory), tracked)
            .menu_with_enable("Blame", Box::new(BlameFile), self.can_be_blamed())
            .when(!self.is_off_disk(cx), |menu| {
                let edit = Box::new(keys::OpenInEditor);
                menu.separator().menu("Open in editor", edit)
            })
    }

    /// What could be done to the diff, whether or not it can be now.
    fn possible_acts(&self, staging: &Staging) -> impl Iterator<Item = Act> + use<> {
        let acts = match staging {
            Ok(acts) => *acts,
            Err(_) => match self.shown.as_ref().map(|shown| &shown.request.source) {
                Some(DiffSource::Staged) => [Some(Act::Unstage), None],
                _ => [Some(Act::Stage), Some(Act::Discard)],
            },
        };
        acts.into_iter().flatten()
    }

    /// The bar for the lines that are chosen, and the row it is below. It comes up with the first of
    /// them, and stays the same one for more, and while they are being chosen.
    pub(super) fn floating(&self, cx: &mut Context<Self>) -> Option<(AnyElement, usize)> {
        if self.drag.is_some() {
            return None;
        }
        let Some((bar, row)) = self.line_actions(cx) else {
            self.lines_since.set(None);
            return None;
        };
        let now = cx.background_executor().now();
        let since = self.lines_since.get().unwrap_or(now);
        self.lines_since.set(Some(since));
        let bar = div().child(motion::rises(bar, Some(since)));
        Some((bar.into_any_element(), row))
    }

    /// "Stage 3 lines", and what else can be done to them, below the last one touched.
    fn line_actions(&self, cx: &mut Context<Self>) -> Option<(gpui::Div, usize)> {
        self.staging().as_ref()?;
        let Some(target @ Target::Lines(_)) = self.target() else {
            return None;
        };
        let Target::Lines(lines) = &target else {
            return None;
        };
        let row = match (&self.picked, &self.chars) {
            (Some(picked), _) if !picked.lines.is_empty() => picked.lead.max(picked.anchor),
            (_, Some(chars)) => chars.end.row,
            _ => return None,
        };
        let palette = cx.palette().clone();
        let what = count(lines.len());
        let buttons = self.act_buttons(("lines", 0), &what, true, target, cx);
        let bar = div()
            .debug_selector(|| "line-actions".to_owned())
            .occlude()
            .rounded(px(10.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.raised)
            .shadow_md()
            .p(px(4.))
            .child(buttons);
        Some((bar, row))
    }

    /// The buttons for a hunk or some lines. Of the `current` one, they show the keys.
    fn act_buttons(
        &self,
        id: (&'static str, usize),
        what: &str,
        current: bool,
        target: Target,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let row = div().flex_none().flex().items_center().gap_1();
        let Some(staging) = self.staging() else {
            return row.into_any_element();
        };
        let acts = self.possible_acts(&staging);
        let reason = staging.err();
        let drawn = self.layouts;
        // Waiting for a moment isn't worth a change of looks.
        let blocked = reason.is_some() && self.applying.is_none();
        row.children(acts.map(|act| {
            let name = act.verb().to_lowercase();
            let (group, index) = id;
            let selector = match group {
                "hunk" => format!("{name}-hunk:{index}"),
                _ => format!("{name}-lines"),
            };
            let label = format!("{} {what}", act.verb());
            let target = target.clone();
            let button = Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .xsmall()
                .label(label.clone())
                .tab_stop(false)
                .disabled(blocked)
                .map(|button| match (group, act) {
                    ("lines", Act::Stage | Act::Unstage) => button.primary(),
                    _ => button.ghost(),
                })
                .when(!blocked, |button| match (act, current) {
                    (Act::Discard, true) => button.text_color(palette.danger),
                    // Quiet, or a long diff is all buttons.
                    (_, false) => button.text_color(palette.muted),
                    _ => button,
                })
                .on_click(cx.listener(move |view, _, window, cx| {
                    // In another diff the same number is another hunk.
                    if view.layouts == drawn {
                        view.act_on(act, target.clone(), window, cx);
                    }
                }));
            match reason.filter(|_| blocked) {
                Some(reason) => button.tooltip(reason),
                None if current => {
                    button.tooltip_with_action(label, act.action().as_ref(), Some(CONTEXT))
                }
                None => button.tooltip(label),
            }
        }))
        .into_any_element()
    }
}

/// The letter of the file's status, its colour, and the word for it.
fn status(
    open: &DiffRequest,
    diff: Option<&FileDiff>,
    palette: &Palette,
) -> (&'static str, Hsla, &'static str) {
    let combined =
        diff.is_some_and(|diff| matches!(diff.body, cairn_repo::DiffBody::Combined { .. }));
    if combined && open.source == DiffSource::Unstaged {
        return ("U", palette.conflicted, "Conflicted");
    }
    if open.source == DiffSource::Untracked {
        return ("?", palette.added, "Untracked");
    }
    match diff {
        Some(diff) if diff.old_path.is_none() => ("A", palette.added, "Added"),
        Some(diff) if diff.new_path.is_none() => ("D", palette.removed, "Deleted"),
        Some(diff) if diff.old_path != diff.new_path => ("R", palette.renamed, "Renamed"),
        _ if open.from.is_some() => ("R", palette.renamed, "Renamed"),
        _ => ("M", palette.modified, "Modified"),
    }
}

/// What the two sides are.
fn compared(source: &DiffSource) -> String {
    match source {
        DiffSource::Unstaged => "Unstaged".to_owned(),
        DiffSource::Staged => "Staged".to_owned(),
        DiffSource::Untracked => "Untracked".to_owned(),
        DiffSource::Commit(id) => id.short(8).to_owned(),
        DiffSource::Between { from, to } => format!("{}..{}", from.short(8), to.short(8)),
    }
}
