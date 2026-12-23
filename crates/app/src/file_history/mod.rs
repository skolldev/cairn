//! One file's history: the commits that changed it, beside its diff in the selected one. The
//! arrow keys walk through the versions, and the diff and the commit's details follow.

#[cfg(test)]
mod tests;

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{
    ChangeKind, DiffSource, FileCommit, FileHistory, FileHistoryRequest, FileHistorySnapshot,
    LineCount, LineStats, Oid,
};
use gpui::{
    AnyElement, AnyView, App, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight,
    IntoElement, KeyContext, KeyDownEvent, MouseButton, ParentElement, Pixels, Render,
    ScrollStrategy, SharedString, Styled, Subscription, Task, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::label::Label;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::spinner::Spinner;
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _, h_flex, h_resizable, resizable_panel, v_flex, v_resizable,
};

use crate::actions::{self, CloseFile};
use crate::diff_view::DiffView;
use crate::graph_view::date;
use crate::icons::IconName;
use crate::operations::Operations;
use crate::selection::{Selected, Selection};
use crate::settings::Settings;
use crate::theme::{ActivePalette, Palette};
use crate::when;

/// Reading for longer than this is worth saying.
const SLOW: Duration = Duration::from_millis(250);
/// From this width on there is room for the list beside the diff, and not only above it.
const BESIDE: f32 = 900.;
/// The height of a version's row: in one line above the diff, and in two beside it.
const ROW: Pixels = px(24.);
/// With less room than this, a version in one line goes without its author.
const NAMES: f32 = 500.;
const TALL_ROW: Pixels = px(44.);

