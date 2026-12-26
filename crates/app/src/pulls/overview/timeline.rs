//! The conversation: what was said, in quiet blocks along one line, what else happened between them,
//! and at its end the place to say something.

use std::sync::Arc;

use cairn_forge::{Change, Comment, Details, LineSide, Person, Thread, Verdict};
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, IntoElement, ParentElement, SharedString,
    Styled, Window, div, prelude::*, px, rems,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{IndentInline, OutdentInline};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex, v_flex};

use super::description::reading;
use super::entries::{Entry, Review, Small, gist, sum};
use super::parts::{self, FACE, GUTTER};
use super::{Overview, REWORDING, Rewording, Spot, UNSENT};
use crate::actions;
use crate::icons::IconName;
use crate::pulls::kit;
use crate::shortcuts;
use crate::theme::{ActivePalette, Palette};

/// Above a block, and above a line.
const BLOCK_GAP: f32 = 24.;
const LINE_GAP: f32 = 12.;

/// Something on the line of the conversation: its sign on the line, and what there is to it. The
/// line comes from the entry above and goes on to the next.
pub(super) fn on_line(
    sign: impl IntoElement,
    gap: f32,
    content: impl IntoElement,
    palette: &Palette,
) -> Div {
    div()
        .relative()
        .flex()
        .pt(px(gap))
        .child(
            div()
                .absolute()
                // The first one has nothing above it.
                .top(px(if gap > 0. { 0. } else { FACE / 2. }))
                .bottom_0()
                .left(px(FACE / 2.))
                .w(px(1.))
                .bg(palette.border),
        )
        .child(div().relative().flex_none().w(GUTTER).child(sign))
        .child(div().flex_1().min_w_0().child(content))
}

/// Something that lies on the line and covers it.
pub(super) fn over_line(content: impl IntoElement, palette: &Palette) -> Div {
    div()
        .relative()
        .pt(px(BLOCK_GAP))
        .child(
            div()
                .absolute()
                .top_0()
                .h(px(BLOCK_GAP))
                .left(px(FACE / 2.))
                .w(px(1.))
                .bg(palette.border),
        )
        .child(content)
}

/// Somebody, on the line and not under it: a face lets through what is behind it.
pub(super) fn face(person: &Person, cx: &gpui::App) -> Div {
    let behind = div().size(px(FACE)).bg(cx.palette().background);
    match person.team {
        true => behind.rounded(px(FACE * 0.3)),
        false => behind.rounded_full(),
    }
    .child(kit::face(person, FACE, cx))
}

/// A sign for what has no face. It interrupts the line.
fn sign(icon: IconName, palette: &Palette) -> Div {
    div()
        .size(px(FACE))
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.background)
        .child(kit::icon(icon, palette.muted))
}

/// Where a thread is, as `retry.rs:34`.
pub(super) fn place_of(thread: &Thread) -> String {
    let path = &thread.anchor.path;
    let file = path.rsplit('/').next().unwrap_or(path);
    match &thread.anchor.lines {
        Some(lines) if lines.first != lines.last => {
            format!("{file}:{}–{}", lines.first, lines.last)
        }
        Some(lines) if lines.side == LineSide::Old => format!("{file}:{} (old)", lines.first),
        Some(lines) => format!("{file}:{}", lines.first),
        None => file.to_owned(),
    }
}

