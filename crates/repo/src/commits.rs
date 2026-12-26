//! What commits say: the rows on screen, one commit's details, and message search.

use std::ops::ControlFlow;
use std::path::Path;
use std::time::{Duration, Instant};

use cairn_graph::Layout;
use cairn_write::{Git, Invocation, JobClass, Output, Stop};

use crate::scheduler::JobContext;
use crate::{
    CommitDetails, CommitFile, CommitSummary, LineStats, Oid, RepoPath, SearchQuery, SearchResults,
    Signature, status,
};

/// How often a running search publishes what it has found.
const SEARCH_PUBLISH: Duration = Duration::from_millis(100);

/// The summaries of `ids` that exist, in that order. Through gix, and through git where gix
/// can't open the repository.
pub(crate) fn summaries(
    path: &Path,
    job: &JobContext,
    ids: &[Oid],
) -> Result<Vec<CommitSummary>, String> {
    let read = cairn_read::Repo::open(path).and_then(|repo| repo.commits(ids, job.gix_interrupt()));
    match read {
        Ok(found) => Ok(found.into_iter().flatten().collect()),
        Err(error) if job.is_current() => {
            tracing::warn!(%error, "gix couldn't read commits; asking git");
            summaries_from_git(path, job.cli_stop(), ids)
        }
        Err(error) => Err(error.to_string()),
    }
}

/// One commit's message, and the files it changed against its first parent.
pub(crate) fn details(path: &Path, job: &JobContext, id: &Oid) -> Result<CommitDetails, String> {
    std::thread::scope(|scope| {
        let files = scope.spawn(|| files(path, job.cli_stop(), id));
        let summary = summaries(path, job, std::slice::from_ref(id))?
            .pop()
            .ok_or_else(|| format!("{id} isn't a commit in this repository"))?;
        let message = match cairn_read::Repo::open(path).and_then(|repo| repo.commit_message(id)) {
            Ok(message) => message.trim_end().to_owned(),
            Err(_) => {
                let args = ["show", "--no-patch", "--no-show-signature", "--format=%B"];
                let out = git(path, job.cli_stop(), &args, &[id])?;
                String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
            }
        };
        Ok(CommitDetails {
            summary,
            message,
            files: files.join().expect("listing files doesn't panic")?,
        })
    })
}

/// The files a commit changed against its first parent, or against nothing without one.
fn files(path: &Path, stop: &Stop, id: &Oid) -> Result<Vec<CommitFile>, String> {
    let args = ["--root", "--no-commit-id", "--diff-merges=first-parent"];
    changed_files(path, stop, &args, &[id])
}

/// The files `git diff-tree <args> <ids>` lists, with renames detected and lines counted. Sorted
/// by path.
pub(crate) fn changed_files(
    path: &Path,
    stop: &Stop,
    args: &[&str],
    ids: &[&Oid],
) -> Result<Vec<CommitFile>, String> {
    Ok(changed_versions(path, stop, args, ids)?.0)
}

/// The same, and in the same order the blob each file is at on the newer side. All zeroes for a
/// deleted file, and the commit for a submodule.
pub(crate) fn changed_versions(
    path: &Path,
    stop: &Stop,
    args: &[&str],
    ids: &[&Oid],
) -> Result<(Vec<CommitFile>, Vec<Oid>), String> {
    let list = [
        "diff-tree",
        "-r",
        "-z",
        "--find-renames",
        "--raw",
        "--numstat",
    ];
    let out = git(path, stop, &[&list[..], args].concat(), ids)?;
    let mut records = out.records().peekable();
    let changes = status::parse_raw(&mut records)?;
    let counts: Vec<&[u8]> = records.collect();
    let mut stats = std::collections::HashMap::new();
    let mut counts = counts.into_iter();
    while let Some(record) = counts.next() {
        let malformed = || {
            format!(
                "unexpected git numstat output: {:?}",
                String::from_utf8_lossy(record)
            )
        };
        let mut fields = record.splitn(3, |&b| b == b'\t');
        let (Some(added), Some(removed), Some(name)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(malformed());
        };
        // A rename leaves its path empty, and names both in the two records that follow.
        let name = if name.is_empty() {
            counts.next();
            counts.next().ok_or_else(malformed)?
        } else {
            name
        };
        let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse().ok();
        // A binary file has `-` for both.
        let lines = number(added)
            .zip(number(removed))
            .map(|(added, removed)| LineStats { added, removed });
        stats.insert(RepoPath::new(name), lines);
    }
    let mut files: Vec<(CommitFile, Oid)> = changes
        .into_iter()
        .map(|(change, version)| {
            let lines = stats.get(&change.path).copied().flatten();
            (CommitFile { change, lines }, version)
        })
        .collect();
    files.sort_by(|(a, _), (b, _)| a.change.path.cmp(&b.change.path));
    Ok(files.into_iter().unzip())
}