pub struct HistoryView {
    operations: Operations,
    selection: Entity<Selection>,
    diff: Entity<DiffView>,
    focus: FocusHandle,
    /// What the window asked for.
    asked: Option<FileHistoryRequest>,
    /// The newest answer to it.
    shown: Option<Arc<FileHistorySnapshot>>,
    error: Option<SharedString>,
    slow: bool,
    slow_timer: Option<Task<()>>,
    /// The user went to a version, so it stays the one selected as newer ones are found.
    chosen: bool,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl HistoryView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        diff: Entity<DiffView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let subscriptions = vec![
            cx.observe_in(&selection, window, |view, _, window, cx| {
                view.selection_changed(window, cx);
            }),
            // The selected row looks different in a list that has the keyboard.
            cx.on_focus(&focus, window, |_, _, cx| cx.notify()),
            cx.on_blur(&focus, window, |_, _, cx| cx.notify()),
        ];
        Self {
            operations,
            selection,
            diff,
            focus,
            asked: None,
            shown: None,
            error: None,
            slow: false,
            slow_timer: None,
            chosen: false,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    fn selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.selection.read(cx).history().cloned();
        if asked == self.asked {
            if asked.is_some() {
                self.scroll_to_selected(cx);
                cx.notify();
            }
            return;
        }
        self.asked = asked;
        let Some(asked) = &self.asked else {
            return;
        };
        // The last history is kept, and coming back to it shows it until it was read again.
        let known = self.history().is_some_and(|last| last.request == *asked);
        if !known {
            self.shown = None;
        }
        self.error = None;
        self.chosen = self.current(cx).is_some();
        self.slow = false;
        self.slow_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            let _ = this.update(cx, |view, cx| {
                view.slow = true;
                cx.notify();
            });
        }));
        window.focus(&self.focus, cx);
        self.follow_first(cx);
        self.scroll_to_selected(cx);
        cx.notify();
    }

    /// Another repository is opening, where the same path is another file.
    pub fn opening(&mut self) {
        self.asked = None;
        self.shown = None;
        self.error = None;
    }

    pub fn set_history(&mut self, history: Arc<FileHistorySnapshot>, cx: &mut Context<Self>) {
        let Some(asked) = &self.asked else {
            return;
        };
        match &history.result {
            Ok(answer) if answer.request != *asked => return,
            Ok(answer) => {
                // Read again, it would shrink under the user and grow back.
                let known = self.history().map_or(0, |last| last.commits.len());
                if answer.complete || answer.commits.len() >= known {
                    self.shown = Some(history);
                }
                self.error = None;
            }
            Err(error) => self.error = Some(error.clone().into()),
        }
        self.follow_first(cx);
        cx.notify();
    }

    /// The history on screen, whole or as far as it was read.
    fn history(&self) -> Option<&FileHistory> {
        self.shown.as_ref()?.result.as_ref().ok()
    }

    fn commits(&self) -> &[Arc<FileCommit>] {
        self.history().map_or(&[], |history| &history.commits)
    }

    /// The commit whose version of the file is shown.
    fn current<'a>(&self, cx: &'a App) -> Option<&'a Oid> {
        match &self.selection.read(cx).file()?.source {
            DiffSource::Commit(id) => Some(id),
            _ => None,
        }
    }

    fn current_row(&self, cx: &App) -> Option<usize> {
        let current = self.current(cx)?;
        (self.commits().iter()).position(|version| version.commit.id == *current)
    }

    /// Shows the newest version for as long as the user hasn't gone to one, or if the one they
    /// went to isn't in this history.
    fn follow_first(&mut self, cx: &mut Context<Self>) {
        let whole = self.history().is_some_and(|history| history.complete);
        let lost = whole && self.current_row(cx).is_none();
        if (!self.chosen || lost) && !self.commits().is_empty() {
            self.show(0, false, cx);
        }
    }

    fn show(&mut self, row: usize, chosen: bool, cx: &mut Context<Self>) {
        let Some(version) = self.commits().get(row).cloned() else {
            return;
        };
        self.chosen |= chosen;
        let id = version.commit.id.clone();
        let from = version.renamed_from().cloned();
        self.selection.update(cx, |selection, cx| {
            selection.show_version(id, version.change.path.clone(), from, chosen, cx);
        });
    }

    fn scroll_to_selected(&self, cx: &App) {
        if let Some(row) = self.current_row(cx) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// Goes this many versions down the list, stopping at its ends.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(last) = self.commits().len().checked_sub(1) else {
            return;
        };
        let row = match self.current_row(cx) {
            Some(row) => row.saturating_add_signed(by).min(last),
            None => 0,
        };
        self.show(row, true, cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() || !self.focus.is_focused(window) {
            return;
        }
        let height = self.scroll.0.borrow().base_handle.bounds().size.height;
        let page = (height / self.row_height(window, cx)).max(2.) as isize - 1;
        match keystroke.key.as_str() {
            "up" | "k" => self.step(-1, cx),
            "down" | "j" => self.step(1, cx),
            "pageup" => self.step(-page, cx),
            "pagedown" => self.step(page, cx),
            "home" => self.step(isize::MIN, cx),
            "end" => self.step(isize::MAX, cx),
            "enter" | "right" => {
                let diff = self.diff.focus_handle(cx);
                window.focus(&diff, cx);
            }
            "b" => window.dispatch_action(Box::new(actions::BlameFile), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// About how wide the middle of the window is.
    fn room(&self, window: &Window, cx: &App) -> f32 {
        let settings = Settings::get(cx);
        f32::from(window.viewport_size().width) - settings.sidebar_width - settings.details_width
    }

    /// Whether the window is wide enough for the list beside the diff.
    fn beside(&self, window: &Window, cx: &App) -> bool {
        self.room(window, cx) >= BESIDE
    }

    fn row_height(&self, window: &Window, cx: &App) -> Pixels {
        if self.beside(window, cx) {
            TALL_ROW
        } else {
            ROW
        }
    }

    fn header(&self, asked: &FileHistoryRequest, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let history = self.history();
        let reading = self.slow && history.is_none_or(|history| !history.complete);
        let count = history.map(|history| {
            let count = history.commits.len();
            let more = if history.complete { "" } else { "+" };
            match count {
                1 if history.complete => "1 commit".to_owned(),
                count => format!("{}{more} commits", crate::diff_view::thousands(count)),
            }
        });
        let from = asked.from.clone();
        h_flex()
            .flex_none()
            .h(px(36.))
            .px_2()
            .gap_2()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(
                Icon::new(IconName::FileClock)
                    .small()
                    .text_color(palette.muted),
            )
            .child(div().flex_none().child("History of"))
            .child(path_label(&asked.path.to_string(), &palette))
            .children(count.map(|count| {
                div()
                    .debug_selector(|| format!("history:count:{count}"))
                    .flex_none()
                    .text_color(palette.muted)
                    .child(count)
            }))
            .children(reading.then(|| Spinner::new().with_size(px(12.)).color(palette.accent)))
            .child(div().flex_1())
            .children(from.map(|from| {
                let path = asked.path.clone();
                Button::new("history-from-head")
                    .debug_selector(|| "history:from-head".to_owned())
                    .ghost()
                    .xsmall()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(format!("Up to {}", from.short(7)))
                            .child(Icon::new(IconName::X).size(px(12.))),
                    )
                    .tooltip("Show the commits since then too")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.operations.file_history(path.clone(), None, cx);
                    }))
            }))
            .child(
                Button::new("history-close")
                    .debug_selector(|| "history:close".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tab_stop(false)
                    .tooltip_with_action("Close history", &CloseFile, Some("Cairn"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.selection
                            .update(cx, |selection, cx| selection.close_file(cx));
                    })),
            )
    }

    fn row(&self, ix: usize, focused: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let tall = self.beside(window, cx);
        let names = self.room(window, cx) >= NAMES;
        let palette = cx.palette().clone();
        let version = &self.commits()[ix];
        let commit = &version.commit;
        let selected = self.current(cx) == Some(&commit.id);
        let now = when::now();
        let author = &commit.author;
        let time = date::short(author.time, author.offset, now);
        let exact = SharedString::from(format!(
            "{}\n{} <{}>\n{}",
            commit.subject,
            author.name,
            author.email,
            when::exact(author.time)
        ));
        let renamed = version.renamed_from().map(|from| {
            let selector = format!("history:renamed:{from}");
            h_flex()
                .debug_selector(move || selector)
                .flex_initial()
                .min_w_0()
                .gap_1()
                .text_color(palette.renamed)
                .child(Icon::new(IconName::FileSymlink).xsmall())
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .child(format!("was {from}")),
                )
        });
        let what = match version.change.kind {
            ChangeKind::Added => Some(("Added", palette.added)),
            ChangeKind::Deleted => Some(("Deleted", palette.removed)),
            _ => None,
        };
        let what =
            what.map(|(what, color)| div().flex_none().text_xs().text_color(color).child(what));
        let subject = div()
            .debug_selector(|| format!("history:subject:{}", commit.subject))
            .min_w_0()
            .truncate()
            .child(commit.subject.replace(['\n', '\r', '\t'], " "));
        let quiet = || div().flex_none().truncate().text_color(palette.muted);
        let counts = counts(version.lines, &palette);
        let line = if tall {
            v_flex()
                .justify_center()
                .gap(px(1.))
                .px(px(10.))
                .child(
                    h_flex()
                        .gap_2()
                        .child(subject.flex_1())
                        .children(what)
                        .child(counts),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .child(
                            quiet()
                                .flex_initial()
                                .min_w(px(40.))
                                .child(author.name.clone()),
                        )
                        .child(quiet().child(time))
                        .children(renamed),
                )
        } else {
            h_flex()
                .gap_3()
                .px(px(10.))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(subject.flex_initial())
                        .children(what)
                        .children(renamed.map(|renamed| renamed.text_xs())),
                )
                .child(counts)
                .when(names, |line| {
                    line.child(quiet().w(px(110.)).child(author.name.clone()))
                })
                .child(quiet().w(px(80.)).child(time))
        };
        div()
            .id(("version", ix))
            .debug_selector(|| format!("history:row:{ix}"))
            .w_full()
            .h(if tall { TALL_ROW } else { ROW })
            .map(|row| match (selected, focused) {
                (true, true) => row.bg(palette.row_selected),
                (true, false) => row.bg(palette.row_selected.opacity(0.55)),
                (false, _) => row.hover(|style| style.bg(palette.row_hover)),
            })
            .when(tall && ix > 0, |row| {
                row.border_t_1().border_color(palette.border.opacity(0.5))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| view.show(ix, true, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, _, _, cx| view.show(ix, true, cx)),
            )
            .tooltip(quiet_tooltip(exact))
            .tooltip_show_delay(Duration::from_millis(900))
            .child(line.size_full())
            .into_any_element()
    }

    /// What can be done with the version on screen.
    fn menu(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        let Some(version) = self.current_row(cx).map(|row| self.commits()[row].clone()) else {
            return menu;
        };
        let (id, path) = (version.commit.id.clone(), version.change.path.clone());
        let gone = version.change.kind == ChangeKind::Deleted;
        let on_disk = (self.operations.repo().read(cx).workdir())
            .and_then(|workdir| crate::file_list::full_path(workdir, &path));
        let entry =
            |label: &'static str, icon| PopupMenuItem::new(label).icon(Icon::new(icon).small());
        let copy = |label: &'static str, text: String| {
            entry(label, IconName::Copy).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            })
        };
        menu.item(entry("Show in graph", IconName::Locate).on_click({
            let (selection, id) = (self.selection.clone(), id.clone());
            move |_, _, cx| {
                selection.update(cx, |selection, cx| selection.reveal(id.clone(), cx));
            }
        }))
        .item(
            entry("Blame at this commit", IconName::UserSearch)
                .action(Box::new(actions::BlameFile))
                .disabled(gone)
                .on_click({
                    let (operations, id, path) =
                        (self.operations.clone(), id.clone(), path.clone());
                    move |_, _, cx| operations.blame(path.clone(), Some(id.clone()), None, cx)
                }),
        )
        .separator()
        .item(
            entry("Restore this version…", IconName::ArchiveRestore)
                .disabled(gone)
                .on_click({
                    let (operations, id, path) =
                        (self.operations.clone(), id.clone(), path.clone());
                    move |_, window, cx| {
                        operations.restore_file(path.clone(), id.clone(), window, cx);
                    }
                }),
        )
        .item(
            entry("Open", IconName::SquarePen)
                .disabled(on_disk.is_none())
                .on_click(move |_, _, cx| {
                    if let Some(path) = &on_disk {
                        crate::open_file::open(path, cx);
                    }
                }),
        )
        .separator()
        .item(copy("Copy commit id", id.to_string()))
        .item(copy("Copy short id", id.short(7).to_owned()))
        .item(copy("Copy path", path.to_string()))
    }

    /// In place of the rows, when there are none.
    fn instead(&self, cx: &App) -> Option<AnyElement> {
        let palette = cx.palette();
        let page = v_flex()
            .size_full()
            .p_4()
            .gap_2()
            .items_center()
            .justify_center()
            .text_color(palette.muted);
        if let Some(error) = &self.error {
            return Some(
                page.debug_selector(|| "history:error".to_owned())
                    .child(
                        div()
                            .text_color(palette.text)
                            .child("The history couldn't be read"),
                    )
                    .child(
                        div()
                            .max_w(px(640.))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(px(12.))
                            .child(Label::new(error.trim().to_owned()).selectable(true)),
                    )
                    .into_any_element(),
            );
        }
        if !self.commits().is_empty() {
            return None;
        }
        let complete = self.history().is_some_and(|history| history.complete);
        Some(if complete {
            page.debug_selector(|| "history:empty".to_owned())
                .child(
                    div()
                        .text_color(palette.text)
                        .child("No commit has this file"),
                )
                .child("It isn't committed yet, or the branch you are on never had it.")
                .into_any_element()
        } else {
            page.when(self.slow, |page| page.child("Reading the history…"))
                .into_any_element()
        })
    }
}

