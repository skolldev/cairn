//! Who last changed each line of a file, as `git blame` says.
//!
//! `--incremental` prints what it finds as it finds it, newest changes first, so an old file
//! fills in while its history is still being read.

use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cairn_write::{Git, Invocation, JobClass};

use crate::diff::{MAX_CONTENT, os_path};
use crate::scheduler::JobContext;
use crate::{BlameRequest, Oid, RepoPath, Signature, commits, file_history};

/// How often a running blame publishes what it has.
const PUBLISH: Duration = Duration::from_millis(150);

/// A file, and where each of its lines comes from.
#[derive(Clone, Debug)]
pub struct Blame {
    pub request: BlameRequest,
    /// The file's lines as git stores them, without their line breaks. None for a binary file.
    pub lines: Arc<Vec<Vec<u8>>>,
    pub binary: bool,
    /// In the file's order, and never overlapping. Until the blame is complete, a line that no
    /// run has is still being looked for.
    pub runs: Vec<BlameRun>,
    pub complete: bool,
}

/// Lines next to each other that came together from the same place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameRun {
    /// Which lines, counted from 0, as [`Blame::lines`] is.
    pub lines: Range<usize>,
    /// Where the first of them was in [`BlameSource::path`], counted from 0 too.
    pub original: usize,
    pub source: Arc<BlameSource>,
}

/// The commit that last changed some lines, and the file it changed them in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameSource {
    /// `None` for lines that aren't committed.
    pub commit: Option<Arc<BlameCommit>>,
    /// The file's path in that commit.
    pub path: RepoPath,
    /// The file before that change: the commit's parent, and the path it has there. `None` if
    /// the change created the file.
    pub previous: Option<(Oid, RepoPath)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameCommit {
    pub id: Oid,
    pub author: Signature,
    pub committer: Signature,
    pub subject: String,
}

impl Blame {
    /// The run that has this line, counted from 0.
    pub fn run_of(&self, line: usize) -> Option<&BlameRun> {
        let at = self.runs.partition_point(|run| run.lines.end <= line);
        self.runs.get(at).filter(|run| run.lines.contains(&line))
    }

    /// The blame to ask for to see what this line's change replaced: the file as it was just
    /// before it, under the name it had. `None` if there was no file before.
    pub fn before(&self, line: usize) -> Option<BlameRequest> {
        let (at, path) = self.run_of(line)?.source.previous.clone()?;
        Some(BlameRequest {
            path,
            at: Some(at),
            ignore_whitespace: self.request.ignore_whitespace,
        })
    }
}

/// The last whole blame of a working tree file, and what it was read from: a refresh after which
/// none of it has changed reads no history.
#[derive(Default)]
pub(crate) struct Last(Mutex<Option<(WorkingFile, Blame)>>);

impl Last {
    pub(crate) fn forget(&self) {
        *self.0.lock().unwrap() = None;
    }
}

/// What the blame of a working tree file depends on.
#[derive(Clone, PartialEq, Eq)]
struct WorkingFile {
    /// `None` on an unborn branch.
    head: Option<Oid>,
    /// The other parents of the merge under way.
    merging: Option<Vec<u8>>,
    content: Arc<Vec<u8>>,
}

/// Reads the blame `request` names, handing `publish` the runs so far now and then. The last
/// answer is returned, not published.
pub(crate) fn read(
    path: &Path,
    job: &JobContext,
    request: &BlameRequest,
    last: &Last,
    publish: &mut dyn FnMut(Blame),
) -> Result<Blame, String> {
    let Some(at) = &request.at else {
        return working_tree(path, job, request, last, publish);
    };
    let mut name = std::ffi::OsString::from(format!("{at}:"));
    name.push(os_path(&request.path));
    let content = Git::shared()
        .map_err(|e| e.to_string())?
        .run(
            &Invocation::new(JobClass::Read, path)
                .args(["cat-file", "blob"])
                .arg(name)
                .stop_on(job.cli_stop()),
        )
        .and_then(|out| out.success())
        .map_err(|e| e.to_string())?
        .stdout;
    let mut blame = start(request, &content);
    if !blame.binary {
        let git = git(path, job, request).arg(at.as_str());
        run(git, &mut blame, &mut |blame| publish(blame.clone()))?;
    }
    blame.complete = true;
    Ok(blame)
}

