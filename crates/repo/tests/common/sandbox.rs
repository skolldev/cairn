//! A small repository to write to, and a Repo service with it open.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cairn_repo::{
    Head, Intent, JobKind, JobSnapshot, JobState, LocalWrite, Oid, RefEntry, Refs, RefsSnapshot,
    RepoPath, RepoState, Snapshot, StateSnapshot,
};

use super::{Harness, Seen, git, git_output, is_ended};

/// A repository on `main` in a temp dir, whose own config names who commits.
pub struct Sandbox {
    pub dir: tempfile::TempDir,
    pub repo: PathBuf,
}

impl Sandbox {
    pub fn empty() -> Self {
        Self::init(&[])
    }

    pub fn init(options: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(
            &repo,
            &[&["init", "--quiet", "-b", "main"], options].concat(),
        );
        identify(&repo);
        Self { dir, repo }
    }

    /// With one commit, `one`, of `file.txt` holding `one\n`.
    pub fn new() -> Self {
        let sandbox = Self::empty();
        sandbox.commit("file.txt", "one\n", "one");
        sandbox
    }

    /// `main` and `topic` both change `file.txt` after `one`, each in one commit. On `main`.
    pub fn diverged() -> Self {
        let sandbox = Self::new();
        sandbox.git(&["switch", "--quiet", "-c", "topic"]);
        sandbox.commit("file.txt", "topic\n", "on topic");
        sandbox.git(&["switch", "--quiet", "main"]);
        sandbox.commit("file.txt", "main\n", "on main");
        sandbox
    }

    /// What git prints, trimmed. Panics if it fails.
    pub fn git(&self, args: &[&str]) -> String {
        git(&self.repo, args).trim().to_owned()
    }

    /// For a git expected to stop, as at a conflict.
    pub fn git_stops(&self, args: &[&str]) {
        let out = git_output(&self.repo, args);
        assert!(!out.status.success(), "git {args:?} was meant to stop");
    }

    pub fn write(&self, file: &str, text: &str) {
        let path = self.repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.repo.join(file)).unwrap()
    }

    /// Writes one file and commits it.
    pub fn commit(&self, file: &str, text: &str, message: &str) -> Oid {
        self.write(file, text);
        self.git(&["--literal-pathspecs", "add", "--", file]);
        self.git(&["commit", "--quiet", "-m", message]);
        self.id("HEAD")
    }

    pub fn id(&self, revision: &str) -> Oid {
        Oid::from_hex(self.git(&["rev-parse", "--verify", revision]))
    }

    /// The subjects from HEAD back, newest first.
    pub fn subjects(&self) -> Vec<String> {
        self.git(&["log", "--format=%s", "--topo-order"])
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// HEAD's whole message.
    pub fn message(&self) -> String {
        self.git(&["log", "-1", "--format=%B"])
    }

    /// Whether git has nothing staged, changed or untracked.
    pub fn is_clean(&self) -> bool {
        self.git(&["status", "--porcelain"]).is_empty()
    }
}

/// Gives `repo` someone to commit as, for the git a Job runs. The test's own git commits as
/// `Cairn Test`.
pub fn identify(repo: &Path) {
    let config = std::fs::OpenOptions::new()
        .append(true)
        .open(repo.join(".git/config"));
    let user = b"[user]\n\tname = Local User\n\temail = local@cairn.invalid\n";
    std::io::Write::write_all(&mut config.unwrap(), user).unwrap();
}

/// A Repo service with one repository open, and every Snapshot it has published.
pub struct Session {
    pub harness: Harness,
    pub seen: Seen,
}