/// `+12 −3`, in columns that line up, once they are counted.
fn counts(lines: Option<LineCount>, palette: &Palette) -> impl IntoElement + use<> {
    let cells = h_flex().flex_none().gap_1().text_xs();
    let cell = |text: String, color| {
        div()
            .min_w(px(30.))
            .text_right()
            .text_color(color)
            .child(text)
    };
    match lines {
        None => cells.child(cell(String::new(), palette.muted)),
        Some(LineCount::Binary) => cells.child(cell("binary".to_owned(), palette.muted)),
        Some(LineCount::Counted(LineStats { added, removed })) => cells
            .debug_selector(|| format!("history:counts:+{added}-{removed}"))
            .child(cell(
                (added > 0).then(|| format!("+{added}")).unwrap_or_default(),
                palette.added,
            ))
            .child(cell(
                (removed > 0)
                    .then(|| format!("\u{2212}{removed}"))
                    .unwrap_or_default(),
                palette.removed,
            )),
    }
}

/// A tooltip that stays away while a menu is open, which it would cover.
pub fn quiet_tooltip(text: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |window, cx| {
        let menu = |context: &KeyContext| context.contains("PopupMenu");
        if window.context_stack().iter().any(menu) {
            return cx.new(|_| gpui::Empty).into();
        }
        Tooltip::new(text.clone()).build(window, cx)
    }
}

