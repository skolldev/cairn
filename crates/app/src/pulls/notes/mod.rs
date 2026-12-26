//! The threads and drafts on the lines of the open file, for the diff to put below them.
//!
//! [`Notes`] knows what there is to say of a file and what the user is writing, and draws each as a
//! card. Where the lines are is the diff's to know: see `diff_view/notes.rs`, which asks for the
//! cards by their [`Key`].
//!
//! What the user wrote is never lost: every letter of it is kept with the review (`kept.rs`), by the
//! field it is in. So leaving a field keeps its text at its place, and so does a forge that refuses
//! it.

mod card;
mod composer;
mod strip;
mod suggestion;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cairn_forge::{
    Anchor, Change, Comment, Details, Draft, LineSide, Lines, PullId, Thread, Ticket,
};
use cairn_repo::{Compared, DiffRequest, DiffSource};
use gpui::{App, Context, Entity, FocusHandle, SharedString, Subscription, Window};

use super::Done;
use super::kept::{Held, Words, Written};
use super::review::{Review, ReviewEvent, anchor_of, field_of};
use composer::Writing;

/// One card, whatever becomes of what is in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Thread(String),
    /// By its place in [`Review::drafts`].
    Draft(usize),
    /// A comment being written on these lines, left unfinished there, or on its way.
    New(Lines),
    /// The draft that was just taken away, which can still come back.
    Removed(Lines),
}

/// A card and the lines it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub key: Key,
    pub lines: Lines,
}

/// Where the user is to be taken once the diff can.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// This card is to be in view, with its lines.
    Card(Key),
    /// So is this one, which the user is writing in: as little as possible moves.
    Field(Key),
    Lines(Lines),
}

/// What a field writes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum What {
    New(Anchor),
    Reply(String),
    /// One of the user's own comments: its thread, and its id.
    Comment(String, String),
    Draft(usize),
}

impl What {
    /// What its text is kept by. A draft is kept as itself.
    fn field(&self) -> Option<String> {
        match self {
            What::New(anchor) => Some(field_of(anchor)),
            What::Reply(thread) => Some(format!("reply {thread}")),
            What::Comment(thread, comment) => Some(format!("edit {comment} {thread}")),
            What::Draft(_) => None,
        }
    }
}

/// Text the user left before it was sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Left {
    text: String,
    /// Why it didn't go, if it was sent.
    problem: Option<SharedString>,
}

/// Something on its way to the forge. It shows as done meanwhile, and until the forge's own word of
/// it is there.
struct Sent {
    ticket: Ticket,
    pull: PullId,
    change: Change,
    /// What was known when the forge took it.
    taken: Option<Option<Arc<Details>>>,
    /// The thread to resolve once it is there, and not before: a reply that is refused would be
    /// missed in one that is folded away.
    resolves: Option<String>,
}

pub struct Notes {
    review: Entity<Review>,
    /// The open file, if it is one of the review's.
    file: Option<File>,
    writing: Option<Writing>,
    /// A field that is to be opened with the next frame, with what is in it by then.
    again: Option<What>,
    /// Why what is in a field didn't go.
    refusals: HashMap<(PullId, What), SharedString>,
    sent: Vec<Sent>,
    /// Resolved threads that are unfolded.
    opened: HashSet<String>,
    /// The comment that is asked about before it is deleted.
    deleting: Option<String>,
    /// With its place among the others.
    removed: Option<(usize, (Draft, Written))>,
    /// Why a thread couldn't be resolved, or a comment deleted.
    problems: HashMap<String, SharedString>,
    /// The card the keyboard is on.
    current: Option<Key>,
    /// The text of the lines cards are about, as far as the diff has them.
    text: HashMap<Lines, Arc<Vec<String>>>,
    /// The cards the diff has no line for.
    elsewhere: Vec<Key>,
    /// Whether what is on no line is shown above the diff.
    unfolded: bool,
    wanted: Option<Wanted>,
    /// What gets the keyboard back from a field.
    back: Option<FocusHandle>,
    /// What the cards were last made of.
    seen: Option<Seen>,
    _subscriptions: Vec<Subscription>,
}

