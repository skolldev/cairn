//! A forge in memory. What the user does to a pull request shows, and is gone with the app.
//!
//! [`Demo`] has the pull requests of the repositories that `scripts/pulls-demo.py` makes, with
//! something of everything a view has to draw. A test can also build a [`FakeForge`] of its own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cairn_core::Oid;

use crate::plain::now;
use crate::service::{Connect, SignInWith};
use crate::*;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// One repository's pull requests. Clones share them.
#[derive(Clone)]
pub struct FakeForge {
    shared: Arc<Mutex<Shared>>,
}

struct Shared {
    repository: Repository,
    me: Person,
    pulls: Vec<Details>,
    choices: Choices,
    /// What the next read fails with, and what the next change does.
    problem: Option<Problem>,
    /// Lists break off after as many, if they are to.
    breaks_off: Option<usize>,
    refusal: Option<Problem>,
    /// Every change it was asked for, for a test to look at.
    changes: Vec<(u64, Change)>,
    opened: Vec<NewPull>,
    /// How long each answer takes.
    slow: Duration,
    held: bool,
    merges: Merges,
    ids: u64,
    /// The bare repository its branches are in, if there is one to look in.
    branches: Option<PathBuf>,
}

/// What comes of a merge that is asked for.
#[derive(Clone, Debug, Default)]
pub enum Merges {
    #[default]
    AtOnce,
    /// It has a queue, and goes in later.
    Queued,
    /// It is in, but something after that went wrong.
    But(Problem),
}

pub fn person(name: &str) -> Person {
    Person {
        id: name.to_owned(),
        name: name.to_owned(),
        team: false,
        you: name == ME,
    }
}

const ME: &str = "sam-rivera";

/// The user, on every fake forge.
pub fn me() -> Person {
    person(ME)
}

fn oid(letter: char) -> Oid {
    Oid::from_hex(letter.to_string().repeat(40))
}

/// An open pull request with nothing to say of it, for a test to change.
pub fn pull(repository: &Repository, number: u64, title: &str, author: &str) -> Pull {
    Pull {
        id: PullId {
            repository: repository.clone(),
            number,
        },
        title: title.to_owned(),
        author: person(author),
        state: PullState::Open,
        draft: false,
        source: Branch {
            name: title.to_lowercase().replace(' ', "-"),
            oid: oid('a'),
            fork: None,
        },
        target: Branch {
            name: "main".to_owned(),
            oid: oid('b'),
            fork: None,
        },
        created: 0,
        updated: 0,
        size: None,
        labels: Vec::new(),
        checks: None,
        reviewers: Vec::new(),
        approvals_missing: None,
        merging: Merging::Clean,
        unresolved: Some(0),
        comments: 0,
        mine: author == me().name,
        asked: false,
        my_verdict: None,
        reviewed_at: None,
        auto_merge: false,
    }
}

/// The details of `pull`, with everything allowed and nothing said.
pub fn details(pull: Pull) -> Details {
    let mine = pull.mine;
    Details {
        pull,
        body: String::new(),
        commits: Vec::new(),
        checks: Vec::new(),
        threads: Vec::new(),
        timeline: Vec::new(),
        permissions: Permissions {
            merge: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
            edit: mine,
            verdicts: if mine {
                vec![Verdict::Commented]
            } else {
                vec![
                    Verdict::Commented,
                    Verdict::Approved,
                    Verdict::ChangesRequested,
                ]
            },
            resolve: true,
            delete_branch: true,
        },
        blocked: None,
    }
}

impl FakeForge {
    pub fn new(repository: &Repository, pulls: Vec<Details>) -> Self {
        let people = ["mira", "jonas", "priya"].map(person);
        Self {
            shared: Arc::new(Mutex::new(Shared {
                repository: repository.clone(),
                me: me(),
                pulls,
                choices: Choices {
                    default_branch: "main".to_owned(),
                    reviewers: people.to_vec(),
                },
                problem: None,
                breaks_off: None,
                refusal: None,
                changes: Vec::new(),
                opened: Vec::new(),
                slow: Duration::ZERO,
                held: false,
                merges: Merges::AtOnce,
                ids: 0,
                branches: None,
            })),
        }
    }

    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next thing that is read fails with this.
    pub fn fail_next(&self, problem: Problem) {
        self.shared().problem = Some(problem);
    }

