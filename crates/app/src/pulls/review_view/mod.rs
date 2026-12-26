//! The page of a pull request in its repository's tab: what it is, its files in the order to read
//! them, and in the middle the overview or the open file's diff.
//!
//! What the user reads never changes under their eyes. What is open is the row that is highlighted,
//! so the list needs no cursor of its own, and one key takes the user through the whole change.

mod files;
mod finish;
mod header;
pub mod keys;
pub mod order;
#[cfg(test)]
mod tests;

use cairn_forge::Pull;
use cairn_repo::RepoPath;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyUpEvent,
    ParentElement, Pixels, Point, Render, Styled, Subscription, UniformListScrollHandle, Window,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::label::Label;
use gpui_component::notification::Notification;
use gpui_component::{Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_component::{h_resizable, resizable_panel};

use super::kit;
use super::overview::Overview;
use super::review::{Files, Review, ReviewEvent, Went, anchor_of};
use crate::actions::CloseFile;
use crate::diff_view::DiffView;
use crate::diff_view::keys::{NextChange, PreviousChange};
use crate::icons::IconName;
use crate::motion::Glide;
use crate::operations::Operations;
use crate::selection::{Selected, Selection};
use crate::settings::Settings;
use crate::shortcuts::keycaps;
use crate::theme::{ActivePalette, figures};
use finish::{Finish, FinishEvent};

pub struct ReviewView {
    review: Entity<Review>,
    overview: Entity<Overview>,
    diff: Entity<DiffView>,
    selection: Entity<Selection>,
    focus: FocusHandle,
    finish: Entity<Finish>,
    scroll: UniformListScrollHandle,
    /// The file the list last scrolled to.
    revealed: Option<RepoPath>,
    /// How much of the change is viewed, from 0 to 1.
    bar: Glide,
    /// The press that closed the panel, so that the same one on its button doesn't open it again.
    pressed: Option<Point<Pixels>>,
    /// A review was on its way when this last looked.
    sending: bool,
    /// The key that marks a file as viewed is still down from the last time, which its action
    /// doesn't say. Held, it would run through the whole change.
    held: bool,
    _subscriptions: Vec<Subscription>,
}

impl ReviewView {
    pub fn new(
        review: Entity<Review>,
        diff: Entity<DiffView>,
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let overview = cx.new(|cx| {
            let (review, operations) = (review.clone(), operations.clone());
            Overview::new(review, operations, focus.clone(), window, cx)
        });
        let finish = cx.new(|cx| Finish::new(review.clone(), window, cx));
        let subscriptions = vec![
            cx.observe_in(&review, window, |view, _, window, cx| {
                view.place_drafts(cx);
                view.tell_of_failure(window, cx);
                cx.notify();
            }),
            // Its lines are what a comment is known by.
            cx.observe(&diff, |view, _, cx| view.place_drafts(cx)),
            cx.observe(operations.repo(), |_, _, cx| cx.notify()),
            cx.observe_in(&selection, window, |view, _, window, cx| {
                view.selection_changed(window, cx);
            }),
            cx.subscribe_in(&review, window, |view, _, event, window, cx| {
                if let ReviewEvent::Sent(verdict) = event {
                    view.close_finish(window, cx);
                    view.finish.update(cx, |finish, _| finish.sent());
                    let number = view.review.read(cx).id().map_or(0, |id| id.number);
                    let done = format!("{} #{number}", finish::done(*verdict));
                    window.push_notification(Notification::success(done), cx);
                }
            }),
            cx.subscribe_in(&finish, window, |view, _, event, window, cx| match event {
                FinishEvent::Leave => view.close_finish(window, cx),
                FinishEvent::PressedOutside(at) => {
                    view.pressed = Some(*at);
                    view.close_finish(window, cx);
                }
                FinishEvent::GoTo(anchor) => {
                    view.close_finish(window, cx);
                    let anchor = anchor.clone();
                    (view.review).update(cx, |review, cx| review.go_to(anchor, cx));
                    view.focus_file(window, cx);
                }
            }),
        ];
        Self {
            review,
            overview,
            diff,
            selection,
            focus,
            finish,
            scroll: UniformListScrollHandle::new(),
            revealed: None,
            bar: Glide::at(0.),
            pressed: None,
            sending: false,
            held: false,
            _subscriptions: subscriptions,
        }
    }

    fn selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.selection.read(cx);
        let id = match selection.selected() {
            Selected::Pull(id) => Some(id.clone()),
            _ => None,
        };
        let (shown, file) = (id.is_some(), selection.file().is_some());
        // What is written in the panel goes to the one it was opened for.
        self.finish.update(cx, |finish, cx| {
            if finish.of() != id.as_ref() {
                finish.close(cx);
            }
        });
        if !shown {
            self.bar.jump(0.);
            self.revealed = None;
        } else if !file && self.diff.focus_handle(cx).contains_focused(window, cx) {
            // The diff isn't drawn any more, and its keys would reach nothing.
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Learns from the open diff what the lines of each comment say, and finds those again that a
    /// push has moved.
    fn place_drafts(&mut self, cx: &mut Context<Self>) {
        let found: Vec<(usize, u32, String)> = {
            let (review, diff) = (self.review.read(cx), self.diff.read(cx));
            let (Some(all), Some(path)) = (review.everything(), review.open_file(cx)) else {
                return;
            };
            if !diff.shows_between(&path, &all.base, &all.comparison.to) {
                return;
            }
            let own = review.drafts().iter().enumerate();
            let own = own.filter(|(_, draft)| draft.anchor.path.as_bytes() == path.as_bytes());
            own.filter_map(|(ix, draft)| {
                let lines = draft.anchor.lines.as_ref()?;
                let known = review.written(ix)?.text.clone();
                match (review.is_placed(ix), known) {
                    (true, None) => {
                        let text = diff.lines_say(lines.side, lines.first, lines.last)?;
                        Some((ix, lines.first, text))
                    }
                    (false, Some(text)) => {
                        let first = diff.find_lines(lines.side, &text, lines.first)?;
                        Some((ix, first, text))
                    }
                    _ => None,
                }
            })
            .collect()
        };
        self.place_words(cx);
        if !found.is_empty() {
            self.review.update(cx, |review, cx| {
                for (ix, first, text) in found {
                    review.place_draft(ix, first, text, cx);
                }
            });
        }
    }

    /// The same for the comments of the open file that aren't finished.
    fn place_words(&mut self, cx: &mut Context<Self>) {
        let found: Vec<_> = {
            let (review, diff) = (self.review.read(cx), self.diff.read(cx));
            let path = review.open_file(cx);
            let own = (review.all_words())
                .filter_map(|(field, words)| Some((field, anchor_of(field)?, &words.written)));
            let own = own.filter(|(_, anchor, _)| {
                path.as_ref()
                    .is_some_and(|path| path.as_bytes() == anchor.path.as_bytes())
            });
            own.filter_map(|(field, anchor, written)| {
                let lines = anchor.lines.as_ref()?;
                let there = review.is_there(&anchor, written);
                let (first, text) = match (there, written.text.clone()) {
                    (true, None) => {
                        let text = diff.lines_say(lines.side, lines.first, lines.last)?;
                        (lines.first, text)
                    }
                    (false, Some(text)) => (diff.find_lines(lines.side, &text, lines.first)?, text),
                    _ => return None,
                };
                Some((field.clone(), anchor, first, text))
            })
            .collect()
        };
        if !found.is_empty() {
            self.review.update(cx, |review, cx| {
                for (field, anchor, first, text) in found {
                    review.place_words(&field, anchor, first, text, cx);
                }
            });
        }
    }

    /// A review that didn't arrive is said once more if its panel, which says it too, is closed.
    fn tell_of_failure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let review = self.review.read(cx);
        let sending = review.is_sending(cx);
        let was_sending = std::mem::replace(&mut self.sending, sending);
        if let Some(words) = review.send_failed(cx)
            && was_sending
            && !sending
            && !self.finish.read(cx).is_open()
        {
            let note = Notification::error(words).title("Your review didn't arrive");
            window.push_notification(note.autohide(false), cx);
        }
    }

    fn open_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unfinished = self.diff.read(cx).left_behind(cx);
        self.finish
            .update(cx, |finish, cx| finish.open(unfinished, window, cx));
        cx.notify();
    }

    fn close_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish.read(cx).is_open() {
            self.finish.update(cx, |finish, cx| finish.close(cx));
            self.focus_file(window, cx);
            cx.notify();
        }
    }

    /// Gives the keyboard to the open diff, or to the list when none is.
    fn focus_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = match self.selection.read(cx).file() {
            Some(_) => self.diff.focus_handle(cx),
            None => self.focus.clone(),
        };
        window.focus(&focus, cx);
    }

    /// Whether the list or the diff has the keyboard, and not a button that Space and Enter press.
    fn has_keys(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window) || self.diff.focus_handle(cx).is_focused(window)
    }

    fn viewed_and_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let review = self.review.read(cx);
        let (viewed, of) = review.progress_in_scope();
        if of == 0 {
            return;
        }
        let went = match viewed == of {
            true => Went::AllViewed,
            false => (self.review).update(cx, |review, cx| review.viewed_and_on(cx)),
        };
        match went {
            Went::On => self.focus_file(window, cx),
            Went::AllViewed if self.ends_in_overview(cx) => self.show_overview(window, cx),
            Went::AllViewed => self.open_finish(window, cx),
        }
    }

    /// Of their own the user has nothing to judge: what comes after reading it is to merge it, or
    /// to see what it waits for.
    fn ends_in_overview(&self, cx: &App) -> bool {
        let review = self.review.read(cx);
        review.drafts().is_empty() && review.pull(cx).is_some_and(|pull| pull.mine)
    }

    fn show_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.review).update(cx, |review, cx| review.show_overview(cx));
        window.focus(&self.focus, cx);
    }

    fn go_by(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.review.update(cx, |review, cx| review.step(by, cx));
        self.focus_file(window, cx);
    }

    /// The same, and the keyboard stays with the list.
    fn move_by(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        self.review.update(cx, |review, cx| review.step(by, cx));
        window.focus(&self.focus, cx);
    }

    fn in_diff(&self, action: &dyn gpui::Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.read(cx).file().is_some() {
            (self.diff.focus_handle(cx)).dispatch_action(action, window, cx);
        }
    }

    /// What is known of the pull request, before its details are here.
    fn pull(&self, cx: &App) -> Option<Pull> {
        self.review.read(cx).pull(cx).cloned()
    }

    /// The middle, while nothing at all is known.
    fn unknown(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let review = self.review.read(cx);
        let own = (review.id()).and_then(|id| review.pulls.read(cx).details(id));
        let problem = own.and_then(|own| own.problem.as_ref());
        let page = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .text_color(palette.muted);
        match problem {
            None => page.child("Reading the pull request…").into_any_element(),
            Some(problem) => page
                .debug_selector(|| "review:unknown".to_owned())
                .child(
                    div()
                        .text_color(palette.text)
                        .child("The pull request couldn't be read"),
                )
                .child(
                    div().max_w(px(480.)).child(
                        Label::new(problem.to_string())
                            .text_color(palette.muted)
                            .selectable(true),
                    ),
                )
                .child(self.try_again(cx))
                .into_any_element(),
        }
    }

    fn try_again(&self, cx: &mut Context<Self>) -> Button {
        Button::new("review-try-again")
            .debug_selector(|| "review:try-again".to_owned())
            .small()
            .label("Try again")
            .on_click(cx.listener(|view, _, _, cx| {
                view.review.update(cx, |review, cx| review.try_again(cx));
            }))
    }

    /// Below what is being read: where in the change the user is, and the way on.
    fn footer(&self, path: Option<&RepoPath>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        // Also while there are no files yet, or all above it would move once they are here.
        let bar = h_flex()
            .debug_selector(|| "review:footer".to_owned())
            .flex_none()
            .h(px(44.))
            .px_2()
            .gap_1()
            .border_t_1()
            .border_color(palette.border)
            .bg(palette.panel);
        let review = self.review.read(cx);
        let listed = review.listed();
        let at = path.and_then(|path| listed.iter().position(|file| file.path == *path));
        let viewed = path.is_some_and(|path| review.is_viewed(path));
        let (done, of) = review.progress_in_scope();
        if of == 0 {
            return bar;
        }
        let whole = done == of;
        let arrow = |id: &'static str,
                     icon: IconName,
                     title: &'static str,
                     action: &dyn gpui::Action,
                     by: isize| {
            Button::new(id)
                .debug_selector(move || id.to_owned())
                .ghost()
                .small()
                .icon(icon)
                .tab_stop(false)
                .tooltip_with_action(title, action, Some(keys::CONTEXT))
                .on_click(cx.listener(move |view, _, window, cx| view.go_by(by, window, cx)))
        };
        // What Space does here, in words.
        let last = done + 1 == of && path.is_some() && !viewed;
        let on = if self.ends_in_overview(cx) && (whole || last) {
            // There is nothing after the overview.
            match path {
                None => "",
                Some(_) if whole => "Overview",
                Some(_) => "Viewed, back to overview",
            }
        } else if whole {
            "Finish review"
        } else if last {
            "Viewed, finish review"
        } else if path.is_none() {
            match done {
                0 => "Start reading",
                _ => "Go on reading",
            }
        } else if viewed {
            "Next not viewed"
        } else {
            "Viewed, next file"
        };
        bar.child(
            arrow(
                "review:previous",
                IconName::ChevronLeft,
                "Previous file",
                &keys::PreviousFile,
                -1,
            )
            .disabled(path.is_none()),
        )
        .child(
            arrow(
                "review:next",
                IconName::ChevronRight,
                "Next file",
                &keys::NextFile,
                1,
            )
            .disabled(at.is_some_and(|at| at + 1 == listed.len())),
        )
        .child(
            div()
                .pl_1()
                .text_size(px(12.))
                .text_color(palette.muted)
                .font_features(figures())
                .child(match at {
                    Some(at) => format!("File {} of {of}", at + 1),
                    None => crate::file_list::files(of),
                }),
        )
        .child(div().flex_1())
        .when(whole, |bar| {
            bar.child(
                h_flex()
                    .debug_selector(|| "review:all-viewed".to_owned())
                    .gap_2()
                    .pr_2()
                    .child(kit::icon(IconName::CheckCheck, palette.accent))
                    .child(match of {
                        1 => "The only file is viewed".to_owned(),
                        of => format!("All {of} files viewed"),
                    }),
            )
        })
        .children(path.filter(|_| !whole && viewed).cloned().map(|path| {
            Button::new("not-viewed")
                .debug_selector(|| "review:not-viewed".to_owned())
                .ghost()
                .small()
                .tab_stop(false)
                .icon(IconName::Check)
                .label("Viewed")
                .tooltip("Mark as not viewed")
                .on_click(cx.listener(move |view, _, _, cx| {
                    (view.review).update(cx, |review, cx| review.set_viewed(&path, false, cx));
                }))
        }))
        .when(!on.is_empty(), |bar| {
            bar.child(
                Button::new("review-on")
                    .debug_selector(move || format!("review:on:{on}"))
                    .small()
                    .tab_stop(false)
                    .child(h_flex().gap_2().child(on).children(keycaps("space", cx)))
                    .on_click(cx.listener(|view, _, window, cx| view.viewed_and_on(window, cx))),
            )
        })
    }
}

