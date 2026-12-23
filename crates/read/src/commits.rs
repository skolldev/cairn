//! Single commits: what the graph's rows and the details panel show of them, and searching
//! them. ADR 0011: read when asked for, never for the whole history.
//!
//! A commit is parsed leniently. git shows a commit with a broken author line, so Cairn does,
//! with whatever the line does say.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};

use cairn_core::{CommitSummary, Oid, Signature};
use gix::bstr::{ByteSlice as _, Finder};
use gix::filter::plumbing::encoding::{self, Encoding};
use gix::objs::Find as _;

use crate::{ReadError, Repo, err};

pub(crate) fn summaries(
    repo: &gix::Repository,
    ids: &[Oid],
    interrupt: &AtomicBool,
) -> Result<Vec<Option<CommitSummary>>, ReadError> {
    let mut buffer = Vec::new();
    ids.iter()
        .map(|id| {
            if interrupt.load(Ordering::Relaxed) {
                return Err(ReadError("interrupted".to_owned()));
            }
            let Some(commit) = find(repo, id, &mut buffer)? else {
                return Ok(None);
            };
            Ok(Some(CommitSummary {
                id: id.clone(),
                parents: commit.parents().collect(),
                author: commit.signature(commit.author),
                committer: commit.signature(commit.committer),
                subject: cairn_core::cut_subject(&subject(&commit.text(commit.message))),
            }))
        })
        .collect()
}

pub(crate) fn message(repo: &gix::Repository, id: &Oid) -> Result<String, ReadError> {
    let mut buffer = Vec::new();
    let commit = find(repo, id, &mut buffer)?;
    let commit = commit.ok_or_else(|| ReadError(format!("no commit {id}")))?;
    Ok(commit.text(commit.message).into_owned())
}

/// The commit `id`, or `None` if there is no such object or it's something else.
fn find<'a>(
    repo: &gix::Repository,
    id: &Oid,
    buffer: &'a mut Vec<u8>,
) -> Result<Option<Commit<'a>>, ReadError> {
    match gix::ObjectId::from_hex(id.as_str().as_bytes()) {
        Ok(id) => find_id(repo, &id, buffer),
        Err(_) => Ok(None),
    }
}

fn find_id<'a>(
    repo: &gix::Repository,
    id: &gix::oid,
    buffer: &'a mut Vec<u8>,
) -> Result<Option<Commit<'a>>, ReadError> {
    let object = repo.objects.try_find(id, buffer).map_err(err)?;
    let object = object.filter(|object| object.kind == gix::object::Kind::Commit);
    Ok(object.map(|object| Commit::parse(object.data)))
}

/// A commit object's parts, as the bytes they were written as.
struct Commit<'a> {
    header: &'a [u8],
    author: &'a [u8],
    committer: &'a [u8],
    /// Only if it isn't UTF-8.
    encoding: Option<Encoding>,
    message: &'a [u8],
}

impl<'a> Commit<'a> {
    fn parse(data: &'a [u8]) -> Self {
        let end = data.find(b"\n\n");
        let (header, message) = match end {
            Some(end) => (&data[..end], &data[end + 2..]),
            None => (data, &b""[..]),
        };
        let mut commit = Self {
            header,
            author: b"",
            committer: b"",
            encoding: None,
            // git handles a message as a C string.
            message: message.split(|&byte| byte == 0).next().unwrap_or(b""),
        };
        for line in header.split(|&byte| byte == b'\n') {
            if let Some(author) = line.strip_prefix(b"author ") {
                commit.author = author;
            } else if let Some(committer) = line.strip_prefix(b"committer ") {
                commit.committer = committer;
            } else if let Some(name) = line.strip_prefix(b"encoding ") {
                let encoding = Encoding::for_label(name.trim());
                commit.encoding = encoding.filter(|&encoding| encoding != Encoding::Utf8);
            }
        }
        commit
    }

    fn parents(&self) -> impl Iterator<Item = Oid> {
        self.header
            .split(|&byte| byte == b'\n')
            .filter_map(|line| line.strip_prefix(b"parent "))
            .filter_map(|id| id.to_str().ok())
            .map(Oid::from_hex)
    }