    /// Lists hand over their first few from now on, and then come to nothing.
    pub fn break_off_after(&self, few: Option<usize>) {
        self.shared().breaks_off = few;
    }

    /// The next change is refused with this, and so is a pull request that is opened. What is read
    /// at the same time goes on.
    pub fn refuse_next(&self, problem: Problem) {
        self.shared().refusal = Some(problem);
    }

    /// Every answer takes this long from now on, the one on its way too.
    pub fn slow(&self, by: Duration) {
        self.shared().slow = by;
    }

    /// Nothing is answered while this holds.
    pub fn hold(&self, held: bool) {
        self.shared().held = held;
    }

    /// This comes of every merge from now on.
    pub fn merges(&self, how: Merges) {
        self.shared().merges = how;
    }

    /// Its branches are in this bare repository: a pull request opened from now on is at what was
    /// pushed there, and has the ref that a forge keeps for it.
    pub fn branches_in(&self, bare: impl Into<PathBuf>) {
        self.shared().branches = Some(bare.into());
    }

    pub fn changes(&self) -> Vec<(u64, Change)> {
        self.shared().changes.clone()
    }

    pub fn opened(&self) -> Vec<NewPull> {
        self.shared().opened.clone()
    }

    /// Somebody else has opened this one.
    pub fn add(&self, details: Details) {
        self.shared().pulls.push(details);
    }

    /// Changes a pull request as somebody else would.
    pub fn meanwhile(&self, number: u64, change: impl FnOnce(&mut Details)) {
        let mut shared = self.shared();
        change(shared.find(number).expect("a pull request of this number"));
    }

    fn read(&self) -> Result<MutexGuard<'_, Shared>, Problem> {
        self.begin(|shared| &mut shared.problem)
    }

    fn write(&self) -> Result<MutexGuard<'_, Shared>, Problem> {
        self.begin(|shared| &mut shared.refusal)
    }

    fn begin(
        &self,
        fails: fn(&mut Shared) -> &mut Option<Problem>,
    ) -> Result<MutexGuard<'_, Shared>, Problem> {
        let asked = Instant::now();
        let waits = |shared: &Shared| shared.held || asked.elapsed() < shared.slow;
        while waits(&self.shared()) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut shared = self.shared();
        match fails(&mut shared).take() {
            Some(problem) => Err(problem),
            None => Ok(shared),
        }
    }
}

impl Shared {
    fn find(&mut self, number: u64) -> Option<&mut Details> {
        (self.pulls.iter_mut()).find(|details| details.pull.id.number == number)
    }

    fn comment(&mut self, body: &str) -> Comment {
        self.ids += 1;
        Comment {
            id: format!("own-{}", self.ids),
            author: self.me.clone(),
            body: body.to_owned(),
            when: now(),
            edited: false,
            mine: true,
        }
    }

    fn thread(&mut self, draft: &Draft, head: &Oid) -> Thread {
        let comment = self.comment(&draft.body);
        Thread {
            id: format!("thread-{}", comment.id),
            anchor: draft.anchor.clone(),
            commit: Some(head.clone()),
            outdated: false,
            resolved: false,
            comments: vec![comment],
        }
    }
}

impl Forge for FakeForge {
    fn pulls(&self) -> Result<Vec<Pull>, Problem> {
        let shared = self.read()?;
        let open = |details: &&Details| details.pull.state == PullState::Open;
        let mut pulls: Vec<Pull> = (shared.pulls.iter().filter(open))
            .map(|details| details.pull.clone())
            .collect();
        pulls.sort_by_key(|pull| -pull.updated);
        Ok(pulls)
    }

    fn pulls_in_parts(&self, part: &(dyn Fn(Vec<Pull>) + Sync)) -> Result<Vec<Pull>, Problem> {
        let mut pulls = self.pulls()?;
        let Some(few) = self.shared().breaks_off else {
            return Ok(pulls);
        };
        pulls.truncate(few);
        part(pulls);
        Err(Problem::Offline("it took too long to answer".to_owned()))
    }

    fn details(&self, number: u64) -> Result<Details, Problem> {
        self.read()?.find(number).cloned().ok_or(Problem::NotFound)
    }