struct File {
    path: String,
    /// It shows what came since the last look, whose older side isn't the pull request's.
    since: bool,
}

/// The parts of the review the cards show.
#[derive(Clone)]
struct Seen {
    id: Option<PullId>,
    details: Option<Arc<Details>>,
    drafts: Vec<Draft>,
    compared: Option<Arc<Compared>>,
}

impl Seen {
    fn is(&self, other: &Self) -> bool {
        fn same<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        self.id == other.id
            && self.drafts == other.drafts
            && same(&self.details, &other.details)
            && same(&self.compared, &other.compared)
    }
}

impl Notes {
    pub fn new(review: Entity<Review>, cx: &mut Context<Self>) -> Self {
        let pulls = review.read(cx).pulls.clone();
        let subscriptions = vec![
            cx.observe(&review, |notes, _, cx| notes.review_changed(cx)),
            cx.subscribe(&review, |notes, _, event, cx| match event {
                ReviewEvent::GoTo(anchor) => notes.go_to(anchor, cx),
                ReviewEvent::Moved { from, to } => notes.moved(from, to, cx),
                _ => {}
            }),
            cx.subscribe(&pulls, |notes, _, done, cx| notes.done(done, cx)),
        ];
        Self {
            review,
            file: None,
            writing: None,
            again: None,
            refusals: HashMap::new(),
            sent: Vec::new(),
            opened: HashSet::new(),
            deleting: None,
            removed: None,
            problems: HashMap::new(),
            current: None,
            text: HashMap::new(),
            elsewhere: Vec::new(),
            unfolded: false,
            wanted: None,
            back: None,
            seen: None,
            _subscriptions: subscriptions,
        }
    }

    /// `focus` gets the keyboard back from a field.
    pub fn give_back_to(&mut self, focus: FocusHandle) {
        self.back = Some(focus);
    }

    /// The pull requests are read again every so often, and nearly always say the same.
    fn review_changed(&mut self, cx: &mut Context<Self>) {
        let review = self.review.read(cx);
        let now = Seen {
            id: review.id().cloned(),
            details: review.details(cx).cloned(),
            drafts: review.drafts().to_vec(),
            compared: review.compared().cloned(),
        };
        if self.seen.as_ref().is_some_and(|seen| seen.is(&now)) {
            return;
        }
        let another = self.seen.as_ref().and_then(|seen| seen.id.as_ref()) != now.id.as_ref();
        if another {
            self.put_down(cx);
            self.current = None;
            self.removed = None;
            self.deleting = None;
            self.wanted = None;
            self.unfolded = false;
        }
        // The forge's own word of what was sent is there.
        self.sent.retain(|sent| match &sent.taken {
            Some(then) if now.id.as_ref() == Some(&sent.pull) => match (then, &now.details) {
                (Some(then), Some(now)) => Arc::ptr_eq(then, now),
                (then, now) => then.is_none() && now.is_none(),
            },
            Some(_) => false,
            None => true,
        });
        self.follow_draft(&now.drafts);
        self.seen = Some(now);
        cx.notify();
    }

    /// Says which file is open. Returns whether it is one of the review's.
    pub fn follow(&mut self, request: Option<&DiffRequest>, cx: &mut Context<Self>) -> bool {
        let review = self.review.read(cx);
        let file = request.and_then(|request| {
            let DiffSource::Between { from, to } = &request.source else {
                return None;
            };
            review.id()?;
            let is =
                |compared: &Arc<Compared>| compared.base == *from && compared.comparison.to == *to;
            let since = !review.everything().is_some_and(is);
            if since && !review.since().is_some_and(is) {
                return None;
            }
            let path = request.path.to_string();
            Some(File { path, since })
        });
        let path = |file: &Option<File>| file.as_ref().map(|file| file.path.clone());
        if path(&file) != path(&self.file) {
            self.text.clear();
            self.elsewhere.clear();
            self.current = None;
            self.removed = None;
            self.deleting = None;
            self.unfolded = false;
            self.wanted = None;
            // What is written on another file stays there, unfinished.
            self.put_down(cx);
        }
        self.file = file;
        self.file.is_some()
    }

