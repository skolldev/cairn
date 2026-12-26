//! What a pull request says of itself: its description, what was said, and where it stands.
//!
//! Everything the user writes here is kept for its pull request until it is sent, in `kept.rs`, so
//! that looking at a file, at another pull request or at the graph loses none of it, and neither does
//! a restart. What they do shows
//! at once, as [`as_if`] works it out, and is taken back with the forge's words if it is refused.

mod description;
mod entries;
mod fields;
mod merge;
mod parts;
mod standing;
#[cfg(test)]
mod tests;
mod timeline;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_forge::{
    Change, Comment, Details, Event, Happened, Person, Problem, PullId, PullState, Reviewer, Stone,
};
use cairn_repo::{Intent, Oid, PullMode};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, IntoElement, ListAlignment,
    ListState, ParentElement, Pixels, Render, ScrollHandle, Styled, Subscription, Window, canvas,
    div, list, prelude::*, px,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{Sizable as _, v_flex};

use super::kept::Held;
use super::review::{Review, ReviewEvent};
use super::{Done, Pulls};
use crate::operations::Operations;
use crate::theme::ActivePalette;
use entries::{Entry, entries};
use fields::{BODY, COMPOSER, Editing, MESSAGE, REWORDING, Rewording, TITLE, said_by, words_of};
use merge::MergeForm;

/// From this width on, where it stands is beside what is said.
const WIDE: Pixels = px(780.);
/// How wide that is.
const ASIDE: Pixels = px(316.);
/// What is read is about 72 characters wide, and starts behind the line of the conversation.
const MEASURE: Pixels = px(600.);
/// Until when a switch of branches is taken for the one asked for here.
const LEAVES: Duration = Duration::from_secs(30);

pub struct Overview {
    review: Entity<Review>,
    operations: Operations,
    /// What gets the keyboard back from a form that closes.
    back: FocusHandle,
    pages: HashMap<PullId, Page>,
    /// How wide the last frame was.
    width: Rc<Cell<Option<Pixels>>>,
    /// Whether the user last wanted the branch gone with the merge.
    deletes_branch: bool,
    /// The branch to delete once HEAD is on the other, and since when.
    leaving: Option<Leaving>,
    _subscriptions: Vec<Subscription>,
}

struct Leaving {
    /// The tab can have another repository by then.
    clone: Option<PathBuf>,
    branch: String,
    target: String,
    since: Instant,
}

/// What the user has written and opened on one pull request's overview.
struct Page {
    /// What an earlier visit left in its fields is in them again.
    restored: bool,
    composer: Entity<TextareaState>,
    editing: Option<Editing>,
    /// The comment of the user's that is being changed.
    rewording: Option<Rewording>,
    /// The comment they were asked about before it goes.
    deleting: Option<String>,
    /// Whom to ask for a review.
    asking: Option<Entity<InputState>>,
    merge: MergeForm,
    /// Asked before the pull request is closed.
    closing: bool,
    /// The stone whose detail shows, once the user chose.
    stone: Option<Option<Stone>>,
    /// The folded lines they opened, by [`Entry::key`].
    unfolded: HashSet<String>,
    all_checks: bool,
    all_commits: bool,
    /// Why something wasn't done, to say beside it.
    problems: HashMap<Spot, Problem>,
    sending: Vec<Sending>,
    /// Counts what came to `sending` and went from it.
    sends: usize,
    /// When it went in, if that was here and just now.
    landed: Option<Instant>,
    /// What to draw, and what it was worked out from.
    drawn: Option<Drawn>,
    rows: Vec<Row>,
    list: ListState,
    /// The end of it comes into view with the next frame.
    to_end: bool,
    aside: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

/// A change on its way, whose result shows already.
struct Sending {
    change: Change,
    /// Once it is done: the details from before then, which don't have it yet.
    done: Option<Option<Arc<Details>>>,
}

struct Drawn {
    read: Arc<Details>,
    /// [`Page::sends`] at the time.
    sends: usize,
    /// The details as they will be.
    details: Arc<Details>,
    entries: Vec<Entry>,
}

/// The place on the page that a change belongs to, which says what went wrong with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Spot {
    Composer,
    Comment,
    Description,
    Reviewers,
    /// Open, closed or a draft.
    State,
    Merge,
}