    fn change(&self, number: u64, change: &Change) -> Result<(), Problem> {
        let mut shared = self.write()?;
        shared.changes.push((number, change.clone()));
        let me = shared.me.clone();
        let merges = shared.merges.clone();
        // Made first, since they count the ids.
        let threads: Vec<Thread> = match change {
            Change::Review { drafts, head, .. } => (drafts.iter())
                .map(|draft| shared.thread(draft, head))
                .collect(),
            Change::CommentOn { draft, head } => vec![shared.thread(draft, head)],
            _ => Vec::new(),
        };
        let said = match change {
            Change::Comment(body) | Change::Reply { body, .. } => Some(shared.comment(body)),
            _ => None,
        };
        let details = shared.find(number).ok_or(Problem::NotFound)?;
        let mut happened = None;
        match change {
            Change::Review {
                verdict,
                body,
                head,
                ..
            } => {
                let pull = &mut details.pull;
                pull.asked = false;
                pull.my_verdict = Some(*verdict);
                pull.reviewed_at = Some(head.clone());
                match pull.reviewers.iter_mut().find(|r| r.person == me) {
                    Some(own) => own.verdict = Some(*verdict),
                    None => pull.reviewers.push(Reviewer {
                        person: me.clone(),
                        verdict: Some(*verdict),
                        required: false,
                    }),
                }
                if verdict.approves() {
                    pull.approvals_missing = pull.approvals_missing.map(|n| n.saturating_sub(1));
                }
                details.threads.extend(threads);
                happened = Some(Happened::Reviewed {
                    verdict: *verdict,
                    body: body.clone(),
                    commit: Some(head.clone()),
                });
            }
            Change::CommentOn { .. } => details.threads.extend(threads),
            Change::Comment(_) => happened = said.map(Happened::Commented),
            Change::Reply { thread, .. } => {
                let thread = details.threads.iter_mut().find(|t| t.id == *thread);
                thread.ok_or(Problem::NotFound)?.comments.extend(said);
            }
            Change::Resolve { thread, resolved } => {
                let thread = details.threads.iter_mut().find(|t| t.id == *thread);
                thread.ok_or(Problem::NotFound)?.resolved = *resolved;
            }
            Change::EditComment { comment, body } => {
                for own in comments(details).filter(|own| own.id == *comment) {
                    own.body.clone_from(body);
                    own.edited = true;
                }
            }
            Change::DeleteComment { comment } => {
                for thread in &mut details.threads {
                    thread.comments.retain(|own| own.id != *comment);
                }
                details.threads.retain(|thread| !thread.comments.is_empty());
                details.timeline.retain(
                    |event| !matches!(&event.what, Happened::Commented(own) if own.id == *comment),
                );
            }
            Change::Edit { title, body } => {
                let from = std::mem::replace(&mut details.pull.title, title.clone());
                details.body.clone_from(body);
                if from != *title {
                    let to = title.clone();
                    happened = Some(Happened::Renamed { from, to });
                }
            }
            Change::SetDraft(draft) => {
                details.pull.draft = *draft;
                happened = Some(match draft {
                    true => Happened::MadeDraft,
                    false => Happened::ReadyForReview,
                });
            }
            Change::AskForReview(people) => {
                for person in people {
                    let reviewers = &mut details.pull.reviewers;
                    reviewers.retain(|reviewer| reviewer.person != *person);
                    reviewers.push(Reviewer {
                        person: person.clone(),
                        verdict: None,
                        required: false,
                    });
                }
            }
            Change::Merge { head, .. } => {
                if *head != details.pull.source.oid {
                    return Err(Problem::Conflict(None));
                }
                match merges {
                    Merges::AtOnce => {}
                    Merges::Queued => {
                        details.pull.auto_merge = true;
                        return Ok(());
                    }
                    Merges::But(problem) => {
                        details.pull.state = PullState::Merged;
                        return Err(problem);
                    }
                }
                details.pull.state = PullState::Merged;
                happened = Some(Happened::Merged { commit: None });
            }
            Change::Close => {
                details.pull.state = PullState::Closed;
                happened = Some(Happened::Closed);
            }
            Change::Reopen => {
                details.pull.state = PullState::Open;
                happened = Some(Happened::Reopened);
            }
        }
        if let Some(what) = happened {
            details.timeline.push(Event {
                when: now(),
                who: me,
                what,
            });
        }
        let open = details.threads.iter().filter(|t| !t.resolved).count();
        details.pull.unresolved = Some(open as u32);
        details.pull.updated = now();
        Ok(())
    }

