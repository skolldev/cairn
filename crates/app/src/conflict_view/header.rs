//! The bars of the conflict view: the file and how much of it is resolved, what the two sides
//! are, the strip over each conflict with the ways to settle it, and what needs an answer.

use cairn_repo::merge::{Resolution, Source};
use cairn_repo::{SideName, SideRole};
use gpui::{
    Action, AnyElement, Context, Hsla, IntoElement, ParentElement, Pixels, SharedString, Styled,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, Selectable as _, Sizable as _};

use super::draft::source_color;
use super::keys::{self, SIDES};
use super::{Body, ConflictView};
use crate::actions::CloseFile;
use crate::icons::IconName;
use crate::theme::{ActivePalette, Palette};
use cairn_repo::LocalWrite;

/// A quiet button with an icon alone, named by its tooltip.
fn tool(id: &'static str, icon: IconName, action: &dyn Action) -> Button {
    Button::new(id)
        .debug_selector(move || id.to_owned())
        .ghost()
        .small()
        .icon(icon)
        .tab_stop(false)
        .tooltip_with_action(keys::title(action), action, Some(SIDES))
}

/// What a side is called on a button, and what it is in a few words more.
pub struct Words {
    pub short: String,
    pub long: String,
}

/// By branch or commit: git's "ours" and "theirs" say little, and mislead in a rebase.
pub fn words(side: &SideName) -> Words {
    let commit = side.commit.as_ref();
    let sha = commit.map(|(id, _)| id.short(7).to_owned());
    let subject = commit.map_or("", |(_, subject)| subject.as_str());
    let branch = side.branch.clone();
    let named = || branch.clone().or(sha.clone());
    let (short, role) = match side.role {
        SideRole::Here => (named(), "where you are"),
        SideRole::Merged => (named(), "being merged in"),
        SideRole::Onto => (named(), "what you rebase onto"),
        SideRole::Moved => (branch.clone().or(sha.clone()), "your commit being moved"),
        SideRole::Picked => (sha.clone(), "the commit being picked"),
        SideRole::BeforeReverted => (
            sha.as_ref().map(|sha| format!("before {sha}")),
            "without the commit being reverted",
        ),
        SideRole::Stashed => (Some("stash".to_owned()), "what you stashed"),
        SideRole::Patch => (named(), "the patch being applied"),
        SideRole::Incoming => (named(), "the other version"),
    };
    let short = short.unwrap_or_else(|| "incoming".to_owned());
    let mut long = role.to_owned();
    for more in [sha.as_deref().unwrap_or_default(), subject] {
        if !more.is_empty() && more != short {
            long += " \u{b7} ";
            long += more;
        }
    }
    Words { short, long }
}

/// A name cut to fit on a button.
fn cut(name: &str, most: usize) -> String {
    if name.chars().count() <= most {
        return name.to_owned();
    }
    let kept: String = name.chars().take(most - 1).collect();
    format!("{kept}\u{2026}")
}

impl ConflictView {
    fn side_words(&self) -> Option<(Words, Words)> {
        let conflict = match &self.open.as_ref()?.body {
            Body::Text(ready) => &ready.draft.conflict,
            Body::Special(special) => &special.conflict,
            _ => return None,
        };
        let (mut ours, mut theirs) = (words(&conflict.ours), words(&conflict.theirs));
        if ours.short == theirs.short {
            // A branch merged into itself, by its name on the remote or not at all.
            for (words, side) in [(&mut ours, &conflict.ours), (&mut theirs, &conflict.theirs)] {
                if let Some((id, _)) = &side.commit {
                    words.short = id.short(7).to_owned();
                }
            }
        }
        Some((ours, theirs))
    }

    /// What a version is called on a button.
    pub(super) fn name_of(&self, source: Source) -> String {
        let words = self.side_words();
        match (source, words) {
            (Source::Ours, Some((ours, _))) => ours.short,
            (Source::Theirs, Some((_, theirs))) => theirs.short,
            _ => "the base".to_owned(),
        }
    }