impl Spot {
    /// `None` for what other views do.
    fn of(change: &Change) -> Option<Self> {
        Some(match change {
            Change::Comment(_) => Self::Composer,
            Change::EditComment { .. } | Change::DeleteComment { .. } => Self::Comment,
            Change::Edit { .. } => Self::Description,
            Change::AskForReview(_) => Self::Reviewers,
            Change::SetDraft(_) | Change::Close | Change::Reopen => Self::State,
            Change::Merge { .. } => Self::Merge,
            Change::Review { .. }
            | Change::CommentOn { .. }
            | Change::Reply { .. }
            | Change::Resolve { .. } => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Description,
    /// Where it stands, when there is no room beside.
    Standing,
    Entry(String),
    Composer,
}

impl Overview {
    pub fn new(
        review: Entity<Review>,
        operations: Operations,
        back: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pulls = review.read(cx).pulls.clone();
        let subscriptions = vec![
            cx.observe(&review, |view, _, cx| view.settle(cx)),
            cx.subscribe(&review, |view, _, event, cx| {
                if *event == ReviewEvent::Merged {
                    view.landed(cx);
                }
            }),
            cx.subscribe_in(&pulls, window, |view, _, done, window, cx| {
                view.done(done, window, cx);
            }),
            cx.observe_in(operations.repo(), window, |view, _, window, cx| {
                view.left_branch(window, cx);
                cx.notify();
            }),
        ];
        Self {
            review,
            operations,
            back,
            pages: HashMap::new(),
            width: Rc::default(),
            deletes_branch: false,
            leaving: None,
            _subscriptions: subscriptions,
        }
    }

    fn pulls<'a>(&self, cx: &'a App) -> &'a Pulls {
        self.review.read(cx).pulls.read(cx)
    }

    /// The page of the open pull request.
    fn page(&mut self, cx: &App) -> Option<&mut Page> {
        let id = self.review.read(cx).id()?;
        self.pages.get_mut(id)
    }

    /// What is shown: the open pull request, with what the user has just done to it.
    fn shown(&self, cx: &App) -> Option<(&Page, &Arc<Details>)> {
        let page = self.pages.get(self.review.read(cx).id()?)?;
        Some((page, &page.drawn.as_ref()?.details))
    }

    /// Does this to the open pull request, and shows it as done.
    fn send(&mut self, change: Change, cx: &mut Context<Self>) {
        let spot = Spot::of(&change);
        let Some(page) = self.page(cx) else {
            return;
        };
        if let Some(spot) = spot {
            page.problems.remove(&spot);
        }
        page.sending.push(Sending {
            change: change.clone(),
            done: None,
        });
        page.sends += 1;
        let held = Held {
            words: words_of(&change),
            ..Held::default()
        };
        self.review
            .update(cx, |review, cx| review.change(change, held, cx));
        cx.notify();
    }

    /// Whether something the user did there has no answer yet.
    fn is_busy(page: &Page, spot: Spot) -> bool {
        // That a merge was taken doesn't say that it is in: only the forge's next word does.
        let mut waiting =
            (page.sending.iter()).filter(|sending| sending.done.is_none() || spot == Spot::Merge);
        waiting.any(|sending| Spot::of(&sending.change) == Some(spot))
    }

    fn done(&mut self, done: &Done, window: &mut Window, cx: &mut Context<Self>) {
        let Done::Changed {
            pull,
            change,
            result,
            before,
            ..
        } = done
        else {
            return;
        };
        let Some(page) = self.pages.get_mut(pull) else {
            return;
        };
        let waits = |sending: &Sending| sending.done.is_none() && sending.change == *change;
        let Some(ix) = page.sending.iter().position(waits) else {
            return;
        };
        match result {
            Ok(()) => {
                page.sending[ix].done = Some(before.clone());
            }
            Err(problem) => {
                page.sending.remove(ix);
                page.sends += 1;
                if let Some(spot) = Spot::of(change) {
                    page.problems.insert(spot, problem.clone());
                }
                Self::give_back(page, pull, change, window, cx);
            }
        }
        cx.notify();
    }

    /// Closes the form that has the keyboard, if nothing in it would be lost.
    pub fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((page, details)) = self.shown(cx) else {
            return;
        };
        let has = |handle: FocusHandle| handle.is_focused(window);
        let unedited = page.editing.as_ref().is_some_and(|editing| {
            (has(editing.title.focus_handle(cx)) || has(editing.body.focus_handle(cx)))
                && *editing.title.read(cx).value() == details.pull.title
                && *editing.body.read(cx).value() == details.body
        });
        let same = page.rewording.as_ref().filter(|rewording| {
            let said = details.timeline.iter().find_map(|event| match &event.what {
                Happened::Commented(own) if own.id == rewording.comment => Some(&own.body),
                _ => None,
            });
            has(rewording.field.focus_handle(cx))
                && said.is_some_and(|said| *rewording.field.read(cx).value() == *said)
        });
        let same = same.map(|rewording| format!("{REWORDING}{}", rewording.comment));
        if let Some(page) = self.page(cx) {
            page.editing.take_if(|_| unedited);
            page.rewording.take_if(|_| same.is_some());
        }
        if unedited {
            self.forget_edit(cx);
        }
        if let Some(field) = same {
            self.keep(&field, "", cx);
        }
        cx.notify();
    }

