//! Pull requests: the dashboard over every repository the user has, the review of one, and opening
//! a new one.
//!
//! [`Pulls`] is what the whole window knows of them, and the one place that asks a forge anything.
//! Nothing is asked before the user first looks at pull requests. The rest is views on it:
//! [`dashboard`] is a page of the window, and [`review`] and [`new_pull`] pages of a repository's
//! tab, because a review reads its files from the clone.

pub mod dashboard;
pub mod kept;
pub mod kit;
pub mod markdown;
pub mod new_pull;
pub mod notes;
pub mod overview;
pub mod review;
pub mod review_view;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cairn_forge::{
    Answer, Ask, Change, Choices, Details, ForgeService, Local, LocalRemote, Located, NewPull,
    Place, Problem, Pull, PullId, Repository, SignInWith, Ticket, Turn, Web,
};
use cairn_repo::Tokens;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Task};

use self::kept::Held;
use crate::repo_model::RepoModel;
use crate::settings_view::accounts;
use crate::when;

/// How old a list may be, in seconds, before looking at it reads it again.
const FRESH: i64 = 60;
/// The same for a list that takes long to read, in times that.
const SLOWER: i64 = 10;
/// How often the lists are read again while somebody looks at them.
const EVERY: Duration = Duration::from_secs(120);

/// One repository's open pull requests, as last read.
#[derive(Clone, Debug, Default)]
pub struct Listed {
    /// The last answer that went well. It stays while a later one fails.
    pub pulls: Option<Arc<Vec<Pull>>>,
    /// Why the last reading failed, if it did.
    pub problem: Option<Problem>,
    /// When it was last read, in seconds since 1970.
    pub at: Option<i64>,
    /// When `pulls` was, which is longer ago while the forge doesn't answer.
    pub read: Option<i64>,
    pub reading: bool,
    /// When this reading began, and how many seconds the last one took.
    began: i64,
    took: i64,
}

impl Listed {
    /// Whether looking at it reads it again. What costs a forge two minutes isn't asked for every
    /// two minutes.
    fn is_stale(&self, now: i64) -> bool {
        let fresh = FRESH.max(self.took.saturating_mul(SLOWER));
        self.at.is_none_or(|at| now - at > fresh) && !self.reading
    }
}

/// One pull request's details, as last read.
#[derive(Clone, Debug, Default)]
pub struct Detailed {
    pub details: Option<Arc<Details>>,
    pub problem: Option<Problem>,
    pub reading: bool,
}

/// What came of something the user did.
#[derive(Clone, Debug)]
pub enum Done {
    Changed {
        ticket: Ticket,
        pull: PullId,
        change: Change,
        result: Result<(), Problem>,
        /// What was known by then, which doesn't have it yet. Newer details can have come with this.
        before: Option<Arc<Details>>,
    },
    Opened {
        ticket: Ticket,
        result: Result<PullId, Problem>,
    },
}

/// Every pull request the window knows. One for the window, shared by its tabs.
pub struct Pulls {
    /// Started when the user first looks.
    service: Option<ForgeService>,
    folders: Vec<PathBuf>,
    /// Folders that are there besides the user's own, in a demo.
    always: Vec<PathBuf>,
    places: Option<Vec<Place>>,
    lists: BTreeMap<Repository, Listed>,
    details: HashMap<PullId, Detailed>,
    choices: HashMap<Repository, Result<Arc<Choices>, Problem>>,
    next_ticket: Ticket,
    /// The changes on their way.
    changing: BTreeMap<Ticket, Changing>,
    /// The new pull requests on their way.
    opening: HashSet<Ticket>,
    /// Why the last review of a pull request didn't arrive.
    refused: HashMap<PullId, Problem>,
    /// How many views show lists now.
    watchers: usize,
    _again: Option<Task<()>>,
}

impl EventEmitter<Done> for Pulls {}

struct Changing {
    pull: PullId,
    change: Change,
    held: Held,
}

struct Shared(Entity<Pulls>);

impl Global for Shared {}

/// The window's pull requests.
pub fn shared(cx: &mut App) -> Entity<Pulls> {
    if let Some(shared) = cx.try_global::<Shared>() {
        return shared.0.clone();
    }
    let pulls = cx.new(|_| Pulls::new());
    cx.set_global(Shared(pulls.clone()));
    pulls
}

/// The same, if anything has asked for it yet.
pub fn known(cx: &App) -> Option<&Entity<Pulls>> {
    Some(&cx.try_global::<Shared>()?.0)
}

/// Makes the service, given what wakes the window. A test and a demo put their own here.
type Start = Box<dyn Fn(Box<dyn Fn() + Send + Sync>) -> ForgeService>;

struct Starts(Start);

impl Global for Starts {}

