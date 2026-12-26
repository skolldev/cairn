//! The service between the window and the forges: what is asked in what order, with which sign-in,
//! and that everything that is asked gets an answer.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cairn_core::Oid;
use cairn_forge::*;

const PATIENCE: Duration = Duration::from_secs(20);

/// Holds whoever waits for it until it is opened.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    fn open(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }

    fn wait(&self) {
        let shut = self.0.0.lock().unwrap();
        let (open, _) = (self.0.1)
            .wait_timeout_while(shut, PATIENCE, |open| !*open)
            .unwrap();
        assert!(*open, "nobody opened the gate");
    }
}

/// What the service asks of git, of hosts and of forges, one line each.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn add(&self, line: impl Into<String>) {
        self.0.lock().unwrap().push(line.into());
    }

    fn count(&self, line: &str) -> usize {
        let all = self.0.lock().unwrap();
        all.iter().filter(|known| *known == line).count()
    }

    fn with(&self, start: &str) -> Vec<String> {
        let all = self.0.lock().unwrap();
        let some = all.iter().filter(|line| line.starts_with(start));
        some.cloned().collect()
    }
}

type SignsIn = Box<dyn Fn() -> Result<Option<SignInWith>, String> + Send + Sync>;

/// The clones on this computer: each folder with its remotes.
struct Computer {
    clones: Vec<(&'static str, Vec<(&'static str, String)>)>,
    sign_in: SignsIn,
    log: Log,
}

impl Local for Computer {
    fn remotes(&self, folder: &Path) -> Vec<LocalRemote> {
        let of = (self.clones.iter()).filter(|(name, _)| Path::new(name) == folder);
        of.flat_map(|(_, remotes)| remotes)
            .map(|(name, url)| LocalRemote {
                name: (*name).to_owned(),
                url: url.clone(),
            })
            .collect()
    }

    fn sign_in(&self, _: &Path, _: &str) -> Result<Option<SignInWith>, String> {
        self.log.add("sign in");
        (self.sign_in)()
    }
}

type Does<T> = Arc<dyn Fn(&Call) -> Result<T, Problem> + Send + Sync>;

/// One question to the forge.
struct Call<'a> {
    repository: &'a Repository,
    secret: &'a str,
    number: u64,
    change: Option<&'a Change>,
    part: &'a (dyn Fn(Vec<Pull>) + Sync),
}

/// Forges that do as a test says.
#[derive(Clone)]
struct Forges {
    pulls: Does<Vec<Pull>>,
    details: Does<Details>,
    change: Does<()>,
    /// Waited for before a host says what it is.
    host: Gate,
}

struct Scripted {
    repository: Repository,
    secret: String,
    does: Forges,
}

impl Connect for Forges {
    fn locate(&self, remote_url: &str) -> Option<Repository> {
        match Repository::locate(remote_url)? {
            Located::On(repository) => Some(repository),
            Located::Perhaps(repository) => {
                self.host.wait();
                Some(repository)
            }
        }
    }

    fn connect(&self, repository: &Repository, with: Option<SignInWith>) -> Arc<dyn Forge> {
        Arc::new(Scripted {
            repository: repository.clone(),
            secret: with.map(|with| with.secret).unwrap_or_default(),
            does: self.clone(),
        })
    }
}

impl Scripted {
    fn call(&self) -> Call<'_> {
        Call {
            repository: &self.repository,
            secret: &self.secret,
            number: 0,
            change: None,
            part: &|_| {},
        }
    }
}

impl Forge for Scripted {
    fn pulls(&self) -> Result<Vec<Pull>, Problem> {
        self.pulls_in_parts(&|_| {})
    }

    fn pulls_in_parts(&self, part: &(dyn Fn(Vec<Pull>) + Sync)) -> Result<Vec<Pull>, Problem> {
        (self.does.pulls)(&Call {
            part,
            ..self.call()
        })
    }

    fn details(&self, number: u64) -> Result<Details, Problem> {
        (self.does.details)(&Call {
            number,
            ..self.call()
        })
    }