    /// Something was read: what it has already need not be made up any more.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let merges = |page: &Page| {
            let mut changes = page.sending.iter().map(|sending| &sending.change);
            changes.any(|change| matches!(change, Change::Merge { .. }))
        };
        for (id, page) in &mut self.pages {
            if page.sending.is_empty() {
                continue;
            }
            let merged = merges(page);
            let now = self.review.read(cx).pulls.read(cx).details(id);
            let now = now.and_then(|own| own.details.as_ref());
            let before = page.sending.len();
            page.sending.retain(|sending| match &sending.done {
                None => true,
                Some(before) => match (before, now) {
                    (Some(before), Some(now)) => Arc::ptr_eq(before, now),
                    (None, Some(_)) => false,
                    (_, None) => true,
                },
            });
            page.sends += before - page.sending.len();
            if merged && !merges(page) {
                page.merge.open = false;
            }
        }
        cx.notify();
    }

    /// It went in.
    fn landed(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if let Some(page) = self.page(cx) {
            page.landed = Some(now);
        }
        self.keep(MESSAGE, "", cx);
        cx.notify();
    }

    /// Switches to `target`, brings it up to date, and asks whether `branch` may go.
    fn leave_branch(
        &mut self,
        branch: String,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.operations.repo().read(cx).branch().map(str::to_owned);
        if current.as_deref() != Some(&branch) {
            self.operations.delete_branch(&branch, window, cx);
            return;
        }
        self.operations.switch(&target, window, cx);
        self.leaving = Some(Leaving {
            clone: self.clone_here(cx),
            branch,
            target,
            since: cx.background_executor().now(),
        });
    }

    fn clone_here(&self, cx: &App) -> Option<PathBuf> {
        let workdir = self.operations.repo().read(cx).workdir();
        workdir.map(ToOwned::to_owned)
    }

    fn left_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Leaving {
            clone,
            target,
            since,
            ..
        }) = &self.leaving
        else {
            return;
        };
        let late =
            cx.background_executor().now() - *since > LEAVES || *clone != self.clone_here(cx);
        let there = self.operations.repo().read(cx).branch() == Some(target);
        if (late || there)
            && let Some(Leaving { branch, .. }) = self.leaving.take()
            && !late
        {
            let operations = self.operations.clone();
            let tracks = (operations.repo().read(cx).head_entry())
                .and_then(|head| head.upstream.as_ref())
                .is_some_and(|upstream| upstream.target.is_some());
            // git deletes without a word what the branch HEAD is on has.
            if tracks {
                operations.send(Intent::Pull(PullMode::FastForwardOnly));
            }
            window.defer(cx, move |window, cx| {
                operations.delete_branch(&branch, window, cx)
            });
        }
    }

    /// Makes the page of the open pull request ready to be drawn.
    fn prepare(&mut self, wide: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.review.read(cx).id().cloned() else {
            return;
        };
        if !self.pages.contains_key(&id) {
            let page = Page::new(window, cx);
            self.pages.insert(id.clone(), page);
        }
        let read = (self.pulls(cx).details(&id)).and_then(|own| own.details.clone());
        let kept = self.review.read(cx).is_kept_read(cx);
        let Some(page) = self.pages.get_mut(&id) else {
            return;
        };
        let current = |drawn: &Drawn, read: &Arc<Details>| {
            Arc::ptr_eq(&drawn.read, read) && drawn.sends == page.sends
        };
        if let Some(read) = read
            && !page
                .drawn
                .as_ref()
                .is_some_and(|drawn| current(drawn, &read))
        {
            let details = match page.sending.is_empty() {
                true => read.clone(),
                false => {
                    let changes = page.sending.iter().map(|sending| &sending.change);
                    Arc::new(as_if(&read, changes))
                }
            };
            page.drawn = Some(Drawn {
                sends: page.sends,
                entries: entries(&details.timeline, &details.threads),
                details,
                read,
            });
            page.list.remeasure();
            page.look_at_merge();
        }
        if let Some(drawn) = page.drawn.as_ref().filter(|_| kept && !page.restored) {
            let details = drawn.details.clone();
            page.restored = true;
            page.restore(&id, &details, window, cx);
        }
        page.arrange(wide, cx);
        if std::mem::take(&mut page.to_end) {
            page.list.scroll_to_end();
        }
    }

    fn row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = |page: &Page| Some((page.rows.get(ix)?.clone(), ix + 1 == page.rows.len()));
        let shown = self.shown(cx);
        let Some(((row, last), details)) =
            shown.and_then(|(page, details)| Some((row(page)?, details.clone())))
        else {
            return div().into_any_element();
        };
        let content = match row {
            Row::Description => self.description(&details, window, cx),
            Row::Standing => {
                let palette = cx.palette().clone();
                let card = v_flex()
                    .debug_selector(|| "pull:standing".to_owned())
                    .relative()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.panel)
                    .child(self.standing(&details, window, cx))
                    .child(self.merging(&details, window, cx));
                timeline::over_line(card, &palette).into_any_element()
            }
            Row::Entry(key) => self.entry(&key, window, cx),
            Row::Composer => self.composer(&details, window, cx),
        };
        div()
            .px(px(32.))
            .when(ix == 0, |row| row.pt(px(24.)))
            .when(last, |row| row.pb(px(40.)))
            .child(
                div()
                    .w_full()
                    .max_w(MEASURE + parts::GUTTER)
                    .mx_auto()
                    .child(content),
            )
            .into_any_element()
    }

    /// While there are no details to show, or none can be had.
    fn without_details(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let own = (self.review.read(cx).id()).and_then(|id| self.pulls(cx).details(id));
        let problem = own.and_then(|own| own.problem.clone());
        let page = v_flex().size_full().p(px(32.)).items_center().gap(px(12.));
        let Some(problem) = problem else {
            return page
                .child(
                    div()
                        .text_color(palette.muted)
                        .child("Reading the pull request…"),
                )
                .into_any_element();
        };
        page.debug_selector(|| "pull:problem".to_owned())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Couldn't read this pull request"),
            )
            .child(
                div()
                    .max_w(px(440.))
                    .text_center()
                    .text_color(palette.muted)
                    .child(problem.to_string()),
            )
            .child(
                Button::new("pull-again")
                    .debug_selector(|| "pull:again".to_owned())
                    .small()
                    .label("Try again")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.review.update(cx, |review, cx| review.try_again(cx));
                    })),
            )
            .into_any_element()
    }
}