/// A path whose folder gives way first.
pub fn path_label(path: &str, palette: &Palette) -> impl IntoElement + use<> {
    let (folder, name) = path.split_at(path.rfind('/').map_or(0, |slash| slash + 1));
    let whole = SharedString::from(path.to_owned());
    div()
        .id("path")
        .debug_selector(|| format!("path:{path}"))
        .flex()
        .min_w_0()
        .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
        .when(!folder.is_empty(), |this| {
            this.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_start()
                    .text_color(palette.muted)
                    .child(folder.to_owned()),
            )
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(name.to_owned()),
        )
}

impl Focusable for HistoryView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(asked) = self.asked.clone() else {
            return div().into_any_element();
        };
        let beside = self.beside(window, cx);
        let focused = self.focus.contains_focused(window, cx);
        let rows: AnyElement = match self.instead(cx) {
            Some(instead) => instead,
            None => uniform_list(
                "versions",
                self.commits().len(),
                cx.processor(move |view, range: Range<usize>, window, cx| {
                    range
                        .map(|ix| view.row(ix, focused, window, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element(),
        };
        let view = cx.entity();
        let list = div()
            .id("history-list")
            .debug_selector(|| "history".to_owned())
            .key_context("FileHistory")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|view, _: &actions::SelectNext, _, cx| view.step(1, cx)))
            .on_action(cx.listener(|view, _: &actions::SelectPrevious, _, cx| view.step(-1, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| window.focus(&view.focus, cx)),
            )
            .size_full()
            .relative()
            .bg(palette.background)
            .child(rows)
            .vertical_scrollbar(&self.scroll)
            .context_menu(move |menu, _, cx| view.read(cx).menu(menu, cx));
        // With no version there is no diff to show beside the list.
        let has_diff = matches!(self.selection.read(cx).selected(), Selected::Commit(_))
            && self.current(cx).is_some();
        let diff = div()
            .size_full()
            .when(has_diff, |this| this.child(self.diff.clone()));
        let panels = if beside {
            h_resizable("history-beside")
                .child(
                    resizable_panel()
                        .size(px(360.))
                        .size_range(px(240.)..px(700.))
                        .child(list),
                )
                .child(resizable_panel().child(diff))
        } else {
            v_resizable("history-above")
                .child(
                    resizable_panel()
                        .size(px(190.))
                        .size_range(px(80.)..px(600.))
                        .child(list),
                )
                .child(resizable_panel().child(diff))
        };
        v_flex()
            .size_full()
            .bg(palette.background)
            .child(self.header(&asked, cx))
            .child(div().flex_1().min_h_0().child(panels))
            .into_any_element()
    }
}
