//! The threads on a change. The API has only comments, each in the review it came with.
//!
//! Forgejo's page makes one thread of the comments of one review on one line, since an answer
//! joins the review of what it answers. Two reviews on the same line are two threads there,
//! and so they are here. Gitea has one thread on a line, whoever began it, and its newer
//! versions say which comment began it.

use std::collections::{HashMap, HashSet};

use cairn_core::Oid;
use serde_json::Value;

use super::json::{author, is_me, number, oid, text, time};
use super::lines::{Hunk, Mark, unbase64};
use super::{Forgejo, side_by_side};
use crate::url::encode_path;
use crate::{Anchor, Comment, LineSide, Lines, Problem, Thread, plain};

/// The most comments of one pull request, where they come in pages.
const MOST: usize = 2000;
/// The most files that are read to find out where older comments are now.
const FILES: usize = 40;

/// What an answer to a thread has to repeat of it, and the [`Thread::id`] it is written into.
pub(super) struct ThreadId {
    pub review: u64,
    /// The first comment.
    pub comment: u64,
    /// As the API has it: negative on the old side, and 0 on no line.
    pub line: i64,
    /// How many lines after `line` belong to it.
    pub extra: u32,
    pub path: String,
}

impl ThreadId {
    pub(super) fn read(id: &str) -> Option<Self> {
        let mut parts = id.splitn(5, ':');
        Some(Self {
            review: parts.next()?.parse().ok()?,
            comment: parts.next()?.parse().ok()?,
            line: parts.next()?.parse().ok()?,
            extra: parts.next()?.parse().ok()?,
            path: parts.next()?.to_owned(),
        })
    }

    fn write(&self) -> String {
        let Self {
            review,
            comment,
            line,
            extra,
            path,
        } = self;
        format!("{review}:{comment}:{line}:{extra}:{path}")
    }

    fn mark(&self) -> Mark {
        if self.line < 0 { Mark::Old } else { Mark::New }
    }
}

/// The id of a comment on the change: its review's and its own, since that is where it is deleted.
/// A plain comment's id is only its own.
pub(super) fn comment_id(review: u64, comment: u64) -> String {
    format!("{review}/{comment}")
}

/// The other way: the review, for a comment on the change, and the comment.
pub(super) fn split_comment_id(id: &str) -> Option<(Option<u64>, u64)> {
    match id.split_once('/') {
        Some((review, comment)) => Some((Some(review.parse().ok()?), comment.parse().ok()?)),
        None => Some((None, id.parse().ok()?)),
    }
}

/// A file as it is in a commit.
type File = (Oid, String);

impl Forgejo {
    /// `pull` and `reviews` as the API has them.
    pub(super) fn read_threads(
        &self,
        pull: &Value,
        reviews: &[Value],
        me: Option<&str>,
    ) -> Result<Vec<Thread>, Problem> {
        let index = number(pull, "/number").unwrap_or(0);
        let speaks = self.speaks();
        // What the user began on the web and hasn't sent is nobody else's to see, nor a thread yet.
        let sent = reviews
            .iter()
            .filter(|review| text(review, "/state") != Some("PENDING"));
        let sent: HashMap<u64, &Value> = sent
            .filter_map(|review| Some((number(review, "/id")?, review)))
            .collect();
        let mut comments: Vec<Value> = Vec::new();
        if speaks.says_the_line() {
            comments = self.all(&self.pull_at(index, "/comments"), MOST)?;
        } else {
            let mut with: Vec<u64> = (sent.iter())
                .filter(|(_, review)| number(review, "/comments_count") != Some(0))
                .map(|(id, _)| *id)
                .collect();
            with.sort_unstable();
            for of_one in side_by_side(&with, |id| {
                self.all(
                    &self.pull_at(index, &format!("/reviews/{id}/comments")),
                    MOST,
                )
            }) {
                comments.extend(of_one?);
            }
        }
        comments.sort_by_key(|comment| (time(comment, "/created_at"), number(comment, "/id")));

        let mut order: Vec<(ThreadId, Vec<Value>)> = Vec::new();
        let mut known: HashMap<(u64, String, i64), usize> = HashMap::new();
        for comment in comments {
            let Some(id) = thread_id(&comment) else {
                continue;
            };
            let last = (id.line.saturating_abs()).saturating_add(i64::from(id.extra));
            let key = if speaks.says_the_line() {
                let began = number(&comment, "/in_reply_to_id").unwrap_or(0);
                let began = if began == 0 { id.comment } else { began };
                (began, String::new(), 0)
            } else {
                let review = if speaks.forgejo { id.review } else { 0 };
                (review, id.path.clone(), last * id.line.signum())
            };
            match known.get(&key) {
                Some(ix) => order[*ix].1.push(comment),
                None => {
                    known.insert(key, order.len());
                    order.push((id, vec![comment]));
                }
            }
        }
        let files = self.files_of_older(pull, &sent, &order);
        let threads = order.into_iter().map(|(id, comments)| {
            let review = sent.get(&id.review).copied();
            let place = place(pull, review, &id, &comments[0], &files);
            Thread {
                id: id.write(),
                anchor: Anchor {
                    path: id.path,
                    lines: place.lines,
                },
                commit: place.commit,
                outdated: place.outdated,
                // The mark is on the first one, for all of them.
                resolved: text(&comments[0], "/resolver/login").is_some(),
                comments: comments
                    .iter()
                    .map(|comment| on_the_change(comment, me))
                    .collect(),
            }
        });
        Ok(threads.collect())
    }

