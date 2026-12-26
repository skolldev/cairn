//! Asks forges on threads of its own, for every repository the window knows.
//!
//! What is asked twice while it is being read is read once more after that, and not twice, so a list
//! can be asked for as often as anybody looks at it. A change is never dropped or repeated, and those
//! to one pull request are made one after the other, as the user made them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::http::Client;
use crate::{
    Change, Choices, Details, Forge, Located, NewPull, Problem, Pull, PullId, Repository, SignIn,
    Site, azure::Azure, forgejo::Forgejo, github::GitHub, plain,
};

/// How many requests run side by side: a few repositories' lists, and what the user just asked for.
const THREADS: usize = 6;
/// How many of them may read lists. A large one can take a forge a minute, and the user, who has
/// opened one pull request meanwhile, waits for none of that.
const LISTING: usize = THREADS - 2;
/// How long it is remembered that nobody is signed in, or that a host is no forge. Git Credential
/// Manager can take a second to say so, and is asked for every list and every pull request.
const A_WHILE: Duration = Duration::from_secs(30);
/// How many hosts are asked at once what they are.
const ASKED: usize = 8;

/// A remote of a folder.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalRemote {
    pub name: String,
    pub url: String,
}

/// Without the URL, which can have a password in it.
impl std::fmt::Debug for LocalRemote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = &self.name;
        f.debug_struct("LocalRemote")
            .field("name", name)
            .finish_non_exhaustive()
    }
}

/// What signs in to an https remote.
#[derive(Clone, PartialEq, Eq)]
pub struct SignInWith {
    pub username: String,
    pub secret: String,
}

/// Shows neither: a token can be the username too.
impl std::fmt::Debug for SignInWith {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignInWith(..)")
    }
}

/// What this crate has to know of the user's computer. Called on the service's threads.
pub trait Local: Send + Sync {
    /// The remotes of the repository in this folder, or none if there isn't one any more.
    fn remotes(&self, folder: &Path) -> Vec<LocalRemote>;

    /// What git would send the https remote at `url` from this folder, without asking the user
    /// anything. `None` if git has nothing to send.
    fn sign_in(&self, folder: &Path, url: &str) -> Result<Option<SignInWith>, String>;
}

/// Finds forges and signs in to them. [`Web`] is the real one.
pub trait Connect: Send + Sync {
    /// The repository a remote's URL names, if it is on a forge. May ask the host what it is.
    fn locate(&self, remote_url: &str) -> Option<Repository>;

    fn connect(&self, repository: &Repository, with: Option<SignInWith>) -> Arc<dyn Forge>;
}

/// A repository on a forge that the user has a clone of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub repository: Repository,
    /// The clone's folder, and the remote's name in it.
    pub folder: PathBuf,
    pub remote: String,
}

/// Which change an [`Answer`] is to. The caller numbers them.
pub type Ticket = u64;

/// Something the window wants to know, or to have done.
#[derive(Clone, Debug)]
pub enum Ask {
    /// These are the folders whose pull requests to list, in place of those named before.
    /// [`Answer::Places`] says which are on a forge, and [`Answer::Pulls`] follows for each.
    Watch(Vec<PathBuf>),
    /// List them all again.
    Refresh,
    /// List this one's again.
    Pulls(Repository),
    Details(PullId),
    Change {
        ticket: Ticket,
        pull: PullId,
        change: Change,
    },
    Open {
        ticket: Ticket,
        repository: Repository,
        new: NewPull,
    },
    Choices(Repository),
    /// The user has signed in anew: forget every sign-in and list them all again.
    SignedIn,
}

#[derive(Clone, Debug)]
pub enum Answer {
    /// In the order of the folders.
    Places(Vec<Place>),
    /// Something is being read for this repository's list, or no more.
    Reading {
        repository: Repository,
        reading: bool,
    },
    Pulls {
        repository: Repository,
        result: Result<Arc<Vec<Pull>>, Problem>,
        /// When it was read, in seconds since 1970.
        at: i64,
        /// Every open one is in it. If not, these have come in so far of a list that is still being
        /// read, and nothing is said of the others.
        whole: bool,
    },
    Details {
        pull: PullId,
        result: Result<Arc<Details>, Problem>,
    },
    /// The new details and the new list follow by themselves.
    Changed {
        ticket: Ticket,
        pull: PullId,
        result: Result<(), Problem>,
    },
    Opened {
        ticket: Ticket,
        repository: Repository,
        result: Result<PullId, Problem>,
    },
    Choices {
        repository: Repository,
        result: Result<Arc<Choices>, Problem>,
    },
}