    /// Whether comments can be on this side of what is compared.
    pub fn takes(&self, side: LineSide) -> bool {
        let file = self.file.as_ref();
        file.is_some_and(|file| side == LineSide::New || !file.since)
    }

    fn details<'a>(&self, cx: &'a App) -> Option<&'a Arc<Details>> {
        self.review.read(cx).details(cx)
    }

    fn thread<'a>(&self, id: &str, cx: &'a App) -> Option<&'a Thread> {
        let threads = &self.details(cx)?.threads;
        threads.iter().find(|thread| thread.id == id)
    }

    fn id(&self, cx: &App) -> Option<PullId> {
        self.review.read(cx).id().cloned()
    }

    /// Where the user began a comment and neither added nor sent it, in any file of the open pull
    /// request.
    pub fn left_behind(&self, cx: &App) -> Vec<Anchor> {
        let words = self.review.read(cx).all_words();
        let mut anchors: Vec<Anchor> = words.filter_map(|(field, _)| anchor_of(field)).collect();
        let line = |anchor: &Anchor| anchor.lines.as_ref().map(|lines| lines.first);
        anchors.sort_by(|a, b| (&a.path, line(a)).cmp(&(&b.path, line(b))));
        anchors
    }

    /// The cards of the open file that are on lines, in the order they go below one.
    pub fn on_lines(&self, cx: &App) -> Vec<Note> {
        let Some(file) = &self.file else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        let mut add = |anchor: &Anchor, key: fn(&Lines) -> Key, own: Option<Key>| {
            if let Some(lines) = anchor.lines.as_ref().filter(|_| anchor.path == file.path) {
                let key = own.unwrap_or_else(|| key(lines));
                let note = Note {
                    key,
                    lines: lines.clone(),
                };
                if self.takes(lines.side) && !notes.contains(&note) {
                    notes.push(note);
                }
            }
        };
        let threads = self.details(cx).map_or(&[][..], |details| &details.threads);
        for thread in threads.iter().filter(|thread| !thread.outdated) {
            let key = Key::Thread(thread.id.clone());
            add(&thread.anchor, |_| unreachable!(), Some(key));
        }
        let review = self.review.read(cx);
        for (ix, draft) in review.drafts().iter().enumerate() {
            // What it was about isn't there any more: another line has the number.
            if review.is_placed(ix) {
                add(&draft.anchor, |_| unreachable!(), Some(Key::Draft(ix)));
            }
        }
        let new = |lines: &Lines| Key::New(lines.clone());
        for sent in &self.sent {
            if let Change::CommentOn { draft, .. } = &sent.change
                && self.id(cx).as_ref() == Some(&sent.pull)
            {
                add(&draft.anchor, new, None);
            }
        }
        for (field, words) in review.all_words() {
            if let Some(anchor) = anchor_of(field)
                && review.is_there(&anchor, &words.written)
            {
                add(&anchor, new, None);
            }
        }
        if let Some(Writing {
            what: What::New(anchor),
            ..
        }) = &self.writing
            && !self.is_astray(anchor, cx)
        {
            add(anchor, new, None);
        }
        if let Some((_, (draft, _))) = &self.removed {
            add(&draft.anchor, |lines| Key::Removed(lines.clone()), None);
        }
        notes
    }

    /// Whether a comment that isn't finished was begun on lines that are gone since.
    fn is_astray(&self, anchor: &Anchor, cx: &App) -> bool {
        let review = self.review.read(cx);
        let words = review.words(&field_of(anchor));
        words.is_some_and(|words| !review.is_there(anchor, &words.written))
    }

    /// The user's own cards of the open file whose lines are gone.
    fn astray(&self, cx: &App) -> Vec<Key> {
        let Some(file) = &self.file else {
            return Vec::new();
        };
        let review = self.review.read(cx);
        let drafts = (review.drafts().iter().enumerate())
            .filter(|(ix, draft)| draft.anchor.path == file.path && !review.is_placed(*ix))
            .map(|(ix, _)| Key::Draft(ix));
        let begun = (review.all_words())
            .filter_map(|(field, _)| anchor_of(field))
            .filter(|anchor| anchor.path == file.path && self.is_astray(anchor, cx))
            .filter_map(|anchor| anchor.lines.map(Key::New));
        drafts.chain(begun).collect()
    }

    /// What the diff found of the cards: the text of their lines, and which have none in it.
    pub fn found(&mut self, text: HashMap<Lines, Arc<Vec<String>>>, elsewhere: Vec<Key>) {
        self.text = text;
        self.elsewhere = elsewhere;
        // It is on no line, so it can only be seen above them.
        if let Some(Wanted::Card(key)) = &self.wanted
            && self.elsewhere.contains(key)
        {
            self.unfolded = true;
            self.wanted = None;
        }
    }

    pub fn wanted(&self) -> Option<&Wanted> {
        self.wanted.as_ref()
    }

    /// The user is there.
    pub fn arrived(&mut self) {
        self.wanted = None;
    }

    /// The lines that what the user is at is about, for the diff to mark.
    pub fn marked<'a>(&'a self, cx: &'a App) -> Option<&'a Lines> {
        let own = match self.writing.as_ref().map(|writing| &writing.what) {
            Some(What::New(anchor)) => return anchor.lines.as_ref(),
            Some(What::Draft(ix)) => Some(Key::Draft(*ix)),
            Some(What::Reply(thread) | What::Comment(thread, _)) => {
                Some(Key::Thread(thread.clone()))
            }
            None => self.current.clone(),
        };
        match own? {
            Key::Thread(id) => {
                let thread = self.thread(&id, cx).filter(|thread| !thread.outdated)?;
                thread.anchor.lines.as_ref()
            }
            Key::Draft(ix) => self.review.read(cx).drafts().get(ix)?.anchor.lines.as_ref(),
            Key::New(_) | Key::Removed(_) => None,
        }
    }

    pub fn current(&self) -> Option<&Key> {
        self.current.as_ref()
    }

    pub fn set_current(&mut self, key: Option<Key>, cx: &mut Context<Self>) {
        if self.current != key {
            self.current = key;
            cx.notify();
        }
    }

    /// The card the user is writing in, which is drawn wherever it is: a field that isn't would
    /// lose the keyboard.
    pub fn field(&self) -> Option<Key> {
        match &self.writing.as_ref()?.what {
            What::New(anchor) => anchor.lines.clone().map(Key::New),
            What::Draft(ix) => Some(Key::Draft(*ix)),
            What::Reply(thread) | What::Comment(thread, _) => Some(Key::Thread(thread.clone())),
        }
    }

    /// Whether there is still something to do about a card, so that a key stops at it.
    pub fn is_open(&self, key: &Key, cx: &App) -> bool {
        match key {
            Key::Thread(id) => !self.is_resolved(id, cx),
            Key::Draft(_) | Key::New(_) => true,
            Key::Removed(_) => false,
        }
    }

    /// Whether a thread is resolved, or about to be.
    fn is_resolved(&self, id: &str, cx: &App) -> bool {
        let asked = self.sent.iter().rev().find_map(|sent| match &sent.change {
            Change::Resolve { thread, resolved } if thread == id => Some(*resolved),
            _ => None,
        });
        asked.unwrap_or_else(|| self.thread(id, cx).is_some_and(|thread| thread.resolved))
    }

    fn may_resolve(&self, cx: &App) -> bool {
        self.details(cx)
            .is_some_and(|details| details.permissions.resolve)
    }

    /// The user went to this place from somewhere else.
    fn go_to(&mut self, anchor: &Anchor, cx: &mut Context<Self>) {
        let threads = self.details(cx).map_or(&[][..], |details| &details.threads);
        let here = |thread: &&Thread| thread.anchor == *anchor;
        let there =
            (threads.iter().filter(here)).min_by_key(|thread| (thread.outdated, thread.resolved));
        let there = there.map(|thread| (thread.id.clone(), thread.outdated));
        // What the last file's cards had is gone by the time this one's diff is there.
        let path = self.file.as_ref().map(|file| &file.path);
        if path != Some(&anchor.path) {
            self.file = Some(File {
                path: anchor.path.clone(),
                since: false,
            });
            self.text.clear();
            self.elsewhere.clear();
        }
        self.wanted = match (there, &anchor.lines) {
            (Some((id, outdated)), lines) => {
                self.opened.insert(id.clone());
                self.current = Some(Key::Thread(id.clone()));
                if outdated || lines.is_none() {
                    self.unfolded = true;
                    None
                } else {
                    Some(Wanted::Card(Key::Thread(id)))
                }
            }
            (None, Some(lines)) => Some(Wanted::Lines(lines.clone())),
            (None, None) => None,
        };
        cx.notify();
    }

    // What the user does.

    /// Sends a change, which shows as done until the forge has its own word of it.
    fn send(&mut self, change: Change, cx: &mut Context<Self>) {
        self.send_from(None, change, cx);
    }

    /// The same with what was written in this field.
    fn send_from(
        &mut self,
        field: Option<(String, Words)>,
        change: Change,
        cx: &mut Context<Self>,
    ) {
        if let Some(pull) = self.id(cx) {
            self.send_to(pull, field, change, cx);
        }
    }

    fn send_to(
        &mut self,
        pull: PullId,
        field: Option<(String, Words)>,
        change: Change,
        cx: &mut Context<Self>,
    ) {
        let pulls = self.review.read(cx).pulls.clone();
        let held = Held {
            words: field.into_iter().collect(),
            ..Held::default()
        };
        let ticket = pulls.update(cx, |pulls, cx| {
            pulls.change(&pull, change.clone(), held, cx)
        });
        self.sent.push(Sent {
            ticket,
            pull,
            change,
            taken: None,
            resolves: None,
        });
        cx.notify();
    }

    fn done(&mut self, done: &Done, cx: &mut Context<Self>) {
        let Done::Changed {
            ticket,
            result,
            before,
            ..
        } = done
        else {
            return;
        };
        let Some(at) = self.sent.iter().position(|sent| sent.ticket == *ticket) else {
            return;
        };
        match result {
            Ok(()) => {
                let sent = &mut self.sent[at];
                sent.taken = Some(before.clone());
                if let Some(thread) = sent.resolves.take() {
                    let pull = sent.pull.clone();
                    self.opened.remove(&thread);
                    let resolved = true;
                    self.send_to(pull, None, Change::Resolve { thread, resolved }, cx);
                }
            }
            Err(problem) => {
                let sent = self.sent.remove(at);
                self.refused(sent, problem.to_string().into(), cx);
            }
        }
        cx.notify();
    }

    /// Says why the forge didn't take something. Its words are back in their field by now.
    fn refused(&mut self, sent: Sent, problem: SharedString, cx: &mut Context<Self>) {
        let what = match sent.change {
            Change::CommentOn { draft, .. } => What::New(draft.anchor),
            Change::Reply { thread, .. } => What::Reply(thread),
            Change::EditComment { comment, .. } => {
                // Only its thread's card can show it.
                let threads = self.seen.as_ref().and_then(|seen| seen.details.as_ref());
                let threads = threads.map_or(&[][..], |details| &details.threads);
                let has = |thread: &&Thread| thread.comments.iter().any(|own| own.id == comment);
                let Some(thread) = threads.iter().find(has) else {
                    return;
                };
                What::Comment(thread.id.clone(), comment)
            }
            Change::Resolve { thread, .. } => {
                self.problems.insert(thread, problem);
                return;
            }
            Change::DeleteComment { comment } => {
                self.problems.insert(comment, problem);
                return;
            }
            _ => return,
        };
        // Another is being written there. What is back is in front of it, and the field shows both.
        if self.writing.as_ref().is_some_and(|own| own.what == what)
            && self.id(cx).as_ref() == Some(&sent.pull)
        {
            self.writing = None;
            self.again = Some(what.clone());
        }
        self.refusals.insert((sent.pull, what), problem);
    }

    /// The lines of a comment that is being written are elsewhere after a push.
    fn moved(&mut self, from: &Anchor, to: &Anchor, cx: &mut Context<Self>) {
        let (from, to) = (What::New(from.clone()), What::New(to.clone()));
        if let Some(writing) = self.writing.as_mut().filter(|own| own.what == from) {
            writing.what = to.clone();
            writing.focus = true;
            self.wanted = self.field().map(Wanted::Field);
        }
        if let Some(id) = self.id(cx)
            && let Some(problem) = self.refusals.remove(&(id.clone(), from))
        {
            self.refusals.insert((id, to), problem);
        }
        cx.notify();
    }

    pub fn resolve(&mut self, id: &str, resolved: bool, cx: &mut Context<Self>) {
        if !self.may_resolve(cx) {
            return;
        }
        self.problems.remove(id);
        if resolved {
            self.opened.remove(id);
        }
        let thread = id.to_owned();
        self.send(Change::Resolve { thread, resolved }, cx);
    }

    /// Resolves the thread of a card, or opens it again.
    pub fn toggle_resolved(&mut self, key: &Key, cx: &mut Context<Self>) {
        if let Key::Thread(id) = key {
            let resolved = self.is_resolved(id, cx);
            self.resolve(&id.clone(), !resolved, cx);
        }
    }

    /// What Enter does on a card: answers a thread, and changes a draft.
    pub fn answer(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let what = match key {
            Key::Thread(id) => {
                self.opened.insert(id.clone());
                What::Reply(id.clone())
            }
            Key::Draft(ix) => What::Draft(*ix),
            Key::New(lines) => {
                self.write(lines.clone(), window, cx);
                return;
            }
            Key::Removed(_) => {
                self.put_back(cx);
                return;
            }
        };
        self.start(what, window, cx);
    }

    fn delete_comment(&mut self, comment: &Comment, cx: &mut Context<Self>) {
        self.deleting = None;
        self.problems.remove(&comment.id);
        let comment = comment.id.clone();
        self.send(Change::DeleteComment { comment }, cx);
    }

    fn remove_draft(&mut self, ix: usize, cx: &mut Context<Self>) {
        let taken = (self.review).update(cx, |review, cx| review.take_draft(ix, cx));
        if let Some(taken) = taken {
            self.removed = Some((ix, taken));
            self.current = None;
            cx.notify();
        }
    }

    /// The draft that was taken away is a draft again.
    fn put_back(&mut self, cx: &mut Context<Self>) {
        if let Some((ix, taken)) = self.removed.take() {
            self.review
                .update(cx, |review, cx| review.put_back(ix, taken, cx));
            cx.notify();
        }
    }
}

/// `line 12`, or `lines 12–15`.
fn lines_in_words(lines: &Lines) -> String {
    let gone = match lines.side {
        LineSide::Old => "removed ",
        LineSide::New => "",
    };
    if lines.first == lines.last {
        format!("{gone}line {}", lines.last)
    } else {
        format!("{gone}lines {}\u{2013}{}", lines.first, lines.last)
    }
}

/// The same at the start of a sentence.
fn capital(words: String) -> String {
    let mut letters = words.chars();
    let first = letters.next();
    first.map_or(String::new(), |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// The first line of a text worth reading, for a card that is folded.
fn first_words(text: &str) -> String {
    let own = |line: &&str| !line.trim().is_empty();
    let line = text
        .lines()
        .take_while(|line| !line.trim_start().starts_with("```"));
    let line = { line }.find(own);
    let plain = |line: &str| line.trim().replace(['`', '*'], "");
    line.map_or("A suggestion".to_owned(), plain)
}