impl Overview {
    pub(super) fn entry(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let find = |view: &Self| {
            let (page, _) = view.shown(cx)?;
            let mut entries = page.drawn.as_ref()?.entries.iter();
            entries.find(|entry| entry.key() == key).cloned()
        };
        let Some(entry) = find(self) else {
            return div().into_any_element();
        };
        let palette = cx.palette().clone();
        let selector = format!("pull:entry:{key}");
        match entry {
            Entry::Said(comment) => self.said(&comment, window, cx),
            Entry::Reviewed(review) => self.reviewed(&review, window, cx),
            Entry::Started(thread) => {
                let who = thread
                    .comments
                    .first()
                    .map(|comment| comment.author.clone());
                let who = who.unwrap_or_default();
                on_line(
                    face(&who, cx),
                    BLOCK_GAP,
                    v_flex()
                        .gap(px(4.))
                        .child(byline(
                            kit::name_first(&who),
                            "began a thread",
                            entry_time(&thread),
                            key,
                            cx,
                        ))
                        .child(self.thread(&thread, cx)),
                    &palette,
                )
                .into_any_element()
            }
            Entry::Small(small) => self.small(&small, cx).into_any_element(),
            Entry::Run(run) => {
                let open = (self.shown(cx)).is_some_and(|(page, _)| page.unfolded.contains(key));
                if open {
                    return v_flex()
                        .children(run.iter().map(|small| self.small(small, cx)))
                        .into_any_element();
                }
                let key = key.to_owned();
                on_line(
                    sign(IconName::Ellipsis, &palette),
                    LINE_GAP,
                    h_flex().h(px(FACE)).child(
                        parts::small(cx)
                            .id("run")
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(|text| text.text_color(palette.text))
                            .focus_visible(|text| text.underline())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(page) = view.page(cx) {
                                    page.unfolded.insert(key.clone());
                                }
                                cx.notify();
                            }))
                            .child(sum(&run)),
                    ),
                    &palette,
                )
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .into_any_element()
            }
        }
    }

    /// What happened, in one line.
    fn small(&self, small: &Small, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let id = SharedString::from(format!("small:{}:{}", small.who.id, small.when));
        let commit = small.commit.clone().map(|commit| {
            let operations = self.operations.clone();
            let short = commit.short(7).to_owned();
            div()
                .id("commit")
                .debug_selector({
                    let short = short.clone();
                    move || format!("pull:event:commit:{short}")
                })
                .flex_none()
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(palette.accent)
                .cursor_pointer()
                .hover(|id| id.underline())
                .tooltip(|window, cx| Tooltip::new("Show this commit").build(window, cx))
                .on_click(move |_, _, cx| operations.show_commit(commit.clone(), cx))
                .child(short)
        });
        let weighs = small.weighs;
        on_line(
            sign(small.icon, &palette),
            LINE_GAP,
            parts::small(cx)
                .flex()
                .items_center()
                .h(px(FACE))
                .gap(px(6.))
                .child(
                    parts::line(format!("{} {}", kit::name_first(&small.who), small.did))
                        .when(weighs, |line| line.text_color(palette.text)),
                )
                .children(commit)
                .child(parts::ago("when", small.when, cx)),
            &palette,
        )
        .id(id)
    }

    fn said(
        &mut self,
        comment: &Comment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let state = |view: &Self| {
            let (page, _) = view.shown(cx)?;
            let rewording = page.rewording.as_ref();
            let field = rewording.filter(|rewording| rewording.comment == comment.id);
            let field = field.map(|rewording| rewording.field.clone());
            let asks = page.deleting.as_ref() == Some(&comment.id);
            let problem = page.problems.get(&Spot::Comment).cloned();
            Some((field, asks, problem))
        };
        let (field, asks, problem) = state(self).unwrap_or_default();
        let problem = problem.filter(|_| field.is_some() || asks);
        let unsent = comment.id.starts_with(UNSENT);
        let id = comment.id.clone();
        let group = SharedString::from(format!("comment:{id}"));
        let author = match comment.mine {
            true => "You".into(),
            false => kit::name_first(&comment.author),
        };
        let header = h_flex()
            .h(px(FACE))
            .gap(px(8.))
            .child(parts::line(author).font_weight(FontWeight::MEDIUM))
            .map(|line| match unsent {
                true => line.child(parts::small(cx).child("Sending…")),
                false => line.child(parts::ago("when", comment.when, cx)),
            })
            .when(comment.edited, |line| {
                line.child(parts::small(cx).child("edited"))
            })
            .child(div().flex_1())
            .when(comment.mine && !unsent && field.is_none(), |line| {
                line.child(self.own_comment(comment, asks, group.clone(), cx))
            });
        let content = match field {
            Some(field) => self.reword_form(&field, cx),
            None => reading(kit::markdown(
                SharedString::from(format!("comment-{id}")),
                &comment.body,
                window,
                cx,
            ))
            .when(unsent, |body| body.text_color(palette.quiet()))
            .into_any_element(),
        };
        on_line(
            face(&comment.author, cx),
            BLOCK_GAP,
            v_flex()
                .gap(px(4.))
                .child(header)
                .child(content)
                .children(problem.map(|p| parts::problem("pull:comment:problem", &p, cx))),
            &palette,
        )
        .group(group)
        .id(SharedString::from(format!("said:{id}")))
        .debug_selector(move || format!("pull:comment:{id}"))
        .into_any_element()
    }

    /// What the user can do to a comment of theirs. It shows once the pointer or the keyboard is
    /// there, and asks before anything is gone.
    fn own_comment(
        &self,
        comment: &Comment,
        asks: bool,
        group: SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = comment.id.clone();
        let button = |name: &'static str| {
            let selector = format!("pull:comment:{name}:{id}");
            Button::new(name).debug_selector(move || selector).xsmall()
        };
        if asks {
            let doomed = comment.id.clone();
            return h_flex()
                .flex_none()
                .gap(px(4.))
                .child(parts::small(cx).child("Delete it for everyone?").pr(px(4.)))
                .child(button("keep").ghost().label("Keep").on_click(cx.listener(
                    |view, _, _, cx| {
                        if let Some(page) = view.page(cx) {
                            page.deleting = None;
                        }
                        cx.notify();
                    },
                )))
                .child(
                    button("delete-now")
                        .danger()
                        .label("Delete")
                        .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                            // The second press of a double click on the button that asked.
                            if event.click_count() > 1 {
                                return;
                            }
                            let comment = doomed.clone();
                            view.send(Change::DeleteComment { comment }, cx);
                        })),
                )
                .into_any_element();
        }
        let (body, reworded, doomed) = (comment.body.clone(), id.clone(), id.clone());
        h_flex()
            .flex_none()
            .gap(px(2.))
            // Never quite gone: what can't be seen can't be found.
            .opacity(0.35)
            .group_hover(group, |buttons| buttons.opacity(1.))
            .child(
                button("edit")
                    .ghost()
                    .icon(IconName::Pencil)
                    .tooltip("Edit your comment")
                    .on_click(cx.listener(move |view, _, window, cx| {
                        // One that was left for another goes on where it was.
                        let left = view.review.read(cx);
                        let left = left.words(&format!("{REWORDING}{reworded}"));
                        let text = left.map_or(body.clone(), |words| words.text.clone());
                        let own = Rewording::new(&reworded, &text, window, cx);
                        window.focus(&gpui::Focusable::focus_handle(&own.field, cx), cx);
                        if let Some(page) = view.page(cx) {
                            page.rewording = Some(own);
                            page.problems.remove(&Spot::Comment);
                        }
                        cx.notify();
                    })),
            )
            .child(
                button("delete")
                    .ghost()
                    .icon(IconName::Trash)
                    .tooltip("Delete your comment")
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(page) = view.page(cx) {
                            page.deleting = Some(doomed.clone());
                            page.problems.remove(&Spot::Comment);
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn reword(&mut self, cx: &mut Context<Self>) {
        let Some((page, _)) = self.shown(cx) else {
            return;
        };
        let Some(rewording) = &page.rewording else {
            return;
        };
        let body = rewording.field.read(cx).value().trim().to_owned();
        let comment = rewording.comment.clone();
        if body.is_empty() {
            return;
        }
        if let Some(page) = self.page(cx) {
            page.rewording = None;
        }
        self.send(Change::EditComment { comment, body }, cx);
    }

    fn reword_form(
        &self,
        field: &gpui::Entity<gpui_component::input::TextareaState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty = field.read(cx).value().trim().is_empty();
        v_flex()
            .debug_selector(|| "pull:reword".to_owned())
            .pt(px(4.))
            .gap(px(8.))
            .on_action(cx.listener(|view, _: &actions::Commit, _, cx| view.reword(cx)))
            .child(parts::area(field, cx))
            .child(
                h_flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("reword-cancel")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|view, _, _, cx| {
                                let left = view.page(cx).and_then(|page| {
                                    page.problems.remove(&Spot::Comment);
                                    page.rewording.take()
                                });
                                if let Some(left) = left {
                                    view.keep(&format!("{REWORDING}{}", left.comment), "", cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("reword-save")
                            .debug_selector(|| "pull:reword:save".to_owned())
                            .primary()
                            .small()
                            .label("Save")
                            .disabled(empty)
                            .on_click(cx.listener(|view, _, _, cx| view.reword(cx))),
                    ),
            )
            .into_any_element()
    }

    fn reviewed(
        &mut self,
        review: &Review,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let id = format!("{}:{}", review.who.id, review.when);
        let (icon, color, _) = kit::verdict_sign(Some(review.verdict), &palette);
        let did = match review.verdict {
            Verdict::Approved => "approved it",
            Verdict::ApprovedWithSuggestions => "approved it, with suggestions",
            Verdict::Commented => "reviewed it",
            Verdict::ChangesRequested => "asked for changes",
            Verdict::Rejected => "rejected it",
        };
        let color = match review.verdict {
            Verdict::Commented => palette.muted,
            _ => palette.legible(color),
        };
        on_line(
            face(&review.who, cx),
            BLOCK_GAP,
            v_flex()
                .gap(px(4.))
                .child(
                    h_flex()
                        .h(px(FACE))
                        .gap(px(8.))
                        .child(
                            parts::line(kit::name_first(&review.who))
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap(px(5.))
                                .text_color(color)
                                .child(kit::icon(icon, color))
                                .child(did),
                        )
                        .child(parts::ago("when", review.when, cx)),
                )
                .when(!review.body.trim().is_empty(), |block| {
                    block.child(reading(kit::markdown(
                        SharedString::from(format!("review-{id}")),
                        &review.body,
                        window,
                        cx,
                    )))
                })
                .when(!review.threads.is_empty(), |block| {
                    block.child(
                        v_flex().children((review.threads.iter()).map(|t| self.thread(t, cx))),
                    )
                }),
            &palette,
        )
        .id(SharedString::from(format!("reviewed:{id}")))
        .debug_selector(move || format!("pull:review:{id}"))
        .into_any_element()
    }

    /// A thread, as the way to it in the diff.
    pub(super) fn thread(&self, thread: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let id = thread.id.clone();
        let first = thread.comments.first();
        let said = first.map(|comment| gist(&comment.body)).unwrap_or_default();
        let answers = thread.comments.len().saturating_sub(1);
        let state = match (thread.resolved, thread.outdated) {
            (true, _) => Some("Resolved"),
            (_, true) => Some("Outdated"),
            _ => None,
        };
        let (icon, color) = match thread.resolved {
            true => (IconName::MessageSquareCheck, palette.muted),
            false => (IconName::MessageSquare, palette.quiet()),
        };
        let path = SharedString::from(thread.anchor.path.clone());
        let anchor = thread.anchor.clone();
        parts::row(SharedString::from(format!("thread:{id}")), cx)
            .debug_selector(move || format!("pull:thread:{id}"))
            .py(px(4.))
            .items_start()
            .child(div().pt(px(3.)).child(kit::icon(icon, color)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                parts::line(place_of(thread))
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(rems(0.8))
                                    .text_color(match thread.resolved {
                                        true => palette.muted,
                                        false => palette.accent,
                                    }),
                            )
                            .children(state.map(|state| parts::small(cx).flex_none().child(state)))
                            .when(answers > 0, |line| {
                                line.child(parts::small(cx).flex_none().child(match answers {
                                    1 => "1 reply".to_owned(),
                                    n => format!("{n} replies"),
                                }))
                            }),
                    )
                    .child(
                        parts::line(said)
                            .when(thread.resolved, |line| line.text_color(palette.muted)),
                    ),
            )
            .tooltip(move |window, cx| {
                Tooltip::new(format!("Go to it in {path}")).build(window, cx)
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                let anchor = anchor.clone();
                view.review
                    .update(cx, |review, cx| review.go_to(anchor, cx));
            }))
            .into_any_element()
    }

    fn comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((page, _)) = self.shown(cx) else {
            return;
        };
        let composer = page.composer.clone();
        let body = composer.read(cx).value().trim().to_owned();
        if body.is_empty() {
            return;
        }
        // It comes back if it isn't taken.
        composer.update(cx, |field, cx| field.set_value("", window, cx));
        if let Some(page) = self.page(cx) {
            page.to_end = true;
        }
        self.send(Change::Comment(body), cx);
    }

    pub(super) fn composer(
        &mut self,
        _: &Arc<Details>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        let palette = cx.palette().clone();
        let (field, problem) = (
            page.composer.clone(),
            page.problems.get(&Spot::Composer).cloned(),
        );
        let empty = field.read(cx).value().trim().is_empty();
        let form = v_flex()
            .debug_selector(|| "pull:composer".to_owned())
            .gap(px(8.))
            .on_action(cx.listener(|view, _: &actions::Commit, window, cx| {
                view.comment(window, cx);
            }))
            // Tab goes on to the next control. What is written here has little use for one.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .child(parts::area(&field, cx))
            .children(problem.map(|p| parts::problem("pull:composer:problem", &p, cx)))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(div().flex_1())
                    .children(
                        (!empty)
                            .then(|| shortcuts::keycaps("secondary-enter", cx))
                            .flatten(),
                    )
                    .child(
                        Button::new("comment")
                            .debug_selector(|| "pull:composer:send".to_owned())
                            .small()
                            .label("Comment")
                            .disabled(empty)
                            .when(!empty, |button| button.primary())
                            .on_click(cx.listener(|view, _, window, cx| view.comment(window, cx))),
                    ),
            );
        // The line of the conversation ends here.
        let last = div()
            .flex()
            .child(
                div()
                    .flex_none()
                    .w(GUTTER)
                    .pt(px(4.))
                    .child(sign(IconName::MessageSquarePlus, &palette)),
            )
            .child(div().flex_1().min_w_0().child(form));
        over_line(last, &palette).into_any_element()
    }
}

fn entry_time(thread: &Thread) -> i64 {
    thread.comments.first().map_or(0, |comment| comment.when)
}

/// Who did what, and when.
fn byline(
    who: SharedString,
    did: &'static str,
    at: i64,
    key: &str,
    cx: &gpui::App,
) -> impl IntoElement + use<> {
    h_flex()
        .h(px(FACE))
        .gap(px(8.))
        .child(parts::line(who).font_weight(FontWeight::MEDIUM))
        .child(div().flex_none().text_color(cx.palette().muted).child(did))
        .child(parts::ago(
            SharedString::from(format!("when:{key}")),
            at,
            cx,
        ))
}
