//! What a branch would bring into another: the commits a pull request of it would have, and the
//! text its repository wants one described with. Both block, so neither belongs on the UI thread.
//!
//! The files are [`Intent::ShowComparison`](crate::Intent::ShowComparison)'s to say. These are read
//! once, when somebody is about to open a pull request, and shown nowhere else, so they need no
//! Slot of their own.

use std::path::Path;

use cairn_write::Stop;

use crate::{CommitSummary, Oid, commits, fallback};

/// Longer than anybody writes one. What is larger isn't a template.
const LONGEST: u64 = 256 * 1024;

/// The commits one branch has and another doesn't.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outgoing {
    /// The oldest first. Of more than were asked for, the newest.
    pub commits: Vec<OutgoingCommit>,
    /// There are more than these.
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutgoingCommit {
    pub summary: CommitSummary,
    /// The message without its subject.
    pub body: String,
}

/// The commits that `to` leads to and `from` doesn't, at most this many.
pub fn outgoing(folder: &Path, from: &Oid, to: &Oid, most: usize) -> Result<Outgoing, String> {
    let limit = format!("--max-count={}", most + 1);
    let range = format!("{from}..{to}");
    let format = format!("{}%n%b", commits::SUMMARY_FORMAT);
    let args = [
        "log",
        "--topo-order",
        "--no-show-signature",
        "--date=raw",
        "--encoding=UTF-8",
        "-z",
        &format,
        &limit,
        &range,
        "--",
    ];
    let out = fallback::run(folder, &Stop::new(), &args)?;
    let mut commits: Vec<OutgoingCommit> = out.records().map(parse).collect::<Result<_, _>>()?;
    let more = commits.len() > most;
    commits.truncate(most);
    commits.reverse();
    Ok(Outgoing { commits, more })
}

fn parse(record: &[u8]) -> Result<OutgoingCommit, String> {
    // The summary has eight lines and the subject, which is one too.
    let ends = record
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n');
    let end = ends.map(|(at, _)| at).nth(8).unwrap_or(record.len());
    let body = record.get(end + 1..).unwrap_or_default();
    Ok(OutgoingCommit {
        summary: commits::parse_summary(&record[..end])?,
        body: String::from_utf8_lossy(body).trim().to_owned(),
    })
}

/// The text of the first of these files there is, by their paths from the root and whatever their
/// case: from the working tree, or as HEAD has it where that has none of them.
pub fn first_text(folder: &Path, wanted: &[String]) -> Option<String> {
    let on_disk = wanted.iter().find_map(|path| on_disk(folder, path));
    on_disk.or_else(|| in_head(folder, wanted))
}

fn on_disk(folder: &Path, wanted: &str) -> Option<String> {
    let mut at = folder.to_owned();
    for part in wanted.split('/') {
        // What is written here gets published, so a link that leads out of the repository isn't
        // followed, a folder's neither.
        if at != folder && std::fs::symlink_metadata(&at).ok()?.is_symlink() {
            return None;
        }
        let mut entries = std::fs::read_dir(&at).ok()?.flatten();
        let found = entries.find(|entry| {
            let name = entry.file_name();
            name.to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(part))
        })?;
        at = found.path();
    }
    let about = std::fs::symlink_metadata(&at).ok()?;
    if !about.is_file() || about.len() > LONGEST {
        return None;
    }
    std::fs::read_to_string(&at).ok()
}

fn in_head(folder: &Path, wanted: &[String]) -> Option<String> {
    let stop = Stop::new();
    let mut folders: Vec<String> = (wanted.iter())
        .filter_map(|path| Some(format!("{}/", path.rsplit_once('/')?.0)))
        .collect();
    folders.sort();
    folders.dedup();
    let list = ["ls-tree", "--name-only", "-z", "HEAD"];
    let root = fallback::run(folder, &stop, &list).ok()?;
    let inside: Vec<&str> = (list.into_iter())
        .chain(folders.iter().map(String::as_str))
        .collect();
    let inside = match folders.is_empty() {
        true => None,
        false => fallback::run(folder, &stop, &inside).ok(),
    };
    let paths: Vec<String> = [Some(root), inside]
        .iter()
        .flatten()
        .flat_map(|out| out.records())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    let found = wanted.iter().find_map(|wanted| {
        let mut paths = paths.iter();
        paths.find(|path| path.eq_ignore_ascii_case(wanted))
    })?;
    let blob = format!("HEAD:{found}");
    let text = fallback::run(folder, &stop, &["cat-file", "blob", &blob]).ok()?;
    (text.stdout.len() as u64 <= LONGEST)
        .then(|| String::from_utf8(text.stdout).ok())
        .flatten()
}
