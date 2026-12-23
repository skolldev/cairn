//! One file's history: the commits `git log -- <path>` lists, continued under the file's older
//! name wherever a commit renamed it.
//!
//! `git log --follow` does that in one run, but not well. It compares the trees of every commit,
//! so a commit-graph's changed-path filters don't help it, and it leaves out merges. And it
//! follows one name at a time, so it misses what one branch did to a file while another renamed
//! it. Here each name is a [`Line`] of its own, walked by a git of its own.
//!
//! Counting a commit's lines takes far longer than finding it: git reads both sides of a file
//! that may be large. So the commits come first, and their counts follow in batches.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::Scope;
use std::time::{Duration, Instant};

use cairn_write::{Git, Invocation, JobClass, Stop};

use crate::diff::os_path;
use crate::scheduler::JobContext;
use crate::{
    ChangeKind, CommitSummary, FileChange, FileHistoryRequest, LineStats, Oid, RepoPath, commits,
    fallback, status,
};

/// How often a running history publishes what it has.
const PUBLISH: Duration = Duration::from_millis(100);
/// How many commits get their lines counted at a time.
const COUNTED_AT_ONCE: usize = 64;

/// The commits that changed one file.
#[derive(Clone, Debug)]
pub struct FileHistory {
    pub request: FileHistoryRequest,
    /// Newest first, as `git log` lists them. More can come between these until it is complete.
    pub commits: Vec<Arc<FileCommit>>,
    /// Every commit is here, and every count that git could make.
    pub complete: bool,
}

/// One commit in a file's history. A merge is one when the file it made is none of its parents'.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileCommit {
    pub commit: CommitSummary,
    /// The file's path in this commit, and what the commit did to it against its first parent.
    pub change: FileChange,
    /// `None` until they are counted, and for good if git couldn't, as in a partial clone that
    /// is offline.
    pub lines: Option<LineCount>,
}

/// Lines added and removed, as `git diff --numstat` counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineCount {
    Counted(LineStats),
    Binary,
}

impl FileCommit {
    /// The file's path before this commit, when the commit renamed it.
    pub fn renamed_from(&self) -> Option<&RepoPath> {
        match &self.change.kind {
            ChangeKind::Renamed { from, .. } => Some(from),
            _ => None,
        }
    }
}

/// The last whole history that started from HEAD, and where: the commit HEAD was, and the file's
/// path in it. A refresh that starts there again walks nothing.
#[derive(Default)]
pub(crate) struct Last(Mutex<Option<(Start, FileHistory)>>);

type Start = (Oid, RepoPath);

impl Last {
    pub(crate) fn forget(&self) {
        *self.0.lock().unwrap() = None;
    }

    fn of(&self, request: &FileHistoryRequest) -> Option<(Start, FileHistory)> {
        let last = self.0.lock().unwrap().clone();
        last.filter(|(_, history)| history.request == *request)
    }
}

/// Reads the history `request` names, handing `publish` the commits so far now and then. The
/// last answer is returned, not published.
pub(crate) fn read(
    path: &Path,
    job: &JobContext,
    request: &FileHistoryRequest,
    last: &Last,
    publish: &mut dyn FnMut(FileHistory),
) -> Result<FileHistory, String> {
    let stop = job.cli_stop();
    let git = Reader::new(path, stop);
    let start = match &request.from {
        Some(from) => (from.clone(), request.path.clone()),
        None => match head(path, stop)? {
            Some(head) => {
                let name = git.name_at_head(&head, &request.path)?;
                (head, name)
            }
            None => {
                return Ok(FileHistory {
                    request: request.clone(),
                    commits: Vec::new(),
                    complete: true,
                });
            }
        },
    };
    let shown = last.of(request);
    if let Some((from, history)) = &shown
        && *from == start
    {
        return Ok(history.clone());
    }

    let mut progress = |commits| {
        // A history already shown would shrink under the user, and grow back.
        if shown.is_none() {
            publish(FileHistory {
                request: request.clone(),
                commits,
                complete: false,
            });
        }
    };
    let commits = std::thread::scope(|scope| {
        let (send, events) = channel();
        Walk {
            git: &git,
            scope,
            send,
            lines: Vec::new(),
            found: HashMap::new(),
            followed: HashSet::new(),
            walking: 0,
            uncounted: VecDeque::new(),
            counting: false,
            uncountable: false,
        }
        .run(&events, start.clone(), &mut progress)
        // The gits still running are for an answer nobody gets. The scope waits for them.
        .inspect_err(|_| stop.stop())
    })?;
    let history = FileHistory {
        request: request.clone(),
        commits,
        complete: true,
    };
    if request.from.is_none() && job.is_current() {
        *last.0.lock().unwrap() = Some((start, history.clone()));
    }
    Ok(history)
}

