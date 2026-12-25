//! A file's blame: its lines, and beside them who last changed each, when and why. A click shows
//! the commit, and "Blame before this change" goes to the file as it was without it, and from
//! there further back.
//!
//! The lines are a [`DiffView`]'s, which shows a whole file here. This module draws the strip
//! beside them.

pub mod keys;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cairn_diff::Highlighter;
use cairn_repo::{Blame, BlameCommit, BlameRequest, BlameSnapshot, Highlights, Oid, RepoPath};
use gpui::{
    AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, Focusable,
    Hsla, IntoElement, MouseButton, MouseMoveEvent, ParentElement, Pixels, Render, SharedString,
    Styled, Subscription, Task, WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::label::Label;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};

use crate::actions::{self, CloseFile, FileHistory, GoBack, ToggleWhitespace};
use crate::diff_view::DiffView;
use crate::diff_view::plain::{FileText, Marks};
use crate::file_history::path_label;
use crate::graph_view::{Fill, date};
use crate::icons::IconName;
use crate::jobs::signs;
use crate::operations::Operations;
use crate::selection::{Selected, Selection};
use crate::theme::{ActivePalette, Palette};
use crate::when;

/// Reading for longer than this is worth saying. Until then the last file stays.
const SLOW: Duration = Duration::from_millis(250);
/// How far from where it should be a line is looked for in an older version of the file.
const NEARBY: usize = 400;
/// The strip's columns.
const DATE: f32 = 78.;
const AUTHOR: f32 = 104.;
/// A bar at its left edge says how old a line is.
const AGE: f32 = 3.;

pub struct BlameView {
    selection: Entity<Selection>,
    /// Has the keyboard while there are no lines to give it to.
    focus: FocusHandle,
    /// The file's lines.
    text: Entity<DiffView>,
    asked: Option<BlameRequest>,
    /// The newest answer whose lines are on screen.
    shown: Option<Arc<BlameSnapshot>>,
    error: Option<SharedString>,
    slow: bool,
    slow_timer: Option<Task<()>>,
    /// Lays out the lines of an answer that aren't on screen yet.
    layout: Option<Task<()>>,
    coloring: Option<Coloring>,
    /// The line the pointer is on.
    hovered: Option<usize>,
    /// Where the user was in the files they went back from, to find it again.
    places: HashMap<BlameRequest, Spot>,
    /// Where the line is to be that the user followed into an older version.
    landing: Option<Landing>,
    _subscriptions: Vec<Subscription>,
}

/// A line, and how far below the top of the view it is.
#[derive(Clone, Copy, Debug)]
struct Spot {
    top: (usize, f64),
    cursor: Option<usize>,
}

/// What is known of a line in the version of the file before its change.
struct Landing {
    /// About where it is.
    near: usize,
    /// The line, and those around the change, each with how far below `near` it should be. The
    /// first one found is where to go.
    lines: Vec<(Vec<u8>, isize)>,
    y: f64,
}

