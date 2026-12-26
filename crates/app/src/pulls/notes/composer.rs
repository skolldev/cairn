//! Writing a comment, an answer or a draft in the diff.

use cairn_forge::{Anchor, Change, Draft, Lines};
use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, ParentElement, Styled,
    Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};
use gpui_component::{Disableable as _, Icon, Sizable as _, h_flex, v_flex};

use super::{Key, Left, Notes, Wanted, What, capital, lines_in_words, suggestion};
use crate::actions;
use crate::diff_view::keys;
use crate::icons::IconName;
use crate::pulls::kept::Words;
use crate::pulls::review::field_of;
use crate::shortcuts;
use crate::theme::ActivePalette;

/// The one field that is open.
pub(super) struct Writing {
    pub what: What,
    pub field: Entity<TextareaState>,
    /// The draft that is being changed, as it was: its place among the others can move.
    draft: Option<Draft>,
    /// It gets the keyboard once it is drawn: until then the window takes it for lost.
    pub focus: bool,
    _changes: Subscription,
}

impl Notes {
    /// Writes a comment on these lines of the open file, or goes on with the one left there.
    pub fn write(&mut self, lines: Lines, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.file.as_ref().filter(|_| self.takes(lines.side)) else {
            return;
        };
        let anchor = Anchor {
            path: file.path.clone(),
            lines: Some(lines),
        };
        // What was begun on a line that had this number and is gone is now about this one.
        if self.is_astray(&anchor, cx) {
            let field = field_of(&anchor);
            self.review.update(cx, |review, cx| {
                let written = review.written_now(&anchor);
                if let Some(words) = review.words(&field).cloned() {
                    review.set_words(&field, Words { written, ..words }, cx);
                }
            });
        }
        self.start(What::New(anchor), window, cx);
    }

    /// What was left in a field.
    pub(super) fn left(&self, what: &What, cx: &App) -> Option<Left> {
        let words = self.review.read(cx).words(&what.field()?)?;
        let id = self.id(cx)?;
        Some(Left {
            text: words.text.clone(),
            problem: self.refusals.get(&(id, what.clone())).cloned(),
        })
    }

    /// Keeps what the open field says now. A draft is that itself, so it is changed.
    fn save(&mut self, cx: &mut Context<Self>) {
        let text = self.written(cx);
        let Some(writing) = &mut self.writing else {
            return;
        };
        if let What::Draft(ix) = writing.what {
            // Without words it stays as it was.
            if text.is_empty() {
                return;
            }
            writing.draft = self.review.update(cx, |review, cx| {
                review.edit_draft(ix, Some(text), cx);
                review.drafts().get(ix).cloned()
            });
            return;
        }
        let Some(field) = writing.what.field() else {
            return;
        };
        let (what, review) = (writing.what.clone(), self.review.read(cx));
        // One of the user's comments as it is on the forge is nothing to keep.
        let same = match &what {
            What::Comment(thread, comment) => (self.thread(thread, cx))
                .and_then(|own| own.comments.iter().find(|c| c.id == *comment))
                .is_some_and(|own| own.body.trim() == text),
            _ => false,
        };
        let written = match (&what, review.words(&field)) {
            (_, Some(words)) => words.written.clone(),
            (What::New(anchor), None) => review.written_now(anchor),
            _ => Default::default(),
        };
        let words = Words {
            text: if same { String::new() } else { text },
            written,
        };
        (self.review).update(cx, |review, cx| review.set_words(&field, words, cx));
    }

