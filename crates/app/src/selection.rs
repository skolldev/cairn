//! What the window shows: the row selected in the graph, and what is open in the graph's place:
//! a file's diff, its history or its blame. Every panel reads it and observes it, and changing it
//! asks the Repo service for what it needs.
//!
//! All of that together is a [`Place`]. The user goes from one to the next, back and forward, and
//! with Escape out of a file to where they opened it.

#[cfg(test)]
mod tests;

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_forge::PullId;
use cairn_repo::{
    BlameRequest, Comparison, DiffRequest, DiffSource, FileHistoryRequest, Intent, Oid, RefName,
    RepoPath, RepoService,
};
use gpui::{Context, EventEmitter};

use crate::settings::Settings;

/// A place left sooner than this for another of its kind, as while an arrow key is held down,
/// isn't one to come back to.
const PASSING: Duration = Duration::from_millis(700);
/// How many places Back remembers.
const REMEMBERED: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selected {
    /// The working tree, whose panel stages and commits.
    #[default]
    WorkingTree,
    Commit(Oid),
    /// What differs between two commits.
    Comparison(Compare),
    /// A pull request, whose review takes the place of all three panels.
    Pull(PullId),
    /// A pull request that isn't there yet, from this local branch, by its short name.
    NewPull(String),
}

impl Selected {
    /// Whether it takes the whole tab, graph and all.
    pub fn is_page(&self) -> bool {
        matches!(self, Selected::Pull(_) | Selected::NewPull(_))
    }
}

/// Two commits to compare, and what the user knows them by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compare {
    /// The older side.
    pub from: End,
    pub to: End,
    /// Only what `to` has done since the two diverged.
    pub since_diverged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub id: Oid,
    /// The branch or tag the user chose, which can move on to another commit.
    pub name: Option<RefName>,
}

impl End {
    pub fn commit(id: Oid) -> Self {
        Self { id, name: None }
    }

    /// Its name, or its id shortened.
    pub fn label(&self) -> &str {
        match &self.name {
            Some(name) => name.short(),
            None => self.id.short(7),
        }
    }
}

impl Compare {
    pub fn comparison(&self) -> Comparison {
        Comparison {
            from: self.from.id.clone(),
            to: self.to.id.clone(),
            merge_base: self.since_diverged,
        }
    }

    pub fn swapped(&self) -> Self {
        Self {
            from: self.to.clone(),
            to: self.from.clone(),
            since_diverged: self.since_diverged,
        }
    }
}

/// What takes the middle of the window, when it is more than a diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// The commits that changed a file, beside the file's diff in one of them.
    History(FileHistoryRequest),
    Blame(BlamePage),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlamePage {
    pub request: BlameRequest,
    /// The line to have in view at first, counted from 0.
    pub line: Option<usize>,
    /// The later versions of the file the user came through, the first one first.
    pub trail: Vec<BlameRequest>,
}

/// Everything the window shows at one time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Place {
    selected: Selected,
    file: Option<DiffRequest>,
    page: Option<Page>,
    /// Where Escape goes. Without one, it goes to the graph.
    under: Option<Rc<Place>>,
}

impl Place {
    fn is_like(&self, other: &Place) -> bool {
        let comparing = |place: &Place| match &place.selected {
            Selected::Comparison(_) => (true, None),
            page if page.is_page() => (false, Some(page.clone())),
            _ => (false, None),
        };
        let subject = |place: &Place| match &place.page {
            Some(Page::History(request)) => (Some(request.clone()), None),
            Some(Page::Blame(blame)) => (None, Some(blame.request.clone())),
            None => (None, None),
        };
        self.file.is_some() == other.file.is_some()
            && comparing(self) == comparing(other)
            && subject(self) == subject(other)
    }
}

/// The user went to a commit from outside the graph, as by clicking a branch in the sidebar: the
/// graph scrolls to its row.
pub struct Reveal(pub Oid);

impl EventEmitter<Reveal> for Selection {}

/// The user asked from its list to work on the open file: its view takes the keyboard.
pub struct WorkOnFile;