    fn open(&self, new: &NewPull) -> Result<u64, Problem> {
        let mut shared = self.write()?;
        shared.opened.push(new.clone());
        let last = shared
            .pulls
            .iter()
            .map(|details| details.pull.id.number)
            .max();
        let number = last.unwrap_or(0) + 1;
        let mut pull = pull(&shared.repository, number, &new.title, &shared.me.name);
        pull.source.name.clone_from(&new.source);
        pull.target.name.clone_from(&new.target);
        if let Some(bare) = &shared.branches {
            let at = |name: &str| std::fs::read_to_string(bare.join("refs/heads").join(name)).ok();
            if let (Some(source), Some(target)) = (at(&new.source), at(&new.target)) {
                let kept = bare.join(format!("refs/pull/{number}"));
                let _ = std::fs::create_dir_all(&kept)
                    .and_then(|()| std::fs::write(kept.join("head"), &source));
                pull.source.oid = Oid::from_hex(source.trim());
                pull.target.oid = Oid::from_hex(target.trim());
            }
        }
        pull.draft = new.draft;
        pull.created = now();
        pull.updated = now();
        pull.reviewers = (new.reviewers.iter())
            .map(|person| Reviewer {
                person: person.clone(),
                verdict: None,
                required: false,
            })
            .collect();
        let mut opened = details(pull);
        opened.body.clone_from(&new.body);
        shared.pulls.push(opened);
        Ok(number)
    }

    fn choices(&self) -> Result<Choices, Problem> {
        Ok(self.read()?.choices.clone())
    }
}

fn comments(details: &mut Details) -> impl Iterator<Item = &mut Comment> {
    let said = details
        .timeline
        .iter_mut()
        .filter_map(|event| match &mut event.what {
            Happened::Commented(comment) => Some(comment),
            _ => None,
        });
    (details.threads.iter_mut())
        .flat_map(|thread| thread.comments.iter_mut())
        .chain(said)
}

/// Fake forges by their repository. One it has none for has no pull requests.
#[derive(Clone, Default)]
pub struct FakeWeb {
    forges: Arc<Mutex<HashMap<Repository, FakeForge>>>,
}

impl FakeWeb {
    pub fn add(&self, repository: &Repository, forge: FakeForge) {
        let mut forges = self.forges.lock().unwrap_or_else(PoisonError::into_inner);
        forges.insert(repository.clone(), forge);
    }
}

impl Connect for FakeWeb {
    fn locate(&self, remote_url: &str) -> Option<Repository> {
        match Repository::locate(remote_url)? {
            Located::On(repository) | Located::Perhaps(repository) => Some(repository),
        }
    }

    fn connect(&self, repository: &Repository, _: Option<SignInWith>) -> Arc<dyn Forge> {
        let mut forges = self.forges.lock().unwrap_or_else(PoisonError::into_inner);
        let forge = (forges.entry(repository.clone()))
            .or_insert_with(|| FakeForge::new(repository, Vec::new()));
        Arc::new(forge.clone())
    }
}

/// The pull requests of the repositories in a folder that `scripts/pulls-demo.py` made.
pub struct Demo {
    folder: PathBuf,
}