fn working_tree(
    path: &Path,
    job: &JobContext,
    request: &BlameRequest,
    last: &Last,
    publish: &mut dyn FnMut(Blame),
) -> Result<Blame, String> {
    let repo = cairn_read::Repo::open(path).ok();
    let file = WorkingFile {
        head: file_history::head(path, job.cli_stop())?,
        merging: repo
            .as_ref()
            .and_then(|repo| std::fs::read(repo.git_dir().join("MERGE_HEAD")).ok()),
        content: Arc::new(on_disk(path, &request.path)?),
    };
    let shown = last.0.lock().unwrap().clone();
    let shown = shown.filter(|(_, blame)| blame.request == *request);
    if let Some((from, blame)) = &shown
        && *from == file
    {
        return Ok(blame.clone());
    }
    // git converts what it compares, so the lines shown are converted too.
    let stored = repo.and_then(|repo| repo.as_stored(&request.path, &file.content).ok());
    let mut blame = start(request, stored.as_deref().unwrap_or(&file.content));
    if !blame.binary {
        // The very bytes read above, so that the lines and their blame can't be of two versions.
        let git = git(path, job, request)
            .args(["--contents", "-"])
            .stdin(file.content.to_vec());
        // Runs already shown would vanish under the user, and come back.
        let ran = run(git, &mut blame, &mut |blame| {
            if shown.is_none() {
                publish(blame.clone());
            }
        });
        if let Err(error) = ran {
            if !job.is_current() || is_known(path, job, &file, &request.path)? {
                return Err(error);
            }
            // git refuses a file that HEAD and the index don't have, but it is a file like any
            // new one: nobody has committed a line of it.
            blame.runs = vec![BlameRun {
                lines: 0..blame.lines.len(),
                original: 0,
                source: Arc::new(BlameSource {
                    commit: None,
                    path: request.path.clone(),
                    previous: None,
                }),
            }];
            blame.runs.retain(|run| !run.lines.is_empty());
        }
    }
    blame.complete = true;
    if job.is_current() {
        *last.0.lock().unwrap() = Some((file, blame.clone()));
    }
    Ok(blame)
}

/// Whether git has the file to blame: on a branch with a commit, and in the index or HEAD.
fn is_known(
    path: &Path,
    job: &JobContext,
    file: &WorkingFile,
    name: &RepoPath,
) -> Result<bool, String> {
    if file.head.is_none() {
        return Ok(false);
    }
    let run = |args: &[&str], name: std::ffi::OsString| {
        Git::shared()
            .map_err(|e| e.to_string())?
            .run(
                &Invocation::new(JobClass::Read, path)
                    .args(args)
                    .arg(name)
                    .stop_on(job.cli_stop()),
            )
            .and_then(|out| out.success())
            .map(|out| !out.stdout.is_empty())
            .map_err(|e| e.to_string())
    };
    let listed = ["--literal-pathspecs", "ls-files", "-z", "--"];
    let committed = [
        "--literal-pathspecs",
        "ls-tree",
        "-z",
        "--name-only",
        "HEAD",
        "--",
    ];
    Ok(run(&listed, os_path(name))? || run(&committed, os_path(name))?)
}

/// A working tree file's bytes, or a symlink's target, which is what git stores of one.
fn on_disk(workdir: &Path, name: &RepoPath) -> Result<Vec<u8>, String> {
    let file = workdir.join(os_path(name));
    let said = |e: std::io::Error| format!("couldn't read {name}: {e}");
    let metadata = std::fs::symlink_metadata(&file).map_err(said)?;
    if metadata.is_symlink() {
        let target = std::fs::read_link(&file).map_err(said)?;
        return Ok(target.into_os_string().into_encoded_bytes());
    }
    if metadata.len() > MAX_CONTENT {
        return Err(format!("{name} is too big to blame"));
    }
    std::fs::read(&file).map_err(said)
}

/// The blame of `content` before anything is known.
fn start(request: &BlameRequest, content: &[u8]) -> Blame {
    // As git decides it, by a NUL in the first 8000 bytes.
    let binary = content[..content.len().min(8000)].contains(&0);
    let lines = if binary {
        Vec::new()
    } else {
        content
            .split_inclusive(|&b| b == b'\n')
            .map(|line| {
                let line = line.strip_suffix(b"\n").unwrap_or(line);
                line.strip_suffix(b"\r").unwrap_or(line).to_vec()
            })
            .collect()
    };
    Blame {
        request: request.clone(),
        lines: Arc::new(lines),
        binary,
        runs: Vec::new(),
        complete: false,
    }
}

fn git(path: &Path, job: &JobContext, request: &BlameRequest) -> Invocation {
    Invocation::new(JobClass::Read, path)
        .args([
            "blame",
            "--incremental",
            "--encoding=UTF-8",
            "--no-textconv",
        ])
        .args(request.ignore_whitespace.then_some("-w"))
        .stop_on(job.cli_stop())
}