/// Reading the colours of the lines on screen. It stops when they are gone.
struct Coloring {
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Coloring {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl BlameView {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let text = cx.new(|cx| {
            let menu = Rc::new(move |menu, line, _: &mut Window, cx: &mut App| {
                line_menu(&this, menu, line, cx)
            });
            DiffView::plain(operations, selection.clone(), keys::CONTEXT, menu, cx)
        });
        let subscriptions = vec![
            cx.observe_in(&selection, window, |view, _, window, cx| {
                view.selection_changed(window, cx);
            }),
            // Scrolling moves the strip too.
            cx.observe(&text, |_, _, cx| cx.notify()),
        ];
        Self {
            selection,
            focus: cx.focus_handle(),
            text,
            asked: None,
            shown: None,
            error: None,
            slow: false,
            slow_timer: None,
            layout: None,
            coloring: None,
            hovered: None,
            places: HashMap::new(),
            landing: None,
            _subscriptions: subscriptions,
        }
    }

    /// Another repository is opening.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        self.places.clear();
        self.close(cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.shown = None;
        self.error = None;
        self.slow_timer = None;
        self.layout = None;
        self.coloring = None;
        self.hovered = None;
        self.landing = None;
        self.text.update(cx, |text, cx| text.clear_text(cx));
    }

    fn selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self.selection.read(cx).blame().map(|b| b.request.clone());
        cx.notify();
        if asked == self.asked {
            return;
        }
        self.remember(cx);
        let same_file = matches!((&asked, &self.asked), (Some(new), Some(old))
            if new.path == old.path && new.at == old.at);
        let was_open = self.asked.is_some();
        self.asked = asked;
        if self.asked.is_none() {
            self.close(cx);
            return;
        }
        self.error = None;
        self.layout = None;
        self.slow = false;
        self.slow_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            let _ = this.update(cx, |view, cx| {
                view.slow = true;
                cx.notify();
            });
        }));
        if !same_file {
            self.hovered = None;
        }
        if !was_open || !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// Keeps where the user is in the file on screen.
    fn remember(&mut self, cx: &App) {
        let Some(request) = self.blame().map(|blame| blame.request.clone()) else {
            return;
        };
        let text = self.text.read(cx);
        if let Some(top) = text.position() {
            let cursor = text.cursor_line();
            self.places.insert(request, Spot { top, cursor });
        }
    }

    pub fn set_blame(&mut self, snapshot: Arc<BlameSnapshot>, cx: &mut Context<Self>) {
        let Some(asked) = self.asked.clone() else {
            return;
        };
        let answer = match &snapshot.result {
            Ok(answer) if answer.request != asked => return,
            Ok(answer) => answer,
            Err(error) => {
                self.error = Some(error.clone().into());
                self.landing = None;
                cx.notify();
                return;
            }
        };
        self.error = None;
        let shown = self.blame();
        let same_lines = shown.is_some_and(|shown| {
            (shown.request.path == asked.path && shown.request.at == asked.at)
                && (Arc::ptr_eq(&shown.lines, &answer.lines) || shown.lines == answer.lines)
        });
        if same_lines || answer.binary {
            // A read that starts over would empty the strip, and fill it again.
            let again = shown.is_some_and(|shown| {
                shown.complete && !answer.complete && shown.request == answer.request
            });
            if !again {
                self.shown = Some(snapshot);
            }
            self.layout = None;
            cx.notify();
            return;
        }
        let lines = answer.lines.clone();
        let laid_out = cx.background_spawn(async move { FileText::new(&lines) });
        self.layout = Some(cx.spawn(async move |this, cx| {
            let text = laid_out.await;
            let _ = this.update(cx, |view, cx| view.show(snapshot, text, cx));
        }));
    }

    fn show(&mut self, snapshot: Arc<BlameSnapshot>, text: FileText, cx: &mut Context<Self>) {
        let Ok(answer) = &snapshot.result else {
            return;
        };
        let request = answer.request.clone();
        let reread = self.blame().is_some_and(|shown| shown.request == request);
        let spot = if reread {
            // The file changed on disk under the user.
            self.remember(cx);
            self.places.remove(&request)
        } else if let Some(landing) = self.landing.take() {
            let line = landing.find(&answer.lines);
            Some(Spot {
                top: (line, landing.y),
                cursor: Some(line),
            })
        } else if let Some(spot) = self.places.remove(&request) {
            Some(spot)
        } else {
            let page = self.selection.read(cx).blame();
            page.and_then(|page| page.line).map(|line| Spot {
                top: (line, 160.),
                cursor: Some(line),
            })
        };
        self.color(request.path.clone(), answer.lines.clone(), cx);
        self.layout = None;
        self.hovered = None;
        self.shown = Some(snapshot);
        self.text.update(cx, |view, cx| {
            let top = spot.map(|spot| spot.top);
            view.show_text(text, top, spot.and_then(|spot| spot.cursor), cx);
        });
        cx.notify();
    }

    /// Reads the colours of these lines from the top down, and shows more of them now and then.
    fn color(&mut self, path: RepoPath, lines: Arc<Vec<Vec<u8>>>, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (send, colors) = async_channel::unbounded();
        cx.background_executor()
            .spawn(async move {
                let Some(mut highlighter) = Highlighter::new(&path, lines.join(&b'\n')) else {
                    return;
                };
                let mut new = Vec::new();
                let mut to = 2000;
                loop {
                    new.extend(highlighter.advance(to, &|| stopped.load(Ordering::Relaxed)));
                    let done = new.len() < to || stopped.load(Ordering::Relaxed);
                    let so_far = Highlights {
                        old: Vec::new(),
                        new: if done {
                            std::mem::take(&mut new)
                        } else {
                            new.clone()
                        },
                    };
                    if send.send(Arc::new(so_far)).await.is_err() || done {
                        return;
                    }
                    to *= 4;
                }
            })
            .detach();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(colors) = colors.recv().await {
                let shown = this.update(cx, |view, cx| {
                    view.text.update(cx, |text, cx| text.set_colors(colors, cx));
                });
                if shown.is_err() {
                    break;
                }
            }
        });
        self.coloring = Some(Coloring { stop, _task: task });
    }

    /// The blame on screen, whole or as far as it was read.
    fn blame(&self) -> Option<&Blame> {
        self.shown.as_ref()?.result.as_ref().ok()
    }

    fn commit_of(&self, line: usize) -> Option<&Arc<BlameCommit>> {
        self.blame()?.run_of(line)?.source.commit.as_ref()
    }

    /// Shows the commit that last changed this line, beside the file.
    fn show_commit(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some(id) = self.commit_of(line).map(|commit| commit.id.clone()) else {
            return;
        };
        self.selection
            .update(cx, |selection, cx| selection.look_at(id, cx));
    }

    /// Goes to the file as it was before this line's change, and keeps the line where it is.
    fn go_before(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(blame) = self.blame() else {
            return;
        };
        let Some(run) = blame.run_of(line) else {
            return;
        };
        let Some(before) = blame.before(line) else {
            struct First;
            let said = "This line has been there since the file was made.";
            window.push_notification(Notification::info(said).id::<First>(), cx);
            return;
        };
        let within = line - run.lines.start;
        let mut lines = vec![(line, 0)];
        // The change most often replaced the line, but the ones around it stayed.
        if let Some(above) = run.lines.start.checked_sub(1) {
            lines.push((above, -(within as isize) - 1));
        }
        lines.push((run.lines.end, (run.lines.end - line) as isize));
        let lines = lines
            .into_iter()
            .filter_map(|(line, by)| Some((blame.lines.get(line)?.clone(), by)))
            // Every file has many of these.
            .filter(|(line, _)| line.trim_ascii().len() > 2)
            .collect();
        let near = run.original + within;
        let y = self.text.read(cx).top_of(line);
        self.landing = Some(Landing { near, lines, y });
        self.selection.update(cx, |selection, cx| {
            selection.open_blame(before, Some(near), cx);
        });
    }

    /// Goes to the next lines of the current one's commit, or the ones before.
    fn go_to_same(&mut self, next: bool, cx: &mut Context<Self>) {
        let line = self.text.read(cx).cursor_line();
        let (Some(line), Some(blame)) = (line, self.blame()) else {
            return;
        };
        let Some(own) = blame.run_of(line) else {
            return;
        };
        let commit = own.source.commit.as_ref().map(|commit| &commit.id);
        let same = |run: &&cairn_repo::BlameRun| {
            run.source.commit.as_ref().map(|commit| &commit.id) == commit
        };
        let found = if next {
            (blame.runs.iter()).find(|run| run.lines.start > line && same(run))
        } else {
            (blame.runs.iter().rev()).find(|run| run.lines.end <= own.lines.start && same(run))
        };
        if let Some(to) = found.map(|run| run.lines.start) {
            self.text.update(cx, |text, cx| text.go_to_line(to, cx));
        }
    }

    fn toggle_whitespace(&mut self, cx: &mut Context<Self>) {
        if let Some(mut request) = self.asked.clone() {
            request.ignore_whitespace = !request.ignore_whitespace;
            self.selection
                .update(cx, |selection, cx| selection.blame_again(request, cx));
        }
    }

    fn pointer_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let hovered = self.text.read(cx).line_at(event.position.y);
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    /// What the lines that belong together look like: those of the commit under the pointer, and
    /// those of the one whose details are shown.
    fn look(&self, palette: &Palette, cx: &App) -> Rc<dyn Fn(usize) -> Marks> {
        let Some(shown) = self.shown.clone() else {
            return Rc::new(|_| Marks::default());
        };
        let hovered = self.hovered.and_then(|line| self.commit_of(line));
        let hovered = hovered.map(|commit| commit.id.clone());
        let selected = self.selected(cx).cloned();
        let (hover, select) = (palette.row_hover, palette.row_selected.opacity(0.5));
        let line = palette.border.opacity(0.5);
        Rc::new(move |row| {
            let Ok(blame) = &shown.result else {
                return Marks::default();
            };
            let run = blame.run_of(row);
            let commit = run.and_then(|run| run.source.commit.as_ref());
            let id = commit.map(|commit| &commit.id);
            Marks {
                behind: match id {
                    Some(id) if Some(id) == selected.as_ref() => Some(select),
                    Some(id) if Some(id) == hovered.as_ref() => Some(hover),
                    _ => None,
                },
                above: run
                    .filter(|run| run.lines.start == row && row > 0)
                    .map(|_| line),
            }
        })
    }

    /// The commit whose details are shown.
    fn selected<'a>(&self, cx: &'a App) -> Option<&'a Oid> {
        match self.selection.read(cx).selected() {
            Selected::Commit(id) => Some(id),
            _ => None,
        }
    }

    /// The strip's rows for the lines on screen.
    fn strip(&self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let subject_fits = f32::from(bounds.size.width) >= AUTHOR + DATE + 130.;
        let strip = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(palette.panel)
            .border_r_1()
            .border_color(palette.border);
        let Some(blame) = self.blame() else {
            return strip.into_any_element();
        };
        let hovered = self.hovered.and_then(|line| self.commit_of(line));
        let selected = self.selected(cx).cloned();
        let now = when::now();
        let rows = self.text.read(cx).rows_on_screen();
        let mut parts = Vec::new();
        let mut at = 0;
        while let Some(&(first, top, _)) = rows.get(at) {
            let run = blame.run_of(first);
            let end = run.map_or(first + 1, |run| run.lines.end);
            let shown = rows[at..].iter().take_while(|(row, ..)| *row < end).count();
            let (_, last_top, last_height) = rows[at + shown - 1];
            at += shown;
            let Some(run) = run else {
                continue;
            };
            let commit = run.source.commit.as_deref();
            let same = |other: Option<&Oid>| commit.is_some_and(|c| Some(&c.id) == other);
            let (is_hovered, is_selected) = (
                same(hovered.map(|commit| &commit.id)),
                same(selected.as_ref()),
            );
            let age = commit.map_or(palette.modified, |commit| {
                age(commit.author.time, now, &palette)
            });
            // Of a run whose top is out of sight, the first line in sight says whose it is.
            let line = rows
                .iter()
                .find(|(row, top, _)| *row >= first && *top > px(-4.))
                .filter(|(row, ..)| *row < end)
                .map_or(top, |(_, top, _)| *top);
            let height = (last_top + last_height - line).max(px(0.));
            let row_height = rows.first().map_or(px(20.), |(_, _, height)| *height);
            let part = div()
                .id(("blame-run", run.lines.start))
                .debug_selector(|| {
                    let subject = commit.map_or("uncommitted", |commit| commit.subject.as_str());
                    format!("blame:{}:{subject}", run.lines.start)
                })
                .absolute()
                .left_0()
                .top(top)
                .w_full()
                .h(last_top + last_height - top)
                .cursor_pointer()
                .when(run.lines.start == first && first > 0, |part| {
                    part.border_t_1().border_color(palette.border.opacity(0.7))
                })
                .when(is_hovered, |part| part.bg(palette.row_hover))
                .when(is_selected, |part| part.bg(palette.row_selected))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .w(px(AGE))
                        .h_full()
                        // One mark down the file joins the lines of the commit in question.
                        .bg(if is_hovered || is_selected {
                            palette.accent
                        } else {
                            age
                        }),
                )
                .child(
                    div()
                        .absolute()
                        .top(line - top)
                        .left(px(AGE + 7.))
                        .right(px(6.))
                        .h(height.min(row_height))
                        .child(self.words(commit, subject_fits, now, &palette)),
                )
                // Under who and when, for want of room beside them.
                .children(
                    commit
                        .filter(|_| !subject_fits && height >= row_height * 1.9)
                        .map(|commit| {
                            div()
                                .absolute()
                                .top(line - top + row_height)
                                .left(px(AGE + 7.))
                                .right(px(6.))
                                .h(row_height)
                                .truncate()
                                .text_size(px(12.))
                                .text_color(palette.muted)
                                .child(one_line(&commit.subject))
                        }),
                )
                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    let text = view.text.focus_handle(cx);
                    window.focus(&text, cx);
                    view.text.update(cx, |text, cx| text.go_to_line(first, cx));
                    view.show_commit(first, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, _, window, cx| {
                        let text = view.text.focus_handle(cx);
                        window.focus(&text, cx);
                        view.text.update(cx, |text, cx| text.go_to_line(first, cx));
                    }),
                )
                .when_some(commit, |part, commit| {
                    let said = SharedString::from(format!(
                        "{}\n{} <{}>\n{}\n{}",
                        commit.subject,
                        commit.author.name,
                        commit.author.email,
                        when::exact(commit.author.time),
                        commit.id.short(10),
                    ));
                    part.tooltip(crate::file_history::quiet_tooltip(said))
                        .tooltip_show_delay(Duration::from_millis(700))
                });
            parts.push(part);
        }
        strip.children(parts).into_any_element()
    }

    /// Who, when and why, as much of it as there is room for.
    fn words(
        &self,
        commit: Option<&BlameCommit>,
        subject_fits: bool,
        now: i64,
        palette: &Palette,
    ) -> AnyElement {
        let line = h_flex()
            .size_full()
            .gap(px(8.))
            .text_size(px(12.))
            .overflow_hidden()
            .whitespace_nowrap();
        let Some(commit) = commit else {
            return line
                .text_color(palette.modified)
                .child("Not committed yet")
                .into_any_element();
        };
        let author = &commit.author;
        let cell = || div().truncate().text_color(palette.muted);
        line.map(|line| {
            if subject_fits {
                line.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(one_line(&commit.subject)),
                )
                .child(cell().flex_none().w(px(AUTHOR)).child(author.name.clone()))
            } else {
                line.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(author.name.clone()),
                )
            }
        })
        .child(
            cell()
                .flex_none()
                .w(px(DATE))
                .text_right()
                .child(date::short(author.time, author.offset, now)),
        )
        .into_any_element()
    }

    fn header(&self, asked: &BlameRequest, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let trail = match self.selection.read(cx).blame() {
            Some(page) => page.trail.clone(),
            None => Vec::new(),
        };
        let reading = self.slow
            && self
                .blame()
                .is_none_or(|blame| !blame.complete || blame.request != *asked)
            && self.error.is_none();
        let quiet = || div().flex_none().text_color(palette.muted);
        let last = trail.len();
        // A long way back shows where it began and the last steps.
        let hidden = 1..last.saturating_sub(2).max(1);
        let crumbs = trail
            .iter()
            .enumerate()
            .filter(|(at, _)| !hidden.contains(at));
        let crumbs = crumbs.map(|(at, request)| {
            let gap = at + 1 == hidden.start && !hidden.is_empty();
            h_flex()
                .flex_none()
                .gap_1()
                .child(
                    div()
                        .id(("crumb", at))
                        .debug_selector(|| format!("blame:crumb:{at}"))
                        .text_color(palette.accent)
                        .cursor_pointer()
                        .hover(|style| style.underline())
                        .tooltip(|window, cx| {
                            Tooltip::new("Back to this version").build(window, cx)
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.selection
                                .update(cx, |selection, cx| selection.back_to_blame(at, cx));
                        }))
                        .child(version(request)),
                )
                .child(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(palette.muted),
                )
                .when(gap, |this| {
                    this.child("…").child(
                        Icon::new(IconName::ChevronRight)
                            .xsmall()
                            .text_color(palette.muted),
                    )
                })
        });
        let crumbs: Vec<_> = crumbs.collect();
        let tool = |id: &'static str, icon| {
            Button::new(id)
                .debug_selector(move || id.to_owned())
                .ghost()
                .small()
                .icon(icon)
                .tab_stop(false)
        };
        let context = Some(keys::CONTEXT);
        h_flex()
            .flex_none()
            .h(px(36.))
            .px_2()
            .gap_2()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .when(!trail.is_empty(), |header| {
                header.child(
                    tool("blame-back", IconName::ArrowLeft)
                        .tooltip_with_action("Back to the later version", &GoBack, context)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.selection.update(cx, |selection, cx| {
                                selection.back_to_blame(last - 1, cx);
                            });
                        })),
                )
            })
            .when(trail.is_empty(), |header| {
                header.child(
                    Icon::new(IconName::UserSearch)
                        .small()
                        .text_color(palette.muted),
                )
            })
            .child(div().flex_none().child("Blame of"))
            .child(path_label(&asked.path.to_string(), &palette))
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_size(px(12.))
                    .children(crumbs)
                    .child(
                        quiet()
                            .debug_selector(|| format!("blame:at:{}", version(asked)))
                            .child(version(asked)),
                    ),
            )
            .children(reading.then(|| {
                h_flex()
                    .debug_selector(|| "blame:reading".to_owned())
                    .flex_none()
                    .gap_1()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(signs::running(px(12.), palette.accent))
                    .children(self.progress())
            }))
            .child(div().flex_1())
            .child(
                h_flex()
                    .flex_none()
                    .gap(px(1.))
                    .child(
                        tool("blame-whitespace", IconName::Pilcrow)
                            .selected(asked.ignore_whitespace)
                            .tooltip_with_action(
                                "Ignore whitespace changes",
                                &ToggleWhitespace,
                                context,
                            )
                            .on_click(cx.listener(|view, _, _, cx| view.toggle_whitespace(cx))),
                    )
                    .child(
                        tool("blame-history", IconName::FileClock)
                            .tooltip_with_action("File history", &FileHistory, context)
                            .on_click({
                                let focus = self.focus.clone();
                                move |_, window, cx| focus.dispatch_action(&FileHistory, window, cx)
                            }),
                    )
                    .child(
                        tool("blame-close", IconName::X)
                            .tooltip_with_action("Close blame", &CloseFile, Some("Cairn"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.selection
                                    .update(cx, |selection, cx| selection.close_file(cx));
                            })),
                    ),
            )
    }

    /// How much of the file is blamed, while it takes long.
    fn progress(&self) -> Option<String> {
        let blame = self.blame().filter(|blame| !blame.lines.is_empty())?;
        let known: usize = blame.runs.iter().map(|run| run.lines.len()).sum();
        Some(format!("{}%", known * 100 / blame.lines.len()))
    }

    /// In place of the lines, when there are none.
    fn instead(&self, cx: &App) -> Option<AnyElement> {
        let palette = cx.palette();
        let page = |title: &'static str, more: Option<AnyElement>| {
            v_flex()
                .debug_selector(|| format!("blame:state:{title}"))
                .size_full()
                .p_6()
                .gap_2()
                .items_center()
                .justify_center()
                .text_color(palette.muted)
                .child(
                    div()
                        .text_size(px(15.))
                        .text_color(palette.text)
                        .child(title),
                )
                .children(more)
                .into_any_element()
        };
        if let Some(error) = &self.error {
            let error = div()
                .max_w(px(640.))
                .px_3()
                .py_2()
                .rounded(px(4.))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.border)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(px(12.))
                .child(Label::new(error.trim().to_owned()).selectable(true));
            return Some(page(
                "This file couldn't be blamed",
                Some(error.into_any_element()),
            ));
        }
        let Some(blame) = self.blame() else {
            let reading = page("Reading the file…", None);
            return Some(if self.slow {
                reading
            } else {
                div().into_any_element()
            });
        };
        if blame.binary {
            let more = "It has no lines that someone could have written.";
            return Some(page("Binary file", Some(more.into_any_element())));
        }
        if blame.lines.is_empty() {
            return Some(page("Empty file", None));
        }
        None
    }
}