/// A field for a few lines, or many.
fn field(
    text: &str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Overview>,
) -> Entity<TextareaState> {
    cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(3, 18)
            .placeholder(placeholder)
            .default_value(text.to_owned())
    })
}

impl Page {
    fn new(window: &mut Window, cx: &mut Context<Overview>) -> Self {
        let composer = field(
            "",
            "Say something about this pull request, in Markdown",
            window,
            cx,
        );
        let merge = MergeForm::new(window, cx);
        // What a button does, and whether it can, follows what is written.
        let subscriptions =
            [(&composer, COMPOSER), (&merge.message, MESSAGE)].map(|(field, at)| {
                cx.subscribe(field, move |view, field, event, cx| {
                    if let InputEvent::Change = event {
                        let text = field.read(cx).value().to_string();
                        view.keep(at, &text, cx);
                        cx.notify();
                    }
                })
            });
        Self {
            restored: false,
            composer,
            editing: None,
            rewording: None,
            deleting: None,
            asking: None,
            merge,
            closing: false,
            stone: None,
            unfolded: HashSet::new(),
            all_checks: false,
            all_commits: false,
            problems: HashMap::new(),
            sending: Vec::new(),
            sends: 0,
            landed: None,
            drawn: None,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(600.)),
            to_end: false,
            aside: ScrollHandle::new(),
            _subscriptions: subscriptions.into(),
        }
    }

    /// A merge that is about to be confirmed is of the commits it was opened for. Of others the user
    /// has to say so anew.
    fn look_at_merge(&mut self) {
        let Some(drawn) = &self.drawn else {
            return;
        };
        let pull = &drawn.details.pull;
        let same = |of: &(Oid, String)| (&of.0, &of.1) == (&pull.source.oid, &pull.target.name);
        if self.merge.open
            && !self.merge.of.as_ref().is_some_and(same)
            && pull.state == PullState::Open
            && !Overview::is_busy(self, Spot::Merge)
        {
            self.merge.open = false;
            let changed = "look at what is new before you merge it".to_owned();
            (self.problems).insert(Spot::Merge, Problem::Conflict(Some(changed)));
        }
    }

    /// Lists the rows there are now, and leaves alone those that were there before.
    fn arrange(&mut self, wide: bool, cx: &App) {
        let entries = self.drawn.iter().flat_map(|drawn| &drawn.entries);
        let rows: Vec<Row> = std::iter::once(Row::Description)
            .chain((!wide).then_some(Row::Standing))
            .chain(entries.map(|entry| Row::Entry(entry.key())))
            .chain([Row::Composer])
            .collect();
        if rows == self.rows {
            return;
        }
        let same = |(a, b): &(&Row, &Row)| a == b;
        let before = self.rows.iter().zip(&rows).take_while(same).count();
        let most = self.rows.len().min(rows.len()) - before;
        let after = (self.rows.iter().rev().zip(rows.iter().rev()))
            .take(most)
            .take_while(same)
            .count();
        // The list goes on drawing what has the keyboard, wherever it is scrolled to.
        let composer = self.composer.focus_handle(cx);
        let handles: Vec<_> = (rows[before..rows.len() - after].iter())
            .map(|row| (*row == Row::Composer).then(|| composer.clone()))
            .collect();
        self.list
            .splice_focusable(before..self.rows.len() - after, handles);
        self.rows = rows;
    }
}