/// Runs `git`, a blame that lacks only its path, and fills in the runs as they come.
fn run(git: Invocation, blame: &mut Blame, publish: &mut dyn FnMut(&Blame)) -> Result<(), String> {
    let git = git.arg("--").arg(os_path(&blame.request.path));
    let mut unread = Vec::new();
    let mut parser = Parser::default();
    let mut error = None;
    let mut published: Option<Instant> = None;
    Git::shared()
        .map_err(|e| e.to_string())?
        .run_reading(&git, |chunk| {
            unread.extend_from_slice(chunk);
            let whole = unread
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |at| at + 1);
            for line in unread[..whole].split_inclusive(|&b| b == b'\n') {
                let line = line.strip_suffix(b"\n").unwrap_or(line);
                if parser.line(line).is_none() {
                    error = Some(format!(
                        "unexpected git blame output: {:?}",
                        String::from_utf8_lossy(line)
                    ));
                    return ControlFlow::Break(());
                }
            }
            unread.drain(..whole);
            if published.is_none_or(|at| at.elapsed() >= PUBLISH) && !parser.runs.is_empty() {
                blame.runs = parser.sorted();
                publish(blame);
                published = Some(Instant::now());
            }
            ControlFlow::Continue(())
        })
        .map_err(|e| e.to_string())?;
    if let Some(error) = error {
        return Err(error);
    }
    blame.runs = parser.sorted();
    Ok(())
}

/// Reads `--incremental`: for each run a line of numbers, what its commit is if that hasn't come
/// up before, and the path, which ends it.
#[derive(Default)]
struct Parser {
    commits: HashMap<Oid, Arc<BlameCommit>>,
    sources: HashMap<(Oid, RepoPath), Arc<BlameSource>>,
    runs: Vec<BlameRun>,
    entry: Option<Entry>,
}

/// The run being read.
struct Entry {
    id: Oid,
    lines: Range<usize>,
    original: usize,
    fields: HashMap<String, String>,
    previous: Option<(Oid, RepoPath)>,
}

impl Parser {
    /// `None` if git never prints such a line.
    fn line(&mut self, line: &[u8]) -> Option<()> {
        let Some(entry) = &mut self.entry else {
            let line = std::str::from_utf8(line).ok()?;
            let mut fields = line.split(' ');
            let id = Oid::from_hex(fields.next()?);
            let mut number = || fields.next()?.parse::<usize>().ok();
            let (original, first, count) = (number()?, number()?, number()?);
            let first = first.checked_sub(1)?;
            self.entry = Some(Entry {
                id,
                lines: first..first + count,
                original: original.checked_sub(1)?,
                fields: HashMap::new(),
                previous: None,
            });
            return Some(());
        };
        let end = line.iter().position(|&b| b == b' ').unwrap_or(line.len());
        let (key, value) = (&line[..end], line.get(end + 1..).unwrap_or_default());
        match key {
            b"filename" => {
                let path = cairn_diff::path_of(value)?;
                let entry = self.entry.take()?;
                self.finish(entry, path);
            }
            b"previous" => {
                let space = value.iter().position(|&b| b == b' ')?;
                let id = Oid::from_hex(String::from_utf8_lossy(&value[..space]));
                entry.previous = Some((id, cairn_diff::path_of(&value[space + 1..])?));
            }
            _ => {
                let [key, value] = [key, value].map(|b| String::from_utf8_lossy(b).into_owned());
                entry.fields.insert(key, value);
            }
        }
        Some(())
    }

    fn finish(&mut self, entry: Entry, path: RepoPath) {
        let Entry {
            id,
            lines,
            original,
            fields,
            previous,
        } = entry;
        let committed = id.as_str().bytes().any(|b| b != b'0');
        let commit = committed.then(|| {
            let commit = self.commits.entry(id.clone()).or_insert_with(|| {
                let field = |name: &str| fields.get(name).map_or("", String::as_str);
                let who = |role: &str| {
                    let mail = field(&format!("{role}-mail"));
                    let mail = mail.strip_prefix('<').unwrap_or(mail);
                    let date = [field(&format!("{role}-time")), field(&format!("{role}-tz"))];
                    commits::signature(
                        field(role),
                        mail.strip_suffix('>').unwrap_or(mail),
                        &date.join(" "),
                    )
                };
                Arc::new(BlameCommit {
                    id: id.clone(),
                    author: who("author"),
                    committer: who("committer"),
                    subject: cairn_core::cut_subject(field("summary")),
                })
            });
            commit.clone()
        });
        let source = self.sources.entry((id, path.clone())).or_insert_with(|| {
            Arc::new(BlameSource {
                commit,
                path,
                previous,
            })
        });
        self.runs.push(BlameRun {
            lines,
            original,
            source: source.clone(),
        });
    }

    /// The runs so far in the file's order. git finds the parts of one run apart from each other
    /// when a later change came between them, and `--porcelain` puts them together as this does.
    fn sorted(&self) -> Vec<BlameRun> {
        let mut found: Vec<&BlameRun> = self.runs.iter().collect();
        found.sort_by_key(|run| run.lines.start);
        let mut runs: Vec<BlameRun> = Vec::with_capacity(found.len());
        for run in found {
            match runs.last_mut() {
                Some(last)
                    if Arc::ptr_eq(&last.source, &run.source)
                        && last.lines.end == run.lines.start
                        && last.original + last.lines.len() == run.original =>
                {
                    last.lines.end = run.lines.end;
                }
                _ => runs.push(run.clone()),
            }
        }
        runs
    }
}
