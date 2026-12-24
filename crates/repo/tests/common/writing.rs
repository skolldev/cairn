//! A small repository to change through Intents, whose Snapshots are held against git.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_repo::{
    ChangesSnapshot, DiffRequest, FileChange, FileDiff, Intent, JobSnapshot, JobState, LocalWrite,
    RepoPath, Snapshot,
};

use super::{Harness, Status, changes, git, git_status, is_ended, job_of, open, path};

/// An open repository of its own, and what its Slots answered last.
pub struct Sandbox {
    // Dropped first: the service lets go of the directory before it is deleted.
    pub harness: Harness,
    pub repo: PathBuf,
    pub dir: tempfile::TempDir,
    pub seen: Vec<Snapshot>,
}

impl Sandbox {
    /// A repository with no commits.
    pub fn unborn() -> Self {
        Self::with(|_| {})
    }

    /// One with these files committed.
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self::with(|repo| {
            for (name, content) in files {
                put(repo, name, content);
            }
            git(repo, &["add", "-A"]);
            git(repo, &["commit", "--quiet", "-m", "first"]);
        })
    }

    /// One that `prepare` readies before it is opened.
    pub fn with(prepare: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("copy");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--quiet", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Cairn Test"),
            ("user.email", "test@cairn.invalid"),
            ("core.autocrlf", "false"),
        ] {
            git(&repo, &["config", key, value]);
        }
        // An old git built without templates makes no such directories.
        std::fs::create_dir_all(repo.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(repo.join(".git/info")).unwrap();
        prepare(&repo);
        let harness = Harness::start();
        open(&harness, &repo);
        Self {
            harness,
            repo,
            dir,
            seen: Vec::new(),
        }
    }

    /// Runs one Local write Job to its end.
    pub fn write(&mut self, write: LocalWrite) -> Arc<JobSnapshot> {
        self.send(Intent::Write(write))
    }

    /// Sends an Intent that starts one Job, and waits for that Job to end.
    pub fn send(&mut self, intent: Intent) -> Arc<JobSnapshot> {
        let last = self.seen.iter().filter_map(job_of).map(|j| j.id).max();
        self.harness.service.send(intent);
        let ended = |s: &Snapshot| job_of(s).is_some_and(|j| Some(j.id) > last && is_ended(j));
        self.seen.extend(self.harness.drain_until(ended));
        let job = self.seen.iter().rev().find(|s| ended(s)).unwrap();
        job_of(job).unwrap().clone()
    }

    /// Runs one that has to succeed.
    #[track_caller]
    pub fn done(&mut self, write: LocalWrite) -> Arc<JobSnapshot> {
        let job = self.write(write);
        assert_eq!(job.state, JobState::Done(Ok(())), "{}", job.output);
        job
    }

    /// Runs one that has to fail, and returns its error.
    #[track_caller]
    pub fn fails(&mut self, write: LocalWrite) -> String {
        match &self.write(write).state {
            JobState::Done(Err(error)) => error.clone(),
            other => panic!("it should have failed: {other:?}"),
        }
    }

    /// Waits until the newest Staged, Unstaged and Untracked Snapshots say what `git status`
    /// says, and returns that. One that couldn't be read says something else: on Windows a read
    /// can meet `.git/config` just as git replaces it, and the next one follows from that change.
    #[track_caller]
    pub fn status(&mut self) -> Status {
        let expected = git_status(&self.repo);
        let unread = |error: &String| vec![format!("couldn't be read: {error}")];
        let list = |s: &ChangesSnapshot| s.result.as_ref().map_or_else(unread, |_| changes(s));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            self.seen.extend(self.harness.service.drain());
            let shown = Status {
                staged: self.newest(|s| match s {
                    Snapshot::Staged(s) => Some(list(s)),
                    _ => None,
                }),
                unstaged: self.newest(|s| match s {
                    Snapshot::Unstaged(s) => Some(list(s)),
                    _ => None,
                }),
                untracked: self.newest(|s| match s {
                    Snapshot::Untracked(s) => Some(
                        (s.result.as_ref())
                            .map_or_else(unread, |paths| paths.iter().map(path).collect()),
                    ),
                    _ => None,
                }),
            };
            if shown == expected {
                return shown;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the Snapshots never caught up with git.\nshown: {shown:?}\ngit: {expected:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// What the newest of one Slot's Snapshots says, or nothing if the Slot hasn't changed
    /// since the Open, which here answers with empty lists.
    fn newest<T: Default>(&self, of: impl Fn(&Snapshot) -> Option<T>) -> T {
        self.seen.iter().rev().find_map(of).unwrap_or_default()
    }

    /// The newest Staged Snapshot's entries.
    pub fn staged(&self) -> Vec<FileChange> {
        self.newest(|s| match s {
            Snapshot::Staged(s) => s.result.clone().ok(),
            _ => None,
        })
    }

    /// What a user sees who asks for this diff now, from a service of its own, so that no
    /// earlier answer can be taken for it.
    pub fn diff(&self, request: &DiffRequest) -> Arc<FileDiff> {
        let harness = Harness::start();
        harness.service.send(Intent::Open(self.repo.clone()));
        harness
            .service
            .send(Intent::ShowDiff(Some(request.clone())));
        let seen = harness.drain_until(|s| matches!(s, Snapshot::Diff(_)));
        seen.iter()
            .find_map(|s| match s {
                Snapshot::Diff(d) => d.result.as_ref().unwrap().diff.clone(),
                _ => None,
            })
            .expect("the file has changes")
    }

    pub fn put(&self, name: &str, content: &str) {
        put(&self.repo, name, content);
    }

    pub fn read(&self, name: &str) -> String {
        String::from_utf8(std::fs::read(self.repo.join(name)).unwrap()).unwrap()
    }

    pub fn exists(&self, name: &str) -> bool {
        self.repo.join(name).symlink_metadata().is_ok()
    }

    pub fn git(&self, args: &[&str]) -> String {
        git(&self.repo, args)
    }

    /// Installs a hook of this sh.
    pub fn hook(&self, name: &str, script: &str) {
        let hook = self.repo.join(".git/hooks").join(name);
        std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
        super::make_executable(&hook);
    }
}

pub fn put(repo: &Path, name: &str, content: &str) {
    let file = repo.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, content).unwrap();
}

pub fn paths<const N: usize>(names: [&str; N]) -> Vec<RepoPath> {
    names.into_iter().map(RepoPath::new).collect()
}