    /// `part` as UTF-8. git shows bytes it can't convert as they are, and so do these, with
    /// the replacement character for what isn't UTF-8.
    fn text(&self, part: &'a [u8]) -> Cow<'a, str> {
        self.encoding
            .and_then(|from| encoding::convert(part, from, Encoding::Utf8).ok())
            .and_then(|text| String::from_utf8(text).ok())
            .map_or_else(|| part.to_str_lossy(), Cow::Owned)
    }

    /// A `Name <email> seconds offset` line. A date that isn't one is the epoch.
    fn signature(&self, line: &'a [u8]) -> Signature {
        let (name, email, date) = split_signature(line);
        let date = date.to_str().unwrap_or_default();
        let mut date = date.split_ascii_whitespace();
        let time = date.next().and_then(|seconds| seconds.parse().ok());
        Signature {
            name: self.text(name).into_owned(),
            email: self.text(email).into_owned(),
            time: time.unwrap_or(0),
            offset: date.next().and_then(offset).unwrap_or(0),
        }
    }
}

/// The name, the email and what follows it. As git's `split_ident_line`: the name ends at the
/// first `<`, the email at the first `>` after that, and the date is after the last `>`.
fn split_signature(line: &[u8]) -> (&[u8], &[u8], &[u8]) {
    let Some((name, rest)) = line.split_once_str("<") else {
        return (line.trim(), b"", b"");
    };
    let email = rest.split_once_str(">").map_or(rest, |(email, _)| email);
    let date = rest.rsplit_once_str(">").map_or(&b""[..], |(_, date)| date);
    (name.trim(), email.trim(), date)
}

/// `+0530` in seconds.
fn offset(text: &str) -> Option<i32> {
    let digits = text.strip_prefix(['+', '-'])?;
    let number: i32 = digits.parse().ok()?;
    let seconds = (number / 100 * 60 + number % 100) * 60;
    Some(if text.starts_with('-') {
        -seconds
    } else {
        seconds
    })
}

/// The first paragraph on one line, as `%s` prints it.
fn subject(message: &str) -> String {
    // What git's `isspace` takes for space.
    let blank = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
    let mut subject = String::new();
    let lines = message.split('\n').map(|line| line.trim_end_matches(blank));
    for line in lines
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty())
    {
        if !subject.is_empty() {
            subject.push(' ');
        }
        subject.push_str(line);
    }
    subject
}

/// Commits a search thread reads before it passes on what it found.
const BATCH: usize = 512;

/// Threads that read commits for a search. They only decode objects, so more of them would
/// take the cores that reads for the screen need.
const SEARCH_THREADS: usize = 4;

/// The ids of a batch, one after the other, and how many came before them.
struct Batch {
    number: usize,
    ids: Vec<u8>,
}

/// A batch that was read, and the positions in it of its hits.
type Found = Result<(Batch, Vec<usize>), ReadError>;

