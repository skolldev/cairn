//! Two commits side by side: which files differ between them, in the place of a commit's details.
//! Choosing one opens its diff in the middle, as it does for a commit.

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{Compared, ComparisonSnapshot, DiffRequest, DiffSource, LineStats, RefEntry};
use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::label::Label;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};

use crate::file_list::{self, FileItem, FileList, FileListEvent, files};
use crate::graph_view::GraphView;
use crate::icons::IconName;
use crate::operations::Operations;
use crate::selection::{Compare, End, Selected, Selection};
use crate::theme;
use crate::theme::ActivePalette;

/// How long the last answer stays while the next is read.
const KEEP_LAST: Duration = Duration::from_millis(250);

pub struct CompareView {
    operations: Operations,
    selection: Entity<Selection>,
    graph: Entity<GraphView>,
    files: Entity<FileList>,
    asked: Option<Compare>,
    /// What the graph says of the two commits.
    subjects: [Option<SharedString>; 2],
    /// While another answer is read, still the last one.
    shown: Option<Arc<ComparisonSnapshot>>,
    error: Option<SharedString>,
    slow: bool,
    waiting: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl CompareView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        graph: Entity<GraphView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let files = cx.new(|cx| {
            let (operations, selection) = (operations.clone(), selection.clone());
            FileList::new("compared-files", cx).menu(move |menu, files, _, cx| {
                let at = match selection.read(cx).selected() {
                    Selected::Comparison(compare) => Some(compare.to.id.clone()),
                    _ => None,
                };
                let menu = operations.file_items(menu, files, at.as_ref());
                file_list::path_menu(menu, operations.repo().read(cx).workdir(), files)
            })
        });
        let subscriptions = vec![
            cx.observe(&selection, |view, _, cx| view.selection_changed(cx)),
            cx.observe(operations.repo(), |view, _, cx| view.follow_refs(cx)),
            cx.subscribe(&files, |view, _, event, cx| {
                if let FileListEvent::Show(file) = event {
                    view.show(file, cx);
                }
            }),
        ];
        Self {
            operations,
            selection,
            graph,
            files,
            asked: None,
            subjects: [None, None],
            shown: None,
            error: None,
            slow: false,
            waiting: None,
            _subscriptions: subscriptions,
        }
    }

    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let asked = match self.selection.read(cx).selected() {
            Selected::Comparison(compare) => Some(compare.clone()),
            _ => None,
        };
        if asked != self.asked {
            let comparison = |compare: &Option<Compare>| compare.as_ref().map(Compare::comparison);
            let read = comparison(&asked) != comparison(&self.asked);
            self.asked = asked;
            if self.asked.is_none() {
                // It may be another repository's by the time there is one again.
                self.shown = None;
            }
            if read {
                self.error = None;
                self.slow = false;
                self.waiting = self.asked.is_some().then(|| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(KEEP_LAST).await;
                        let _ = this.update(cx, |view, cx| {
                            view.slow = true;
                            cx.notify();
                        });
                    })
                });
            }
            let ends =
                (self.asked.as_ref()).map(|asked| [&asked.from, &asked.to].map(|e| e.id.clone()));
            self.subjects = match ends {
                Some(ends) => (self.graph).update(cx, |graph, _| ends.map(|id| graph.subject(&id))),
                None => [None, None],
            };
        }
        self.mark_open(cx);
        cx.notify();
    }

    /// A branch that is being compared has moved: compares what it is now.
    fn follow_refs(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = &self.asked else {
            return;
        };
        let repo = self.operations.repo().read(cx);
        let mut now = asked.clone();
        for end in [&mut now.from, &mut now.to] {
            let entry: Option<&RefEntry> = end.name.as_ref().and_then(|name| repo.find(name));
            if let Some(entry) = entry {
                end.id = entry.peeled.as_ref().unwrap_or(&entry.target).clone();
            }
        }
        if now != *asked {
            self.selection
                .update(cx, |selection, cx| selection.compare_again(now, cx));
        }
    }

    pub fn set_comparison(&mut self, comparison: Arc<ComparisonSnapshot>, cx: &mut Context<Self>) {
        let Some(asked) = self.asked.as_ref().map(Compare::comparison) else {
            return;
        };
        match &comparison.result {
            Ok(answer) if answer.comparison != asked => return,
            Ok(answer) => {
                let items = answer.files.iter().map(FileItem::from).collect();
                self.files
                    .update(cx, |files, cx| files.replace_items(items, cx));
                self.error = None;
                self.follow_open_file(answer, cx);
                self.shown = Some(comparison);
            }
            Err(error) => self.error = Some(error.clone().into()),
        }
        self.waiting = None;
        self.mark_open(cx);
        cx.notify();
    }

    /// The file that was open stays open when the two sides swap, or one moves, if it still
    /// differs.
    fn follow_open_file(&self, answer: &Compared, cx: &mut Context<Self>) {
        let source = DiffSource::Between {
            from: answer.base.clone(),
            to: answer.comparison.to.clone(),
        };
        self.selection.update(cx, |selection, cx| {
            let Some(open) = selection.file().cloned() else {
                return;
            };
            if !matches!(open.source, DiffSource::Between { .. }) || open.source == source {
                return;
            }
            let names = [Some(&open.path), open.from.as_ref()];
            let files = answer.files.iter().map(FileItem::from);
            let mut same = files.filter(|file| {
                let own = [Some(&file.path), file.from.as_ref()];
                own.iter()
                    .any(|name| name.is_some() && names.contains(name))
            });
            match same.next() {
                Some(file) => selection.replace_file(
                    DiffRequest {
                        source,
                        path: file.path,
                        from: file.from,
                        ..open
                    },
                    cx,
                ),
                None => selection.close_file(cx),
            }
        });
    }

    fn answer(&self) -> Option<&Compared> {
        self.shown.as_ref()?.result.as_ref().ok()
    }

    /// The answer to what was asked last.
    fn current(&self) -> Option<&Compared> {
        let asked = self.asked.as_ref()?.comparison();
        self.answer().filter(|answer| answer.comparison == asked)
    }

    fn mark_open(&self, cx: &mut Context<Self>) {
        let open = self.current().and_then(|answer| {
            let file = self.selection.read(cx).file()?;
            let source = DiffSource::Between {
                from: answer.base.clone(),
                to: answer.comparison.to.clone(),
            };
            (file.source == source).then(|| file.path.clone())
        });
        self.files.update(cx, |files, cx| files.set_open(open, cx));
    }

    fn show(&mut self, file: &FileItem, cx: &mut Context<Self>) {
        let Some(answer) = self.current() else {
            return;
        };
        let source = DiffSource::Between {
            from: answer.base.clone(),
            to: answer.comparison.to.clone(),
        };
        self.selection.update(cx, |selection, cx| {
            selection.open_file(source, file.path.clone(), file.from.clone(), cx);
        });
    }

    /// Changes how the two are compared.
    fn change(&mut self, compare: Compare, cx: &mut Context<Self>) {
        self.selection
            .update(cx, |selection, cx| selection.compare_again(compare, cx));
    }

    /// One side: its name, and the commit it is.
    fn side(&self, which: usize, end: &End, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let mono = cx.theme().mono_font_family.clone();
        let (selection, id) = (self.selection.clone(), end.id.clone());
        let (icon, name) = match &end.name {
            Some(name) if name.is_local_branch() => (IconName::GitBranch, true),
            Some(name) if name.is_remote_branch() => (IconName::Cloud, true),
            Some(_) => (IconName::Tag, true),
            None => (IconName::GitCommitHorizontal, false),
        };
        let selector = format!("compare:{}:{}", ["from", "to"][which], end.label());
        h_flex()
            .id(("side", which))
            .debug_selector(move || selector)
            .h(px(24.))
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .w(px(34.))
                    .text_xs()
                    .text_color(palette.muted)
                    .child(["From", "To"][which]),
            )
            .child(Icon::new(icon).xsmall().text_color(palette.muted))
            .when(name, |side| {
                side.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .child(end.label().to_owned()),
                )
            })
            .child(
                div()
                    .id("id")
                    .flex_none()
                    .font_family(mono)
                    .text_size(px(12.))
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .tooltip(|window, cx| Tooltip::new("Go to this commit").build(window, cx))
                    .on_click(move |_, _, cx| {
                        selection.update(cx, |selection, cx| selection.reveal(id.clone(), cx));
                    })
                    .child(end.id.short(7).to_owned()),
            )
            .children(self.subjects[which].clone().map(|subject| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.muted)
                    .child(subject)
            }))
    }

    fn header(&self, asked: &Compare, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let (swapped, mut toggled) = (asked.swapped(), asked.clone());
        toggled.since_diverged = !asked.since_diverged;
        let from = asked.from.label().to_owned();
        // Of a branch that has moved on since, only the merge base says what the other one did.
        let hint = if asked.since_diverged {
            format!("What {} did since it left {from}", asked.to.label())
        } else {
            format!("Including what only {from} did")
        };
        v_flex()
            .flex_none()
            .pl_3()
            .pr_2()
            .pt(px(6.))
            .pb_3()
            .gap(px(2.))
            .border_b_1()
            .border_color(palette.border)
            .child(
                h_flex()
                    .h(px(24.))
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Comparing"),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("compare-swap")
                            .debug_selector(|| "compare:swap".to_owned())
                            .ghost()
                            .xsmall()
                            .icon(IconName::ArrowLeftRight)
                            .tooltip("Swap the two sides")
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.change(swapped.clone(), cx)),
                            ),
                    )
                    .child(
                        Button::new("compare-close")
                            .debug_selector(|| "compare:close".to_owned())
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("Stop comparing")
                            .on_click(cx.listener(|view, _, _, cx| {
                                let Some(asked) = view.asked.clone() else {
                                    return;
                                };
                                view.selection.update(cx, |selection, cx| {
                                    selection.select(Selected::Commit(asked.to.id), cx);
                                });
                            })),
                    ),
            )
            .child(self.side(0, &asked.from, cx))
            .child(self.side(1, &asked.to, cx))
            .child(
                div()
                    .pt_1()
                    .debug_selector(|| "compare:since-diverged".to_owned())
                    .child(
                        Checkbox::new("since-diverged")
                            .small()
                            .label("Only since they diverged")
                            .checked(asked.since_diverged)
                            .on_click(cx.listener(move |view, _: &bool, _, cx| {
                                view.change(toggled.clone(), cx);
                            })),
                    ),
            )
            .child(
                div()
                    .pl(px(22.))
                    .text_xs()
                    .text_color(palette.muted)
                    .child(hint),
            )
    }

    /// How many files differ, and by how much.
    fn totals(&self, answer: &Compared, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let sum = |lines: fn(LineStats) -> u32| -> u64 {
            let counted = answer.files.iter().filter_map(|file| file.lines);
            counted.map(|stats| u64::from(lines(stats))).sum()
        };
        let (added, removed) = (sum(|l| l.added), sum(|l| l.removed));
        let count = answer.files.len();
        h_flex()
            .debug_selector(move || format!("compare:totals:{count}:+{added}:-{removed}"))
            .flex_none()
            .h(px(32.))
            .pl_3()
            .pr_2()
            .gap_2()
            .text_xs()
            .font_features(theme::figures())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(match count {
                        0 => "No files differ".to_owned(),
                        1 => "1 file differs".to_owned(),
                        count => format!("{} differ", files(count)),
                    }),
            )
            .when(added > 0, |line| {
                line.child(div().text_color(palette.added).child(format!("+{added}")))
            })
            .when(removed > 0, |line| {
                let removed = format!("\u{2212}{removed}");
                line.child(div().text_color(palette.removed).child(removed))
            })
            .child(div().flex_1())
            .child(file_list::tree_button("compare-tree", cx).disabled(count == 0))
    }

    /// Nothing differs, and why that may be.
    fn no_files(&self, asked: &Compare, cx: &App) -> AnyElement {
        let (from, to) = (asked.from.label(), asked.to.label());
        let text = if asked.since_diverged {
            format!("{to} has changed nothing since it left {from}. It may be merged already.")
        } else {
            format!("{from} and {to} have the same files.")
        };
        div()
            .debug_selector(|| "compare:none".to_owned())
            .p_3()
            .text_color(cx.palette().muted)
            .child(text)
            .into_any_element()
    }
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(asked) = self.asked.clone() else {
            return div().into_any_element();
        };
        let current = self.current().is_some();
        let content: AnyElement = if let Some(error) = &self.error {
            v_flex()
                .debug_selector(|| "compare:error".to_owned())
                .p_3()
                .gap_1()
                .child(
                    div()
                        .text_color(palette.danger)
                        .child("The two couldn't be compared"),
                )
                .child(Label::new(error.trim().to_owned()).selectable(true))
                .into_any_element()
        } else if let Some(answer) = self.answer().filter(|_| current || !self.slow) {
            v_flex()
                .flex_1()
                .min_h_0()
                .child(self.totals(answer, cx))
                .child(if answer.files.is_empty() {
                    self.no_files(&asked, cx)
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(self.files.clone())
                        .into_any_element()
                })
                .into_any_element()
        } else {
            div()
                .p_3()
                .text_color(palette.muted)
                .when(self.slow, |line| line.child("Comparing…"))
                .into_any_element()
        };
        v_flex()
            .id("compare")
            .debug_selector(|| "compare".to_owned())
            .size_full()
            .bg(palette.panel)
            .child(self.header(&asked, cx))
            .child(content)
            .into_any_element()
    }
}