impl Demo {
    pub fn at(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The clones in it.
    pub fn clones(&self) -> Vec<PathBuf> {
        ["harbor", "lantern", "quill"]
            .map(|name| self.folder.join(name))
            .to_vec()
    }

    pub fn web(&self) -> FakeWeb {
        let web = FakeWeb::default();
        for (name, url, pulls) in [
            (
                "harbor",
                "https://github.com/acme/harbor.git",
                harbor as fn(&Git) -> Vec<Details>,
            ),
            (
                "lantern",
                "https://dev.azure.com/acme/Lantern/_git/lantern",
                lantern,
            ),
            ("quill", "https://codeberg.org/acme/quill.git", quill),
        ] {
            let Some(Located::On(repository)) = Repository::locate(url) else {
                unreachable!("{url} is on a forge");
            };
            let git = Git {
                folder: self.folder.join(format!("{name}.git")),
                repository: repository.clone(),
                now: now(),
            };
            let forge = FakeForge::new(&repository, pulls(&git));
            // As a near one takes, so that what waits for an answer can be seen.
            forge.slow(Duration::from_millis(180));
            forge.branches_in(&git.folder);
            web.add(&repository, forge);
        }
        web
    }
}

/// A bare repository, whose refs are files.
struct Git {
    folder: PathBuf,
    repository: Repository,
    now: i64,
}

impl Git {
    fn read(&self, name: &str) -> Oid {
        let text = std::fs::read_to_string(self.folder.join(Path::new(name)));
        text.map_or(oid('0'), |text| Oid::from_hex(text.trim()))
    }

    fn pull(&self, number: u64, title: &str, author: &str, branch: &str, ago: i64) -> Pull {
        let mut pull = pull(&self.repository, number, title, author);
        pull.source.name = branch.to_owned();
        pull.source.oid = self.read(&format!("refs/pull/{number}/head"));
        pull.target.oid = self.read("refs/heads/main");
        pull.created = self.now - ago - 2 * DAY;
        pull.updated = self.now - ago;
        pull
    }