/// HEAD's commit, or `None` on an unborn branch.
pub(crate) fn head(path: &Path, stop: &Stop) -> Result<Option<Oid>, String> {
    let args = ["rev-parse", "-q", "--verify", "HEAD^{commit}"];
    let head = fallback::ask(path, stop, &args)?;
    Ok(head.map(|out| Oid::from_hex(String::from_utf8_lossy(&out.stdout).trim().to_owned())))
}

fn kind_of_file(mode: u32) -> u32 {
    mode & 0o170_000
}

/// The history of the file under one name, from one commit on.
struct Line {
    commits: Vec<Arc<FileCommit>>,
    /// The commit that gave the file its next name, by its place in [`Walk::lines`]. This line
    /// is older than it.
    after: Option<Place>,
}

/// A line, and one of its commits.
type Place = (usize, usize);

/// What the gits' threads tell the Read Job.
enum Event {
    Found {
        line: usize,
        commit: Arc<FileCommit>,
        renames: Vec<Rename>,
    },
    Walked(Result<(), String>),
    Counted(Result<Vec<(Oid, LineCount)>, String>),
}

/// From `parent` on, the file is called `from`.
struct Rename {
    parent: Oid,
    from: RepoPath,
}

/// The commits found so far, under every name.
struct Walk<'scope, 'env> {
    git: &'env Reader<'env>,
    scope: &'scope Scope<'scope, 'env>,
    send: Sender<Event>,
    lines: Vec<Line>,
    found: HashMap<Oid, Place>,
    /// The names walked, and from which commit.
    followed: HashSet<(Oid, RepoPath)>,
    /// How many lines have a git running.
    walking: usize,
    uncounted: VecDeque<Place>,
    counting: bool,
    /// git couldn't count, so it isn't asked again.
    uncountable: bool,
}