    /// The files of comments on an older head, as they are now, to look for their lines in.
    fn files_of_older(
        &self,
        pull: &Value,
        reviews: &HashMap<u64, &Value>,
        threads: &[(ThreadId, Vec<Value>)],
    ) -> HashMap<File, String> {
        let wanted: HashSet<File> = (threads.iter())
            .filter(|(_, comments)| comments[0].get("side").is_none())
            .filter(|(id, _)| {
                let review = reviews.get(&id.review).copied();
                id.line != 0 && !is_on_head(pull, review)
            })
            .filter_map(|(id, _)| Some((side_now(pull, id.mark())?, id.path.clone())))
            .collect();
        let mut wanted: Vec<File> = wanted.into_iter().collect();
        wanted.sort_unstable();
        wanted.truncate(FILES);
        let read = side_by_side(&wanted, |(commit, path)| {
            let (path, commit) = (encode_path(path), commit.as_str());
            let at = self.at(&format!("/contents/{path}?ref={commit}"));
            // Gone or renamed, or too large for the API: its lines can't be found, either way.
            let reply = self.client.get(&at).ok()?;
            unbase64(text(&reply.json, "/content")?)
        });
        (wanted.into_iter().zip(read))
            .filter_map(|(file, text)| Some((file, text?)))
            .collect()
    }
}

fn thread_id(comment: &Value) -> Option<ThreadId> {
    // Both are line numbers in the file and not positions in the diff, whatever their names say:
    // `position` in the new version, `original_position` in the old one, and 0 where it isn't on
    // that side.
    let line = |at| number(comment, at).filter(|line| *line > 0);
    let line = match (line("/position"), line("/original_position")) {
        (Some(new), _) => i64::try_from(new).ok()?,
        (None, Some(old)) => -i64::try_from(old).ok()?,
        (None, None) => 0,
    };
    Some(ThreadId {
        review: number(comment, "/pull_request_review_id")?,
        comment: number(comment, "/id")?,
        line,
        extra: super::json::count(comment, "/extra_lines_count"),
        path: text(comment, "/path")?.to_owned(),
    })
}

fn on_the_change(comment: &Value, me: Option<&str>) -> Comment {
    let id = |at| number(comment, at).unwrap_or(0);
    let author = author(comment, "/user");
    Comment {
        id: comment_id(id("/pull_request_review_id"), id("/id")),
        body: text(comment, "/body").unwrap_or_default().to_owned(),
        when: time(comment, "/created_at").unwrap_or(0),
        // Resolving it and pushing over its lines change `updated_at` as editing it does.
        edited: false,
        mine: is_me(me, &author),
        author,
    }
}

struct Place {
    lines: Option<Lines>,
    commit: Option<Oid>,
    outdated: bool,
}

/// The commit whose lines a comment on this side counts now.
fn side_now(pull: &Value, mark: Mark) -> Option<Oid> {
    match mark {
        Mark::New => oid(pull, "/head/sha"),
        Mark::Old => oid(pull, "/merge_base"),
    }
}

fn is_on_head(pull: &Value, review: Option<&Value>) -> bool {
    let seen = review.and_then(|review| oid(review, "/commit_id"));
    seen.is_some() && seen == oid(pull, "/head/sha")
}

fn place(
    pull: &Value,
    review: Option<&Value>,
    id: &ThreadId,
    comment: &Value,
    files: &HashMap<File, String>,
) -> Place {
    let seen = review.and_then(|review| oid(review, "/commit_id"));
    if let Some(side) = text(comment, "/side") {
        return as_gitea_says(comment, side, seen);
    }
    let mark = id.mark();
    let written = text(comment, "/commit_id").and_then(plain::oid);
    if id.line == 0 {
        return Place {
            lines: None,
            commit: seen.or(written),
            outdated: false,
        };
    }
    let hunk = text(comment, "/diff_hunk").and_then(|diff| Hunk::read(diff, mark));
    let line = u32::try_from(id.line.unsigned_abs()).unwrap_or(u32::MAX);
    let last = (hunk.as_ref()).map_or(line.saturating_add(id.extra), |hunk| hunk.last);
    let lines = |last: u32| {
        Some(Lines {
            side: match mark {
                Mark::Old => LineSide::Old,
                Mark::New => LineSide::New,
            },
            first: last.saturating_sub(id.extra).max(1),
            last,
        })
    };
    if is_on_head(pull, review) {
        return Place {
            lines: lines(last),
            commit: seen,
            outdated: false,
        };
    }
    let now = hunk.as_ref().and_then(|hunk| {
        let file = files.get(&(side_now(pull, mark)?, id.path.clone()))?;
        hunk.find(id.extra as usize + 1, file)
    });
    Place {
        lines: lines(now.unwrap_or(last)),
        // Without the piece of the diff, the line is one of the commit the comment names.
        commit: if hunk.is_some() {
            seen.or(written)
        } else {
            written.or(seen)
        },
        outdated: now.is_none(),
    }
}

/// `line` is where it is now, and `null` once it is outdated.
fn as_gitea_says(comment: &Value, side: &str, seen: Option<Oid>) -> Place {
    let line = |at| {
        let line = number(comment, at).filter(|line| *line > 0)?;
        u32::try_from(line).ok()
    };
    let now = line("/line").map(|last| (line("/start_line"), last));
    let then = || line("/original_line").map(|last| (line("/original_start_line"), last));
    Place {
        lines: now.or_else(then).map(|(first, last)| Lines {
            side: match side {
                "LEFT" => LineSide::Old,
                _ => LineSide::New,
            },
            first: first.unwrap_or(last).min(last),
            last,
        }),
        commit: oid(comment, "/original_commit_id").or(seen),
        outdated: now.is_none(),
    }
}
