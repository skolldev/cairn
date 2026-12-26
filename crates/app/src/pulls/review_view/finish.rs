//! The panel that finishes a review: what to say with it, the verdict, the comments that go along,
//! and one button that says what it does. Nothing in it is lost when it is closed, or when the forge
//! doesn't take it.

use std::time::Instant;

use cairn_forge::{Anchor, Draft, PullId, Site, Verdict};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString, Styled, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};
use gpui_component::label::Label;
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};

use super::keys::{FINISH, LeaveFinish};
use super::{are_here, kit};
use crate::actions::Commit;
use crate::icons::IconName;
use crate::motion;
use crate::pulls::kept::Written;
use crate::pulls::review::Review;
use crate::shortcuts::keycaps;
use crate::theme::{ActivePalette, Palette};

const WIDTH: f32 = 440.;

/// The verdicts from the best to the worst, however a forge orders them.
const ORDER: [Verdict; 5] = [
    Verdict::Approved,
    Verdict::ApprovedWithSuggestions,
    Verdict::Commented,
    Verdict::ChangesRequested,
    Verdict::Rejected,
];

pub enum FinishEvent {
    Leave,
    /// The pointer went down elsewhere, here.
    PressedOutside(Point<Pixels>),
    /// To the lines of a comment.
    GoTo(Anchor),
}

impl EventEmitter<FinishEvent> for Finish {}

pub struct Finish {
    review: Entity<Review>,
    /// Since when it is open.
    since: Option<Instant>,
    of: Option<PullId>,
    field: Entity<TextareaState>,
    verdicts: FocusHandle,
    /// What the user chose. Until they do, the panel suggests one.
    chosen: Option<Verdict>,
    /// The panel suggests to approve. Decided as it opens, and only ever taken back: what the key
    /// that sends it does never turns into an approval while the user writes.
    approves: bool,
    /// Where comments were begun that are neither in the review nor sent, when the panel opened.
    unfinished: Vec<Anchor>,
    /// The comment taken away last, and where it was, to bring it back.
    removed: Option<(usize, (Draft, Written))>,
    _subscriptions: Vec<Subscription>,
}