    fn change(&self, number: u64, change: &Change) -> Result<(), Problem> {
        (self.does.change)(&Call {
            number,
            change: Some(change),
            ..self.call()
        })
    }

    fn open(&self, _: &NewPull) -> Result<u64, Problem> {
        panic!("nothing Cairn expected");
    }

    fn choices(&self) -> Result<Choices, Problem> {
        Ok(Choices::default())
    }
}

fn found(call: &Call) -> Pull {
    let oid = |letter: &str| Oid::from_hex(letter.repeat(40));
    let branch = |name: &str, letter| Branch {
        name: name.to_owned(),
        oid: oid(letter),
        fork: None,
    };
    Pull {
        id: PullId {
            repository: call.repository.clone(),
            number: call.number,
        },
        title: String::new(),
        author: Person::default(),
        state: PullState::Open,
        draft: false,
        source: branch("topic", "a"),
        target: branch("main", "b"),
        created: 0,
        updated: 0,
        size: None,
        labels: Vec::new(),
        checks: None,
        reviewers: Vec::new(),
        approvals_missing: None,
        merging: Merging::Unknown,
        unresolved: None,
        comments: 0,
        mine: false,
        asked: false,
        my_verdict: None,
        reviewed_at: None,
        auto_merge: false,
    }
}

fn numbered(call: &Call, numbers: &[u64]) -> Vec<Pull> {
    let one = |number: &u64| Pull {
        id: PullId {
            repository: call.repository.clone(),
            number: *number,
        },
        ..found(call)
    };
    numbers.iter().map(one).collect()
}

fn whole(call: &Call) -> Details {
    Details {
        pull: found(call),
        body: String::new(),
        commits: Vec::new(),
        checks: Vec::new(),
        threads: Vec::new(),
        timeline: Vec::new(),
        permissions: Permissions::default(),
        blocked: None,
    }
}

impl Default for Forges {
    fn default() -> Self {
        let host = Gate::default();
        host.open();
        Self {
            pulls: Arc::new(|_| Ok(Vec::new())),
            details: Arc::new(|call| Ok(whole(call))),
            change: Arc::new(|_| Ok(())),
            host,
        }
    }
}

/// A running service, and every answer it gave.
struct Running {
    service: ForgeService,
    answers: Vec<Answer>,
}

impl Running {
    fn start(computer: Computer, forges: Forges) -> Self {
        let folders = computer.clones.iter().map(|(name, _)| PathBuf::from(name));
        let folders = folders.collect();
        let service = ForgeService::start(|| {}, computer, forges);
        service.send(Ask::Watch(folders));
        Self {
            service,
            answers: Vec::new(),
        }
    }