impl Session {
    /// Opens `repo` and waits until every Slot an Open reads has answered.
    pub fn open(repo: &Path) -> Self {
        let harness = Harness::start();
        harness.service.send(Intent::Open(repo.to_path_buf()));
        let mut session = Self {
            harness,
            seen: Seen::default(),
        };
        let slots: [fn(&Snapshot) -> bool; 5] = [
            |s| matches!(s, Snapshot::Refs(_)),
            |s| matches!(s, Snapshot::Staged(_)),
            |s| matches!(s, Snapshot::Unstaged(_)),
            |s| matches!(s, Snapshot::Untracked(_)),
            |s| matches!(s, Snapshot::State(_)),
        ];
        session.until("every Slot's answer", |seen| {
            let answered = |slot: &fn(&Snapshot) -> bool| seen.all.iter().any(slot);
            slots.iter().all(answered).then_some(())
        });
        session
    }

    /// Sends `intent`, waits until every Job it starts has ended, and returns the last.
    pub fn send(&mut self, intent: Intent) -> Arc<JobSnapshot> {
        let before = self.seen.jobs.len();
        self.harness.service.send(intent);
        // Whole drains at a time: a Job's end and the start of the one that follows it arrive
        // together, the end first.
        self.until("the Job's end", |seen| {
            let jobs = &seen.jobs;
            (jobs.len() > before && jobs.values().all(|job| is_ended(job)))
                .then(|| jobs.values().next_back().unwrap().clone())
        })
    }

    /// Drains until `found` finds something in what was seen so far.
    pub fn until<T>(&mut self, what: &str, found: impl Fn(&Seen) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.seen.drain_now(&self.harness);
            if let Some(found) = found(&self.seen) {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "never saw {what}. The newest state is {:?}, the newest refs are {:?}, and the \
                 Jobs are {:?}",
                newest_state(&self.seen),
                newest_refs(&self.seen),
                self.seen.jobs.values().collect::<Vec<_>>(),
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Runs `write` to its end and returns its Job.
    pub fn write(&mut self, write: LocalWrite) -> Arc<JobSnapshot> {
        let job = self.send(Intent::Write(write.clone()));
        assert_eq!(job.kind, JobKind::Write(write));
        job
    }

    pub fn succeeds(&mut self, write: LocalWrite) {
        let job = self.write(write);
        assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    }

    /// Runs `write`, which must fail, and returns its error.
    pub fn fails(&mut self, write: LocalWrite) -> String {
        let job = self.write(write);
        let JobState::Done(Err(error)) = &job.state else {
            panic!("it must fail: {job:?}");
        };
        error.clone()
    }

    /// Waits until the newest State Snapshot is one `done` accepts, and returns it.
    pub fn state_where(&mut self, what: &str, done: impl Fn(&RepoState) -> bool) -> RepoState {
        self.until(what, |seen| {
            let state = newest_state(seen)?.result.as_ref().ok()?;
            done(state).then(|| state.clone())
        })
    }

    /// Waits until the newest refs Snapshot is one `done` accepts, and returns it.
    pub fn refs_where(&mut self, what: &str, done: impl Fn(&Refs) -> bool) -> Refs {
        self.until(what, |seen| {
            let refs = newest_refs(seen)?.result.as_ref().ok()?;
            done(refs).then(|| refs.clone())
        })
    }
}

fn newest_state(seen: &Seen) -> Option<&Arc<StateSnapshot>> {
    seen.all.iter().rev().find_map(|snapshot| match snapshot {
        Snapshot::State(state) => Some(state),
        _ => None,
    })
}

fn newest_refs(seen: &Seen) -> Option<&Arc<RefsSnapshot>> {
    seen.all.iter().rev().find_map(super::refs_of)
}

pub fn local<'r>(refs: &'r Refs, short: &str) -> Option<&'r RefEntry> {
    refs.local.iter().find(|entry| entry.name.short() == short)
}

pub fn on_branch(refs: &Refs, short: &str) -> bool {
    matches!(&refs.head, Head::Branch { name, .. } if name.short() == short)
}

pub fn paths(names: &[&str]) -> Vec<RepoPath> {
    names.iter().map(|name| RepoPath::new(*name)).collect()
}