impl<'scope, 'env> Walk<'scope, 'env> {
    /// Runs to the end, and returns every commit.
    fn run(
        mut self,
        events: &Receiver<Event>,
        (start, name): Start,
        progress: &mut dyn FnMut(Vec<Arc<FileCommit>>),
    ) -> Result<Vec<Arc<FileCommit>>, String> {
        self.follow(start, name, None);
        let mut published: Option<Instant> = None;
        let mut news = false;
        while self.walking > 0 || self.counting {
            let due = published.map_or(Duration::ZERO, |at| PUBLISH.saturating_sub(at.elapsed()));
            let event = if news {
                events.recv_timeout(due)
            } else {
                events.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match event {
                Ok(event) => {
                    news |= self.take(event)?;
                    // The first commit doesn't wait for the ones right behind it.
                    if published.is_some() {
                        continue;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if news {
                progress(self.merged());
                published = Some(Instant::now());
                news = false;
            }
        }
        Ok(self.merged())
    }

    /// Whether it changed what there is to show.
    fn take(&mut self, event: Event) -> Result<bool, String> {
        match event {
            Event::Found {
                line,
                commit,
                renames,
            } => {
                let place = self.add(line, commit);
                for Rename { parent, from } in renames {
                    self.follow(parent, from, Some(place));
                }
                self.count();
                Ok(true)
            }
            Event::Walked(ended) => {
                self.walking -= 1;
                ended.map(|()| false)
            }
            Event::Counted(counted) => {
                self.counting = false;
                match counted {
                    Ok(counts) => {
                        for (id, lines) in counts {
                            if let Some(&(line, at)) = self.found.get(&id) {
                                let commit = &mut self.lines[line].commits[at];
                                Arc::make_mut(commit).lines = Some(lines);
                            }
                        }
                        self.count();
                    }
                    Err(error) => {
                        // The commits are worth showing without their counts.
                        tracing::warn!(%error, "couldn't count a file's changed lines");
                        self.uncountable = true;
                    }
                }
                Ok(true)
            }
        }
    }

    /// Adds a commit to its line. One that is there already, under another name, stays as it is,
    /// unless all it did there was delete the file: the new name says where it went.
    fn add(&mut self, line: usize, commit: Arc<FileCommit>) -> Place {
        if let Some(&(line, at)) = self.found.get(&commit.commit.id) {
            let there = &mut self.lines[line].commits[at];
            if there.change.kind == ChangeKind::Deleted {
                *there = commit;
                self.uncounted.push_back((line, at));
            }
            return (line, at);
        }
        let place = (line, self.lines[line].commits.len());
        self.found.insert(commit.commit.id.clone(), place);
        self.lines[line].commits.push(commit);
        self.uncounted.push_back(place);
        place
    }

    /// Walks the history of the file called `name` from `tip` on, on a thread of its own.
    fn follow(&mut self, tip: Oid, name: RepoPath, after: Option<Place>) {
        if !self.followed.insert((tip.clone(), name.clone())) {
            return;
        }
        let line = self.lines.len();
        self.lines.push(Line {
            commits: Vec::new(),
            after,
        });
        self.walking += 1;
        let (git, send) = (self.git, self.send.clone());
        self.scope.spawn(move || {
            let mut lister = Lister {
                git,
                name: &name,
                merged: false,
                renamed: Vec::new(),
                older: false,
            };
            let ended = lister.list(&tip, &mut |commit, renames| {
                let _ = send.send(Event::Found {
                    line,
                    commit: Arc::new(commit),
                    renames,
                });
            });
            let _ = send.send(Event::Walked(ended));
        });
    }

    /// Counts the lines of the next commits, unless a count is running or failed.
    fn count(&mut self) {
        if self.counting || self.uncountable {
            return;
        }
        let Some(&first) = self.uncounted.front() else {
            return;
        };
        let commit = |place: Place| &self.lines[place.0].commits[place.1];
        // One git takes one set of names.
        let names = |commit: &FileCommit| {
            let from = commit.renamed_from().cloned();
            [Some(commit.change.path.clone()), from]
        };
        let asked = names(commit(first));
        let mut batch = Vec::new();
        let mut rest = VecDeque::new();
        for place in std::mem::take(&mut self.uncounted) {
            let commit = commit(place);
            if batch.len() < COUNTED_AT_ONCE && names(commit) == asked {
                let parent = commit.commit.parents.first().cloned();
                batch.push((commit.commit.id.clone(), parent));
            } else {
                rest.push_back(place);
            }
        }
        self.uncounted = rest;
        self.counting = true;
        let (git, send) = (self.git, self.send.clone());
        self.scope.spawn(move || {
            let names: Vec<RepoPath> = asked.into_iter().flatten().collect();
            let _ = send.send(Event::Counted(git.count(&names, &batch)));
        });
    }

    /// Every line's commits in one list, newest first. A line keeps git's order, so a commit
    /// whose clock was wrong stays below its children, and an older name's commits stay below
    /// the rename.
    fn merged(&self) -> Vec<Arc<FileCommit>> {
        let mut merged = Vec::with_capacity(self.found.len());
        let mut taken = vec![0; self.lines.len()];
        loop {
            let mut newest: Option<(usize, &Arc<FileCommit>)> = None;
            for (at, line) in self.lines.iter().enumerate() {
                if line
                    .after
                    .is_some_and(|(line, commit)| taken[line] <= commit)
                {
                    continue;
                }
                if let Some(commit) = line.commits.get(taken[at])
                    && newest.is_none_or(|(_, newest)| time(commit) > time(newest))
                {
                    newest = Some((at, commit));
                }
            }
            let Some((line, commit)) = newest else {
                return merged;
            };
            merged.push(commit.clone());
            taken[line] += 1;
        }
    }
}

fn time(commit: &FileCommit) -> i64 {
    commit.commit.committer.time
}

/// Lists what one git finds of the file under one name, and spots where it had another.
struct Lister<'a> {
    git: &'a Reader<'a>,
    name: &'a RepoPath,
    /// A merge has been listed, so the walk goes down more than one branch.
    merged: bool,
    /// The commits that gave the file this name.
    renamed: Vec<Oid>,
    /// The file that had this name before one of those has come up.
    older: bool,
}

/// A commit in a file's history, and the names the file had before it.
type Found<'a> = &'a mut dyn FnMut(FileCommit, Vec<Rename>);

impl Lister<'_> {
    fn list(&mut self, tip: &Oid, found: Found) -> Result<(), String> {
        let log = Invocation::new(JobClass::Read, self.git.path)
            .args(["--literal-pathspecs", "log", "-z", "--raw", "--root"])
            // A user's `log.follow`, `diff.renames` and `log.showSignature` would change what
            // is listed.
            .args(["--no-follow", "--no-renames", "--no-show-signature"])
            .args(["--no-color", "--no-ext-diff", "--diff-merges=off"])
            .args(["--date=raw", "--encoding=UTF-8"])
            .arg(commits::SUMMARY_FORMAT)
            .stop_on(self.git.stop);
        let log = if self.name.as_bytes().contains(&b'\n') {
            log.args([tip.as_str(), "--"]).arg(os_path(self.name))
        } else {
            // Windows takes no argument that isn't Unicode, but an old commit can have any name.
            let asked = [tip.as_str().as_bytes(), b"--", self.name.as_bytes(), b""];
            log.arg("--stdin").stdin(asked.join(&b'\n'))
        };
        let mut records = Records::default();
        let mut error = None;
        // A commit whose change to the file is still to come.
        let mut commit: Option<CommitSummary> = None;
        // The kind of a change whose path is still to come.
        let mut kind: Option<ChangeKind> = None;
        let ran = Git::shared()
            .map_err(|e| e.to_string())?
            .run_reading(&log, |chunk| {
                records.push(chunk);
                while let Some(record) = records.next() {
                    if let Some(kind) = kind.take() {
                        // A directory with the file's name lists the files in it.
                        if record == self.name.as_bytes()
                            && let Some(commit) = commit.take()
                        {
                            self.changed(commit, kind, found)?;
                        }
                        continue;
                    }
                    let record = record.strip_prefix(b"\n").unwrap_or(&record);
                    if record.starts_with(b":") {
                        kind = Some(match record.iter().rfind(|b| b.is_ascii_uppercase()) {
                            Some(b'A') => ChangeKind::Added,
                            Some(b'D') => ChangeKind::Deleted,
                            Some(b'T') => ChangeKind::TypeChanged,
                            _ => ChangeKind::Modified,
                        });
                        continue;
                    }
                    match commits::parse_summary(record) {
                        Ok(merge) if merge.parents.len() > 1 => self.merged(merge, found)?,
                        Ok(next) => commit = Some(next),
                        Err(e) => {
                            error = Some(e);
                            return ControlFlow::Break(());
                        }
                    }
                }
                ControlFlow::Continue(())
            });
        match error {
            Some(error) => Err(error),
            None => ran.map_err(|e| e.to_string()),
        }
    }

    /// A commit with one parent or none. Breaks when nothing below it is this file's.
    fn changed(
        &mut self,
        commit: CommitSummary,
        kind: ChangeKind,
        found: Found,
    ) -> ControlFlow<()> {
        if self.is_older(&commit.id, &kind) {
            return ControlFlow::Continue(());
        }
        let renamed = match (&kind, commit.parents.first()) {
            (ChangeKind::Added, Some(parent)) => self.git.renamed(parent, &commit.id, self.name),
            _ => None,
        };
        let Some((from, score)) = renamed else {
            found(self.commit(commit, kind), Vec::new());
            return ControlFlow::Continue(());
        };
        let rename = Rename {
            parent: commit.parents[0].clone(),
            from: from.clone(),
        };
        self.renamed.push(commit.id.clone());
        found(
            self.commit(commit, ChangeKind::Renamed { from, score }),
            vec![rename],
        );
        if self.merged {
            // The other branches may go on under this name.
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }

    /// A merge that made a file none of its parents has. git log says no more of it, because
    /// with more it lists every other merge too.
    fn merged(&mut self, merge: CommitSummary, found: Found) -> ControlFlow<()> {
        self.merged = true;
        let mode = |commit| self.git.mode_at(commit, self.name);
        let made = mode(&merge.id);
        let before: Vec<Option<u32>> = merge.parents.iter().map(mode).collect();
        let mut kind = match (before[0], made) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Deleted,
            (Some(old), Some(new)) if kind_of_file(old) != kind_of_file(new) => {
                ChangeKind::TypeChanged
            }
            _ => ChangeKind::Modified,
        };
        if self.is_older(&merge.id, &kind) {
            return ControlFlow::Continue(());
        }
        let mut renames = Vec::new();
        for (nth, parent) in merge.parents.iter().enumerate() {
            if made.is_none() || before[nth].is_some() {
                continue;
            }
            if let Some((from, score)) = self.git.renamed(parent, &merge.id, self.name) {
                renames.push(Rename {
                    parent: parent.clone(),
                    from: from.clone(),
                });
                if nth == 0 {
                    kind = ChangeKind::Renamed { from, score };
                }
            }
        }
        found(self.commit(merge, kind), renames);
        ControlFlow::Continue(())
    }

    /// Whether this commit is about a file that had the name before a rename gave it to this
    /// one. The first of those to come up has to be its deletion, which saves asking git about
    /// every commit on the branches beside the rename.
    fn is_older(&mut self, id: &Oid, kind: &ChangeKind) -> bool {
        if self.renamed.is_empty() || !(self.older || *kind == ChangeKind::Deleted) {
            return false;
        }
        let older = self.renamed.iter().any(|at| self.git.is_ancestor(id, at));
        self.older |= older;
        older
    }

    fn commit(&self, commit: CommitSummary, kind: ChangeKind) -> FileCommit {
        FileCommit {
            commit,
            change: FileChange {
                path: self.name.clone(),
                kind,
            },
            lines: None,
        }
    }
}

/// The repository a Read Job reads, through git, and through gix for what a commit has at a
/// path, which git would need a process for.
struct Reader<'a> {
    path: &'a Path,
    stop: &'a Stop,
    repo: Option<cairn_read::Repo>,
}

impl<'a> Reader<'a> {
    fn new(path: &'a Path, stop: &'a Stop) -> Self {
        let repo = cairn_read::Repo::open(path)
            .inspect_err(|error| tracing::warn!(%error, "gix can't open the repository"))
            .ok();
        Self { path, stop, repo }
    }