    /// Waits for an answer that `find` makes something of, and forgets those before it.
    fn until<T>(&mut self, what: &str, find: impl Fn(&Answer) -> Option<T>) -> T {
        let since = Instant::now();
        loop {
            self.answers.extend(self.service.drain());
            if let Some(at) = self
                .answers
                .iter()
                .position(|answer| find(answer).is_some())
            {
                let answer = self.answers.drain(..=at).next_back();
                return answer.and_then(|answer| find(&answer)).expect("the same");
            }
            assert!(since.elapsed() < PATIENCE, "{what}: {:?}", self.answers);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn places(&mut self) -> Vec<Place> {
        self.until("the places", |answer| match answer {
            Answer::Places(places) => Some(places.clone()),
            _ => None,
        })
    }

    fn list(&mut self) -> Result<Arc<Vec<Pull>>, Problem> {
        self.until("a whole list", |answer| match answer {
            Answer::Pulls {
                result,
                whole: true,
                ..
            } => Some(result.clone()),
            _ => None,
        })
    }

    /// Waits until nothing is read for a list any more.
    fn settled(&mut self) {
        self.until("the lists are read", |answer| {
            matches!(answer, Answer::Reading { reading: false, .. }).then_some(())
        });
    }

    fn details(&mut self, pull: &PullId) -> Result<Arc<Details>, Problem> {
        self.service.send(Ask::Details(pull.clone()));
        self.until("the details", |answer| match answer {
            Answer::Details { pull: of, result } if of == pull => Some(result.clone()),
            _ => None,
        })
    }

    fn change(&self, ticket: Ticket, pull: &PullId, change: Change) {
        self.service.send(Ask::Change {
            ticket,
            pull: pull.clone(),
            change,
        });
    }

    fn changed(&mut self) -> (Ticket, Result<(), Problem>) {
        self.until("the change", |answer| match answer {
            Answer::Changed { ticket, result, .. } => Some((*ticket, result.clone())),
            _ => None,
        })
    }
}

fn origin(url: &str) -> Vec<(&'static str, String)> {
    vec![("origin", url.to_owned())]
}

fn with(secret: &str) -> Result<Option<SignInWith>, String> {
    Ok(Some(SignInWith {
        username: "ada".to_owned(),
        secret: secret.to_owned(),
    }))
}

/// One clone of `acme/tool`, and a computer where git has nothing to sign in with.
fn one_clone(log: &Log) -> Computer {
    Computer {
        clones: vec![("/work/tool", origin("https://github.com/acme/tool.git"))],
        sign_in: Box::new(|| Ok(None)),
        log: log.clone(),
    }
}

fn pull(number: u64) -> PullId {
    let Some(Located::On(repository)) = Repository::locate("https://github.com/acme/tool") else {
        unreachable!("it is on GitHub");
    };
    PullId { repository, number }
}

#[test]
fn whatever_goes_wrong_in_a_request_it_is_answered() {
    let forges = Forges {
        details: Arc::new(|_| panic!("nothing Cairn expected")),
        change: Arc::new(|_| panic!("nothing Cairn expected")),
        ..Forges::default()
    };
    let mut running = Running::start(one_clone(&Log::default()), forges);
    running.settled();
    // Seen red: without the net below `ask`, nobody ever hears of these again.
    assert!(matches!(running.details(&pull(7)), Err(Problem::Broken(_))));
    running.change(1, &pull(7), Change::Close);
    assert!(matches!(running.changed(), (1, Err(Problem::Broken(_)))));
    let new = NewPull {
        title: "A".to_owned(),
        body: String::new(),
        source: "a".to_owned(),
        target: "main".to_owned(),
        draft: false,
        reviewers: Vec::new(),
    };
    running.service.send(Ask::Open {
        ticket: 2,
        repository: pull(7).repository,
        new,
    });
    let opened = running.until("an answer", |answer| match answer {
        Answer::Opened { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert!(matches!(opened, Err(Problem::Broken(_))));
}

#[test]
fn that_nobody_is_signed_in_is_asked_once_and_again_after_a_sign_in() {
    let log = Log::default();
    let mut running = Running::start(one_clone(&log), Forges::default());
    running.settled();
    for number in 1..4 {
        running.details(&pull(number)).unwrap();
    }
    // Seen red: one without a sign-in made anew for each request, which was 4.
    assert_eq!(log.count("sign in"), 1);
    running.service.send(Ask::SignedIn);
    running.list().unwrap();
    assert_eq!(log.count("sign in"), 2);
}

#[test]
fn a_token_that_ran_out_is_followed_by_what_git_has_now() {
    let log = Log::default();
    let mut computer = one_clone(&log);
    let (now, valid) = (Arc::new(Mutex::new("first")), Arc::new(Mutex::new("first")));
    let git_has = now.clone();
    computer.sign_in = Box::new(move || with(*git_has.lock().unwrap()));
    let takes = valid.clone();
    let let_in = move |call: &Call| match call.secret == *takes.lock().unwrap() {
        true => Ok(()),
        false => Err(Problem::SignIn(Some("it has run out".to_owned()))),
    };
    let made = log.clone();
    let checks = let_in.clone();
    let forges = Forges {
        details: Arc::new(move |call| checks(call).map(|()| whole(call))),
        change: Arc::new(move |call| {
            let_in(call)?;
            made.add("made");
            Ok(())
        }),
        ..Forges::default()
    };
    let mut running = Running::start(computer, forges);
    running.settled();
    running.details(&pull(7)).unwrap();

    // Git Credential Manager has renewed it.
    *now.lock().unwrap() = "second";
    *valid.lock().unwrap() = "second";
    running.change(1, &pull(7), Change::Comment("Hello".to_owned()));
    // Seen red: the first sign-in kept for as long as Cairn runs.
    assert_eq!(running.changed(), (1, Ok(())));
    assert_eq!(log.count("made"), 1);
    assert_eq!(log.count("sign in"), 2);

    // And now there is no newer one. That is found out once, and not with every request.
    running.details(&pull(7)).unwrap();
    *valid.lock().unwrap() = "third";
    for _ in 0..4 {
        assert!(matches!(running.details(&pull(7)), Err(Problem::SignIn(_))));
    }
    assert_eq!(log.count("sign in"), 3);
}

#[test]
fn a_sign_in_from_before_the_user_signed_in_anew_is_not_kept() {
    let log = Log::default();
    let mut computer = one_clone(&log);
    let (asked, answers) = (Gate::default(), Gate::default());
    let first = Mutex::new(Some((asked.clone(), answers.clone())));
    computer.sign_in = Box::new(move || {
        let Some((asked, answers)) = first.lock().unwrap().take() else {
            return with("new");
        };
        asked.open();
        answers.wait();
        with("old")
    });
    let forges = Forges {
        details: Arc::new(|call| {
            Ok(Details {
                body: call.secret.to_owned(),
                ..whole(call)
            })
        }),
        ..Forges::default()
    };
    let mut running = Running::start(computer, forges);
    asked.wait();
    running.service.send(Ask::SignedIn);
    answers.open();
    running.settled();
    // Seen red: the old one put back after everything was forgotten.
    assert_eq!(running.details(&pull(7)).unwrap().body, "new");
}

#[test]
fn slow_lists_dont_keep_the_user_from_reading_one() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let gate = Gate::default();
    let clones = names.map(|name| {
        let url = format!("https://codeberg.org/acme/{name}.git");
        (name, origin(&url))
    });
    let computer = Computer {
        clones: clones.to_vec(),
        ..one_clone(&Log::default())
    };
    let held = gate.clone();
    let forges = Forges {
        pulls: Arc::new(move |_| {
            held.wait();
            Ok(Vec::new())
        }),
        ..Forges::default()
    };
    let mut running = Running::start(computer, forges);
    running.places();
    // Seen red: every thread of the service on a list, and this one after all of them.
    running.details(&pull(7)).unwrap();
    gate.open();
    for _ in names {
        running.list().unwrap();
    }
}

#[test]
fn changes_to_one_pull_request_are_made_in_the_order_they_were_asked_for() {
    let log = Log::default();
    let (begun, gate) = (Gate::default(), Gate::default());
    let (first, held, made) = (begun.clone(), gate.clone(), log.clone());
    let forges = Forges {
        change: Arc::new(move |call| {
            if let Some(Change::Comment(body)) = call.change {
                if body == "1" && call.number == 7 {
                    first.open();
                    held.wait();
                }
                made.add(format!("#{} {body}", call.number));
            }
            Ok(())
        }),
        ..Forges::default()
    };
    let mut running = Running::start(one_clone(&log), forges);
    running.settled();
    for ticket in 1..5 {
        running.change(ticket, &pull(7), Change::Comment(ticket.to_string()));
    }
    begun.wait();
    // Another pull request's doesn't wait for them.
    running.change(9, &pull(8), Change::Comment("9".to_owned()));
    assert_eq!(running.changed(), (9, Ok(())));
    gate.open();
    // Seen red: all of them at once, on as many threads.
    for ticket in 1..5 {
        assert_eq!(running.changed(), (ticket, Ok(())));
    }
    assert_eq!(log.with("#7"), ["#7 1", "#7 2", "#7 3", "#7 4"]);
}

#[test]
fn a_list_shows_as_it_comes_in_and_each_of_it_once() {
    let gate = Gate::default();
    let held = gate.clone();
    let forges = Forges {
        pulls: Arc::new(move |call| {
            (call.part)(numbered(call, &[9, 8]));
            held.wait();
            // 8 moved over to the next page meanwhile.
            Ok(numbered(call, &[9, 8, 8, 7]))
        }),
        ..Forges::default()
    };
    let mut running = Running::start(one_clone(&Log::default()), forges);
    let numbers = |answer: &Answer| match answer {
        Answer::Pulls { result, whole, .. } => {
            let pulls = result.as_ref().unwrap().iter();
            Some((pulls.map(|pull| pull.id.number).collect(), *whole))
        }
        // It is still being read until all of it is there.
        Answer::Reading { reading: false, .. } => Some((Vec::new(), true)),
        _ => None,
    };
    assert_eq!(running.until("a part", numbers), (vec![9, 8], false));
    gate.open();
    assert_eq!(running.until("all of it", numbers), (vec![9, 8, 7], true));
    running.settled();
}

#[test]
fn a_host_that_doesnt_answer_holds_nobody_up() {
    let mut computer = one_clone(&Log::default());
    let own = "https://git.example.org/ada/notes.git";
    computer.clones.insert(0, ("/work/notes", origin(own)));
    let forges = Forges {
        host: Gate::default(),
        ..Forges::default()
    };
    let host = forges.host.clone();
    let mut running = Running::start(computer, forges);
    let names = |places: Vec<Place>| -> Vec<String> {
        { places.into_iter() }
            .map(|place| place.repository.name)
            .collect()
    };
    // Seen red: the places told only when every host had said what it is.
    assert_eq!(names(running.places()), ["tool"]);
    running.list().unwrap();
    host.open();
    assert_eq!(names(running.places()), ["notes", "tool"]);
    running.list().unwrap();
}

#[test]
fn of_two_clones_the_first_is_the_place_and_a_fork_is_listed_with_its_parent() {
    let mut computer = one_clone(&Log::default());
    computer.clones = vec![
        (
            "/work/new",
            vec![
                ("jonas", "https://github.com/jonas/tool.git".to_owned()),
                ("origin", "https://github.com/ada/tool.git".to_owned()),
                ("upstream", "git@github.com:Acme/Tool.git".to_owned()),
            ],
        ),
        ("/work/old", origin("https://github.com/acme/tool")),
        // Nothing is there any more.
        ("/work/gone", Vec::new()),
    ];
    let mut running = Running::start(computer, Forges::default());
    let places = running.places();
    let places: Vec<_> = (places.iter())
        .map(|place| {
            let name = place.repository.full_name();
            (name, place.folder.to_str().unwrap(), &*place.remote)
        })
        .collect();
    assert_eq!(
        places,
        [
            ("ada/tool".to_owned(), "/work/new", "origin"),
            ("Acme/Tool".to_owned(), "/work/new", "upstream"),
        ]
    );
}

#[test]
fn deleting_what_is_gone_is_no_failure() {
    let forges = Forges {
        change: Arc::new(|_| Err(Problem::NotFound)),
        ..Forges::default()
    };
    let mut running = Running::start(one_clone(&Log::default()), forges);
    running.settled();
    let comment = "1".to_owned();
    running.change(1, &pull(7), Change::DeleteComment { comment });
    assert_eq!(running.changed(), (1, Ok(())));
    running.change(2, &pull(7), Change::Close);
    assert_eq!(running.changed(), (2, Err(Problem::NotFound)));
}

#[test]
fn a_password_in_a_remotes_url_shows_nowhere() {
    let remote = LocalRemote {
        name: "origin".to_owned(),
        url: "https://ada:hunter2@github.com/acme/tool.git".to_owned(),
    };
    assert!(!format!("{remote:?}").contains("hunter2"));
    let located = Repository::locate(&remote.url);
    assert!(!format!("{located:?}").contains("hunter2"));
}