/// A read that answers the same question however often it is asked.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Read {
    Pulls(Repository),
    Details(PullId),
    Choices(Repository),
}

type Work = Box<dyn FnOnce(&Arc<Shared>) + Send>;

/// A forge, and what the user is signed in to it with, or why that can't be found out.
#[derive(Clone)]
struct Connected {
    forge: Result<Arc<dyn Forge>, Problem>,
    with: Option<SignInWith>,
    /// When to ask for the sign-in again. `None` as long as the forge takes it.
    until: Option<Instant>,
    /// The forge has taken it, so when it no longer does there is most likely a newer one.
    worked: bool,
}

impl Connected {
    fn is_good(&self) -> bool {
        self.until.is_none_or(|until| Instant::now() < until)
    }
}

#[derive(Default)]
struct State {
    /// What the user waits for goes in front.
    queue: VecDeque<Work>,
    /// The same for reading lists, which only some of the threads do.
    lists: VecDeque<Work>,
    listing: usize,
    /// The pull requests that are being changed, and the changes that wait for that.
    changes: HashMap<PullId, VecDeque<Work>>,
    /// The reads that are queued or running, and whether each is wanted once more after that.
    reads: HashMap<Read, bool>,
    folders: Vec<PathBuf>,
    places: Vec<Place>,
    /// What each remote's URL turned out to be, and when.
    located: HashMap<String, (Option<Repository>, Instant)>,
    forges: HashMap<Repository, Connected>,
    /// How often the user has signed in anew. What was found out before is not kept after it.
    sign_ins: u64,
    answers: Vec<Answer>,
    closing: bool,
}

struct Shared {
    state: Mutex<State>,
    more: Condvar,
    wake: Box<dyn Fn() + Send + Sync>,
    local: Box<dyn Local>,
    connect: Box<dyn Connect>,
}

/// Every pull request the window shows comes through here. One for the whole app.
pub struct ForgeService {
    shared: Arc<Shared>,
}

impl ForgeService {
    /// Starts the threads. `wake` is called from one of them when there are answers to
    /// [`drain`](Self::drain). Nothing is asked of any forge before an [`Ask`].
    pub fn start(
        wake: impl Fn() + Send + Sync + 'static,
        local: impl Local + 'static,
        connect: impl Connect + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            more: Condvar::new(),
            wake: Box::new(wake),
            local: Box::new(local),
            connect: Box::new(connect),
        });
        for ix in 0..THREADS {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name(format!("forge-{ix}"))
                .spawn(move || work(&shared))
                .expect("start a forge thread");
        }
        Self { shared }
    }

    pub fn send(&self, ask: Ask) {
        let shared = &self.shared;
        match ask {
            Ask::Watch(folders) => {
                shared.state().folders = folders;
                shared.push(locate);
            }
            Ask::Refresh => shared.push(locate),
            Ask::SignedIn => {
                {
                    let mut state = shared.state();
                    state.forges.clear();
                    state.sign_ins += 1;
                }
                shared.push(locate);
            }
            Ask::Pulls(repository) => shared.read(Read::Pulls(repository), true),
            Ask::Details(pull) => shared.read(Read::Details(pull), true),
            Ask::Choices(repository) => shared.read(Read::Choices(repository), true),
            Ask::Change {
                ticket,
                pull,
                change,
            } => shared.change(pull.clone(), move |shared| {
                let result =
                    shared.ask(&pull.repository, |forge| forge.change(pull.number, &change));
                let result = match (&change, result) {
                    // Deleted already, on the web or by a request whose answer was lost.
                    (Change::DeleteComment { .. }, Err(Problem::NotFound)) => Ok(()),
                    (_, result) => result,
                };
                shared.answer(Answer::Changed {
                    ticket,
                    pull: pull.clone(),
                    result,
                });
                shared.read(Read::Details(pull.clone()), true);
                shared.read(Read::Pulls(pull.repository), true);
            }),
            Ask::Open {
                ticket,
                repository,
                new,
            } => shared.push(move |shared| {
                let result = shared
                    .ask(&repository, |forge| forge.open(&new))
                    .map(|number| PullId {
                        repository: repository.clone(),
                        number,
                    });
                shared.answer(Answer::Opened {
                    ticket,
                    repository: repository.clone(),
                    result,
                });
                shared.read(Read::Pulls(repository), true);
            }),
        }
    }

    /// The answers since the last call, in order.
    pub fn drain(&self) -> Vec<Answer> {
        std::mem::take(&mut self.shared.state().answers)
    }
}