impl Focusable for ReviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let file = self.review.read(cx).open_file(cx);
        let pull = self.pull(cx);
        let middle = match (&file, &pull) {
            (Some(_), _) => self.diff.clone().into_any_element(),
            (None, Some(_)) => self.overview.clone().into_any_element(),
            (None, None) => self.unknown(cx),
        };
        let middle = v_flex()
            .size_full()
            .child(div().flex_1().min_h_0().child(middle))
            .child(self.footer(file.as_ref(), cx));
        let width = Settings::get(cx).review_width;
        let left = self.left(file.as_ref(), window, cx).into_any_element();
        v_flex()
            .id("review")
            .debug_selector(|| "review".to_owned())
            .key_context(keys::CONTEXT)
            .track_focus(&self.focus)
            // Out of a field first. What is in it stays.
            .on_action(cx.listener(|view, _: &CloseFile, window, cx| {
                match window.has_focused_input(cx) {
                    true => {
                        (view.overview).update(cx, |overview, cx| overview.leave_field(window, cx));
                        window.focus(&view.focus, cx);
                    }
                    false => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|view, _: &keys::ViewedAndOn, window, cx| {
                if !view.has_keys(window, cx) {
                    cx.propagate();
                } else if !std::mem::replace(&mut view.held, true) {
                    view.viewed_and_on(window, cx);
                }
            }))
            .capture_key_up(cx.listener(|view, _: &KeyUpEvent, _, _| view.held = false))
            .on_action(cx.listener(|view, _: &keys::NotViewed, _, cx| {
                if let Some(path) = view.review.read(cx).open_file(cx) {
                    (view.review).update(cx, |review, cx| review.set_viewed(&path, false, cx));
                }
            }))
            .on_action(cx.listener(|view, _: &keys::ToggleScope, _, cx| {
                (view.review).update(cx, |review, cx| review.toggle_scope(cx));
            }))
            .on_action(cx.listener(|view, _: &keys::ReadFile, window, cx| {
                if !view.focus.is_focused(window) {
                    cx.propagate();
                } else if view.selection.read(cx).file().is_some() {
                    view.focus_file(window, cx);
                } else {
                    view.go_by(1, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &keys::NextFile, window, cx| {
                view.go_by(1, window, cx);
            }))
            .on_action(cx.listener(|view, _: &keys::PreviousFile, window, cx| {
                view.go_by(-1, window, cx);
            }))
            .on_action(cx.listener(|view, _: &keys::ListDown, window, cx| {
                view.move_by(1, window, cx);
            }))
            .on_action(cx.listener(|view, _: &keys::ListUp, window, cx| {
                view.move_by(-1, window, cx);
            }))
            .on_action(cx.listener(|view, _: &keys::ShowOverview, window, cx| {
                view.show_overview(window, cx);
            }))
            .on_action(cx.listener(|view, _: &keys::FinishReview, window, cx| {
                view.open_finish(window, cx);
            }))
            // The diff's own keys, from the list.
            .on_action(cx.listener(|view, action: &NextChange, window, cx| {
                view.in_diff(action, window, cx);
            }))
            .on_action(cx.listener(|view, action: &PreviousChange, window, cx| {
                view.in_diff(action, window, cx);
            }))
            .size_full()
            .bg(palette.background)
            .child(self.header(pull.as_ref(), window, cx))
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("review-panels")
                        .on_resize(|state, _, cx| {
                            if let [list, _] = state.read(cx).sizes()[..] {
                                Settings::update(cx, |settings| {
                                    settings.review_width = f32::from(list).round();
                                });
                            }
                        })
                        .child(
                            resizable_panel()
                                .size(px(width))
                                .size_range(px(220.)..px(560.))
                                .child(left),
                        )
                        .child(resizable_panel().child(middle)),
                ),
            )
    }
}

/// Whether the files are in the way of something that needs them.
fn are_here(review: &Review) -> bool {
    review.files() == Files::Here
}