/// Has the window ask `start`'s forges in place of those on the web.
#[cfg(any(test, feature = "pictures"))]
pub fn start_with(
    start: impl Fn(Box<dyn Fn() + Send + Sync>) -> ForgeService + 'static,
    cx: &mut App,
) {
    cx.set_global(Starts(Box::new(start)));
}

/// What signs in to a forge is what signs git in to the remote.
pub struct Clones(pub Option<Tokens>);

impl Local for Clones {
    fn remotes(&self, folder: &Path) -> Vec<LocalRemote> {
        (cairn_repo::remotes_in(folder).into_iter())
            .map(|(name, url)| LocalRemote { name, url })
            .collect()
    }

    fn sign_in(&self, folder: &Path, url: &str) -> Result<Option<SignInWith>, String> {
        let found = cairn_repo::sign_in(folder, url, self.0.as_ref())?;
        Ok(found.map(|found| SignInWith {
            username: found.username,
            secret: found.secret,
        }))
    }
}

impl Pulls {
    fn new() -> Self {
        Self {
            service: None,
            folders: Vec::new(),
            always: Vec::new(),
            places: None,
            lists: BTreeMap::new(),
            details: HashMap::new(),
            choices: HashMap::new(),
            next_ticket: 1,
            changing: BTreeMap::new(),
            opening: HashSet::new(),
            refused: HashMap::new(),
            watchers: 0,
            _again: None,
        }
    }

    fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let service = self.service.get_or_insert_with(|| {
            // A bounded channel of one: wakes that arrive before the window runs coalesce.
            let (wake, woken) = async_channel::bounded(1);
            cx.spawn(async move |this, cx| {
                while woken.recv().await.is_ok() {
                    if this
                        .update(cx, |this: &mut Self, cx| this.drain(cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            let wake = move || {
                let _ = wake.try_send(());
            };
            match cx.try_global::<Starts>() {
                Some(starts) => starts.0(Box::new(wake)),
                None => ForgeService::start(wake, Clones(accounts::tokens(cx)), Web),
            }
        });
        service.send(ask);
    }

    #[cfg(feature = "pictures")]
    pub fn always(&mut self, folders: Vec<PathBuf>) {
        self.always = folders;
    }

    /// These are the clones the user has, the most recent first. Asks nothing until they look.
    pub fn set_folders(&mut self, mut folders: Vec<PathBuf>, cx: &mut Context<Self>) {
        for folder in &self.always {
            if !folders.contains(folder) {
                folders.push(folder.clone());
            }
        }
        if folders == self.folders {
            return;
        }
        self.folders = folders;
        if self.service.is_some() {
            self.ask(Ask::Watch(self.folders.clone()), cx);
        }
    }

    /// The user looks at pull requests: reads every list that isn't fresh.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        if self.places.is_none() {
            if !self.folders.is_empty() || self.service.is_none() {
                self.ask(Ask::Watch(self.folders.clone()), cx);
            }
            return;
        }
        let now = when::now();
        let stale: Vec<Repository> = (self.lists.iter())
            .filter(|(_, list)| list.is_stale(now))
            // One that was asked too often is left alone until it answers again.
            .filter(|(_, list)| {
                !matches!(list.problem, Some(Problem::Limited { until: Some(until) }) if until > now)
            })
            .map(|(repository, _)| repository.clone())
            .collect();
        for repository in stale {
            self.ask(Ask::Pulls(repository), cx);
        }
    }

    /// A view shows lists from now on: they are read again every so often until as many views have
    /// called [`unwatch`](Self::unwatch).
    pub fn watch(&mut self, cx: &mut Context<Self>) {
        self.watchers += 1;
        self.look(cx);
        if self.watchers == 1 {
            self._again = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(EVERY).await;
                    if this.update(cx, |this, cx| this.look(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
    }

    pub fn unwatch(&mut self) {
        self.watchers = self.watchers.saturating_sub(1);
        if self.watchers == 0 {
            self._again = None;
        }
    }

    /// The user wants everything read again now.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.ask(Ask::Watch(self.folders.clone()), cx);
    }

    /// The user saved a token: whatever nobody was let in to is asked again with it.
    pub fn signed_in(&mut self, cx: &mut Context<Self>) {
        if self.service.is_some() {
            self.ask(Ask::SignedIn, cx);
        }
    }

    /// The repositories on a forge the user has a clone of. `None` until that is known.
    pub fn places(&self) -> Option<&[Place]> {
        self.places.as_deref()
    }

    pub fn place_of(&self, repository: &Repository) -> Option<&Place> {
        let mut places = self.places.iter().flatten();
        places.find(|place| place.repository == *repository)
    }

    /// The remote a repository is by that name in this clone, which can be another than the place's:
    /// a second clone can call its remotes something else.
    pub fn remote_in(&self, clone: &RepoModel, repository: &Repository) -> Option<String> {
        let own = self.place_of(repository)?.remote.clone();
        let is_it = |remote: &String| {
            let at = clone.remote_url(remote).and_then(Repository::locate);
            matches!(at, Some(Located::On(at) | Located::Perhaps(at)) if at == *repository)
        };
        if is_it(&own) {
            return Some(own);
        }
        let found = clone.remotes().into_iter().find(is_it);
        found.or(Some(own))
    }

    pub fn list(&self, repository: &Repository) -> Option<&Listed> {
        self.lists.get(repository)
    }

    /// Every open pull request there is, by repository.
    pub fn all(&self) -> impl Iterator<Item = &Pull> {
        let lists = self.lists.values().filter_map(|list| list.pulls.as_ref());
        lists.flat_map(|pulls| pulls.iter())
    }

    /// Whether any list is being read.
    pub fn is_reading(&self) -> bool {
        self.lists.values().any(|list| list.reading)
    }

    /// How many wait for the user. 0 until they first looked.
    pub fn yours(&self) -> usize {
        (self.all())
            .filter(|pull| matches!(pull.turn(), Turn::Yours(_)))
            .count()
    }

    /// What is known of a pull request: its details' word first, since that is newer.
    pub fn find(&self, id: &PullId) -> Option<&Pull> {
        let detailed = self.details.get(id).and_then(|own| own.details.as_ref());
        detailed.map(|details| &details.pull).or_else(|| {
            let pulls = self.lists.get(&id.repository)?.pulls.as_ref()?;
            pulls.iter().find(|pull| pull.id == *id)
        })
    }

    /// The open pull request of a branch, by its short name, if the list knows one.
    pub fn of_branch(&self, repository: &Repository, branch: &str) -> Option<&Pull> {
        let pulls = self.lists.get(repository)?.pulls.as_ref()?;
        (pulls.iter()).find(|pull| pull.source.fork.is_none() && pull.source.name == branch)
    }

    pub fn details(&self, id: &PullId) -> Option<&Detailed> {
        self.details.get(id)
    }

    /// Reads a pull request's details, now and not only when they are old.
    pub fn ask_details(&mut self, id: &PullId, cx: &mut Context<Self>) {
        self.details.entry(id.clone()).or_default().reading = true;
        self.ask(Ask::Details(id.clone()), cx);
        cx.notify();
    }

    pub fn choices(&self, repository: &Repository) -> Option<&Result<Arc<Choices>, Problem>> {
        self.choices.get(repository)
    }

    pub fn ask_choices(&mut self, repository: &Repository, cx: &mut Context<Self>) {
        self.ask(Ask::Choices(repository.clone()), cx);
    }

    /// Does this to a pull request. [`Done::Changed`] says how it went. What the user wrote for it is
    /// kept until the forge has taken it, whether or not the tab it came from is still there then.
    pub fn change(
        &mut self,
        pull: &PullId,
        change: Change,
        held: Held,
        cx: &mut Context<Self>,
    ) -> Ticket {
        let ticket = self.ticket();
        if let Change::Review { .. } = &change {
            self.refused.remove(pull);
        }
        if !held.words.is_empty() {
            kept::change(pull, cx, |kept| kept.sending(&held));
        }
        self.changing.insert(
            ticket,
            Changing {
                pull: pull.clone(),
                change: change.clone(),
                held,
            },
        );
        self.ask(
            Ask::Change {
                ticket,
                pull: pull.clone(),
                change,
            },
            cx,
        );
        cx.notify();
        ticket
    }

    /// Whether anything the user did has no answer yet.
    pub fn is_sending(&self) -> bool {
        !self.changing.is_empty() || !self.opening.is_empty()
    }

    /// Whether a review of it is on its way, from whichever tab.
    pub fn is_reviewing(&self, pull: &PullId) -> bool {
        let review = |own: &Changing| matches!(own.change, Change::Review { .. });
        (self.changing.values()).any(|own| own.pull == *pull && review(own))
    }

    /// Why the last review of it didn't arrive. Gone with the next try.
    pub fn review_refused(&self, pull: &PullId) -> Option<&Problem> {
        self.refused.get(pull)
    }

    /// Opens a pull request. [`Done::Opened`] says how it went.
    pub fn open(
        &mut self,
        repository: &Repository,
        new: NewPull,
        cx: &mut Context<Self>,
    ) -> Ticket {
        let ticket = self.ticket();
        self.opening.insert(ticket);
        self.ask(
            Ask::Open {
                ticket,
                repository: repository.clone(),
                new,
            },
            cx,
        );
        ticket
    }

    fn ticket(&mut self) -> Ticket {
        self.next_ticket += 1;
        self.next_ticket
    }

    fn drain(&mut self, cx: &mut Context<Self>) {
        let answers = self.service.as_ref().map(|service| service.drain());
        for answer in answers.into_iter().flatten() {
            match answer {
                Answer::Places(places) => {
                    let known = |repository: &Repository| {
                        places.iter().any(|place| place.repository == *repository)
                    };
                    self.lists.retain(|repository, _| known(repository));
                    for place in &places {
                        self.lists.entry(place.repository.clone()).or_default();
                    }
                    self.places = Some(places);
                }
                Answer::Reading {
                    repository,
                    reading,
                } => {
                    if let Some(list) = self.lists.get_mut(&repository) {
                        list.reading = reading;
                        if reading {
                            list.began = when::now();
                        }
                    }
                }
                Answer::Pulls {
                    repository,
                    result: Ok(part),
                    at,
                    whole: false,
                } => {
                    if let Some(list) = self.lists.get_mut(&repository) {
                        list.pulls = Some(with_part(list.pulls.take(), &part));
                        list.read.get_or_insert(at);
                    }
                }
                Answer::Pulls {
                    repository,
                    result,
                    at,
                    whole: _,
                } => {
                    if let Some(list) = self.lists.get_mut(&repository) {
                        list.at = Some(at);
                        list.took = at - list.began;
                        match result {
                            Ok(pulls) => {
                                list.pulls = Some(pulls);
                                list.read = Some(at);
                                list.problem = None;
                            }
                            Err(problem) => list.problem = Some(problem),
                        }
                    }
                }
                Answer::Details { pull, result } => {
                    let own = self.details.entry(pull).or_default();
                    own.reading = false;
                    match result {
                        Ok(details) => {
                            own.details = Some(details);
                            own.problem = None;
                        }
                        Err(problem) => own.problem = Some(problem),
                    }
                }
                Answer::Changed {
                    ticket,
                    pull,
                    result,
                } => {
                    let done = self.changing.remove(&ticket);
                    if let Some(Changing { change, held, .. }) = done {
                        kept::change(&pull, cx, |kept| {
                            kept.answered(&held, result.is_ok());
                            if let (Change::Review { head, .. }, Ok(())) = (&change, &result) {
                                kept.seen = Some(head.clone());
                            }
                        });
                        if let (Change::Review { .. }, Err(problem)) = (&change, &result) {
                            self.refused.insert(pull.clone(), problem.clone());
                        }
                        let before = self.details.get(&pull);
                        let before = before.and_then(|own| own.details.clone());
                        cx.emit(Done::Changed {
                            before,
                            ticket,
                            pull,
                            change,
                            result,
                        });
                    }
                }
                Answer::Opened { ticket, result, .. } => {
                    self.opening.remove(&ticket);
                    cx.emit(Done::Opened { ticket, result });
                }
                Answer::Choices { repository, result } => {
                    self.choices.insert(repository, result);
                }
            }
        }
        cx.notify();
    }
}

/// What is known of a list while it is read again and only `part` of it has come in. One that isn't
/// in it may still come, so none goes before the list is whole.
fn with_part(known: Option<Arc<Vec<Pull>>>, part: &[Pull]) -> Arc<Vec<Pull>> {
    let new: HashSet<u64> = part.iter().map(|pull| pull.id.number).collect();
    let mut pulls = part.to_vec();
    let known = known.iter().flat_map(|known| known.iter());
    pulls.extend(known.filter(|pull| !new.contains(&pull.id.number)).cloned());
    pulls.sort_by_key(|pull| std::cmp::Reverse(pull.updated));
    Arc::new(pulls)
}

#[cfg(test)]
mod tests {
    use cairn_forge::fake;

    use super::*;

    #[test]
    fn a_part_of_a_list_takes_nothing_from_what_is_known() {
        let Some(Located::On(at)) = Repository::locate("https://codeberg.org/acme/quill") else {
            panic!("it is on Codeberg");
        };
        let pull = |number: u64, title: &str| Pull {
            updated: number as i64,
            ..fake::pull(&at, number, title, "mira")
        };
        let known = Some(Arc::new(vec![pull(3, "Three"), pull(1, "One")]));
        let known = with_part(known, &[pull(4, "Four"), pull(3, "Three, again")]);
        let titles: Vec<&str> = known.iter().map(|pull| pull.title.as_str()).collect();
        assert_eq!(titles, ["Four", "Three, again", "One"]);
        assert_eq!(with_part(None, &known), known);
    }

    #[test]
    fn a_list_that_takes_long_is_read_less_often() {
        let mut list = Listed::default();
        assert!(list.is_stale(1000));
        list.at = Some(1000);
        assert!(!list.is_stale(1060) && list.is_stale(1061));
        list.took = 50;
        assert!(!list.is_stale(1500) && list.is_stale(1501));
        list.reading = true;
        assert!(!list.is_stale(9000));
    }
}