/// The threads end by themselves once the request each is in has its answer. Nobody waits for them.
impl Drop for ForgeService {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        state.closing = true;
        state.queue.clear();
        state.lists.clear();
        state.changes.clear();
        self.shared.more.notify_all();
    }
}

fn work(shared: &Arc<Shared>) {
    let mut state = shared.state();
    loop {
        if state.closing {
            return;
        }
        let lists = state.queue.is_empty() && state.listing < LISTING;
        let work = match lists {
            true => state.lists.pop_front(),
            false => state.queue.pop_front(),
        };
        match work {
            Some(work) => {
                state.listing += usize::from(lists);
                drop(state);
                // One forge's odd answer must not end the thread that asks the others.
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(shared))).is_err()
                {
                    tracing::error!("a forge request panicked");
                }
                state = shared.state();
                state.listing -= usize::from(lists);
            }
            None => {
                state = (shared.more.wait(state)).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, work: impl FnOnce(&Arc<Shared>) + Send + 'static) {
        let mut state = self.state();
        if !state.closing {
            state.queue.push_front(Box::new(work));
            self.more.notify_one();
        }
    }

    fn push_list(&self, soon: bool, work: Work) {
        let mut state = self.state();
        if state.closing {
            return;
        }
        match soon {
            true => state.lists.push_front(work),
            false => state.lists.push_back(work),
        }
        self.more.notify_one();
    }

    /// Queues a change to `pull`, after those that are on their way.
    fn change(&self, pull: PullId, work: impl FnOnce(&Arc<Shared>) + Send + 'static) {
        if let Some(line) = self.state().changes.get_mut(&pull) {
            line.push_back(Box::new(work));
            return;
        }
        self.state().changes.insert(pull.clone(), VecDeque::new());
        self.push(move |shared| {
            work(shared);
            loop {
                let mut state = shared.state();
                let next = (state.changes.get_mut(&pull)).and_then(VecDeque::pop_front);
                let Some(next) = next else {
                    state.changes.remove(&pull);
                    return;
                };
                drop(state);
                next(shared);
            }
        });
    }

    fn answer(&self, answer: Answer) {
        self.state().answers.push(answer);
        (self.wake)();
    }

    /// Queues a read, or has the one that runs already be followed by another.
    fn read(&self, read: Read, soon: bool) {
        {
            let mut state = self.state();
            if let Some(again) = state.reads.get_mut(&read) {
                *again = true;
                return;
            }
            state.reads.insert(read.clone(), false);
        }
        if let Read::Pulls(repository) = &read {
            let (repository, reading) = (repository.clone(), true);
            self.answer(Answer::Reading {
                repository,
                reading,
            });
        }
        let is_list = matches!(read, Read::Pulls(_));
        let work = move |shared: &Arc<Shared>| {
            // Ends the read whatever happens in it.
            let ended = Ended(shared, read.clone());
            // Asked again while it was queued: this answers that too.
            if let Some(again) = shared.state().reads.get_mut(&read) {
                *again = false;
            }
            shared.run(&read);
            drop(ended);
        };
        match is_list {
            true => self.push_list(soon, Box::new(work)),
            false => self.push(work),
        }
    }

    fn run(&self, read: &Read) {
        match read {
            Read::Pulls(repository) => {
                let answer = |mut result: Result<Vec<Pull>, Problem>, whole| {
                    result.iter_mut().flatten().for_each(plain::pull);
                    self.answer(Answer::Pulls {
                        repository: repository.clone(),
                        result: result.map(|pulls| Arc::new(once(pulls))),
                        at: plain::now(),
                        whole,
                    });
                };
                let part = |pulls| answer(Ok(pulls), false);
                answer(
                    self.ask(repository, |forge| forge.pulls_in_parts(&part)),
                    true,
                );
            }
            Read::Details(pull) => {
                let mut result = self.ask(&pull.repository, |forge| forge.details(pull.number));
                result.iter_mut().for_each(plain::details);
                self.answer(Answer::Details {
                    pull: pull.clone(),
                    result: result.map(Arc::new),
                });
            }
            Read::Choices(repository) => {
                let mut result = self.ask(repository, |forge| forge.choices());
                result.iter_mut().for_each(plain::choices);
                self.answer(Answer::Choices {
                    repository: repository.clone(),
                    result: result.map(Arc::new),
                });
            }
        }
    }

    /// Asks the forge a repository is on. If it no longer takes a sign-in that it took before, it is
    /// asked once more with what git has now: a token that a credential helper renews lives for an
    /// hour. What was refused for that has changed nothing, so this repeats no change.
    fn ask<T>(
        &self,
        repository: &Repository,
        question: impl Fn(&dyn Forge) -> Result<T, Problem>,
    ) -> Result<T, Problem> {
        let ask = || {
            let connected = self.forge(repository);
            let forge = connected.forge.clone()?;
            let answer = question(&*forge);
            let refused = matches!(answer, Err(Problem::SignIn(_)));
            if connected.with.is_none() || !self.note(repository, &forge, refused) {
                return answer;
            }
            let now = self.forge(repository);
            match now.forge {
                Ok(forge) if now.with.is_some() && now.with != connected.with => question(&*forge),
                _ => answer,
            }
        };
        // Whoever asked waits for an answer, whatever happens here.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(ask)).unwrap_or_else(|_| {
            tracing::error!("a forge request panicked");
            Err(Problem::Broken("it is nothing Cairn expected".to_owned()))
        })
    }

    /// Notes how a forge took its sign-in, and returns whether to try another.
    fn note(&self, repository: &Repository, forge: &Arc<dyn Forge>, refused: bool) -> bool {
        let mut state = self.state();
        let Some(known) = state.forges.get_mut(repository) else {
            return refused;
        };
        if !matches!(&known.forge, Ok(known) if Arc::ptr_eq(known, forge)) {
            // Somebody else has found that out meanwhile.
            return refused;
        }
        if !refused {
            known.worked = true;
            known.until = None;
            return false;
        }
        let now = Instant::now();
        // One that has never worked is most likely what git still has.
        known.until = Some(if known.worked { now } else { now + A_WHILE });
        known.worked
    }

    /// What a remote's URL is known to be. That a host is no forge is only believed for a while, since
    /// one that didn't answer looks the same.
    fn located(&self, url: &str) -> Option<Option<Repository>> {
        let state = self.state();
        let (found, at) = state.located.get(url)?;
        let stands = found.is_some() || at.elapsed() < A_WHILE;
        stands.then(|| found.clone())
    }

    fn look_at(&self, url: &str) {
        let found = self.connect.locate(url);
        let mut state = self.state();
        state
            .located
            .insert(url.to_owned(), (found, Instant::now()));
    }

    /// The forge a repository is on, signed in to once.
    fn forge(&self, repository: &Repository) -> Connected {
        let (folder, sign_ins) = {
            let state = self.state();
            let known = state.forges.get(repository);
            if let Some(known) = known.filter(|known| known.is_good()) {
                return known.clone();
            }
            let mut places = state.places.iter();
            let place = places.find(|place| place.repository == *repository);
            (place.map(|place| place.folder.clone()), state.sign_ins)
        };
        let known_place = folder.is_some();
        let with = match folder.filter(|_| keeps_secrets(&repository.origin)) {
            Some(folder) => self.local.sign_in(&folder, &repository.clone_url()),
            None => Ok(None),
        };
        let until = match &with {
            Ok(Some(_)) => None,
            _ => Some(Instant::now() + A_WHILE),
        };
        let connected = match with {
            Ok(with) => Connected {
                forge: Ok(self.connect.connect(repository, with.clone())),
                with,
                until,
                worked: false,
            },
            Err(said) => Connected {
                forge: Err(Problem::SignIn(Some(said))),
                with: None,
                until,
                worked: false,
            },
        };
        let mut state = self.state();
        if known_place && state.sign_ins == sign_ins {
            state.forges.insert(repository.clone(), connected.clone());
        }
        connected
    }
}