/// Who the user is on this forge, as far as the pull request says.
fn me(details: &Details) -> Person {
    if details.pull.mine {
        return details.pull.author.clone();
    }
    let said = details
        .timeline
        .iter()
        .filter_map(|event| match &event.what {
            Happened::Commented(comment) => Some(comment),
            _ => None,
        });
    let on_lines = details.threads.iter().flat_map(|thread| &thread.comments);
    let mine = said.chain(on_lines).find(|comment| comment.mine);
    mine.map_or_else(
        || Person {
            id: String::new(),
            name: "You".to_owned(),
            team: false,
            you: true,
        },
        |comment| comment.author.clone(),
    )
}

/// The id of a comment that no forge has yet starts with this.
const UNSENT: &str = "sending:";

/// The details as they will be once these changes are through. A merge isn't made up: that it is in
/// has to be true.
fn as_if<'c>(read: &Details, changes: impl Iterator<Item = &'c Change>) -> Details {
    let mut details = read.clone();
    let me = me(read);
    let now = crate::when::now();
    for (ix, change) in changes.enumerate() {
        let mut said = details
            .timeline
            .iter_mut()
            .filter_map(|event| match &mut event.what {
                Happened::Commented(comment) => Some(comment),
                _ => None,
            });
        match change {
            Change::Comment(body) => {
                let what = Happened::Commented(Comment {
                    id: format!("{UNSENT}{ix}"),
                    author: me.clone(),
                    body: body.clone(),
                    when: now,
                    edited: false,
                    mine: true,
                });
                details.timeline.push(Event {
                    when: now,
                    who: me.clone(),
                    what,
                });
            }
            Change::EditComment { comment, body } => {
                if let Some(own) = said.find(|own| own.id == *comment) {
                    own.body.clone_from(body);
                }
            }
            Change::DeleteComment { comment } => details.timeline.retain(
                |event| !matches!(&event.what, Happened::Commented(own) if own.id == *comment),
            ),
            Change::Edit { title, body } => {
                details.pull.title.clone_from(title);
                details.body.clone_from(body);
            }
            Change::SetDraft(draft) => details.pull.draft = *draft,
            Change::AskForReview(people) => {
                for person in people {
                    let reviewers = &mut details.pull.reviewers;
                    match reviewers.iter_mut().find(|r| r.person.id == person.id) {
                        Some(reviewer) => reviewer.verdict = None,
                        None => reviewers.push(Reviewer {
                            person: person.clone(),
                            verdict: None,
                            required: false,
                        }),
                    }
                }
            }
            Change::Close => details.pull.state = PullState::Closed,
            Change::Reopen => details.pull.state = PullState::Open,
            _ => {}
        }
    }
    details
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        // The first frame can only guess what the file list beside this leaves.
        let width = (self.width.get()).unwrap_or(window.viewport_size().width - px(280.));
        let wide = width >= WIDE;
        self.prepare(wide, window, cx);
        let seen = self.width.clone();
        let this = cx.entity_id();
        let page = div()
            .debug_selector(|| "pull:overview".to_owned())
            .relative()
            .size_full()
            .flex()
            .bg(palette.background)
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let width = Some(bounds.size.width);
                        let before = seen.replace(width);
                        if before.map(|width| width >= WIDE) != Some(bounds.size.width >= WIDE) {
                            cx.defer(move |cx| cx.notify(this));
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let Some((shown, details)) = self.shown(cx) else {
            return page.child(self.without_details(cx));
        };
        let (details, state, aside) = (details.clone(), shown.list.clone(), shown.aside.clone());
        let rows = list(
            state.clone(),
            cx.processor(|view, ix, window, cx| view.row(ix, window, cx)),
        )
        .size_full();
        page.child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(rows)
                .vertical_scrollbar(&state),
        )
        .when(wide, |page| {
            page.child(
                v_flex()
                    .debug_selector(|| "pull:standing".to_owned())
                    .flex_none()
                    .w(ASIDE)
                    .h_full()
                    .border_l_1()
                    .border_color(palette.border)
                    .bg(palette.panel)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .child(
                                div()
                                    .id("pull-aside")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&aside)
                                    .child(self.standing(&details, window, cx)),
                            )
                            .vertical_scrollbar(&aside),
                    )
                    .child(
                        div()
                            .flex_none()
                            .border_t_1()
                            .border_color(palette.border)
                            .child(self.merging(&details, window, cx)),
                    ),
            )
        })
    }
}
