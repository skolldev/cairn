//! The review that is open in a tab: which pull request, its files as git compares them, what the
//! user has viewed, and the comments they haven't sent. The views beside this only show it, and
//! change it through here. The comments and sending them are in [`sending`].

mod again;
mod sending;

pub use sending::{anchor_of, field_of};

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use cairn_forge::{Anchor, Change, Details, LineSide, Pull, PullId, PullState, Verdict};
use cairn_repo::{
    Compared, Comparison, ComparisonSnapshot, DiffRequest, DiffSource, Intent, JobKind,
    JobSnapshot, JobState, Oid, PullFetch, RepoPath,
};
use gpui::{App, Context, Entity, EventEmitter, SharedString, Subscription, Task};

use self::again::AskedAgain;
use super::Pulls;
use super::kept::{self, Held, Kept, Words};
use super::review_view::order::{Listed, reading_order};
use crate::operations::Operations;
use crate::selection::{Selected, Selection};

/// Which part of the change the file list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// All of it, as it would go in.
    #[default]
    Everything,
    /// What came since the user last reviewed or looked at it.
    SinceLastLook,
}

/// Where the files of the pull request are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Files {
    /// Its commits are being fetched, or compared.
    Reading,
    /// They are in [`Review::compared`].
    Here,
    /// git's own words.
    Failed(SharedString),
}

/// Something happened that a view answers once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewEvent {
    /// The user's review was sent.
    Sent(Verdict),
    /// It is in. The stone lands.
    Merged,
    /// The user went to this place of the change, as from a thread in the overview: the diff
    /// scrolls to it once it is open.
    GoTo(Anchor),
    /// The lines of a comment that is being written are here now, after a push.
    Moved { from: Anchor, to: Anchor },
}

/// Commits that came while the user was reading. They aren't shown before the user says so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCommits {
    /// `None` when the commits the user looks at aren't in it any more, as after a rebase.
    pub count: Option<usize>,
    /// The user has said so, and they are on their way.
    pub coming: bool,
    /// git's words, when they couldn't be fetched.
    pub failed: Option<SharedString>,
}

/// Where "viewed, and on to the next" went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Went {
    /// To the next file that isn't viewed.
    On,
    /// Nowhere, because every file is.
    AllViewed,
}

pub struct Review {
    pub pulls: Entity<Pulls>,
    operations: Operations,
    selection: Entity<Selection>,
    open: Option<Open>,
    /// The merges that were asked for here, until the forge says that they are in. Taking one can
    /// mean only that it is in a queue.
    merging: HashSet<PullId>,
    _subscriptions: Vec<Subscription>,
}

struct Open {
    id: PullId,
    /// The head and the target that are shown, or on their way.
    of: Option<(Oid, Oid)>,
    /// The forge has said once how the pull request is now. Until then what the list knew may be
    /// replaced without asking, and after that nothing is.
    up_to_date: bool,
    files: Files,
    all: Option<Fileset>,
    /// The commit the last look was at, and what changed since.
    since: Option<Fileset>,
    scope: Scope,
    /// The comparison that was asked for last.
    asked: Option<Comparison>,
    /// The commit "since your last look" counts from. It stays while the page is open, although the
    /// user looks at more.
    last_look: Option<Oid>,
    /// The files whose diffs were on screen, of the head that is shown.
    looked_at: BTreeSet<RepoPath>,
    coming: Option<Coming>,
    /// What came since the last look can't be told, since its commit is gone.
    nothing_since: bool,
    kept: Kept,
    asked_again: AskedAgain,
    _again: Task<()>,
}

/// Newer commits the user asked for, while the older ones are still shown.
struct Coming {
    /// What was shown before.
    before: (Oid, Oid),
    failed: Option<SharedString>,
}

/// What differs, in the order to read it.
struct Fileset {
    compared: Arc<Compared>,
    listed: Arc<Vec<Listed>>,
    /// Where each file is in `compared`.
    places: HashMap<RepoPath, usize>,
}