/// What can be done with a line, below what can be done with any text.
fn line_menu(
    view: &WeakEntity<BlameView>,
    menu: PopupMenu,
    line: usize,
    cx: &mut App,
) -> PopupMenu {
    let Some(this) = view.upgrade() else {
        return menu;
    };
    let read = this.read(cx);
    let Some(run) = read.blame().and_then(|blame| blame.run_of(line)) else {
        return menu;
    };
    let id = run.source.commit.as_ref().map(|commit| commit.id.clone());
    let first = run.source.previous.is_none();
    let entry = |label: &'static str, icon| PopupMenuItem::new(label).icon(Icon::new(icon).small());
    menu.separator()
        .item(
            entry("Show commit", IconName::GitCommitHorizontal)
                .action(Box::new(keys::ShowCommit))
                .disabled(id.is_none()),
        )
        .item(
            entry("Blame before this change", IconName::ArrowLeft)
                .action(Box::new(keys::BlameBefore))
                .disabled(first),
        )
        .item(
            entry("Show in graph", IconName::Locate)
                .disabled(id.is_none())
                .on_click({
                    let (selection, id) = (read.selection.clone(), id.clone());
                    move |_, _, cx| {
                        let Some(id) = id.clone() else { return };
                        selection.update(cx, |selection, cx| selection.reveal(id, cx));
                    }
                }),
        )
        .item(entry("File history", IconName::FileClock).action(Box::new(FileHistory)))
        .separator()
        .item(
            entry("Copy commit id", IconName::Copy)
                .disabled(id.is_none())
                .on_click(move |_, _, cx| {
                    if let Some(id) = &id {
                        cx.write_to_clipboard(ClipboardItem::new_string(id.to_string()));
                    }
                }),
        )
}