pub(crate) fn search<Id: AsRef<[u8]>>(
    repo: &Repo,
    ids: impl Iterator<Item = Id> + Send,
    query: &str,
    interrupt: &AtomicBool,
    mut on_hit: impl FnMut(usize, &[u8]) -> ControlFlow<()>,
) -> Result<(), ReadError> {
    let Some(query) = Query::new(query) else {
        return Ok(());
    };
    let hash_len = repo.0.to_thread_local().object_hash().len_in_bytes();
    let ids = Mutex::new((0, ids));
    let next_batch = || {
        let mut ids = ids.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut batch = Batch {
            number: ids.0,
            ids: Vec::with_capacity(BATCH * hash_len),
        };
        for id in ids.1.by_ref().take(BATCH) {
            batch.ids.extend_from_slice(id.as_ref());
        }
        ids.0 += 1;
        (!batch.ids.is_empty()).then_some(batch)
    };
    let done = AtomicBool::new(false);
    let threads = std::thread::available_parallelism().map_or(1, |cores| cores.get() / 2);
    std::thread::scope(|scope| {
        let (found, results) = mpsc::channel::<Found>();
        for _ in 0..threads.clamp(1, SEARCH_THREADS) {
            let found = found.clone();
            let (query, next_batch, done) = (&query, &next_batch, &done);
            scope.spawn(move || {
                let repo = repo.0.to_thread_local();
                let mut buffers = Buffers::default();
                while let Some(batch) = next_batch() {
                    let mut hits = Vec::new();
                    for (at, id) in batch.ids.chunks_exact(hash_len).enumerate() {
                        if done.load(Ordering::Relaxed) || interrupt.load(Ordering::Relaxed) {
                            return;
                        }
                        match query.matches(&repo, id, &mut buffers) {
                            Ok(true) => hits.push(at),
                            Ok(false) => {}
                            Err(e) => {
                                let _ = found.send(Err(e));
                                return;
                            }
                        }
                    }
                    if found.send(Ok((batch, hits))).is_err() {
                        return;
                    }
                }
            });
        }
        drop(found);

        // Batches end in any order, and are given out in theirs.
        let mut waiting = BTreeMap::new();
        let mut next = 0;
        for result in results {
            let (batch, hits) = result.inspect_err(|_| done.store(true, Ordering::Relaxed))?;
            waiting.insert(batch.number, (batch, hits));
            while let Some((batch, hits)) = waiting.remove(&next) {
                for at in hits {
                    let id = &batch.ids[at * hash_len..][..hash_len];
                    if on_hit(next * BATCH + at, id).is_break() {
                        done.store(true, Ordering::Relaxed);
                        return Ok(());
                    }
                }
                next += 1;
            }
        }
        if interrupt.load(Ordering::Relaxed) {
            return Err(ReadError("interrupted".to_owned()));
        }
        Ok(())
    })
}

#[derive(Default)]
struct Buffers {
    object: Vec<u8>,
    text: Vec<u8>,
}

struct Query {
    /// Lowercase, for a text in lowercase.
    text: Finder<'static>,
    ascii: bool,
    /// The query's hex digits, if it could be the start of an id.
    id: Option<Vec<u8>>,
}

impl Query {
    /// Fewer digits than this don't name a commit. git's own minimum.
    const ID_DIGITS: usize = 4;

    /// `None` for a query of nothing but space, which would find every commit.
    fn new(query: &str) -> Option<Self> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        let digits: Option<Vec<u8>> = query
            .chars()
            .map(|c| c.to_digit(16).map(|digit| digit as u8))
            .collect();
        Some(Self {
            text: Finder::new(&spaced(query.to_lowercase().into_bytes())).into_owned(),
            ascii: query.is_ascii(),
            id: digits.filter(|digits| digits.len() >= Self::ID_DIGITS),
        })
    }

    fn matches(
        &self,
        repo: &gix::Repository,
        id: &[u8],
        buffers: &mut Buffers,
    ) -> Result<bool, ReadError> {
        let id = gix::oid::try_from_bytes(id).map_err(err)?;
        let Some(commit) = find_id(repo, id, &mut buffers.object)? else {
            // The working tree's row, or a commit that was pruned since the walk.
            return Ok(false);
        };
        if self.matches_id(id.as_bytes()) {
            return Ok(true);
        }
        let (name, email, _) = split_signature(commit.author);
        let text = &mut buffers.text;
        text.clear();
        for (part, before) in [
            (commit.message, ""),
            (name, "\n"),
            (email, " <"),
            (b"", ">"),
        ] {
            text.extend_from_slice(before.as_bytes());
            if commit.encoding.is_some() || !self.ascii {
                text.extend_from_slice(commit.text(part).to_lowercase().as_bytes());
            } else {
                text.extend_from_slice(part);
            }
        }
        text.make_ascii_lowercase();
        // A message is wrapped wherever its author's editor did it.
        *text = spaced(std::mem::take(text));
        Ok(self.text.find(text.as_slice()).is_some())
    }

    fn matches_id(&self, id: &[u8]) -> bool {
        self.id.as_ref().is_some_and(|digits| {
            digits.len() <= 2 * id.len()
                && digits.iter().enumerate().all(|(at, &digit)| {
                    let shift = if at % 2 == 0 { 4 } else { 0 };
                    id[at / 2] >> shift & 0xf == digit
                })
        })
    }
}

/// With a space for every line break.
fn spaced(mut text: Vec<u8>) -> Vec<u8> {
    for byte in &mut text {
        if *byte == b'\n' {
            *byte = b' ';
        }
    }
    text
}