impl Finish {
    pub fn new(review: Entity<Review>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("Say something about all of it, in Markdown")
        });
        let subscriptions = vec![
            cx.subscribe(&field, |finish, field, event, cx| {
                if let InputEvent::Change = event {
                    let text = field.read(cx).value().to_string();
                    let review = finish.review.clone();
                    review.update(cx, |review, cx| review.set_summary(text, cx));
                    cx.notify();
                }
            }),
            cx.observe_in(&review, window, |finish, review, window, cx| {
                // What was kept can be read after the panel is up.
                let kept = review.read(cx).summary().to_owned();
                if finish.is_open() && finish.field.read(cx).value().is_empty() && !kept.is_empty()
                {
                    (finish.field).update(cx, |field, cx| field.set_value(kept, window, cx));
                }
                finish.approves &= Self::has_no_words(review.read(cx), cx);
                cx.notify();
            }),
        ];
        Self {
            review,
            since: None,
            of: None,
            field,
            verdicts: cx.focus_handle().tab_stop(true),
            chosen: None,
            approves: false,
            unfinished: Vec::new(),
            removed: None,
            _subscriptions: subscriptions,
        }
    }

    /// Whether the user has read all of it as it is now, and has nothing to say.
    fn has_no_words(review: &Review, cx: &App) -> bool {
        let (viewed, of) = review.progress();
        viewed == of
            && of > 0
            && review.drafts().is_empty()
            && review.summary().trim().is_empty()
            && review.new_commits(cx).is_none()
            && review.pull(cx).is_some_and(|pull| !pull.mine)
    }

    /// Whose review it finishes, or did last.
    pub fn of(&self) -> Option<&PullId> {
        self.of.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.since.is_some()
    }

    pub fn open(&mut self, unfinished: Vec<Anchor>, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open() {
            return;
        }
        let review = self.review.read(cx);
        let (id, summary) = (review.id().cloned(), review.summary().to_owned());
        self.approves = unfinished.is_empty() && Self::has_no_words(review, cx);
        self.unfinished = unfinished;
        if self.of != id {
            self.of = id;
            self.chosen = None;
        }
        self.removed = None;
        self.since = Some(cx.background_executor().now());
        self.field.update(cx, |field, cx| {
            field.set_value(summary, window, cx);
            field.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.since.take().is_some() {
            self.removed = None;
            cx.notify();
        }
    }

    /// The verdict was given. The next one begins anew.
    pub fn sent(&mut self) {
        self.chosen = None;
    }

    /// The verdicts the forge lets the user give here.
    fn allowed(&self, cx: &App) -> Vec<Verdict> {
        let details = self.review.read(cx).details(cx);
        let own = details.map_or(&[][..], |details| &details.permissions.verdicts);
        ORDER.into_iter().filter(|v| own.contains(v)).collect()
    }

    /// The verdict as it stands: the user's choice, or else the one that fits what they have done.
    /// Who has read all of it and has nothing to say approves.
    fn verdict(&self, cx: &App) -> Option<Verdict> {
        let allowed = self.allowed(cx);
        let suggested = match self.approves {
            true => Verdict::Approved,
            false => Verdict::Commented,
        };
        (self.chosen.into_iter())
            .chain([suggested, Verdict::Commented])
            .find(|verdict| allowed.contains(verdict))
            .or(allowed.first().copied())
    }

    /// Why it can't be sent like this.
    fn blocked(&self, verdict: Option<Verdict>, cx: &App) -> Option<&'static str> {
        let review = self.review.read(cx);
        let Some(verdict) = verdict else {
            return Some(match review.details(cx) {
                Some(_) => "This forge doesn't let you review it",
                None => "Reading what you may do here…",
            });
        };
        let site = review.id().map(|id| id.repository.site);
        let drafts = !review.drafts().is_empty();
        if drafts && !are_here(review) {
            return Some("The files are still being read");
        }
        // Those on no line are sent as words too.
        let words = !review.summary().trim().is_empty()
            || (0..review.drafts().len()).any(|ix| !review.is_placed(ix));
        if verdict == Verdict::ChangesRequested && site == Some(Site::Forgejo) && !words {
            return Some("Say in a few words what should change");
        }
        if drafts || words {
            return None;
        }
        match verdict {
            Verdict::Commented if self.allowed(cx).len() == 1 => {
                Some("Say something, or comment on a line")
            }
            Verdict::Commented => Some("Say something, or choose a verdict"),
            Verdict::ChangesRequested if site != Some(Site::AzureDevOps) => {
                Some("Say what should change")
            }
            _ => None,
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let verdict = self.verdict(cx);
        if let Some(verdict) = verdict.filter(|_| self.blocked(verdict, cx).is_none()) {
            self.removed = None;
            self.review
                .update(cx, |review, cx| review.send(verdict, cx));
        }
    }

    fn choose(&mut self, verdict: Verdict, cx: &mut Context<Self>) {
        self.chosen = Some(verdict);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let by = match event.keystroke.key.as_str() {
            "down" | "right" | "j" => 1,
            "up" | "left" | "k" => -1,
            _ => return,
        };
        cx.stop_propagation();
        let allowed = self.allowed(cx);
        let own = self.verdict(cx);
        let at = allowed.iter().position(|verdict| Some(*verdict) == own);
        let to = at.unwrap_or(0).saturating_add_signed(by);
        if let Some(verdict) = allowed.get(to.min(allowed.len().saturating_sub(1))) {
            self.choose(*verdict, cx);
        }
    }

    fn choices(
        &self,
        verdict: Option<Verdict>,
        site: Option<Site>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let focused = self.verdicts.is_focused(window) && window.last_input_was_keyboard();
        let rows: Vec<_> = (self.allowed(cx).into_iter())
            .map(|own| {
                let (icon, color, _) = kit::verdict_sign(Some(own), &palette);
                let (name, means) = words(own, site);
                let chosen = verdict == Some(own);
                h_flex()
                    .id(name)
                    .debug_selector(move || {
                        let state = if chosen { ":chosen" } else { "" };
                        format!("finish:verdict:{own:?}{state}")
                    })
                    .h(px(32.))
                    .px_2()
                    .gap_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(match chosen && focused {
                        true => palette.accent,
                        false => gpui::transparent_black(),
                    })
                    .cursor_pointer()
                    .map(|row| match chosen {
                        true => row.bg(palette.row_selected),
                        false => row.hover(|row| row.bg(palette.row_hover)),
                    })
                    .child(radio(chosen, &palette))
                    .child(kit::icon(icon, color))
                    .child(
                        div()
                            .flex_none()
                            .when(chosen, |name| name.font_weight(FontWeight::MEDIUM))
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .text_size(px(12.))
                            .text_color(match chosen {
                                true => palette.quiet(),
                                false => palette.muted,
                            })
                            .child(means),
                    )
                    .on_click(cx.listener(move |finish, _, _, cx| finish.choose(own, cx)))
            })
            .collect();
        v_flex()
            .id("verdicts")
            .track_focus(&self.verdicts)
            .on_key_down(cx.listener(Self::key))
            .gap(px(2.))
            .children(rows)
    }

    /// The comments that go along, each with a way to it and a way to take it out.
    fn comments(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette().clone();
        let review = self.review.read(cx);
        let drafts = review.drafts();
        if drafts.is_empty() && self.removed.is_none() && self.unfinished.is_empty() {
            return None;
        }
        let rows: Vec<_> = (drafts.iter().enumerate())
            .map(|(ix, draft)| {
                let anchor = draft.anchor.clone();
                let placed = review.is_placed(ix);
                let first = draft.body.lines().find(|line| !line.trim().is_empty());
                let first = first.unwrap_or_default().trim().to_owned();
                h_flex()
                    .id(("draft", ix))
                    .debug_selector(move || {
                        let state = if placed { "" } else { ":not-placed" };
                        format!("finish:draft:{ix}{state}")
                    })
                    .group("draft")
                    .min_h(px(44.))
                    .pl_2()
                    .pr_1()
                    .gap_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|row| row.bg(palette.row_hover))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(first))
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .text_size(px(12.))
                                    .text_color(palette.muted)
                                    .child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis_start()
                                            .child(place(&anchor)),
                                    )
                                    .when(!placed, |line| {
                                        line.child(
                                            div()
                                                .flex_none()
                                                .text_color(palette.legible(palette.warning))
                                                .child("Its line has changed since"),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        Button::new(("remove-draft", ix))
                            .debug_selector(move || format!("finish:remove:{ix}"))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .tooltip("Remove this comment")
                            .on_click(cx.listener(move |finish, _, _, cx| {
                                cx.stop_propagation();
                                let taken = (finish.review)
                                    .update(cx, |review, cx| review.take_draft(ix, cx));
                                finish.removed = taken.map(|taken| (ix, taken));
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(FinishEvent::GoTo(anchor.clone()));
                    }))
            })
            .collect();
        let removed = self.removed.is_some().then(|| {
            h_flex()
                .debug_selector(|| "finish:removed".to_owned())
                .h(px(28.))
                .pl_2()
                .pr_1()
                .justify_between()
                .text_size(px(12.))
                .text_color(palette.muted)
                .child("Comment removed")
                .child(
                    Button::new("put-back")
                        .debug_selector(|| "finish:put-back".to_owned())
                        .ghost()
                        .xsmall()
                        .label("Undo")
                        .on_click(cx.listener(|finish, _, _, cx| {
                            if let Some((ix, taken)) = finish.removed.take() {
                                (finish.review)
                                    .update(cx, |review, cx| review.put_back(ix, taken, cx));
                            }
                            cx.notify();
                        })),
                )
        });
        // They would be missed only once the review is out.
        let unfinished = self.unfinished.first().cloned().map(|first| {
            h_flex()
                .debug_selector(|| "finish:unfinished".to_owned())
                .h(px(28.))
                .pl_2()
                .pr_1()
                .gap_2()
                .text_size(px(12.))
                .child(kit::icon(IconName::Pencil, palette.muted))
                .child(match self.unfinished.len() {
                    1 => "1 unfinished comment stays behind".to_owned(),
                    n => format!("{n} unfinished comments stay behind"),
                })
                .child(div().flex_1())
                .child(
                    Button::new("go-on")
                        .debug_selector(|| "finish:go-on".to_owned())
                        .ghost()
                        .xsmall()
                        .label("Go on")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(FinishEvent::GoTo(first.clone()));
                        })),
                )
        });
        Some(
            v_flex()
                .gap(px(2.))
                .children(rows)
                .children(removed)
                .children(unfinished),
        )
    }
}