impl Landing {
    /// Where in `lines` to go.
    fn find(&self, lines: &[Vec<u8>]) -> usize {
        let last = lines.len().saturating_sub(1);
        let found = self.lines.iter().find_map(|(wanted, by)| {
            let from = self.near.saturating_add_signed(*by).min(last);
            let at = (0..=NEARBY).find_map(|distance| {
                let near = [from.checked_sub(distance), from.checked_add(distance)];
                let mut near = near.into_iter().flatten();
                near.find(|at| lines.get(*at) == Some(wanted))
            })?;
            Some(at.saturating_add_signed(-by))
        });
        found.unwrap_or(self.near).min(last)
    }
}

fn one_line(subject: &str) -> String {
    subject.replace(['\n', '\r', '\t'], " ")
}

/// Which version of the file it is: `a1b2c3d`, or the working tree.
fn version(request: &BlameRequest) -> String {
    match &request.at {
        Some(at) => at.short(7).to_owned(),
        None => "Working tree".to_owned(),
    }
}

/// The newer a change, the more it stands out. A week is new, and ten years are as old as can be
/// told apart.
fn age(time: i64, now: i64, palette: &Palette) -> Hsla {
    let days = (now - time).max(0) as f32 / 86_400.;
    let old = ((1. + days / 7.).ln() / (1. + 3650. / 7_f32).ln()).clamp(0., 1.);
    palette
        .border
        .blend(palette.text.opacity(0.75 * (1. - old)))
}