    pub(super) fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let path = self.open.as_ref().map(|open| open.path.to_string());
        let path = path.unwrap_or_default();
        let (directory, name) = match path.rfind('/') {
            Some(slash) => path.split_at(slash + 1),
            None => ("", path.as_str()),
        };
        let added = self.draft().is_some_and(|ready| {
            let seen = &ready.draft.conflict.seen;
            seen.base.is_none() && seen.ours.is_some() && seen.theirs.is_some()
        });
        let title = if self.open.is_none() {
            div().child("Conflicts").into_any_element()
        } else {
            div()
                .id("conflict-path")
                .flex()
                .min_w_0()
                .tooltip({
                    let whole = SharedString::from(path.clone());
                    move |window, cx| Tooltip::new(whole.clone()).build(window, cx)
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
                )
                .into_any_element()
        };
        let now = cx.background_executor().now();
        let resolved = (self.progress.as_ref()).map(|(_, resolved)| {
            div()
                .absolute()
                .left_0()
                .bottom(px(-1.))
                .h(px(2.))
                .w(gpui::relative(resolved.value(now)))
                .bg(palette.success)
        });
        div()
            .relative()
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
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::GitMerge)
                            .flex_none()
                            .size(px(14.))
                            .text_color(palette.conflicted),
                    )
                    .child(title)
                    .children(added.then(|| {
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .child("added on both sides")
                    })),
            )
            .children(self.counter(&palette, cx))
            .child(self.tools(cx))
            .children(resolved)
    }

    /// How many conflicts are resolved, between the ways to the one before and the next.
    fn counter(&self, palette: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ready = self.draft()?;
        let all = ready.draft.states.len();
        let left = ready.draft.open();
        let said = match (all, left) {
            (0, _) => "No conflicts left".to_owned(),
            (all, 0) => format!("All {all} resolved"),
            (all, left) => format!("{} of {all} resolved", all - left),
        };
        let color = if left == 0 {
            palette.success
        } else {
            palette.conflicted
        };
        let current = ready.current;
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(1.))
                .child(
                    tool(
                        "conflict-previous",
                        IconName::ChevronUp,
                        &keys::PreviousConflict,
                    )
                    .disabled(current.is_none_or(|current| current == 0))
                    .on_click(cx.listener(|view, _, _, cx| view.go_on(false, cx))),
                )
                .child(
                    tool("conflict-next", IconName::ChevronDown, &keys::NextConflict)
                        .disabled(current.is_none_or(|current| current + 1 >= all))
                        .on_click(cx.listener(|view, _, _, cx| view.go_on(true, cx))),
                )
                .child(
                    Button::new("conflict-count")
                        .debug_selector(move || format!("conflict-count:{}/{all}", all - left))
                        .ghost()
                        .small()
                        .tab_stop(false)
                        .disabled(left == 0)
                        .when(left > 0, |this| this.tooltip("Go to the next one left"))
                        .child(div().text_color(color).child(said))
                        .on_click(cx.listener(|view, _, _, cx| view.go_to_open(cx))),
                )
                .into_any_element(),
        )
    }

    fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.open.as_ref().map(|open| open.path.clone());
        let resolve = self.draft().map(|ready| {
            let done = ready.draft.open() == 0;
            let busy = ready.staging();
            Button::new("conflict-resolve")
                .debug_selector(|| "conflict-resolve".to_owned())
                .small()
                .when(done, |this| this.primary())
                .label("Mark as resolved")
                .loading(busy)
                .disabled(busy || ready.outside.is_some())
                .tab_stop(false)
                .tooltip_with_action(
                    "Saves the result and stages it",
                    &keys::MarkResolved,
                    Some(SIDES),
                )
                .on_click(cx.listener(|view, _, window, cx| view.mark_resolved(window, cx)))
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .children(resolve)
            .children(self.draft().is_some().then(|| self.more(cx)))
            .children(path.is_some().then(|| {
                tool("conflict-close", IconName::X, &CloseFile)
                    .tooltip_with_action("Close", &CloseFile, None)
                    .on_click(cx.listener(|view, _, _, cx| view.close(cx)))
            }))
    }

    /// What is wanted now and then.
    fn more(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let (ours, theirs) = (self.name_of(Source::Ours), self.name_of(Source::Theirs));
        let left = self.draft().map_or(0, |ready| ready.draft.open());
        let can_start_over = self
            .draft()
            .is_some_and(|ready| ready.draft.fresh.is_some());
        let path = self.open.as_ref().map(|open| open.path.clone());
        Button::new("conflict-more")
            .debug_selector(|| "conflict-more".to_owned())
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .tab_stop(false)
            .tooltip("More")
            .dropdown_menu(move |menu, _, _| {
                let item = |label: String,
                            enabled: bool,
                            run: fn(
                    &mut ConflictView,
                    &mut gpui::Window,
                    &mut Context<ConflictView>,
                )| {
                    let view = view.clone();
                    PopupMenuItem::new(label)
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            view.update(cx, |view, cx| run(view, window, cx));
                        })
                };
                let menu = menu
                    .item(item(
                        format!("Take {ours} for the rest"),
                        left > 0,
                        |view, window, cx| view.take_everywhere(Source::Ours, window, cx),
                    ))
                    .item(item(
                        format!("Take {theirs} for the rest"),
                        left > 0,
                        |view, window, cx| view.take_everywhere(Source::Theirs, window, cx),
                    ))
                    .separator()
                    .menu("Save without resolving", Box::new(keys::Save))
                    .item(item(
                        "Start over\u{2026}".to_owned(),
                        can_start_over,
                        ConflictView::ask_to_start_over,
                    ))
                    .separator();
                let path = path.clone();
                let view = view.clone();
                menu.item(PopupMenuItem::new("Open in your merge tool").on_click(
                    move |_, _, cx| {
                        if let Some(path) = path.clone() {
                            view.update(cx, |view, cx| {
                                view.save(cx);
                                view.operations.write(LocalWrite::OpenMergetool(path));
                            });
                        }
                    },
                ))
            })
    }

    /// Which side is which, over their columns.
    pub(super) fn names(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let palette = cx.palette().clone();
        let (ours, theirs) = self.side_words()?;
        let split = self.draft().is_none_or(|ready| ready.split);
        let one = |id: &'static str, words: Words, source: Source| {
            side_title(id, words, source_color(source, &palette), &palette)
        };
        Some(
            div()
                .flex_none()
                .flex()
                .border_b_1()
                .border_color(palette.border)
                .child(one("side:ours", ours, Source::Ours))
                .child(
                    one("side:theirs", theirs, Source::Theirs)
                        .when(split, |this| this.border_l_1().border_color(palette.border)),
                )
                .into_any_element(),
        )
    }

    /// The strip over a conflict: each side's button over its column.
    pub(super) fn heading(
        &self,
        index: usize,
        current: bool,
        side: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let Some(ready) = self.draft() else {
            return div().into_any_element();
        };
        let state = &ready.draft.states[index];
        let merge = &ready.draft.merge;
        let is = |sources: &[Source]| !state.open && state.resolution == merge.take(index, sources);
        let split = ready.split;
        let roomy = side > px(300.);
        let most = if side > px(420.) { 30 } else { 16 };
        let more = self.conflict_menu(index, cx);
        let take = |source: Source, action: &dyn Action| {
            let name = self.name_of(source);
            let color = source_color(source, &palette);
            let id = match source {
                Source::Ours => "take-left",
                Source::Theirs => "take-right",
                Source::Base => "take-base",
            };
            let taken = is(&[source]);
            Button::new((id, index))
                .debug_selector(move || format!("{id}:{index}"))
                .xsmall()
                .outline()
                .tab_stop(false)
                .selected(taken)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(if taken {
                            let check = Icon::new(IconName::Check).size(px(11.));
                            check.text_color(color).into_any_element()
                        } else {
                            let dot = div().size(px(7.)).mx(px(2.)).rounded_full();
                            dot.bg(color).into_any_element()
                        })
                        .child(if roomy {
                            format!("Take {}", cut(&name, most))
                        } else {
                            cut(&name, most)
                        }),
                )
                .tooltip_with_action(
                    format!("Take this from {name} and nothing else"),
                    action,
                    Some(SIDES),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.take_in(index, &[source], window, cx);
                }))
        };
        let both = {
            let (left, right) = (
                [Source::Ours, Source::Theirs],
                [Source::Theirs, Source::Ours],
            );
            let (as_is, turned) = (is(&left), is(&right));
            let label = match (as_is, turned) {
                (true, _) => "Both, left first",
                (_, true) => "Both, right first",
                _ => "Both",
            };
            Button::new(("take-both", index))
                .debug_selector(move || format!("take-both:{index}"))
                .xsmall()
                .outline()
                .tab_stop(false)
                .selected(as_is || turned)
                .label(if roomy { label } else { "Both" })
                .tooltip_with_action(
                    "Take both sides. Again turns their order round",
                    &keys::TakeBoth,
                    Some(SIDES),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.take_both(index, window, cx);
                }))
        };
        let (word, color, icon) = if state.open {
            (None, palette.conflicted, IconName::TriangleAlert)
        } else {
            let word = match &state.resolution {
                Resolution::Text(_) => Some("edited"),
                Resolution::Lines(picks) if picks.is_empty() => Some("neither"),
                Resolution::Lines(_) if is(&[Source::Base]) => Some("base"),
                _ => None,
            };
            (word, palette.success, IconName::CircleCheck)
        };
        let title = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .child(Icon::new(icon).flex_none().size(px(13.)).text_color(color))
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(if roomy {
                        format!("Conflict {}", index + 1)
                    } else {
                        (index + 1).to_string()
                    }),
            )
            .children(word.map(|word| div().truncate().text_color(palette.muted).child(word)));
        let half = |content: gpui::Div| {
            content
                .flex()
                .items_center()
                .gap_1()
                .h_full()
                .px_2()
                .overflow_hidden()
        };
        let now = cx.background_executor().now();
        let strong = if current { 0.16 } else { 0.07 } + 0.2 * self.settling(index, now);
        let line = palette
            .conflicted
            .opacity(if current { 0.55 } else { 0.25 });
        let resolved = palette.success.opacity(if current { 0.5 } else { 0.22 });
        let strip = div()
            .debug_selector(move || format!("conflict:{index}"))
            .id(("conflict-heading", index))
            .occlude()
            .size_full()
            .flex()
            .text_size(px(12.))
            .bg(palette.panel.blend(color.opacity(strong)))
            .border_y_1()
            .border_color(if state.open { line } else { resolved })
            .on_click(cx.listener(move |view, _, window, cx| {
                view.take_focus(window, cx);
                if let Some(ready) = view.draft_mut() {
                    ready.current = Some(index);
                }
                cx.notify();
            }));
        if split {
            strip
                .child(
                    half(div())
                        .w(side)
                        .child(title)
                        .child(take(Source::Ours, &keys::TakeLeft)),
                )
                .child(
                    half(div())
                        .flex_1()
                        .child(take(Source::Theirs, &keys::TakeRight))
                        .child(both)
                        .child(div().flex_1())
                        .child(more),
                )
                .into_any_element()
        } else {
            strip
                .child(half(div()).flex_1().child(title).child(both).child(more))
                .into_any_element()
        }
    }

    /// The rarer ways to settle a conflict.
    fn conflict_menu(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        let shows_base = self
            .draft()
            .is_some_and(|ready| ready.bases.contains(&index));
        let has_base = self
            .draft()
            .is_some_and(|ready| !ready.draft.merge.base_of(index).is_empty());
        let open = self
            .draft()
            .is_some_and(|ready| ready.draft.states[index].open);
        Button::new(("conflict-choices", index))
            .debug_selector(move || format!("conflict-choices:{index}"))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tab_stop(false)
            .tooltip("Other ways to resolve it")
            .dropdown_menu(move |menu, _, _| {
                // Each acts on this conflict, whichever was current.
                let item = |label: &'static str,
                            enabled: bool,
                            run: fn(
                    &mut ConflictView,
                    usize,
                    &mut gpui::Window,
                    &mut Context<ConflictView>,
                )| {
                    let view = view.clone();
                    PopupMenuItem::new(label)
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            view.update(cx, |view, cx| run(view, index, window, cx));
                        })
                };
                menu.item(item(
                    if shows_base {
                        "Hide the base"
                    } else {
                        "Show the base"
                    },
                    has_base || shows_base,
                    |view, index, _, cx| view.toggle_base(index, cx),
                ))
                .item(item("Take the base", true, |view, index, window, cx| {
                    view.take_in(index, &[Source::Base], window, cx);
                }))
                .item(item(
                    "Take neither side",
                    true,
                    |view, index, window, cx| {
                        view.take_in(index, &[], window, cx);
                    },
                ))
                .separator()
                .item(item(
                    "Back to unresolved",
                    !open,
                    |view, index, window, cx| {
                        view.leave_open(index, window, cx);
                    },
                ))
            })
    }

    /// The strip over one version's lines, where they stand by themselves.
    pub(super) fn version_heading(
        &self,
        index: usize,
        source: Source,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let color = source_color(source, &palette);
        let Some(ready) = self.draft() else {
            return div().into_any_element();
        };
        let lines = ready.draft.merge.lines_of(index, source).len();
        let name = match source {
            Source::Base => "Base, before either change".to_owned(),
            _ => self.name_of(source),
        };
        let taken = {
            let state = &ready.draft.states[index];
            !state.open && state.resolution == ready.draft.merge.take(index, &[source])
        };
        let id = match source {
            Source::Ours => "take-left",
            Source::Theirs => "take-right",
            Source::Base => "take-base",
        };
        let action: &dyn Action = match source {
            Source::Theirs => &keys::TakeRight,
            _ => &keys::TakeLeft,
        };
        let take = Button::new((id, index))
            .debug_selector(move || format!("{id}:{index}"))
            .xsmall()
            .outline()
            .tab_stop(false)
            .selected(taken)
            .label("Take")
            .map(|button| match source {
                Source::Base => button.tooltip("Take the lines as they were before"),
                _ => button.tooltip_with_action(
                    format!("Take this from {name} and nothing else"),
                    action,
                    Some(SIDES),
                ),
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                view.take_in(index, &[source], window, cx);
            }));
        div()
            .debug_selector(move || format!("version:{index}:{source:?}"))
            .occlude()
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .text_size(px(12.))
            .bg(palette.panel.blend(color.opacity(0.08)))
            .child(div().flex_none().size(px(7.)).rounded_full().bg(color))
            .child(div().min_w_0().truncate().child(name))
            .children((lines == 0).then(|| {
                div()
                    .flex_none()
                    .text_color(palette.muted)
                    .child("has nothing here")
            }))
            .child(div().flex_1())
            .child(take)
            .into_any_element()
    }

    pub(super) fn result_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let ready = self.draft();
        let changed = ready.is_some_and(|ready| ready.draft.is_changed());
        let ending = ready.and_then(|ready| ready.draft.codec.ending());
        let hint = ready.is_some_and(|ready| ready.draft.open() > 0);
        let quiet = |text: &'static str| div().flex_none().text_color(palette.muted).child(text);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(26.))
            .px_2()
            .text_size(px(12.))
            .bg(palette.panel)
            .border_y_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("Result"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.muted)
                    .child(if hint {
                        "The file as it will be. Edit it here, between the markers too"
                    } else {
                        "The file as it will be. Edit it here"
                    }),
            )
            .children(ending.map(quiet))
            .children(changed.then(|| {
                div()
                    .debug_selector(|| "conflict-unsaved".to_owned())
                    .flex_none()
                    .text_color(palette.modified)
                    .child("Not saved")
            }))
    }

    /// What needs an answer, or offers a way back.
    pub(super) fn notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let palette = cx.palette().clone();
        let mut notices = Vec::new();
        let strip = |id: &'static str, color: Hsla, text: String| {
            div()
                .debug_selector(move || id.to_owned())
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(32.))
                .px_2()
                .text_size(px(12.))
                .bg(color.opacity(0.1))
                .border_b_1()
                .border_color(palette.border)
                .child(div().flex_1().min_w_0().child(text))
        };
        if let Some(ready) = self.draft() {
            if ready.outside.is_some() {
                notices.push(
                    strip(
                        "conflict-outside",
                        palette.warning,
                        match super::resolving::kept_at(&self.operations, &ready.draft.conflict.path, cx) {
                            Some(kept) => format!(
                                "Another program has changed this file on disk while you resolved it here. A copy of what you did is in {}",
                                kept.display()
                            ),
                            None => "Another program has changed this file on disk while you resolved it here.".to_owned(),
                        },
                    )
                    .child(
                        Button::new("outside-load")
                            .debug_selector(|| "outside-load".to_owned())
                            .xsmall()
                            .label("Load the file from disk")
                            .tooltip("Replaces what you did here. The copy of it stays")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.settle_outside(true, window, cx);
                            })),
                    )
                    .child(
                        Button::new("outside-keep")
                            .debug_selector(|| "outside-keep".to_owned())
                            .xsmall()
                            .label("Keep what is here")
                            .tooltip("The next save replaces the file on disk")
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.settle_outside(false, window, cx);
                            })),
                    )
                    .into_any_element(),
                );
            }
            let seen = &ready.draft.conflict.seen;
            let regular = |stage: &Option<cairn_repo::Stage>| {
                stage
                    .as_ref()
                    .is_some_and(|stage| stage.mode.starts_with("100"))
            };
            let disagree = ready.draft.conflict.executable.is_none();
            if disagree && regular(&seen.ours) && regular(&seen.theirs) {
                let ours_runs = seen.ours.as_ref().is_some_and(|s| s.mode == "100755");
                let runs = if ours_runs {
                    Source::Ours
                } else {
                    Source::Theirs
                };
                let chosen = ready.draft.executable.unwrap_or(ours_runs);
                let choice = |id: &'static str, label: &'static str, value: bool| {
                    Button::new(id)
                        .debug_selector(move || id.to_owned())
                        .xsmall()
                        .outline()
                        .label(label)
                        .selected(chosen == value)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(ready) = view.draft_mut() {
                                ready.draft.executable = Some(value);
                            }
                            cx.notify();
                        }))
                };
                notices.push(
                    strip(
                        "conflict-mode",
                        palette.conflicted,
                        format!(
                            "The file can be run as a program on {}, and not on the other side.",
                            self.name_of(runs)
                        ),
                    )
                    .child(choice("mode-runs", "Executable", true))
                    .child(choice("mode-plain", "Not executable", false))
                    .into_any_element(),
                );
            }
        }
        if let Some(last) = &self.undo {
            notices.push(
                strip(
                    "conflict-undo",
                    palette.success,
                    format!("{} is resolved.", last.path),
                )
                .child(
                    Button::new("undo-resolve")
                        .debug_selector(|| "undo-resolve".to_owned())
                        .xsmall()
                        .label("Undo")
                        .tooltip("Puts the file back in conflict, as it was")
                        .on_click(cx.listener(|view, _, _, cx| view.reopen_last(cx))),
                )
                .child(
                    Button::new("undo-dismiss")
                        .debug_selector(|| "undo-dismiss".to_owned())
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .tooltip("Dismiss")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.undo = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
        }
        notices
    }
}

/// A side's name and what it is, with the colour it has below.
pub(super) fn side_title(
    id: &'static str,
    words: Words,
    color: Hsla,
    palette: &Palette,
) -> gpui::Stateful<gpui::Div> {
    let whole: SharedString = format!("{} \u{b7} {}", words.short, words.long).into();
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .h(px(26.))
        .px_2()
        .text_size(px(12.))
        // The colour of its lines below, so that each column reads as one side.
        .bg(palette.background.blend(color.opacity(0.1)))
        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
        .child(div().flex_none().size(px(8.)).rounded_full().bg(color))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(words.short),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(palette.muted)
                .child(words.long),
        )
}