    /// What HEAD calls the file at `name`: its old name, if a rename is staged.
    fn name_at_head(&self, head: &Oid, name: &RepoPath) -> Result<RepoPath, String> {
        if self.mode_at(head, name).is_some() {
            return Ok(name.clone());
        }
        let staged = status::staged(self.path, self.stop)?;
        let old = staged
            .into_iter()
            .filter(|change| change.path == *name)
            .find_map(|change| match change.kind {
                ChangeKind::Renamed { from, .. } => Some(from),
                _ => None,
            });
        Ok(old.unwrap_or_else(|| name.clone()))
    }

    /// The mode of the file `commit` has at `name`. A directory is no file.
    fn mode_at(&self, commit: &Oid, name: &RepoPath) -> Option<u32> {
        self.repo
            .as_ref()?
            .mode_at(commit, name)
            .inspect_err(|error| tracing::warn!(%error, "couldn't look a file up in a commit"))
            .ok()?
            .filter(|mode| kind_of_file(*mode) != 0o040_000)
    }

    /// The path the file at `name` had in `parent`, if `commit` renamed it, and git's score. It
    /// is what the commit's own list of files says.
    fn renamed(&self, parent: &Oid, commit: &Oid, name: &RepoPath) -> Option<(RepoPath, u8)> {
        let args = ["diff-tree", "-r", "-z", "--raw", "--find-renames"];
        let args = [&args[..], &[parent.as_str(), commit.as_str()]].concat();
        let changes = fallback::run(self.path, self.stop, &args)
            .and_then(|out| status::parse_raw(&mut out.records().peekable()));
        let changes = changes.unwrap_or_else(|error| {
            tracing::warn!(%error, "couldn't look for a file's older name");
            Vec::new()
        });
        changes
            .into_iter()
            .filter(|change| change.path == *name)
            .find_map(|change| match change.kind {
                ChangeKind::Renamed { from, score } => Some((from, score)),
                _ => None,
            })
    }