impl BlameView {
    /// Passes the keyboard on to the lines once there are some, and takes it back from them when
    /// there are none: keys sent to an element that isn't drawn reach nothing.
    fn settle_focus(&self, has_lines: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.focus_handle(cx);
        let to = match has_lines {
            true if self.focus.is_focused(window) => text,
            false if text.is_focused(window) => self.focus.clone(),
            _ => return,
        };
        window.defer(cx, move |window, cx| window.focus(&to, cx));
    }
}

impl Focusable for BlameView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BlameView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(asked) = self.asked.clone() else {
            return div().into_any_element();
        };
        let settings = crate::settings::Settings::get(cx);
        let panels = settings.sidebar_width + settings.details_width;
        let room = f32::from(window.viewport_size().width) - panels;
        let margin = px((room * 0.36).clamp(170., 420.).round());
        let instead = self.instead(cx);
        self.settle_focus(instead.is_none(), window, cx);
        let content = match instead {
            Some(instead) => instead,
            None => {
                let look = self.look(&palette, cx);
                self.text.update(cx, |text, _| {
                    text.set_margin(margin);
                    text.set_look(look);
                });
                let (view, this) = (cx.entity(), cx.weak_entity());
                div()
                    .id("blame-body")
                    .size_full()
                    .relative()
                    .on_mouse_move(cx.listener(|view, event, _, cx| view.pointer_moved(event, cx)))
                    .on_hover(cx.listener(|view, inside: &bool, _, cx| {
                        if !inside && view.hovered.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .child(self.text.clone())
                    .child(
                        div()
                            .id("blame-strip")
                            .debug_selector(|| "blame:strip".to_owned())
                            .absolute()
                            .top_0()
                            .left_0()
                            .h_full()
                            .w(margin)
                            .block_mouse_except_scroll()
                            // After the lines are laid out, so that it goes by where they are.
                            .child(Fill::new(move |bounds, _: &mut Window, cx: &mut App| {
                                view.update(cx, |view, cx| view.strip(bounds, cx))
                            }))
                            .context_menu(move |menu, _, cx| {
                                let line = this
                                    .upgrade()
                                    .and_then(|view| view.read(cx).text.read(cx).cursor_line());
                                match line {
                                    Some(line) => line_menu(&this, menu, line, cx),
                                    None => menu,
                                }
                            }),
                    )
                    .into_any_element()
            }
        };
        v_flex()
            .id("blame")
            .debug_selector(|| "blame".to_owned())
            .track_focus(&self.focus)
            .size_full()
            .bg(palette.background)
            .on_action(cx.listener(|view, _: &keys::ShowCommit, _, cx| {
                if let Some(line) = view.text.read(cx).cursor_line() {
                    view.show_commit(line, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &keys::BlameBefore, window, cx| {
                if let Some(line) = view.text.read(cx).cursor_line() {
                    view.go_before(line, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &keys::NextOfCommit, _, cx| {
                view.go_to_same(true, cx);
            }))
            .on_action(cx.listener(|view, _: &keys::PreviousOfCommit, _, cx| {
                view.go_to_same(false, cx);
            }))
            .on_action(cx.listener(|view, _: &actions::ToggleWhitespace, _, cx| {
                view.toggle_whitespace(cx);
            }))
            .child(self.header(&asked, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}