impl EventEmitter<WorkOnFile> for Selection {}

/// A command from outside is about to act on the open file on disk: its view saves it first.
pub struct SaveFile;

impl EventEmitter<SaveFile> for Selection {}

pub struct Selection {
    service: Arc<RepoService>,
    place: Place,
    /// When the user came to it.
    since: Option<Instant>,
    back: Vec<Place>,
    forward: Vec<Place>,
}

impl Selection {
    pub fn new(service: Arc<RepoService>) -> Self {
        Self {
            service,
            place: Place::default(),
            since: None,
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    pub fn selected(&self) -> &Selected {
        &self.place.selected
    }

    /// The file whose diff is open in place of the graph or beside its history, if one is.
    pub fn file(&self) -> Option<&DiffRequest> {
        self.place.file.as_ref()
    }

    pub fn page(&self) -> Option<&Page> {
        self.place.page.as_ref()
    }

    pub fn history(&self) -> Option<&FileHistoryRequest> {
        match self.page()? {
            Page::History(request) => Some(request),
            Page::Blame(_) => None,
        }
    }

    pub fn blame(&self) -> Option<&BlamePage> {
        match self.page()? {
            Page::Blame(blame) => Some(blame),
            Page::History(_) => None,
        }
    }

    /// The file that is open, whether its diff, its history or its blame.
    pub fn open_path(&self) -> Option<&RepoPath> {
        match (self.file(), self.page()) {
            (Some(file), _) => Some(&file.path),
            (None, Some(Page::History(request))) => Some(&request.path),
            (None, Some(Page::Blame(blame))) => Some(&blame.request.path),
            (None, None) => None,
        }
    }

    /// The file that is open as git knows it: its path, and the commit it is shown at, or `None`
    /// for the working tree. Nothing for a file git doesn't track.
    pub fn open_version(&self) -> Option<(RepoPath, Option<Oid>)> {
        if let Some(file) = self.file() {
            let at = match &file.source {
                DiffSource::Unstaged | DiffSource::Staged => None,
                DiffSource::Untracked => return None,
                DiffSource::Commit(id) => Some(id.clone()),
                DiffSource::Between { to, .. } => Some(to.clone()),
            };
            return Some((file.path.clone(), at));
        }
        match self.page()? {
            Page::History(request) => Some((request.path.clone(), request.from.clone())),
            Page::Blame(blame) => Some((blame.request.path.clone(), blame.request.at.clone())),
        }
    }

    /// Whether nothing is open in the graph's place.
    pub fn shows_graph(&self) -> bool {
        self.place.file.is_none() && self.place.page.is_none()
    }

    /// Selects a row of the graph, and closes what was open from the one before.
    pub fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        if self.place.selected != selected {
            self.go(
                Place {
                    selected,
                    ..Place::default()
                },
                cx,
            );
        }
    }

    /// Selects a commit and has the graph scroll to it, though it was selected already.
    pub fn reveal(&mut self, commit: Oid, cx: &mut Context<Self>) {
        let selected = Selected::Commit(commit.clone());
        self.go(
            Place {
                selected,
                ..Place::default()
            },
            cx,
        );
        cx.emit(Reveal(commit));
    }

    /// Opens a file's diff, as the settings say to show it.
    pub fn open_file(
        &mut self,
        source: DiffSource,
        path: RepoPath,
        from: Option<RepoPath>,
        cx: &mut Context<Self>,
    ) {
        self.request(diff(source, path, from, cx), cx);
    }

    /// Shows this diff, such as the open file's with more context.
    pub fn request(&mut self, request: DiffRequest, cx: &mut Context<Self>) {
        let place = &self.place;
        if place.file.as_ref() == Some(&request) {
            return;
        }
        let same =
            |file: &DiffRequest| (&file.source, &file.path) == (&request.source, &request.path);
        if place.file.as_ref().is_some_and(same) {
            let mut place = place.clone();
            place.file = Some(request);
            self.put(place, cx);
            return;
        }
        let under = match &place.page {
            Some(_) => Some(Rc::new(place.clone())),
            None => place.under.clone(),
        };
        let place = Place {
            selected: place.selected.clone(),
            file: Some(request),
            page: None,
            under,
        };
        self.go(place, cx);
    }

    /// Shows the open file as another diff has it, such as after the two sides swapped.
    pub fn replace_file(&mut self, request: DiffRequest, cx: &mut Context<Self>) {
        let mut place = self.place.clone();
        place.file = Some(request);
        self.put(place, cx);
    }

    /// Opens the commits that changed a file.
    pub fn open_history(&mut self, request: FileHistoryRequest, cx: &mut Context<Self>) {
        let inside = self.history().is_some();
        let place = Place {
            selected: self.place.selected.clone(),
            // More of the same history leaves the version on screen.
            file: self.file().filter(|_| inside).cloned(),
            page: Some(Page::History(request)),
            under: self.under(inside),
        };
        self.go(place, cx);
    }

    /// Goes to a version of the file whose history is open: its commit, and its diff in that one.
    /// `chosen` by the user, or only the first there is.
    pub fn show_version(
        &mut self,
        commit: Oid,
        path: RepoPath,
        from: Option<RepoPath>,
        chosen: bool,
        cx: &mut Context<Self>,
    ) {
        if self.history().is_none() {
            return;
        }
        let place = Place {
            selected: Selected::Commit(commit.clone()),
            file: Some(diff(DiffSource::Commit(commit), path, from, cx)),
            ..self.place.clone()
        };
        if chosen {
            self.go(place, cx);
        } else if place != self.place {
            self.put(place, cx);
        }
    }

    /// Opens a file's blame, with this line in view.
    pub fn open_blame(
        &mut self,
        request: BlameRequest,
        line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let trail = match self.blame() {
            Some(blame) => {
                let mut trail = blame.trail.clone();
                trail.push(blame.request.clone());
                trail
            }
            None => Vec::new(),
        };
        self.blame_page(request, line, trail, cx);
    }

    /// Goes back to one of the later versions the user came through to the open blame.
    pub fn back_to_blame(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(blame) = self.blame().filter(|blame| at < blame.trail.len()) else {
            return;
        };
        let (request, trail) = (blame.trail[at].clone(), blame.trail[..at].to_vec());
        self.blame_page(request, None, trail, cx);
    }

    /// Reads the open blame another way, as with whitespace ignored.
    pub fn blame_again(&mut self, request: BlameRequest, cx: &mut Context<Self>) {
        let mut place = self.place.clone();
        if let Some(Page::Blame(blame)) = &mut place.page {
            blame.request = request;
            self.put(place, cx);
        }
    }

    fn blame_page(
        &mut self,
        request: BlameRequest,
        line: Option<usize>,
        trail: Vec<BlameRequest>,
        cx: &mut Context<Self>,
    ) {
        let inside = self.blame().is_some();
        let page = BlamePage {
            request,
            line,
            trail,
        };
        let place = Place {
            selected: self.place.selected.clone(),
            file: None,
            page: Some(Page::Blame(page)),
            under: self.under(inside),
        };
        self.go(place, cx);
    }

    /// Where Escape is to go from a page opened now: here, or from `inside` one of its own kind,
    /// where it went from that.
    fn under(&self, inside: bool) -> Option<Rc<Place>> {
        if inside {
            self.place.under.clone()
        } else {
            Some(Rc::new(self.place.clone()))
        }
    }

    /// Shows a commit's details, and leaves what is open as it is.
    pub fn look_at(&mut self, commit: Oid, cx: &mut Context<Self>) {
        self.put(
            Place {
                selected: Selected::Commit(commit),
                ..self.place.clone()
            },
            cx,
        );
    }

    /// Compares two commits, beside the graph.
    pub fn compare(&mut self, compare: Compare, cx: &mut Context<Self>) {
        self.select(Selected::Comparison(compare), cx);
    }

    /// Changes the open comparison, such as which side is the older. What is open stays.
    pub fn compare_again(&mut self, compare: Compare, cx: &mut Context<Self>) {
        self.put(
            Place {
                selected: Selected::Comparison(compare),
                ..self.place.clone()
            },
            cx,
        );
    }

    /// Closes what is open, and goes back to where the user opened it.
    pub fn close_file(&mut self, cx: &mut Context<Self>) {
        if self.shows_graph() {
            // Out of a pull request, to the graph.
            if self.place.selected.is_page() {
                self.select(Selected::WorkingTree, cx);
            }
            return;
        }
        let place = match &self.place.under {
            Some(under) => Place::clone(under),
            None => Place {
                selected: self.place.selected.clone(),
                ..Place::default()
            },
        };
        self.go(place, cx);
    }

    /// Gives the middle of the window back to the graph, from however deep.
    pub fn show_graph(&mut self, cx: &mut Context<Self>) {
        if self.place.selected.is_page() {
            self.select(Selected::WorkingTree, cx);
        } else if !self.shows_graph() {
            let selected = self.place.selected.clone();
            self.go(
                Place {
                    selected,
                    ..Place::default()
                },
                cx,
            );
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(place) = self.back.pop() {
            self.forward.push(self.place.clone());
            self.return_to(place, cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(place) = self.forward.pop() {
            self.back.push(self.place.clone());
            self.return_to(place, cx);
        }
    }

    fn return_to(&mut self, mut place: Place, cx: &mut Context<Self>) {
        if let Some(file) = &mut place.file {
            file.ignore_whitespace = Settings::get(cx).ignore_whitespace;
        }
        // Long enough ago that what the user does from here doesn't replace it.
        self.since = None;
        self.put(place, cx);
    }

    fn go(&mut self, place: Place, cx: &mut Context<Self>) {
        if place == self.place {
            return;
        }
        let now = cx.background_executor().now();
        let passing = self.place.is_like(&place)
            && (self.since).is_some_and(|since| now.duration_since(since) < PASSING);
        if !passing {
            self.back.push(self.place.clone());
            if self.back.len() > REMEMBERED {
                self.back.remove(0);
            }
        }
        self.forward.clear();
        self.since = Some(now);
        self.put(place, cx);
    }

    /// Shows this place, and asks for what it needs that the last one didn't.
    fn put(&mut self, place: Place, cx: &mut Context<Self>) {
        let before = std::mem::replace(&mut self.place, place);
        let now = &self.place;
        if before == *now {
            return;
        }
        let send = |intent| self.service.send(intent);
        let commit = |place: &Place| match &place.selected {
            Selected::Commit(id) => Some(id.clone()),
            _ => None,
        };
        let comparison = |place: &Place| match &place.selected {
            Selected::Comparison(compare) => Some(compare.comparison()),
            _ => None,
        };
        let history = |place: &Place| match &place.page {
            Some(Page::History(request)) => Some(request.clone()),
            _ => None,
        };
        let blame = |place: &Place| match &place.page {
            Some(Page::Blame(blame)) => Some(blame.request.clone()),
            _ => None,
        };
        if let Some(id) = commit(now)
            && commit(&before).as_ref() != Some(&id)
        {
            send(Intent::ShowCommit(id));
        }
        if comparison(&before) != comparison(now) {
            send(Intent::ShowComparison(comparison(now)));
        }
        if history(&before) != history(now) {
            send(Intent::ShowFileHistory(history(now)));
        }
        if blame(&before) != blame(now) {
            send(Intent::ShowBlame(blame(now)));
        }
        if before.file != now.file {
            send(Intent::ShowDiff(now.file.clone()));
        }
        cx.notify();
    }

    /// Another repository is opening: nothing of the last one stays selected.
    pub fn opening(&mut self, cx: &mut Context<Self>) {
        *self = Self::new(self.service.clone());
        cx.notify();
    }
}

fn diff(source: DiffSource, path: RepoPath, from: Option<RepoPath>, cx: &gpui::App) -> DiffRequest {
    DiffRequest {
        source,
        path,
        from,
        context: 3,
        ignore_whitespace: Settings::get(cx).ignore_whitespace,
        unlimited: false,
    }
}