struct Ended<'a>(&'a Arc<Shared>, Read);

impl Drop for Ended<'_> {
    fn drop(&mut self) {
        let Ended(shared, read) = self;
        let again = shared.state().reads.remove(read) == Some(true);
        if again {
            shared.read(read.clone(), true);
        } else if let Read::Pulls(repository) = read {
            shared.answer(Answer::Reading {
                repository: repository.clone(),
                reading: false,
            });
        }
    }
}

/// Finds out which of the folders are on a forge, and lists their pull requests. A host that has to
/// be asked can take its time, or be on a network the user isn't on now: the others don't wait.
fn locate(shared: &Arc<Shared>) {
    let folders = shared.state().folders.clone();
    let remotes: Vec<(&PathBuf, LocalRemote)> = (folders.iter())
        .flat_map(|folder| {
            let remotes = chosen(shared.local.remotes(folder));
            remotes.into_iter().map(move |remote| (folder, remote))
        })
        .collect();
    let mut to_ask: Vec<&str> = Vec::new();
    for (_, LocalRemote { url, .. }) in &remotes {
        if shared.located(url).is_some() {
            continue;
        }
        match Repository::locate(url) {
            Some(Located::Perhaps(_)) if !to_ask.contains(&url.as_str()) => to_ask.push(url),
            Some(Located::Perhaps(_)) => {}
            _ => shared.look_at(url),
        }
    }
    let known = || {
        let mut places: Vec<Place> = Vec::new();
        for (folder, remote) in &remotes {
            if let Some(Some(repository)) = shared.located(&remote.url)
                && !places.iter().any(|place| place.repository == repository)
            {
                places.push(Place {
                    repository,
                    folder: (*folder).clone(),
                    remote: remote.name.clone(),
                });
            }
        }
        places
    };
    let mut places = known();
    if !to_ask.is_empty() {
        // That there is nothing isn't known before everybody has answered.
        if !places.is_empty() && !show(shared, &folders, &places, &[]) {
            return;
        }
        std::thread::scope(|scope| {
            for some in to_ask.chunks(to_ask.len().div_ceil(ASKED)) {
                scope.spawn(|| some.iter().for_each(|url| shared.look_at(url)));
            }
        });
        let before = std::mem::replace(&mut places, known());
        if !before.is_empty() && before == places {
            return;
        }
        show(shared, &folders, &places, &before);
    } else {
        show(shared, &folders, &places, &[]);
    }
}