impl Render for Finish {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let verdict = self.verdict(cx);
        let blocked = self.blocked(verdict, cx);
        // On their own the user can only comment.
        let choice = self.allowed(cx).len() > 1;
        let review = self.review.read(cx);
        let site = review.id().map(|id| id.repository.site);
        let sending = review.is_sending(cx);
        let failed = review.send_failed(cx).filter(|_| !sending);
        let author = review.pull(cx).map(|pull| pull.author.name.clone());
        let loose = (0..review.drafts().len()).filter(|ix| !review.is_placed(*ix));
        let what = What {
            site,
            author: author.unwrap_or_default(),
            mine: review.pull(cx).is_some_and(|pull| pull.mine),
            summary: !review.summary().trim().is_empty(),
            drafts: review.drafts().len(),
            loose: loose.count(),
        };
        let newer = review.new_commits(cx).is_some();
        let deed = verdict.map_or("Finish", |verdict| words(verdict, site).0);
        // What is under the button stays in sight in a low window, and what is above it scrolls.
        let room = (window.viewport_size().height - px(180.)).max(px(200.));
        let panel = v_flex()
            .id("finish")
            .debug_selector(|| "finish".to_owned())
            .key_context(FINISH)
            .occlude()
            .w(px(WIDTH))
            .rounded(px(10.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.raised)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|_, event: &MouseDownEvent, _, cx| {
                cx.emit(FinishEvent::PressedOutside(event.position));
            }))
            .on_action(cx.listener(|_, _: &LeaveFinish, _, cx| cx.emit(FinishEvent::Leave)))
            // The window's keys for "do it", which a field leaves to what is around it.
            .on_action(cx.listener(|finish, _: &Commit, _, cx| finish.send(cx)))
            // Tab goes on to the verdicts, also from the text.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .child(
                v_flex()
                    .id("finish-body")
                    .max_h(room)
                    .overflow_y_scroll()
                    .p_3()
                    .gap_3()
                    .child(
                        div()
                            .debug_selector(|| "finish:summary".to_owned())
                            .child(Textarea::new(&self.field).small().bg(palette.background)),
                    )
                    .when(choice, |body| {
                        body.child(self.choices(verdict, site, window, cx))
                    })
                    .children(self.comments(cx)),
            )
            .child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(palette.border)
                    .children(failed.map(|words| {
                        h_flex()
                            .debug_selector(|| "finish:failed".to_owned())
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .pt(px(2.))
                                    .child(kit::icon(IconName::CircleAlert, palette.danger)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child("It didn't arrive. Nothing here is lost.")
                                    .child(
                                        Label::new(words)
                                            .text_color(palette.muted)
                                            .selectable(true),
                                    ),
                            )
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_end()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(palette.muted)
                                    .child(match (blocked, verdict) {
                                        (None, Some(verdict)) => sentence(verdict, &what),
                                        (reason, _) => reason.unwrap_or_default().to_owned(),
                                    })
                                    .children(match what.loose {
                                        0 => None,
                                        1 => Some(
                                            "One has lost its line, and goes with the summary.",
                                        ),
                                        _ => Some("Those without a line go with the summary."),
                                    })
                                    .when(newer, |text| {
                                        text.child(
                                            "There are newer commits, which you haven't seen.",
                                        )
                                    }),
                            )
                            .children(
                                (blocked.is_none() && !sending)
                                    .then(|| keycaps("secondary-enter", cx))
                                    .flatten()
                                    .map(|caps| div().pb(px(3.)).child(caps)),
                            )
                            .child(
                                Button::new("finish-send")
                                    .debug_selector(move || format!("finish:send:{deed}"))
                                    .primary()
                                    .small()
                                    .loading(sending)
                                    .disabled(blocked.is_some() && !sending)
                                    .label(if sending { "Sending…" } else { deed })
                                    .on_click(cx.listener(|finish, _, _, cx| finish.send(cx))),
                            ),
                    ),
            );
        div().child(motion::rises(div().relative().child(panel), self.since))
    }
}