impl Fileset {
    fn new(compared: Compared) -> Self {
        let files = compared.files.iter().enumerate();
        Self {
            listed: Arc::new(reading_order(&compared.files)),
            places: files
                .map(|(ix, file)| (file.change.path.clone(), ix))
                .collect(),
            compared: Arc::new(compared),
        }
    }

    /// The blob a file is at in the head.
    fn version(&self, path: &RepoPath) -> Option<&Oid> {
        self.compared.versions.get(*self.places.get(path)?)
    }

    fn source(&self) -> DiffSource {
        DiffSource::Between {
            from: self.compared.base.clone(),
            to: self.compared.comparison.to.clone(),
        }
    }
}

impl Open {
    fn new(id: PullId, kept: Kept, now: Instant, again: Task<()>) -> Self {
        Self {
            id,
            of: None,
            up_to_date: false,
            files: Files::Reading,
            all: None,
            since: None,
            scope: Scope::default(),
            asked: None,
            last_look: None,
            looked_at: BTreeSet::new(),
            coming: None,
            nothing_since: false,
            kept,
            asked_again: AskedAgain::new(now),
            _again: again,
        }
    }

    /// The files in the scope.
    fn scoped(&self) -> Option<&Fileset> {
        match self.scope {
            Scope::Everything => self.all.as_ref(),
            Scope::SinceLastLook => self.since.as_ref(),
        }
    }

    fn is_viewed(&self, path: &RepoPath) -> bool {
        let version = self.all.as_ref().and_then(|all| all.version(path));
        version.is_some() && self.kept.viewed.get(path) == version
    }

    /// What a comment there would be written on. `None` when the file isn't in the change.
    fn version_of(&self, anchor: &Anchor) -> Option<Oid> {
        let all = self.all.as_ref()?;
        let version = all.version(&RepoPath::new(anchor.path.as_bytes()))?;
        Some(match &anchor.lines {
            Some(lines) if lines.side == LineSide::Old => all.compared.base.clone(),
            _ => version.clone(),
        })
    }

    /// Whether the commits of these are what the user looks at.
    fn shows(&self, head: &Oid) -> bool {
        let shown = self.all.as_ref().map(|all| &all.compared.comparison.to);
        shown == Some(head)
    }
}

impl EventEmitter<ReviewEvent> for Review {}