    fn is_ancestor(&self, older: &Oid, newer: &Oid) -> bool {
        let args = [
            "merge-base",
            "--is-ancestor",
            older.as_str(),
            newer.as_str(),
        ];
        fallback::ask(self.path, self.stop, &args).is_ok_and(|answer| answer.is_some())
    }

    /// What each commit did to the lines of the file called `names[0]` against its parent, in
    /// which it was called `names[1]` if that differs.
    fn count(
        &self,
        names: &[RepoPath],
        commits: &[(Oid, Option<Oid>)],
    ) -> Result<Vec<(Oid, LineCount)>, String> {
        let mut stdin = String::new();
        for (id, parent) in commits {
            stdin.push_str(id.as_str());
            if let Some(parent) = parent {
                stdin.push(' ');
                stdin.push_str(parent.as_str());
            }
            stdin.push('\n');
        }
        let args = ["diff-tree", "--stdin", "-r", "-z", "--root", "--numstat"];
        let counts = Invocation::new(JobClass::Read, self.path)
            .arg("--literal-pathspecs")
            .args(args)
            .arg("--find-renames")
            .stdin(stdin)
            .stop_on(self.stop);
        // A name that can't be an argument on Windows is picked out of every file instead.
        let counts = if names.iter().all(is_argument) {
            counts.arg("--").args(names.iter().map(os_path))
        } else {
            counts
        };
        let out = Git::shared()
            .map_err(|e| e.to_string())?
            .run(&counts)
            .and_then(|out| out.success())
            .map_err(|e| e.to_string())?;
        // git prints nothing for a commit that changed no line, such as one of the file's mode.
        let mut counted: HashMap<&str, LineCount> = HashMap::new();
        let mut commit = None;
        let mut records = out.records();
        while let Some(record) = records.next() {
            let mut fields = record.splitn(3, |&b| b == b'\t');
            let (Some(added), Some(removed), Some(name)) =
                (fields.next(), fields.next(), fields.next())
            else {
                let mut asked = commits.iter().map(|(id, _)| id.as_str());
                commit = asked.find(|id| id.as_bytes() == record);
                continue;
            };
            // A rename leaves its name empty, and gives both in the two records that follow.
            let name = if name.is_empty() {
                records.nth(1).unwrap_or_default()
            } else {
                name
            };
            if let Some(commit) = commit
                && name == names[0].as_bytes()
            {
                let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse().ok();
                // A binary file has `-` for both.
                let lines = match (number(added), number(removed)) {
                    (Some(added), Some(removed)) => {
                        LineCount::Counted(LineStats { added, removed })
                    }
                    _ => LineCount::Binary,
                };
                counted.insert(commit, lines);
            }
        }
        let none = LineCount::Counted(LineStats::default());
        Ok(commits
            .iter()
            .map(|(id, _)| (id.clone(), counted.remove(id.as_str()).unwrap_or(none)))
            .collect())
    }
}

/// Whether [`os_path`] says the name as it is.
fn is_argument(name: &RepoPath) -> bool {
    cfg!(unix) || std::str::from_utf8(name.as_bytes()).is_ok()
}

/// The NUL-terminated records of output that comes in pieces.
#[derive(Default)]
struct Records {
    unread: Vec<u8>,
    /// Where the next record starts.
    at: usize,
}

impl Records {
    fn push(&mut self, chunk: &[u8]) {
        self.unread.drain(..self.at);
        self.at = 0;
        self.unread.extend_from_slice(chunk);
    }

    /// The next record that has come in whole.
    fn next(&mut self) -> Option<Vec<u8>> {
        let rest = &self.unread[self.at..];
        let end = rest.iter().position(|&b| b == 0)?;
        let record = rest[..end].to_vec();
        self.at += end + 1;
        Some(record)
    }
}