fn radio(chosen: bool, palette: &Palette) -> impl IntoElement + use<> {
    let color = if chosen {
        palette.accent
    } else {
        palette.muted.opacity(0.7)
    };
    div()
        .flex_none()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(color)
        .when(chosen, |ring| {
            ring.child(div().size(px(6.)).rounded_full().bg(color))
        })
}

/// What giving a verdict is called on a forge, and what it means.
pub fn words(verdict: Verdict, site: Option<Site>) -> (&'static str, &'static str) {
    match (verdict, site) {
        (Verdict::Approved, _) => ("Approve", "It can go in"),
        (Verdict::ApprovedWithSuggestions, _) => (
            "Approve with suggestions",
            "It can go in, and could be better",
        ),
        (Verdict::Commented, _) => ("Comment", "Without a verdict"),
        (Verdict::ChangesRequested, Some(Site::AzureDevOps)) => {
            ("Wait for the author", "It needs work first")
        }
        (Verdict::ChangesRequested, _) => ("Request changes", "It can't go in like this"),
        (Verdict::Rejected, _) => ("Reject", "It shouldn't go in at all"),
    }
}

/// What has been done once it was sent, before the pull request's number.
pub fn done(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Approved => "Approved",
        Verdict::ApprovedWithSuggestions => "Approved with suggestions:",
        Verdict::Commented => "Commented on",
        Verdict::ChangesRequested => "Asked for changes to",
        Verdict::Rejected => "Rejected",
    }
}

