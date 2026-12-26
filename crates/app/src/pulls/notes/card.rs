//! What a card shows: a thread, a draft, or what is left of one.

use std::sync::Arc;

use cairn_forge::{Change, Comment, LineSide, Lines, Person, Thread};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, Hsla, IntoElement, MouseButton, ParentElement,
    SharedString, Stateful, Styled, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable as _, h_flex, v_flex};

use super::suggestion::{self, Part};
use super::{Key, Notes, Sent, What, capital, first_words, lines_in_words};
use crate::icons::IconName;
use crate::pulls::kit;
use crate::theme::ActivePalette;
use crate::when;

/// How large a face is beside a comment. The words are in line behind it.
const FACE: f32 = 20.;

/// Muted words of the smaller size.
fn quiet(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .text_size(px(12.))
        .text_color(color)
        .child(text.into())
}

/// A quiet button with an icon alone.
fn tool(id: String, icon: IconName, color: Hsla, tooltip: &'static str) -> Button {
    Button::new(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .ghost()
        .xsmall()
        .icon(icon)
        .text_color(color)
        .tab_stop(false)
        .tooltip(tooltip)
}

impl Key {
    /// What a test and a script know the card by.
    pub fn name(&self) -> String {
        match self {
            Key::Thread(id) => format!("note:thread:{id}"),
            Key::Draft(ix) => format!("note:draft:{ix}"),
            Key::New(lines) => format!("note:new:{:?}:{}", lines.side, lines.last),
            Key::Removed(lines) => format!("note:removed:{:?}:{}", lines.side, lines.last),
        }
    }
}

impl Notes {
    /// A card, as wide as it is given room.
    pub fn card(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let folded = match key {
            Key::Thread(id) => self.is_resolved(id, cx) && !self.opened.contains(id),
            Key::Removed(_) => true,
            _ => false,
        };
        let content = match key {
            Key::Thread(id) => match self.details(cx).cloned() {
                Some(details) => match details.threads.iter().find(|own| own.id == *id) {
                    Some(thread) if folded => self.resolved_line(thread, cx),
                    Some(thread) => self.thread_card(thread, &details.pull.author, window, cx),
                    None => div().into_any_element(),
                },
                None => div().into_any_element(),
            },
            Key::Draft(ix) => self.draft_card(*ix, window, cx),
            Key::New(lines) => match self.on_its_way(lines, cx) {
                Some(body) => self.sending_card(&body, lines, window, cx),
                None => self.new_card(lines, window, cx),
            },
            Key::Removed(_) => self.removed_line(cx),
        };
        let unsent = match key {
            Key::Draft(_) => true,
            Key::New(_) => self.field().as_ref() != Some(key),
            _ => false,
        };
        self.frame(key, unsent, folded, cx)
            .child(content)
            .into_any_element()
    }

    /// The card itself. One nobody else can see yet has a broken edge.
    fn frame(
        &self,
        key: &Key,
        unsent: bool,
        folded: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = cx.palette().clone();
        let name = key.name();
        // While something is written in it, the field has the ring.
        let current = self.current.as_ref() == Some(key) && self.field().as_ref() != Some(key);
        let own = key.clone();
        v_flex()
            .id(SharedString::from(name.clone()))
            .debug_selector(move || name)
            .w_full()
            .rounded(px(6.))
            .border_1()
            .border_color(if current {
                palette.accent.opacity(0.7)
            } else {
                palette.border
            })
            .when(unsent, |card| {
                card.border_dashed().when(!current, |card| {
                    card.border_color(palette.muted.opacity(0.6))
                })
            })
            .bg(if folded {
                palette.panel
            } else {
                palette.raised
            })
            .text_color(palette.text)
            .cursor_default()
            .block_mouse_except_scroll()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |notes, _, window, cx| {
                    notes.set_current(Some(own.clone()), cx);
                    // Text selected in it keeps the keyboard, to be copied.
                    if let Some(back) = &notes.back
                        && !back.contains_focused(window, cx)
                    {
                        window.focus(back, cx);
                    }
                }),
            )
    }

    fn thread_card(
        &mut self,
        thread: &Thread,
        author: &Person,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let lines = self.lines_of(thread);
        let resolved = self.is_resolved(&thread.id, cx);
        let comments: Vec<AnyElement> = (thread.comments.iter())
            .map(|comment| self.comment(thread, comment, &lines, author, window, cx))
            .collect();
        let sent: Vec<AnyElement> = self
            .replies(&thread.id)
            .into_iter()
            .enumerate()
            .map(|(ix, body)| {
                let id = format!("{}:sent:{ix}", thread.id);
                let who = quiet("Sending\u{2026}", palette.muted);
                self.said(None, who, &id, &body, &lines, window, cx)
            })
            .collect();
        let place = self.place_of(thread, resolved).map(|place| {
            let fold = thread.id.clone();
            h_flex()
                .id("note-place")
                .px_3()
                .pt_2()
                .gap_2()
                .child(quiet(place, palette.muted).min_w_0().flex_shrink(1.))
                .when(resolved, |row| {
                    row.debug_selector(|| "note-fold".to_owned())
                        .cursor_pointer()
                        .child(div().flex_1())
                        .child(kit::icon(IconName::ChevronUp, palette.muted))
                        .on_click(cx.listener(move |notes, _, _, cx| {
                            notes.opened.remove(&fold);
                            cx.notify();
                        }))
                })
        });
        let problem = (self.problems.get(&thread.id).cloned())
            .map(|problem| quiet(problem, palette.danger).px_3().pb_2());
        v_flex()
            .children(place)
            .child(
                v_flex()
                    .px_3()
                    .pt_2()
                    .pb_3()
                    .gap_3()
                    .children(comments)
                    .children(sent),
            )
            .children(problem)
            .child(self.reply_row(thread, resolved, window, cx))
            .into_any_element()
    }

    /// Where a thread is, when the line above its card doesn't say it.
    fn place_of(&self, thread: &Thread, resolved: bool) -> Option<String> {
        let done = if resolved { "Resolved \u{b7} " } else { "" };
        let place = match &thread.anchor.lines {
            None => "On the whole file".to_owned(),
            Some(lines) if thread.outdated => match &thread.commit {
                Some(commit) => {
                    let commit = commit.short(7);
                    format!("On {} as of {commit}", lines_in_words(lines))
                }
                None => format!("On {} of an older version", lines_in_words(lines)),
            },
            Some(lines) if lines.first != lines.last => capital(lines_in_words(lines)),
            Some(lines) if self.elsewhere.contains(&Key::Thread(thread.id.clone())) => {
                capital(lines_in_words(lines))
            }
            Some(_) if resolved => return Some("Resolved".to_owned()),
            Some(_) => return None,
        };
        Some(format!("{done}{place}"))
    }

    /// The lines a thread is about, as they are now. None of them once they are gone.
    fn lines_of(&self, thread: &Thread) -> Arc<Vec<String>> {
        let lines = thread
            .anchor
            .lines
            .as_ref()
            .filter(|lines| !thread.outdated && lines.side == LineSide::New);
        let text = lines.and_then(|lines| self.text.get(lines).cloned());
        text.unwrap_or_default()
    }

    /// The answers to a thread that the forge doesn't list yet.
    fn replies(&self, id: &str) -> Vec<String> {
        let reply = |sent: &Sent| match &sent.change {
            Change::Reply { thread, body } if thread == id => Some(body.clone()),
            _ => None,
        };
        self.sent.iter().filter_map(reply).collect()
    }

    fn comment(
        &mut self,
        thread: &Thread,
        comment: &Comment,
        lines: &Arc<Vec<String>>,
        author: &Person,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let id = comment.id.clone();
        let what = What::Comment(thread.id.clone(), id.clone());
        let (mut body, mut state) = (comment.body.clone(), None);
        for sent in &self.sent {
            match &sent.change {
                Change::EditComment { comment, body: new } if *comment == id => {
                    body.clone_from(new);
                    state = Some("Saving\u{2026}");
                }
                Change::DeleteComment { comment } if *comment == id => {
                    state = Some("Deleting\u{2026}");
                }
                _ => {}
            }
        }
        let exact = when::exact(comment.when);
        let heading = h_flex()
            .gap_2()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(match comment.mine {
                        true => "You".into(),
                        false => SharedString::from(comment.author.name.clone()),
                    }),
            )
            .when(comment.author == *author, |row| {
                row.child(
                    quiet("Author", palette.quiet())
                        .px(px(5.))
                        .rounded(px(4.))
                        .bg(palette.row_hover),
                )
            })
            .child(
                quiet(when::relative(comment.when, when::now()), palette.muted)
                    .id(SharedString::from(format!("{id}:when")))
                    .tooltip(move |window, cx| Tooltip::new(exact.clone()).build(window, cx)),
            )
            .when(comment.edited && state.is_none(), |row| {
                row.child(quiet("edited", palette.muted))
            })
            .children(state.map(|state| quiet(state, palette.muted)))
            .child(div().flex_1())
            .when(comment.mine && state.is_none(), |row| {
                let (edit, delete) = (what.clone(), id.clone());
                row.child(
                    h_flex()
                        .flex_none()
                        // As high as the words beside it.
                        .my(px(-2.))
                        .child(
                            tool(
                                format!("note-edit:{id}"),
                                IconName::Pencil,
                                palette.muted,
                                "Edit",
                            )
                            .on_click(cx.listener(
                                move |notes, _, window, cx| {
                                    notes.start(edit.clone(), window, cx);
                                },
                            )),
                        )
                        .child(
                            tool(
                                format!("note-delete:{id}"),
                                IconName::Trash,
                                palette.muted,
                                "Delete",
                            )
                            .on_click(cx.listener(
                                move |notes, _, _, cx| {
                                    notes.deleting = Some(delete.clone());
                                    cx.notify();
                                },
                            )),
                        ),
                )
            });
        if let Some(field) = self.field_for(&what, window, cx) {
            return h_flex()
                .items_start()
                .gap_2()
                .child(kit::face(&comment.author, FACE, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_2()
                        .child(heading)
                        .child(field),
                )
                .into_any_element();
        }
        let extra = self.about_a_comment(&what, comment, cx);
        v_flex()
            .gap_2()
            .child(self.said(
                Some(&comment.author),
                heading,
                &id,
                &body,
                lines,
                window,
                cx,
            ))
            .children(extra.map(|extra| div().pl(px(FACE + 8.)).child(extra)))
            .into_any_element()
    }

    /// What there is to settle about one of the user's comments: whether it is to go, a change of
    /// it that isn't saved, or why something didn't work.
    fn about_a_comment(
        &self,
        what: &What,
        comment: &Comment,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let palette = cx.palette().clone();
        if self.deleting.as_ref() == Some(&comment.id) {
            let own = comment.clone();
            return Some(
                h_flex()
                    .gap_2()
                    .child(quiet("Delete it for everyone?", palette.text))
                    .child(
                        Button::new("note-delete-no")
                            .xsmall()
                            .ghost()
                            .label("Keep")
                            .on_click(cx.listener(|notes, _, _, cx| {
                                notes.deleting = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("note-delete-yes")
                            .debug_selector(|| "note-delete-yes".to_owned())
                            .xsmall()
                            .danger()
                            .label("Delete")
                            .on_click(cx.listener(move |notes, _, _, cx| {
                                notes.delete_comment(&own, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(problem) = self.problems.get(&comment.id) {
            return Some(quiet(problem.clone(), palette.danger).into_any_element());
        }
        let left = self.left(what, cx)?;
        let words = match &left.problem {
            Some(problem) => quiet(
                format!("Your change wasn't saved. {problem}"),
                palette.danger,
            ),
            None => quiet("You have a change of it that isn't saved.", palette.muted),
        };
        let (on, off) = (what.clone(), what.clone());
        Some(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(words.flex_shrink(1.))
                .child(
                    Button::new("note-go-on")
                        .xsmall()
                        .label("Go on")
                        .on_click(cx.listener(move |notes, _, window, cx| {
                            notes.start(on.clone(), window, cx);
                        })),
                )
                .child(
                    Button::new("note-drop")
                        .xsmall()
                        .ghost()
                        .label("Drop it")
                        .on_click(cx.listener(move |notes, _, _, cx| {
                            notes.forget(off.clone(), cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// Words of somebody: their face, what is beside it, and what they wrote below that.
    #[allow(clippy::too_many_arguments)]
    fn said(
        &self,
        who: Option<&Person>,
        heading: Div,
        id: &str,
        body: &str,
        lines: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.palette().muted;
        let face = match who {
            Some(who) => kit::face(who, FACE, cx),
            None => div()
                .flex_none()
                .size(px(FACE))
                .flex()
                .items_center()
                .justify_center()
                .child(kit::icon(IconName::Pencil, muted)),
        };
        h_flex()
            .items_start()
            .gap_2()
            .child(face)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(h_flex().min_h(px(FACE)).child(heading))
                    .children(written(id, body, lines, window, cx)),
            )
            .into_any_element()
    }

    /// Below the comments: the answer, being written or not, and whether it is settled.
    fn reply_row(
        &mut self,
        thread: &Thread,
        resolved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let id = thread.id.clone();
        let what = What::Reply(id.clone());
        let row = |content: AnyElement| {
            div()
                .p_2()
                .border_t_1()
                .border_color(palette.border)
                .child(content)
                .into_any_element()
        };
        if let Some(field) = self.field_for(&what, window, cx) {
            return row(field);
        }
        let left = self.left(&what, cx);
        let refused = left.as_ref().is_some_and(|left| left.problem.is_some());
        let (words, color) = match left {
            Some(left) if refused => (
                format!("Not sent: {}", first_words(&left.text)),
                palette.danger,
            ),
            Some(left) => (
                format!("Unfinished: {}", first_words(&left.text)),
                palette.text,
            ),
            None => ("Reply".to_owned(), palette.muted),
        };
        let selector = format!("note-reply:{id}");
        let reply = div()
            .id("note-reply")
            .debug_selector(move || selector)
            .flex_1()
            .min_w_0()
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.background)
            .cursor_text()
            .hover(|field| field.border_color(palette.muted.opacity(0.6)))
            .text_color(color)
            .child(
                div()
                    .when(refused, |words| {
                        words.debug_selector(|| "note-not-sent".to_owned())
                    })
                    .truncate()
                    .child(words),
            )
            .on_click(cx.listener(move |notes, _, window, cx| {
                notes.start(what.clone(), window, cx);
            }));
        let settle = self.may_resolve(cx).then(|| {
            let (label, icon) = match resolved {
                true => ("Reopen", IconName::Undo2),
                false => ("Resolve", IconName::Check),
            };
            let selector = format!("note-resolve:{id}");
            Button::new("note-resolve")
                .debug_selector(move || selector)
                .small()
                .icon(icon)
                .label(label)
                .tab_stop(false)
                .on_click(cx.listener(move |notes, _, _, cx| {
                    notes.resolve(&id, !resolved, cx);
                }))
        });
        row(h_flex()
            .gap_2()
            .child(reply)
            .children(settle)
            .into_any_element())
    }

    /// A resolved thread, as one line that opens.
    fn resolved_line(&self, thread: &Thread, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette();
        let id = thread.id.clone();
        let first = &thread.comments[0];
        let more = match thread.comments.len() {
            1 => None,
            2 => Some("1 reply".to_owned()),
            n => Some(format!("{} replies", n - 1)),
        };
        h_flex()
            .id("note-resolved")
            .h(px(28.))
            .px_3()
            .gap_2()
            .text_size(px(12.))
            .text_color(palette.muted)
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|line| line.bg(palette.row_hover))
            .child(kit::icon(IconName::Check, palette.success))
            .child(div().flex_none().child("Resolved"))
            .child(kit::face(&first.author, 16., cx))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(first_words(&first.body)),
            )
            .children(more.map(|more| div().flex_none().child(more)))
            .child(kit::icon(IconName::ChevronDown, palette.muted))
            .on_click(cx.listener(move |notes, _, _, cx| {
                notes.opened.insert(id.clone());
                cx.notify();
            }))
            .into_any_element()
    }

    /// A comment of the user's that waits for the end of the review.
    fn draft_card(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let Some(draft) = self.review.read(cx).drafts().get(ix).cloned() else {
            return div().into_any_element();
        };
        let what = What::Draft(ix);
        let place = draft.anchor.lines.as_ref();
        let several = place.filter(|lines| lines.first != lines.last);
        let place = several.map(|lines| quiet(capital(lines_in_words(lines)), palette.muted));
        let name = div()
            .flex_none()
            .font_weight(FontWeight::MEDIUM)
            .child("Your draft");
        let heading = h_flex().flex_1().min_w_0().gap_2().child(name);
        if let Some(field) = self.field_for(&what, window, cx) {
            return v_flex()
                .p_3()
                .gap_2()
                .child(heading.children(place))
                .child(field)
                .into_any_element();
        }
        let heading = heading
            .child(quiet("Goes with your review", palette.muted))
            .children(place)
            .child(div().flex_1())
            .child(
                h_flex()
                    .flex_none()
                    .my(px(-2.))
                    .child(
                        tool(
                            format!("note-edit-draft:{ix}"),
                            IconName::Pencil,
                            palette.muted,
                            "Edit",
                        )
                        .on_click(cx.listener(
                            move |notes, _, window, cx| {
                                notes.start(what.clone(), window, cx);
                            },
                        )),
                    )
                    .child(
                        tool(
                            format!("note-remove-draft:{ix}"),
                            IconName::Trash,
                            palette.muted,
                            "Remove",
                        )
                        .on_click(cx.listener(move |notes, _, _, cx| notes.remove_draft(ix, cx))),
                    ),
            );
        let lines = draft.anchor.lines.as_ref();
        let lines = lines.filter(|lines| lines.side == LineSide::New);
        let lines = lines.and_then(|lines| self.text.get(lines).cloned());
        let id = format!("draft:{ix}");
        div()
            .px_3()
            .pt_2()
            .pb_3()
            .child(self.said(
                None,
                heading,
                &id,
                &draft.body,
                &lines.unwrap_or_default(),
                window,
                cx,
            ))
            .into_any_element()
    }

    /// The comment on these lines that the forge hasn't listed yet.
    fn on_its_way(&self, lines: &Lines, cx: &App) -> Option<String> {
        let file = self.file.as_ref()?;
        let id = self.id(cx);
        if self.field().as_ref() == Some(&Key::New(lines.clone())) {
            return None;
        }
        self.sent.iter().find_map(|sent| match &sent.change {
            Change::CommentOn { draft, .. }
                if id.as_ref() == Some(&sent.pull)
                    && draft.anchor.path == file.path
                    && draft.anchor.lines.as_ref() == Some(lines) =>
            {
                Some(draft.body.clone())
            }
            _ => None,
        })
    }

    fn sending_card(
        &self,
        body: &str,
        lines: &Lines,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let heading = h_flex().child(quiet("Sending\u{2026}", cx.palette().muted));
        let text = self.text.get(lines).cloned().unwrap_or_default();
        div()
            .px_3()
            .pt_2()
            .pb_3()
            .child(self.said(None, heading, "sending", body, &text, window, cx))
            .into_any_element()
    }

    /// What was left of a comment, as one line that goes on with it.
    pub(super) fn unfinished(
        &self,
        what: What,
        place: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let Some(left) = self.left(&what, cx) else {
            return div().into_any_element();
        };
        let (word, color) = match left.problem {
            Some(_) => ("Not sent", palette.danger),
            None => ("Unfinished", palette.text),
        };
        let (on, off) = (what.clone(), what);
        h_flex()
            .h(px(36.))
            .pl_3()
            .pr_2()
            .gap_2()
            .child(kit::icon(IconName::Pencil, palette.muted))
            .child(quiet(word, color))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(palette.muted)
                    .child(first_words(&left.text)),
            )
            .child(quiet(place, palette.muted))
            .child(
                Button::new("note-go-on")
                    .debug_selector(|| "note-go-on".to_owned())
                    .xsmall()
                    .label("Go on")
                    .on_click(cx.listener(move |notes, _, window, cx| {
                        notes.start(on.clone(), window, cx);
                    })),
            )
            .child(
                tool(
                    "note-drop".to_owned(),
                    IconName::X,
                    palette.muted,
                    "Drop it",
                )
                .on_click(cx.listener(move |notes, _, _, cx| notes.forget(off.clone(), cx))),
            )
            .into_any_element()
    }

    fn removed_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.palette().muted;
        h_flex()
            .h(px(32.))
            .pl_3()
            .pr_2()
            .gap_2()
            .child(quiet("Draft removed", muted))
            .child(div().flex_1())
            .child(
                Button::new("note-put-back")
                    .debug_selector(|| "note-put-back".to_owned())
                    .xsmall()
                    .label("Put it back")
                    .on_click(cx.listener(|notes, _, _, cx| notes.put_back(cx))),
            )
            .into_any_element()
    }

    /// About how high a card is, for the ones that haven't been on screen yet.
    pub fn guess(&self, key: &Key, cx: &App) -> f64 {
        let lines = |text: &str| text.lines().map(|line| 1 + line.len() / 90).sum::<usize>();
        match key {
            Key::Thread(id) if self.is_resolved(id, cx) && !self.opened.contains(id) => 30.,
            Key::Thread(id) => {
                let thread = self.thread(id, cx);
                let comments = thread.map_or(&[][..], |thread| &thread.comments);
                let own = comments.iter().map(|own| 36 + 20 * lines(&own.body));
                54. + own.sum::<usize>() as f64
            }
            _ => 72.,
        }
    }
}

/// Somebody's Markdown, with its suggestions as diffs.
fn written(
    id: &str,
    body: &str,
    lines: &[String],
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    suggestion::parts(body)
        .into_iter()
        .enumerate()
        .map(|(ix, part)| match part {
            Part::Text(text) => {
                let id = SharedString::from(format!("{id}:{ix}"));
                kit::markdown(id, &text, window, cx)
            }
            Part::Suggestion(new) => div()
                .py_1()
                .child(suggestion::view(lines, &new, cx))
                .into_any_element(),
        })
        .collect()
}