/// Searches the commits of `layout`, handing `publish` the hits so far now and then. The last
/// answer is returned, not published.
pub(crate) fn search(
    path: &Path,
    job: &JobContext,
    layout: &Layout,
    query: &SearchQuery,
    publish: &mut dyn FnMut(SearchResults),
) -> Result<SearchResults, String> {
    let mut hits = Vec::new();
    let mut published = Instant::now();
    let answer = |hits: &Vec<Oid>, complete| SearchResults {
        query: query.clone(),
        hits: hits.clone(),
        complete,
    };
    cairn_read::Repo::open(path)
        .and_then(|repo| {
            // Row 0 is the working tree, which has no message.
            let ids = layout.ids().skip(1);
            repo.search_commits(ids, &query.text, job.gix_interrupt(), |at, _| {
                hits.push(layout.id(at + 1));
                // The first hit goes out at once, because it is what the graph jumps to.
                if hits.len() == 1 || published.elapsed() >= SEARCH_PUBLISH {
                    published = Instant::now();
                    publish(answer(&hits, false));
                }
                ControlFlow::Continue(())
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(answer(&hits, true))
}

fn summaries_from_git(path: &Path, stop: &Stop, ids: &[Oid]) -> Result<Vec<CommitSummary>, String> {
    let ids: Vec<&Oid> = ids
        .iter()
        .filter(|id| id.as_str().bytes().any(|b| b != b'0'))
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let args = [
        "log",
        "--no-walk=unsorted",
        "--no-show-signature",
        "--ignore-missing",
        "-z",
        "--date=raw",
        "--encoding=UTF-8",
        SUMMARY_FORMAT,
    ];
    let out = git(path, stop, &args, &ids)?;
    out.records().map(parse_summary).collect()
}

/// What `git log`, with `--date=raw` too, prints for [`parse_summary`].
pub(crate) const SUMMARY_FORMAT: &str = "--format=%H%n%P%n%an%n%ae%n%ad%n%cn%n%ce%n%cd%n%s";

pub(crate) fn parse_summary(record: &[u8]) -> Result<CommitSummary, String> {
    let text = String::from_utf8_lossy(record);
    let fields: Vec<&str> = text.splitn(9, '\n').collect();
    let [id, parents, an, ae, ad, cn, ce, cd, subject] = fields[..] else {
        return Err(format!("unexpected git log output: {text:?}"));
    };
    Ok(CommitSummary {
        id: Oid::from_hex(id),
        parents: parents.split_whitespace().map(Oid::from_hex).collect(),
        author: signature(an, ae, ad),
        committer: signature(cn, ce, cd),
        subject: cairn_core::cut_subject(subject),
    })
}

/// A name, an email and a raw git date, such as `1700000000 +0130`.
pub(crate) fn signature(name: &str, email: &str, date: &str) -> Signature {
    let (time, zone) = date.split_once(' ').unwrap_or((date, ""));
    let zone: i32 = zone.parse().unwrap_or_default();
    Signature {
        name: name.to_owned(),
        email: email.to_owned(),
        time: time.parse().unwrap_or_default(),
        offset: (zone / 100 * 60 + zone % 100) * 60,
    }
}

fn git(path: &Path, stop: &Stop, args: &[&str], ids: &[&Oid]) -> Result<Output, String> {
    Git::shared()
        .map_err(|e| e.to_string())?
        .run(
            &Invocation::new(JobClass::Read, path)
                .args(args.iter().copied())
                .args(ids.iter().map(|id| id.as_str()))
                .stop_on(stop),
        )
        .and_then(|out| out.success())
        .map_err(|e| e.to_string())
}