/// What a review consists of.
struct What {
    site: Option<Site>,
    author: String,
    /// The user is the author.
    mine: bool,
    summary: bool,
    drafts: usize,
    /// Those of the drafts that are on no line any more.
    loose: usize,
}

/// What will happen, in one sentence.
fn sentence(verdict: Verdict, what: &What) -> String {
    let on_lines = what.drafts - what.loose;
    let comments = match on_lines {
        0 => None,
        1 => Some("1 comment".to_owned()),
        n => Some(format!("{n} comments")),
    };
    let summary = (what.summary || what.loose > 0).then(|| "your summary".to_owned());
    let parts: Vec<String> = summary.into_iter().chain(comments).collect();
    let with = parts.join(" and ");
    let site = what.site.map_or("the web", Site::name);
    let who = &what.author;
    let does = match verdict {
        Verdict::Commented if what.mine => return format!("Puts {with} on {site}."),
        Verdict::Commented => return format!("Sends {who} {with} on {site}."),
        Verdict::Approved | Verdict::ApprovedWithSuggestions => {
            format!("Tells {who} on {site} that it can go in")
        }
        Verdict::ChangesRequested => format!("Asks {who} on {site} for changes"),
        Verdict::Rejected => format!("Tells {who} on {site} that it shouldn't go in"),
    };
    match with.is_empty() {
        true => format!("{does}."),
        false => format!("{does}, with {with}."),
    }
}

/// `src/retry.rs, lines 34 to 39`.
fn place(anchor: &Anchor) -> SharedString {
    let path = &anchor.path;
    match &anchor.lines {
        None => path.clone(),
        Some(lines) if lines.first == lines.last => format!("{path}, line {}", lines.first),
        Some(lines) => format!("{path}, lines {} to {}", lines.first, lines.last),
    }
    .into()
}