impl Review {
    pub fn new(
        pulls: Entity<Pulls>,
        operations: Operations,
        selection: Entity<Selection>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&selection, |review, _, cx| review.selection_changed(cx)),
            cx.observe(&pulls, |review, _, cx| {
                review.compare(cx);
                review.look_back(cx);
                review.land(cx);
                cx.notify();
            }),
            // Another tab can have the same one open.
            kept::observe(cx, |review, cx| {
                if let Some(open) = &mut review.open {
                    let kept = kept::of(&open.id, cx);
                    if kept != open.kept {
                        open.kept = kept;
                        cx.notify();
                    }
                }
            }),
            cx.subscribe(&pulls, |review, _, done, cx| review.done(done, cx)),
        ];
        Self {
            pulls,
            operations,
            selection,
            open: None,
            merging: HashSet::new(),
            _subscriptions: subscriptions,
        }
    }

    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let selected = self.selection.read(cx).selected().clone();
        let id = match &selected {
            Selected::Pull(id) => Some(id.clone()),
            _ => None,
        };
        if id.as_ref() == self.open.as_ref().map(|open| &open.id) {
            self.note_look(cx);
            return;
        }
        // Nobody else asked for a comparison yet, so ours needn't be read any more.
        if self.open.is_some() && matches!(selected, Selected::WorkingTree | Selected::Commit(_)) {
            self.operations.send(Intent::ShowComparison(None));
        }
        self.open = id.map(|id| {
            let kept = kept::of(&id, cx);
            let again = Self::keep_reading(cx);
            Open::new(id, kept, cx.background_executor().now(), again)
        });
        if let Some(open) = &self.open {
            let id = open.id.clone();
            if !kept::is_read(&id, cx) {
                self.read_kept(id.clone(), cx);
            }
            self.pulls.update(cx, |pulls, cx| {
                pulls.look(cx);
                pulls.ask_details(&id, cx);
            });
        }
        cx.notify();
    }

    fn read_kept(&self, id: PullId, cx: &mut Context<Self>) {
        let read = kept::read(&id, cx);
        cx.spawn(async move |this, cx| {
            let found = read.await;
            let _ = this.update(cx, |review, cx| {
                kept::was_read(&id, found, cx);
                review.keep(cx, |_| {});
                review.look_back(cx);
            });
        })
        .detach();
    }

    /// Changes what is kept of the open review.
    fn keep(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Kept)) {
        if let Some(open) = &mut self.open {
            kept::change(&open.id, cx, change);
            open.kept = kept::of(&open.id, cx);
            cx.notify();
        }
    }

    /// What was left in a field of the page.
    pub fn words(&self, field: &str) -> Option<&Words> {
        self.open.as_ref()?.kept.words.get(field)
    }

    /// Everything that was, by the field.
    pub fn all_words(&self) -> impl Iterator<Item = (&String, &Words)> {
        self.open.iter().flat_map(|open| &open.kept.words)
    }

    /// The field says this now. Without words it is empty, and nothing is kept of it.
    pub fn set_words(&mut self, field: &str, words: Words, cx: &mut Context<Self>) {
        if self.words(field).unwrap_or(&Words::default()) != &words {
            self.keep(cx, |kept| kept.put(field, words));
        }
    }

    /// Whether what an earlier Cairn kept of the open one is known.
    pub fn is_kept_read(&self, cx: &App) -> bool {
        self.id().is_some_and(|id| kept::is_read(id, cx))
    }

    /// The pull request that is open.
    pub fn id(&self) -> Option<&PullId> {
        self.open.as_ref().map(|open| &open.id)
    }

    /// What is known of it so far, from its details or from the list.
    pub fn pull<'a>(&self, cx: &'a App) -> Option<&'a Pull> {
        self.pulls.read(cx).find(self.id()?)
    }

    pub fn details<'a>(&self, cx: &'a App) -> Option<&'a Arc<Details>> {
        self.pulls.read(cx).details(self.id()?)?.details.as_ref()
    }

    pub fn files(&self) -> Files {
        self.open
            .as_ref()
            .map_or(Files::Reading, |open| open.files.clone())
    }

    pub fn scope(&self) -> Scope {
        self.open
            .as_ref()
            .map_or(Scope::default(), |open| open.scope)
    }

    /// Shows this part of the change, in the open diff too.
    pub fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && scope != open.scope
            && (scope == Scope::Everything || open.since.is_some())
        {
            open.scope = scope;
            self.follow_file(cx);
            cx.notify();
        }
    }

    /// Between everything and what is new, if anything is.
    pub fn toggle_scope(&mut self, cx: &mut Context<Self>) {
        self.set_scope(
            match self.scope() {
                Scope::Everything => Scope::SinceLastLook,
                Scope::SinceLastLook => Scope::Everything,
            },
            cx,
        );
    }

    /// The files in the scope, and the two commits they differ between.
    pub fn compared(&self) -> Option<&Arc<Compared>> {
        Some(&self.open.as_ref()?.scoped()?.compared)
    }

    /// The files in the scope, in the order to read them.
    pub fn listed(&self) -> Arc<Vec<Listed>> {
        let scoped = self.open.as_ref().and_then(Open::scoped);
        scoped.map(|files| files.listed.clone()).unwrap_or_default()
    }

    /// All of the change, whatever the scope.
    pub fn everything(&self) -> Option<&Arc<Compared>> {
        Some(&self.open.as_ref()?.all.as_ref()?.compared)
    }

    /// What came since the last look, if there was one and the head has moved.
    pub fn since(&self) -> Option<&Arc<Compared>> {
        Some(&self.open.as_ref()?.since.as_ref()?.compared)
    }

    /// Fetches the commits of the pull request as it is now, and then compares them. Once the user
    /// has some before them, newer ones wait for [`take_new_commits`](Self::take_new_commits).
    fn compare(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.id().cloned() else {
            return;
        };
        let pulls = self.pulls.read(cx);
        let said = pulls.details(&id).is_some_and(|own| !own.reading);
        let of = self
            .pull(cx)
            .map(|pull| (pull.source.oid.clone(), pull.target.oid.clone()));
        let Some(open) = &mut self.open else {
            return;
        };
        let first = !open.up_to_date;
        open.up_to_date |= said;
        let Some(of) = of else {
            return;
        };
        match &open.of {
            // Where the target has moved to changes nothing of what the pull request does.
            Some((head, _)) if *head == of.0 => {}
            Some(_) if open.all.is_some() && !(first && open.looked_at.is_empty()) => {}
            _ => self.fetch(of, cx),
        }
    }

    fn fetch(&mut self, of: (Oid, Oid), cx: &mut Context<Self>) {
        let Some(pull) = self.pull(cx).cloned() else {
            return;
        };
        let (Some(remote), Some(open)) = (self.remote_of(&pull, cx), &mut self.open) else {
            return;
        };
        open.of = Some(of.clone());
        if open.all.is_none() {
            open.files = Files::Reading;
        }
        self.operations.send(Intent::FetchPull(PullFetch {
            remote,
            number: pull.id.number,
            refs: pull.id.repository.refs_of(&pull),
            target: pull.target.name.clone(),
            commits: vec![of.0, of.1],
        }));
        cx.notify();
    }

    /// Fetches and compares again what failed.
    pub fn try_again(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.of = None;
            open.files = Files::Reading;
            let id = open.id.clone();
            self.pulls
                .update(cx, |pulls, cx| pulls.ask_details(&id, cx));
            self.compare(cx);
        }
    }

    /// The commits that came since those on screen.
    pub fn new_commits(&self, cx: &App) -> Option<NewCommits> {
        let open = self.open.as_ref()?;
        let shown = &open.all.as_ref()?.compared.comparison.to;
        let coming = open.coming.as_ref();
        let head = &self.pull(cx)?.source.oid;
        // Those that came before the user looked at anything take their place without a word.
        let by_itself = open.of.as_ref().is_some_and(|(own, _)| own == head);
        if (head == shown || by_itself) && coming.is_none() {
            return None;
        }
        let commits = self.details(cx).map_or(&[][..], |own| &own.commits);
        let at = commits.iter().position(|commit| commit.oid == *shown);
        Some(NewCommits {
            count: at.map(|at| commits.len() - at - 1).filter(|n| *n > 0),
            coming: coming.is_some_and(|coming| coming.failed.is_none()),
            failed: coming.and_then(|coming| coming.failed.clone()),
        })
    }

    /// Shows them. What is on screen stays until they are here.
    pub fn take_new_commits(&mut self, cx: &mut Context<Self>) {
        let of = self
            .pull(cx)
            .map(|pull| (pull.source.oid.clone(), pull.target.oid.clone()));
        let (Some(open), Some(of)) = (&mut self.open, of) else {
            return;
        };
        let before = match open.coming.take() {
            Some(coming) if coming.failed.is_none() => {
                open.coming = Some(coming);
                return;
            }
            Some(coming) => Some(coming.before),
            None => open.of.clone(),
        };
        open.coming = before.map(|before| Coming {
            before,
            failed: None,
        });
        self.fetch(of, cx);
    }

    /// A Job of the tab. Returns whether this view says itself what became of it.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) -> bool {
        let JobKind::FetchPull(fetch) = &job.kind else {
            return false;
        };
        let Some(open) = &mut self.open else {
            return true;
        };
        let Some((head, target)) = open.of.clone() else {
            return true;
        };
        if fetch.number != open.id.number || fetch.commits != [head.clone(), target.clone()] {
            return true;
        }
        // Left and come back to, it was fetched twice. Asking again would take the place of what
        // is asked since.
        if open.coming.is_none() && open.shows(&head) {
            return true;
        }
        match &job.state {
            JobState::Done(Ok(())) => self.ask(Comparison {
                from: target,
                to: head,
                merge_base: true,
            }),
            JobState::Done(Err(error)) => self.not_here(error.clone().into()),
            JobState::Stopped => self.not_here("Stopped".into()),
            JobState::Queued | JobState::Running => return true,
        }
        cx.notify();
        true
    }

    fn ask(&mut self, comparison: Comparison) {
        if let Some(open) = &mut self.open {
            open.asked = Some(comparison.clone());
            (self.operations).send(Intent::ShowComparison(Some(comparison)));
        }
    }

    /// The commits couldn't be fetched or compared.
    fn not_here(&mut self, words: SharedString) {
        let Some(open) = &mut self.open else {
            return;
        };
        match &mut open.coming {
            Some(coming) => {
                open.of = Some(coming.before.clone());
                coming.failed = Some(words);
            }
            None => open.files = Files::Failed(words),
        }
    }

    pub fn set_comparison(&mut self, snapshot: &ComparisonSnapshot, cx: &mut Context<Self>) {
        // Who has reviewed it comes back for what is new. Whoever has only begun goes on with it.
        let returns = self.selection.read(cx).file().is_none()
            && (self.pull(cx)).is_some_and(|pull| !pull.mine && pull.reviewed_at.is_some());
        let Some(open) = &mut self.open else {
            return;
        };
        // Anything else was asked for by another view, or for commits that aren't wanted any more.
        let Some(asked) = open.asked.clone() else {
            return;
        };
        match &snapshot.result {
            Ok(compared) if compared.comparison != asked => return,
            Ok(compared) if asked.merge_base => {
                if open
                    .all
                    .as_ref()
                    .is_some_and(|all| *all.compared == *compared)
                {
                    if open.coming.take().is_some() {
                        cx.notify();
                    }
                    return;
                }
                open.all = Some(Fileset::new(compared.clone()));
                open.files = Files::Here;
                open.since = None;
                open.scope = Scope::Everything;
                open.coming = None;
                open.last_look = None;
                open.nothing_since = false;
                open.looked_at.clear();
                self.follow_file(cx);
                self.look_back(cx);
            }
            Ok(compared) => {
                // Not what only the target did, if it was merged in between.
                let mut since = compared.clone();
                let own: Vec<bool> = (since.files.iter())
                    .map(|file| {
                        let all = open.all.as_ref();
                        all.is_some_and(|all| all.places.contains_key(&file.change.path))
                    })
                    .collect();
                let mut keep = own.iter().copied();
                since.files.retain(|_| keep.next() == Some(true));
                let mut keep = own.iter().copied();
                since.versions.retain(|_| keep.next() == Some(true));
                let first = open.since.is_none();
                open.since = (!since.files.is_empty()).then(|| Fileset::new(since));
                if open.since.is_none() {
                    open.scope = Scope::Everything;
                } else if first && returns {
                    open.scope = Scope::SinceLastLook;
                }
            }
            // The commit of the last look may be gone, and then all of it is new.
            Err(_) if !asked.merge_base => open.nothing_since = true,
            Err(error) => self.not_here(error.clone().into()),
        }
        self.note_look(cx);
        cx.notify();
    }

    /// Asks what changed since the last look, once both are known.
    fn look_back(&mut self, cx: &mut Context<Self>) {
        let last_look = self.last_look(cx);
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(all) = open.all.as_ref().filter(|_| open.last_look.is_none()) else {
            return;
        };
        let head = all.compared.comparison.to.clone();
        open.last_look = last_look;
        if let Some(seen) = open.last_look.clone().filter(|seen| *seen != head) {
            self.ask(Comparison {
                from: seen,
                to: head,
                merge_base: false,
            });
        }
    }

    /// The head at the user's last look: when they last left it, or last reviewed it, whichever has
    /// more in it.
    fn last_look(&self, cx: &App) -> Option<Oid> {
        let open = self.open.as_ref()?;
        if !kept::is_read(&open.id, cx) {
            return None;
        }
        let commits = self.details(cx).map_or(&[][..], |own| &own.commits);
        let place = |id: &Oid| commits.iter().position(|commit| commit.oid == *id);
        let reviewed = self.pull(cx).and_then(|pull| pull.reviewed_at.clone());
        match (open.kept.seen.clone(), reviewed) {
            (Some(seen), Some(reviewed)) if place(&reviewed) > place(&seen) => Some(reviewed),
            (seen, reviewed) => seen.or(reviewed),
        }
    }

    /// Remembers what the user has had before them. They have looked at the head once they opened a
    /// file of it, or all of what was new to them when there is a last look to go by.
    fn note_look(&mut self, cx: &mut Context<Self>) {
        let file = self.selection.read(cx).file().cloned();
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(DiffRequest {
            source: DiffSource::Between { to, .. },
            path,
            ..
        }) = file
        else {
            return;
        };
        if !open.shows(&to) {
            return;
        }
        open.looked_at.insert(path);
        let back = open.last_look.as_ref().filter(|seen| **seen != to);
        let looked = match (&open.since, back) {
            (Some(since), _) => since
                .listed
                .iter()
                .all(|file| open.looked_at.contains(&file.path) || open.is_viewed(&file.path)),
            // What changed since is still being read.
            (None, Some(_)) => open.nothing_since,
            (None, None) => true,
        };
        if looked && open.kept.seen.as_ref() != Some(&to) {
            self.keep(cx, |kept| kept.seen = Some(to));
        }
    }

    /// Opens a file's diff, in the scope.
    pub fn show_file(&mut self, path: &RepoPath, cx: &mut Context<Self>) {
        let Some(files) = self.open.as_ref().and_then(Open::scoped) else {
            return;
        };
        let Some(file) = files.listed.iter().find(|file| file.path == *path) else {
            return;
        };
        let (source, path, from) = (files.source(), file.path.clone(), file.from.clone());
        self.selection.update(cx, |selection, cx| {
            selection.open_file(source, path, from, cx)
        });
    }

    /// Shows the open file as the scope and the commits have it now, or the first file there is when
    /// that one isn't in it.
    fn follow_file(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.selection.read(cx).file().cloned() else {
            return;
        };
        let Some(files) = self.open.as_ref().and_then(Open::scoped) else {
            return;
        };
        let own = files.listed.iter().find(|file| file.path == request.path);
        let Some(file) = own.or(files.listed.first()) else {
            self.show_overview(cx);
            return;
        };
        let request = DiffRequest {
            source: files.source(),
            path: file.path.clone(),
            from: file.from.clone(),
            ..request
        };
        self.selection
            .update(cx, |selection, cx| selection.replace_file(request, cx));
    }

    /// The file whose diff is open.
    pub fn open_file(&self, cx: &App) -> Option<RepoPath> {
        self.open.as_ref()?;
        self.selection.read(cx).file().map(|file| file.path.clone())
    }

    /// Back to what the pull request says of itself.
    pub fn show_overview(&mut self, cx: &mut Context<Self>) {
        self.selection.update(cx, |selection, cx| {
            if selection.file().is_some() {
                selection.close_file(cx);
            }
        });
    }

    /// Goes this many places down the list, whose first is the overview.
    pub fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let listed = self.listed();
        let open = self.open_file(cx);
        let here = open.and_then(|open| listed.iter().position(|file| file.path == open));
        let to = (here.map_or(0, |ix| ix + 1)).saturating_add_signed(by);
        match to.min(listed.len()).checked_sub(1) {
            Some(ix) => self.show_file(&listed[ix].path, cx),
            None => self.show_overview(cx),
        }
    }

    /// Marks the open file as viewed, and goes on to the next that isn't. From the overview it goes
    /// to the first one.
    pub fn viewed_and_on(&mut self, cx: &mut Context<Self>) -> Went {
        let listed = self.listed();
        let open = self.open_file(cx);
        let here = open.and_then(|open| listed.iter().position(|file| file.path == open));
        if let Some(ix) = here {
            self.set_viewed(&listed[ix].path, true, cx);
        }
        let (before, after) = listed.split_at(here.map_or(0, |ix| ix + 1));
        let mut round = after.iter().chain(before);
        match round.find(|file| !self.is_viewed(&file.path)) {
            Some(next) => {
                let path = next.path.clone();
                self.show_file(&path, cx);
                Went::On
            }
            None => Went::AllViewed,
        }
    }

    /// Opens the file of a place, and has its diff scroll there.
    pub fn go_to(&mut self, anchor: Anchor, cx: &mut Context<Self>) {
        self.set_scope(Scope::Everything, cx);
        self.show_file(&RepoPath::new(anchor.path.as_bytes()), cx);
        cx.emit(ReviewEvent::GoTo(anchor));
    }

    /// Whether the user has viewed this file as it is now.
    pub fn is_viewed(&self, path: &RepoPath) -> bool {
        self.open.as_ref().is_some_and(|open| open.is_viewed(path))
    }

    pub fn set_viewed(&mut self, path: &RepoPath, viewed: bool, cx: &mut Context<Self>) {
        let all = self.open.as_ref().and_then(|open| open.all.as_ref());
        let Some(version) = all.and_then(|all| all.version(path)).cloned() else {
            return;
        };
        self.keep(cx, |kept| {
            match viewed {
                true => kept.viewed.insert(path.clone(), version),
                false => kept.viewed.remove(path),
            };
        });
        self.note_look(cx);
    }

    /// How many files of the whole change the user has viewed, of how many.
    pub fn progress(&self) -> (usize, usize) {
        let all = self.open.as_ref().and_then(|open| open.all.as_ref());
        self.viewed_of(all)
    }

    /// The same of the files in the scope.
    pub fn progress_in_scope(&self) -> (usize, usize) {
        self.viewed_of(self.open.as_ref().and_then(Open::scoped))
    }

    fn viewed_of(&self, files: Option<&Fileset>) -> (usize, usize) {
        let files = files.map_or(&[][..], |files| &files.listed);
        let viewed = files.iter().filter(|file| self.is_viewed(&file.path));
        (viewed.count(), files.len())
    }

    /// Does this to the open pull request, with what the user wrote for it.
    pub fn change(&mut self, change: Change, held: Held, cx: &mut Context<Self>) {
        if let Some(id) = self.id().cloned() {
            if let Change::Merge { .. } = change {
                self.merging.insert(id.clone());
            }
            (self.pulls).update(cx, |pulls, cx| pulls.change(&id, change, held, cx));
        }
    }

    /// Looks whether what was to be merged here is in, as the forge itself says.
    fn land(&mut self, cx: &mut Context<Self>) {
        let pulls = self.pulls.read(cx);
        let state = |id: &PullId| pulls.find(id).map(|pull| pull.state);
        let is_in = |id: &&PullId| state(id) == Some(PullState::Merged);
        let landed: Vec<PullId> = self.merging.iter().filter(is_in).cloned().collect();
        for id in landed {
            self.merging.remove(&id);
            // So that the graph has it, and a deletion can tell what is safe on the target.
            self.operations.send(Intent::Fetch);
            if self.id() == Some(&id) {
                cx.emit(ReviewEvent::Merged);
            }
        }
    }

    /// Switches to the pull request's branch, to run it or to work on it.
    pub fn check_out(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(pull) = self.pull(cx).cloned() else {
            return;
        };
        let remote = self.remote_of(&pull, cx);
        let here = (self.open.as_ref()).is_some_and(|open| open.shows(&pull.source.oid));
        if let Some(remote) = remote {
            (self.operations).check_out_pull(&pull, &remote, here, window, cx);
        }
    }

    /// The pull request's own remote in the clone of this tab.
    fn remote_of(&self, pull: &Pull, cx: &App) -> Option<String> {
        let clone = self.operations.repo().read(cx);
        (self.pulls.read(cx)).remote_in(clone, &pull.id.repository)
    }

    /// Whether the user is on the pull request's branch.
    pub fn is_checked_out(&self, cx: &App) -> bool {
        let checked = || {
            let pull = self.pull(cx)?;
            let remote = self.remote_of(pull, cx)?;
            Some((self.operations).is_on_pull(pull, &remote, cx))
        };
        checked().unwrap_or(false)
    }
}