/// Says where there are pull requests, and lists those that `before` doesn't have. False if the
/// folders are others by now, for which another call answers.
fn show(shared: &Arc<Shared>, of: &[PathBuf], places: &[Place], before: &[Place]) -> bool {
    {
        let mut state = shared.state();
        if state.folders != of {
            return false;
        }
        state.places = places.to_vec();
    }
    shared.answer(Answer::Places(places.to_vec()));
    let new = places.iter().filter(|place| !before.contains(place));
    for place in new {
        shared.read(Read::Pulls(place.repository.clone()), false);
    }
    true
}

/// The remotes whose pull requests are the user's business: their own and the one it was forked
/// from, not those of everybody they ever fetched from.
fn chosen(mut remotes: Vec<LocalRemote>) -> Vec<LocalRemote> {
    let is_usual = |remote: &LocalRemote| matches!(remote.name.as_str(), "origin" | "upstream");
    if remotes.iter().any(is_usual) {
        remotes.retain(is_usual);
    } else {
        remotes.truncate(1);
    }
    remotes
}

/// Each only once: one that changed while the pages of a list were read can be on two of them.
fn once(mut pulls: Vec<Pull>) -> Vec<Pull> {
    let mut seen = HashSet::new();
    pulls.retain(|pull| seen.insert(pull.id.number));
    pulls
}

/// Whether a sign-in stays between the two: over https, or on this machine.
fn keeps_secrets(origin: &str) -> bool {
    let host = |scheme: &str| origin.strip_prefix(scheme);
    host("https://").is_some()
        || host("http://").is_some_and(|host| {
            let host = host.split(':').next().unwrap_or_default();
            host == "localhost" || host == "127.0.0.1"
        })
}

/// The forges on the web.
#[derive(Clone, Copy, Debug, Default)]
pub struct Web;

impl Connect for Web {
    fn locate(&self, remote_url: &str) -> Option<Repository> {
        match Repository::locate(remote_url)? {
            Located::On(repository) => Some(repository),
            Located::Perhaps(repository) => {
                let host = Client::new(&repository.origin, None);
                let version = host.get("/api/v1/version").ok()?;
                version.json.get("version")?.as_str()?;
                Some(repository)
            }
        }
    }

    fn connect(&self, repository: &Repository, with: Option<SignInWith>) -> Arc<dyn Forge> {
        match repository.site {
            Site::GitHub => {
                let sign_in = with.map(|with| SignIn::Bearer(with.secret));
                Arc::new(GitHub::new(repository, sign_in))
            }
            // Git Credential Manager signs in with an OAuth token, which is a JWT, and not with a
            // personal access token unless it is told to.
            Site::AzureDevOps => {
                let sign_in = with.map(|with| match is_jwt(&with.secret) {
                    true => SignIn::Bearer(with.secret),
                    false => SignIn::Basic {
                        username: String::new(),
                        secret: with.secret,
                    },
                });
                Arc::new(Azure::new(repository, sign_in))
            }
            // The password git uses can be the account's own, which only Basic takes. A token
            // works there too.
            Site::Forgejo => {
                let sign_in = with.map(|with| SignIn::Basic {
                    username: with.username,
                    secret: with.secret,
                });
                Arc::new(Forgejo::new(repository, sign_in))
            }
        }
    }
}

fn is_jwt(secret: &str) -> bool {
    secret.starts_with("eyJ") && secret.split('.').count() == 3
}