    fn said(&self, id: &str, who: &str, ago: i64, body: &str) -> Comment {
        Comment {
            id: id.to_owned(),
            author: person(who),
            body: body.to_owned(),
            when: self.now - ago,
            edited: false,
            mine: who == me().name,
        }
    }
}

fn reviewer(name: &str, verdict: Option<Verdict>) -> Reviewer {
    Reviewer {
        person: person(name),
        verdict,
        required: false,
    }
}

fn size(added: u32, removed: u32, files: u32) -> Option<Size> {
    Some(Size {
        added,
        removed,
        files,
    })
}

fn checks(passed: u32, failed: u32, running: u32) -> Option<Checks> {
    Some(Checks {
        passed,
        failed,
        running,
    })
}

fn label(name: &str, color: u32) -> Label {
    Label {
        name: name.to_owned(),
        color: Some(color),
    }
}

fn check(name: &str, state: CheckState, summary: &str, now: i64, took: i64) -> Check {
    let ran = !matches!(state, CheckState::Waiting);
    let over = !matches!(state, CheckState::Waiting | CheckState::Running);
    Check {
        name: name.to_owned(),
        state,
        summary: (!summary.is_empty()).then(|| summary.to_owned()),
        url: Some("https://github.com/acme/harbor/actions".to_owned()),
        started: ran.then_some(now - took),
        ended: over.then_some(now),
        required: true,
    }
}

fn harbor(git: &Git) -> Vec<Details> {
    vec![
        retry_dropped_chunks(git),
        {
            let mut pull = git.pull(
                409,
                "Let a berth have a name",
                "sam-rivera",
                "berth-names",
                3 * HOUR,
            );
            pull.size = size(7, 0, 1);
            pull.checks = checks(6, 0, 0);
            pull.approvals_missing = Some(0);
            pull.reviewers = vec![reviewer("jonas", Some(Verdict::Approved))];
            pull.labels = vec![label("api", 0x1D76DB)];
            pull.comments = 2;
            let mut ready = details(pull);
            ready.body =
                "`Berth::named` makes one that people can remember.\n\nCloses #377.".to_owned();
            ready.checks = vec![
                check(
                    "build (macos)",
                    CheckState::Passed,
                    "",
                    git.now - 2 * HOUR,
                    214,
                ),
                check(
                    "build (windows)",
                    CheckState::Passed,
                    "",
                    git.now - 2 * HOUR,
                    388,
                ),
                check(
                    "test",
                    CheckState::Passed,
                    "84 passed",
                    git.now - 2 * HOUR,
                    97,
                ),
            ];
            ready
        },
        {
            let mut pull = git.pull(
                405,
                "Resume an upload after a restart",
                "sam-rivera",
                "resume-uploads",
                26 * HOUR,
            );
            pull.size = size(1, 1, 1);
            pull.checks = checks(5, 1, 0);
            pull.approvals_missing = Some(1);
            pull.unresolved = Some(2);
            pull.reviewers = vec![
                reviewer("mira", Some(Verdict::ChangesRequested)),
                reviewer("priya", None),
            ];
            pull.comments = 6;
            resume_an_upload(git, pull)
        },
        {
            let mut pull = git.pull(
                415,
                "Limit the bandwidth",
                "jonas",
                "bandwidth-limit",
                50 * MINUTE,
            );
            pull.size = size(1, 0, 1);
            pull.checks = checks(2, 0, 4);
            pull.draft = true;
            pull.approvals_missing = Some(1);
            details(pull)
        },
        {
            let mut pull = git.pull(
                398,
                "Drop the legacy protocol",
                "priya",
                "drop-legacy",
                6 * DAY,
            );
            pull.size = size(0, 2, 1);
            pull.checks = checks(6, 0, 0);
            pull.merging = Merging::Conflicts;
            pull.approvals_missing = Some(1);
            pull.my_verdict = Some(Verdict::Commented);
            pull.reviewed_at = Some(pull.source.oid.clone());
            pull.reviewers = vec![reviewer("sam-rivera", Some(Verdict::Commented))];
            pull.labels = vec![label("breaking", 0xB60205)];
            pull.comments = 11;
            details(pull)
        },
    ]
}

/// The user's own, which waits for them, with more events than anybody wants to read.
fn resume_an_upload(git: &Git, pull: Pull) -> Details {
    let head = pull.source.oid.clone();
    let mut own = details(pull);
    own.body = "Picks an upload up where it was when the app went away.\n\n\
        | Dropped after | Before | Now |\n| --- | --- | --- |\n\
        | 1 GB | starts again | goes on |\n| 300 GB | starts again | goes on |\n\n\
        > [!WARNING]\n> A harbor older than 0.7 forgets a chunk that isn't finished.\n\n\
        > Couldn't it just remember?\n\nIt does now. ![The gauge after a restart](https://example.com/gauge.png)"
        .to_owned();
    own.checks = vec![
        check(
            "build (macos)",
            CheckState::Passed,
            "",
            git.now - 25 * HOUR,
            214,
        ),
        check(
            "build (windows)",
            CheckState::Passed,
            "",
            git.now - 25 * HOUR,
            391,
        ),
        check(
            "test",
            CheckState::Failed,
            "resumes_after_a_restart: the chunk was sent twice",
            git.now - 25 * HOUR,
            122,
        ),
        check("clippy", CheckState::Passed, "", git.now - 25 * HOUR, 61),
        check("fmt", CheckState::Passed, "", git.now - 25 * HOUR, 8),
        check("docs", CheckState::Skipped, "", git.now - 25 * HOUR, 0),
    ];
    let event = |who: &str, ago: i64, what| Event {
        when: git.now - ago,
        who: person(who),
        what,
    };
    let push = |ago| {
        event(
            "sam-rivera",
            ago,
            Happened::Pushed {
                commits: 1,
                head: head.clone(),
            },
        )
    };
    own.timeline = vec![
        event("sam-rivera", 3 * DAY, Happened::MadeDraft),
        push(3 * DAY - HOUR),
        push(3 * DAY - 2 * HOUR),
        push(2 * DAY),
        event("sam-rivera", 2 * DAY - HOUR, Happened::ReadyForReview),
        event("sam-rivera", 2 * DAY - HOUR, Happened::AskedForReview(person("mira"))),
        event("sam-rivera", 2 * DAY - HOUR, Happened::AskedForReview(person("priya"))),
        event("mira", 30 * HOUR, Happened::Reviewed {
            verdict: Verdict::ChangesRequested,
            body: "The idea is right. Two chunks can still be on their way when it stops, and both \
                are sent again."
                .to_owned(),
            commit: Some(head.clone()),
        }),
        event("sam-rivera", 26 * HOUR, Happened::Commented(git.said(
            "c20",
            "sam-rivera",
            26 * HOUR,
            "You're right, and the new test shows it. I'll keep a list of them:\n\n\
             ```rust\nstruct Sending {\n    chunks: BTreeSet<u64>, // not yet acknowledged\n}\n```",
        ))),
    ];
    let thread = |id: &str, comments| Thread {
        id: id.to_owned(),
        anchor: Anchor {
            path: "src/upload.rs".to_owned(),
            lines: None,
        },
        commit: Some(head.clone()),
        outdated: false,
        resolved: false,
        comments,
    };
    own.threads = vec![
        thread(
            "t20",
            vec![git.said("c21", "mira", 30 * HOUR, "What if two are on their way?")],
        ),
        thread(
            "t21",
            vec![git.said(
                "c22",
                "mira",
                30 * HOUR,
                "`resume` reads better than `restart` here.",
            )],
        ),
    ];
    own
}

/// The one with something of everything.
fn retry_dropped_chunks(git: &Git) -> Details {
    let head = git.read("refs/pull/412/head");
    let seen = git.read("refs/seen/412");
    let mut pull = git.pull(
        412,
        "Try dropped chunks again instead of failing the upload",
        "mira",
        "retry-dropped-chunks",
        25 * MINUTE,
    );
    pull.size = size(101, 6, 8);
    pull.checks = checks(4, 0, 1);
    pull.approvals_missing = Some(1);
    pull.asked = true;
    pull.reviewed_at = Some(seen.clone());
    pull.unresolved = Some(2);
    pull.comments = 5;
    pull.labels = vec![label("reliability", 0x0E8A16), label("0.9", 0xC5DEF5)];
    pull.reviewers = vec![
        reviewer("jonas", Some(Verdict::Approved)),
        Reviewer {
            person: me(),
            verdict: None,
            required: true,
        },
        Reviewer {
            person: Person {
                team: true,
                ..person("acme/protocol")
            },
            verdict: None,
            required: false,
        },
    ];
    let at = |path: &str, first: u32, last: u32| Anchor {
        path: path.to_owned(),
        lines: Some(Lines {
            side: LineSide::New,
            first,
            last,
        }),
    };
    let thread = |id: &str, anchor, resolved, comments| Thread {
        id: id.to_owned(),
        anchor,
        commit: Some(head.clone()),
        outdated: false,
        resolved,
        comments,
    };
    let event = |who: &str, ago: i64, what| Event {
        when: git.now - ago,
        who: person(who),
        what,
    };
    let mut full = details(pull);
    full.body = "An upload of a few hundred gigabytes nearly always meets a dropped connection, and until now \
        that was the end of it.\n\n\
        ## What changes\n\n\
        - `retry` runs a request again after **200 ms**, then twice that, and so on up to ten seconds.\n\
        - Only failures that can pass are tried again: a dropped connection, a `429` or a `5xx`.\n\
        - A chunk that arrives twice is written once, which the protocol now says.\n\n\
        ```rust\nlet upload = Upload::new(&client, \"7\").backoff(Backoff { tries: 8, ..Backoff::default() });\n```\n\n\
        ## How it was tested\n\n\
        - [x] The new tests in `tests/retry.rs`\n\
        - [x] 400 GB over a train's Wi-Fi\n\
        - [ ] A harbor that restarts in the middle\n\n\
        Closes #388."
        .to_owned();
    let commit = |rev: Oid, subject: &str, ago: i64| PullCommit {
        oid: rev,
        subject: subject.to_owned(),
        author: "Mira Okafor".to_owned(),
        when: git.now - ago,
    };
    full.commits = vec![
        commit(oid('1'), "Try a dropped chunk again", 2 * DAY),
        commit(seen.clone(), "Use it for uploads", 2 * DAY - HOUR),
        commit(
            head.clone(),
            "Never wait longer than ten seconds",
            40 * MINUTE,
        ),
    ];
    full.checks = vec![
        check(
            "build (macos)",
            CheckState::Passed,
            "",
            git.now - 20 * MINUTE,
            231,
        ),
        check("build (windows)", CheckState::Running, "", git.now, 412),
        check(
            "test",
            CheckState::Passed,
            "86 passed",
            git.now - 22 * MINUTE,
            101,
        ),
        check("clippy", CheckState::Passed, "", git.now - 24 * MINUTE, 58),
        check("fmt", CheckState::Passed, "", git.now - 25 * MINUTE, 9),
    ];
    full.threads = vec![
        thread("t1", at("src/retry.rs", 30, 36), false, vec![
            git.said("c1", "jonas", 5 * HOUR, "If every client starts again after the same 200 ms, a harbor that has just come back gets them all at once. Some jitter?"),
            git.said("c2", "mira", 4 * HOUR, "Good point. I'd rather do that in a follow-up, with numbers from the big harbor."),
        ]),
        thread("t2", at("src/upload.rs", 7, 7), false, vec![
            git.said("c3", "priya", 3 * HOUR, "This isn't used any more, is it?\n\n```suggestion\n```"),
        ]),
        thread("t3", at("src/error.rs", 15, 15), true, vec![
            git.said("c4", "sam-rivera", 2 * DAY - 2 * HOUR, "Should a `429` count as passing too?"),
            git.said("c5", "mira", DAY, "It should, and now does."),
        ]),
        Thread {
            outdated: true,
            commit: Some(seen.clone()),
            ..thread("t4", at("src/retry.rs", 37, 37), true, vec![
                git.said("c6", "sam-rivera", 2 * DAY - 2 * HOUR, "With 20 tries this waits for more than a day."),
                git.said("c7", "mira", 50 * MINUTE, "Capped at ten seconds now."),
            ])
        },
    ];
    full.timeline = vec![
        event("mira", 2 * DAY, Happened::AskedForReview(me())),
        event("sam-rivera", 2 * DAY - 2 * HOUR, Happened::Reviewed {
            verdict: Verdict::Commented,
            body: "I like how small this is. Two questions about the edges.".to_owned(),
            commit: Some(seen.clone()),
        }),
        event("jonas", 5 * HOUR, Happened::Reviewed {
            verdict: Verdict::Approved,
            body: String::new(),
            commit: Some(seen),
        }),
        event("priya", 3 * HOUR, Happened::Commented(git.said("c8", "priya", 3 * HOUR, "The harbor in Oslo drops about one connection an hour, so I can try this there tonight."))),
        event("mira", 40 * MINUTE, Happened::Pushed { commits: 1, head }),
        event("mira", 25 * MINUTE, Happened::AskedForReview(me())),
    ];
    full
}

fn lantern(git: &Git) -> Vec<Details> {
    let azure = |pull: Pull| {
        let mut own = details(pull);
        own.permissions.verdicts = vec![
            Verdict::Approved,
            Verdict::ApprovedWithSuggestions,
            Verdict::ChangesRequested,
            Verdict::Rejected,
            Verdict::Commented,
        ];
        own.permissions.merge.push(MergeMethod::RebaseMerge);
        own
    };
    vec![
        {
            let mut pull = git.pull(
                1187,
                "Dim the lantern at night",
                "priya",
                "dim-at-night",
                2 * HOUR,
            );
            pull.checks = checks(3, 0, 0);
            pull.asked = true;
            pull.reviewers = vec![Reviewer {
                required: true,
                ..reviewer("sam-rivera", None)
            }];
            azure(pull)
        },
        {
            let mut pull = git.pull(1180, "Show how much oil is left", "jonas", "oil-gauge", DAY);
            pull.checks = checks(3, 0, 0);
            pull.unresolved = Some(1);
            pull.my_verdict = Some(Verdict::ChangesRequested);
            pull.reviewers = vec![reviewer("sam-rivera", Some(Verdict::ChangesRequested))];
            azure(pull)
        },
        {
            let mut pull = git.pull(
                1174,
                "Trim the wick by itself",
                "sam-rivera",
                "wick-trimmer",
                4 * DAY,
            );
            pull.checks = checks(1, 2, 0);
            pull.reviewers = vec![reviewer("priya", Some(Verdict::Approved))];
            pull.comments = 1;
            azure(pull)
        },
    ]
}

fn quill(git: &Git) -> Vec<Details> {
    vec![
        {
            let mut pull = git.pull(
                91,
                "Keep ink blots out of the margin",
                "priya",
                "ink-blots",
                7 * HOUR,
            );
            pull.size = size(48, 31, 4);
            pull.comments = 3;
            details(pull)
        },
        {
            let mut pull = git.pull(
                88,
                "Write with the left hand",
                "sam-rivera",
                "left-handed",
                30 * HOUR,
            );
            pull.size = size(412, 96, 17);
            pull.checks = checks(1, 0, 0);
            pull.reviewers = vec![reviewer("mira", None)];
            pull.labels = vec![label("feature", 0x1D76DB)];
            details(pull)
        },
    ]
}