    pub(super) fn start(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(writing) = self.writing.as_mut().filter(|own| own.what == what) {
            writing.focus = true;
            cx.notify();
            return;
        }
        self.put_down(cx);
        if self.id(cx).is_none() {
            return;
        }
        let left = self.left(&what, cx).unwrap_or_default();
        let draft = match &what {
            What::Draft(ix) => self.review.read(cx).drafts().get(*ix).cloned(),
            _ => None,
        };
        let text = match &what {
            _ if !left.text.is_empty() => left.text,
            What::Draft(_) => draft.as_ref().map_or(String::new(), |own| own.body.clone()),
            What::Comment(thread, comment) => {
                let thread = self.thread(thread, cx);
                let own = thread.and_then(|own| own.comments.iter().find(|c| c.id == *comment));
                own.map_or(String::new(), |own| own.body.clone())
            }
            What::New(_) | What::Reply(_) => String::new(),
        };
        let placeholder = match &what {
            What::Reply(_) => "Reply",
            _ => "Say something about it, in Markdown",
        };
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 16)
                .placeholder(placeholder)
                .default_value(text.clone())
        });
        field.update(cx, |field, cx| {
            field.set_selected_range(text.len()..text.len(), cx);
        });
        let changes = cx.subscribe(&field, |notes, _, event, cx| {
            if let InputEvent::Change = event {
                notes.save(cx);
                // It may have grown past the edge.
                notes.wanted = notes.field().map(Wanted::Field);
                cx.notify();
            }
        });
        self.writing = Some(Writing {
            what,
            field,
            draft,
            focus: true,
            _changes: changes,
        });
        self.current = None;
        self.wanted = self.field().map(Wanted::Field);
        cx.notify();
    }

    /// The text in the field, without the space around it.
    fn written(&self, cx: &Context<Self>) -> String {
        let field = self.writing.as_ref().map(|writing| &writing.field);
        field.map_or(String::new(), |field| {
            field.read(cx).value().trim().to_owned()
        })
    }

    /// Closes the field. What is in it is kept at its place.
    pub(super) fn put_down(&mut self, cx: &mut Context<Self>) {
        if self.writing.take().is_some() {
            cx.notify();
        }
    }

    /// Throws away what was left of a comment.
    pub(super) fn forget(&mut self, what: What, cx: &mut Context<Self>) {
        if let (Some(id), Some(field)) = (self.id(cx), what.field()) {
            self.refusals.remove(&(id, what));
            (self.review).update(cx, |review, cx| {
                review.set_words(&field, Words::default(), cx)
            });
            cx.notify();
        }
    }

    /// Drafts were added or sent while one is being changed.
    pub(super) fn follow_draft(&mut self, drafts: &[Draft]) {
        let count = self.seen.as_ref().map(|seen| seen.drafts.len());
        let Some(writing) = &mut self.writing else {
            return;
        };
        if let (What::Draft(ix), Some(draft)) = (&mut writing.what, &mut writing.draft)
            && drafts.get(*ix) != Some(draft)
        {
            let now = drafts.get(*ix).filter(|_| count == Some(drafts.len()));
            if let Some(at) = drafts.iter().position(|own| own == draft) {
                *ix = at;
            } else if let Some(now) = now.filter(|now| now.body == draft.body) {
                // Only its lines are elsewhere since a push.
                draft.clone_from(now);
            } else {
                // It was sent, as it was in the field.
                self.writing = None;
            }
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.field();
        self.put_down(cx);
        // Back where it was, so that Enter goes on with it.
        self.current = key.filter(|key| !matches!(key, Key::Removed(_)));
        if let Some(back) = &self.back {
            window.focus(back, cx);
        }
        cx.notify();
    }

    /// Ends writing with what the first button does, or with `now` the second.
    pub(super) fn finish(&mut self, now: bool, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.written(cx);
        if body.is_empty() {
            return;
        }
        let head = self.seen.as_ref().and_then(|seen| seen.compared.as_ref());
        let head = head.map(|compared| compared.comparison.to.clone());
        self.save(cx);
        let Some(writing) = self.writing.take() else {
            return;
        };
        let field = writing.what.field();
        let kept = field.and_then(|field| {
            let words = self.review.read(cx).words(&field)?.clone();
            Some((field, words))
        });
        if let Some(id) = self.id(cx) {
            self.refusals.remove(&(id, writing.what.clone()));
        }
        match writing.what {
            What::New(anchor) => {
                // On lines that are gone the forge has no place for it. It goes with the review.
                let head = head.filter(|_| now && !self.is_astray(&anchor, cx));
                let draft = Draft { anchor, body };
                match (head, kept) {
                    (Some(head), kept) => {
                        self.send_from(kept, Change::CommentOn { draft, head }, cx);
                    }
                    (None, Some((field, words))) => self.review.update(cx, |review, cx| {
                        review.add_written(draft, words.written, cx);
                        review.set_words(&field, Words::default(), cx);
                    }),
                    (None, None) => {
                        (self.review).update(cx, |review, cx| review.add_draft(draft, cx));
                    }
                }
            }
            // It says so already.
            What::Draft(_) => {}
            What::Reply(thread) => {
                self.current = Some(Key::Thread(thread.clone()));
                let reply = Change::Reply {
                    thread: thread.clone(),
                    body,
                };
                self.send_from(kept, reply, cx);
                if let Some(sent) = self.sent.last_mut().filter(|_| now) {
                    sent.resolves = Some(thread);
                }
            }
            What::Comment(thread, comment) => {
                self.current = Some(Key::Thread(thread));
                match kept {
                    // As it was.
                    None => {}
                    kept => self.send_from(kept, Change::EditComment { comment, body }, cx),
                }
            }
        }
        if let Some(back) = &self.back {
            window.focus(back, cx);
        }
        cx.notify();
    }

    /// The lines the field is about, as they are.
    fn lines_written_on(&self, cx: &Context<Self>) -> Option<Vec<String>> {
        let anchor = match &self.writing.as_ref()?.what {
            What::New(anchor) => anchor.clone(),
            What::Draft(ix) => self.review.read(cx).drafts().get(*ix)?.anchor.clone(),
            What::Reply(id) | What::Comment(id, _) => {
                let thread = self.thread(id, cx).filter(|thread| !thread.outdated)?;
                thread.anchor.clone()
            }
        };
        // What is gone already has nothing to be changed to.
        let lines = anchor
            .lines
            .filter(|lines| lines.side == cairn_forge::LineSide::New)?;
        self.text.get(&lines).map(|text| text.to_vec())
    }

    /// Puts the lines into the field as a suggestion, for the user to change there.
    fn suggest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(lines), Some(writing)) = (self.lines_written_on(cx), &mut self.writing) else {
            return;
        };
        writing.focus = true;
        writing.field.update(cx, |field, cx| {
            let before = field.value().trim_end().to_owned();
            let gap = if before.is_empty() { "" } else { "\n\n" };
            let block = suggestion::block(&lines);
            // Behind the last of the lines, where most of them are changed.
            let end = block.rfind('\n').unwrap_or(block.len());
            let at = before.len() + gap.len() + end;
            field.set_value(format!("{before}{gap}{block}"), window, cx);
            field.set_selected_range(at..at, cx);
        });
        self.save(cx);
        self.wanted = self.field().map(Wanted::Field);
        cx.notify();
    }

    /// The field with its buttons. `None` if it writes something else.
    pub(super) fn field_for(
        &mut self,
        what: &What,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.again.as_ref() == Some(what) {
            self.again = None;
            self.start(what.clone(), window, cx);
        }
        let astray = matches!(what, What::New(anchor) if self.is_astray(anchor, cx));
        let problem = self.left(what, cx).and_then(|left| left.problem);
        let suggests = self.lines_written_on(cx).is_some();
        let empty = self.written(cx).is_empty();
        let may_resolve = self.may_resolve(cx);
        let writing = self.writing.as_mut().filter(|own| own.what == *what)?;
        if std::mem::take(&mut writing.focus) {
            let focus = writing.field.focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let palette = cx.palette().clone();
        let field = writing.field.clone();
        let (first, second) = match what {
            What::New(_) => ("Add to review", (!astray).then_some("Comment now")),
            What::Reply(_) => ("Reply", may_resolve.then_some("Reply and resolve")),
            What::Draft(_) | What::Comment(..) => ("Save", None),
        };
        let buttons = h_flex()
            .gap_2()
            .flex_wrap()
            .when(suggests, |row| {
                row.child(
                    Button::new("note-suggest")
                        .debug_selector(|| "note-suggest".to_owned())
                        .ghost()
                        .small()
                        .icon(IconName::Lightbulb)
                        .label("Suggest a change")
                        .tooltip("Put these lines into the comment, to change them there")
                        .on_click(cx.listener(|notes, _, window, cx| notes.suggest(window, cx))),
                )
            })
            .child(div().flex_1())
            .children(second.map(|label| {
                Button::new("note-second")
                    .debug_selector(|| "note-second".to_owned())
                    .small()
                    .label(label)
                    .disabled(empty)
                    .on_click(cx.listener(|notes, _, window, cx| notes.finish(true, window, cx)))
            }))
            .children(
                (!empty)
                    .then(|| shortcuts::keycaps("secondary-enter", cx))
                    .flatten(),
            )
            .child(
                Button::new("note-first")
                    .debug_selector(|| "note-first".to_owned())
                    .small()
                    .primary()
                    .label(first)
                    .disabled(empty)
                    .tooltip_with_action(first, &actions::Commit, Some(keys::NOTE))
                    .on_click(cx.listener(|notes, _, window, cx| notes.finish(false, window, cx))),
            );
        let problem = problem.map(|problem| {
            h_flex()
                .debug_selector(|| "note-problem".to_owned())
                .gap_2()
                .items_start()
                .text_size(px(12.))
                .text_color(palette.danger)
                .child(
                    Icon::new(IconName::CircleAlert)
                        .size(px(14.))
                        .mt(px(2.))
                        .flex_none(),
                )
                .child(div().min_w_0().child(format!("It wasn't sent. {problem}")))
        });
        let area = v_flex()
            .key_context(keys::NOTE)
            // The key that commits elsewhere finishes what is written here.
            .on_action(cx.listener(|notes, _: &actions::Commit, window, cx| {
                notes.finish(false, window, cx);
            }))
            .on_action(cx.listener(|notes, _: &keys::LeaveNote, window, cx| {
                notes.leave(window, cx);
            }))
            // Tab goes on to the buttons. A comment has little use for one.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            // The card would give the keyboard to the diff.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w_full()
            .gap_2()
            .children(problem)
            .child(
                div().debug_selector(|| "note-field".to_owned()).child(
                    Textarea::new(&writing.field)
                        .small()
                        .bg(palette.background)
                        .on_paste(move |clipboard, window, cx| {
                            // The field keeps a `\r` as a character of its own.
                            let Some(text) = clipboard.text().filter(|text| text.contains('\r'))
                            else {
                                return false;
                            };
                            let text = text.replace("\r\n", "\n").replace('\r', "\n");
                            field.update(cx, |field, cx| field.replace(text, window, cx));
                            true
                        }),
                ),
            )
            .child(buttons);
        Some(area.into_any_element())
    }

    /// The card for a comment that isn't there yet.
    pub(super) fn new_card(
        &mut self,
        lines: &Lines,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let path = self.file.as_ref().map(|file| file.path.clone());
        let what = What::New(Anchor {
            path: path.unwrap_or_default(),
            lines: Some(lines.clone()),
        });
        if let Some(field) = self.field_for(&what, window, cx) {
            let heading = h_flex()
                .gap_2()
                .text_size(px(12.))
                .child(
                    div()
                        .text_color(palette.muted)
                        .child(format!("On {}", lines_in_words(lines))),
                )
                .child(div().flex_1())
                .children(shortcuts::keycaps("escape", cx).map(|keys| {
                    h_flex()
                        .gap_1()
                        .text_color(palette.muted)
                        .child(keys)
                        .child("keeps it for later")
                }));
            return v_flex()
                .debug_selector(|| "note-composer".to_owned())
                .p_3()
                .gap_2()
                .child(heading)
                .child(field)
                .into_any_element();
        }
        self.unfinished(what, capital(lines_in_words(lines)), cx)
    }
}
