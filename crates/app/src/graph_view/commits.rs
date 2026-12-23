//! What the rows say of their commits: read for the rows on screen and some around them (ADR
//! 0011), and kept for as long as the user stays near.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cairn_graph::Layout;
use cairn_repo::{CommitSummary, Oid};
use gpui::SharedString;

/// A commit's id as raw bytes, with zeros after a SHA-1: it is hashed and compared for every row
/// of every frame, and needs no allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key([u8; 32]);

impl Key {
    pub fn new(id: &[u8]) -> Self {
        let mut key = [0; 32];
        key[..id.len()].copy_from_slice(id);
        Self(key)
    }

    pub fn of(id: &Oid) -> Self {
        let digit = |b: u8| (b as char).to_digit(16).unwrap_or_default() as u8;
        let mut key = [0; 32];
        for (byte, pair) in key
            .iter_mut()
            .zip(id.as_str().as_bytes().as_chunks::<2>().0)
        {
            *byte = digit(pair[0]) << 4 | digit(pair[1]);
        }
        Self(key)
    }

    /// The id, and zeros if it is shorter.
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// One commit's row, ready to draw.
#[derive(Debug)]
pub struct Text {
    pub subject: SharedString,
    pub author: SharedString,
    pub sha: SharedString,
    pub time: i64,
    pub offset: i32,
}

impl Text {
    fn new(commit: &CommitSummary) -> Self {
        // A row is one line, whatever is in the commit.
        let line = |text: &str| SharedString::from(text.replace(['\n', '\r', '\t'], " "));
        Self {
            subject: line(&commit.subject),
            author: line(&commit.author.name),
            sha: commit.id.short(7).to_owned().into(),
            time: commit.author.time,
            offset: commit.author.offset,
        }
    }
}

/// How many commits are kept before the ones unused for longest are dropped. Twice as many are
/// held at most, about a megabyte.
const KEPT: usize = 2048;
/// How long one question is waited for, before the rows on screen are asked for in its place.
const PATIENCE: Duration = Duration::from_millis(60);
/// How long until an answer that would do is taken for lost.
const GIVEN_UP: Duration = Duration::from_secs(10);
/// How often a commit is asked for that never comes, as when it is missing from the repository.
const TRIES: u8 = 3;

#[derive(Default)]
pub struct Commits {
    recent: HashMap<Key, Rc<Text>>,
    /// What was used before `recent` last filled up.
    older: HashMap<Key, Rc<Text>>,
    asked: Option<(Vec<Key>, Instant)>,
    missing: HashMap<Key, u8>,
}

impl Commits {
    pub fn get(&mut self, key: &Key) -> Option<Rc<Text>> {
        if let Some(text) = self.recent.get(key) {
            return Some(text.clone());
        }
        let text = self.older.remove(key)?;
        self.keep(*key, text.clone());
        Some(text)
    }

    fn keep(&mut self, key: Key, text: Rc<Text>) {
        if self.recent.len() >= KEPT {
            self.older = std::mem::take(&mut self.recent);
        }
        self.recent.insert(key, text);
    }

    fn lacks(&self, key: &Key) -> bool {
        !self.recent.contains_key(key)
            && !self.older.contains_key(key)
            && self.missing.get(key).is_none_or(|tries| *tries < TRIES)
    }

    /// What to ask the Repo service for now, if anything, with `visible` rows on screen. One
    /// question is under way at a time, so that an answer is never dropped for the next one while
    /// the user scrolls, unless they have left the rows it is about.
    pub fn want(
        &mut self,
        layout: &Layout,
        visible: Range<usize>,
        down: bool,
        now: Instant,
    ) -> Option<Vec<Oid>> {
        let page = visible.len();
        // Row 0 is the working tree, which is no commit.
        let rows = |from: usize, to: usize| from.max(1)..to.min(layout.len());
        let above = |pages: usize| rows(visible.start.saturating_sub(pages * page), visible.start);
        let below = |pages: usize| rows(visible.end, visible.end + pages * page);
        let (next, near) = if down {
            (below(1), [below(3), above(1)])
        } else {
            (above(1), [above(3), below(1)])
        };
        let missing = |rows: Range<usize>| {
            rows.map(|row| (row, Key::new(layout.id_bytes(row))))
                .filter(|(_, key)| self.lacks(key))
                .collect::<Vec<_>>()
        };
        let seen = missing(rows(visible.start, visible.end));
        if let Some((asked, since)) = &self.asked {
            let coming = seen.iter().all(|(_, key)| asked.contains(key));
            let patience = if coming { GIVEN_UP } else { PATIENCE };
            if now - *since < patience {
                return None;
            }
        }
        if seen.is_empty() && missing(next).is_empty() {
            return None;
        }
        let around = near.into_iter().flat_map(missing);
        let wanted: Vec<(usize, Key)> = seen.into_iter().chain(around).collect();
        let ids = wanted.iter().map(|(row, _)| layout.id(*row)).collect();
        let keys = wanted.into_iter().map(|(_, key)| key).collect();
        self.asked = Some((keys, now));
        Some(ids)
    }

    pub fn answer(&mut self, commits: &[CommitSummary]) {
        for commit in commits {
            let key = Key::of(&commit.id);
            self.missing.remove(&key);
            self.keep(key, Rc::new(Text::new(commit)));
        }
        let Some((asked, _)) = &self.asked else {
            return;
        };
        // An answer to an earlier question says nothing about this one.
        let is_answer = commits.is_empty()
            || commits
                .iter()
                .any(|commit| asked.contains(&Key::of(&commit.id)));
        if is_answer {
            for key in self.asked.take().into_iter().flat_map(|(keys, _)| keys) {
                if self.lacks(&key) {
                    *self.missing.entry(key).or_default() += 1;
                }
            }
        }
    }

    /// Another graph can hold commits that weren't there before.
    pub fn graph_changed(&mut self) {
        self.missing.clear();
    }

    /// The question under way failed. Its commits are asked for a few times more.
    pub fn failed(&mut self) {
        self.answer(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_graph::LayoutBuilder;
    use cairn_repo::Signature;

    fn id(row: usize) -> [u8; 20] {
        let mut id = [0; 20];
        id[..8].copy_from_slice(&(row as u64).to_be_bytes());
        id
    }

    /// One line of this many rows, the working tree's among them.
    fn line(rows: usize) -> Layout {
        let mut builder = LayoutBuilder::new(20);
        for row in 0..rows {
            builder.push(&id(row), &[&id(row + 1)]);
        }
        builder.finish()
    }

    fn summary(id: &Oid) -> CommitSummary {
        let someone = Signature {
            name: "Someone".into(),
            email: String::new(),
            time: 0,
            offset: 0,
        };
        CommitSummary {
            id: id.clone(),
            parents: Vec::new(),
            author: someone.clone(),
            committer: someone,
            subject: "subject\twith a tab".into(),
        }
    }

    fn summaries(ids: &[Oid]) -> Vec<CommitSummary> {
        ids.iter().map(summary).collect()
    }

    #[test]
    fn rows_on_screen_come_first_and_the_way_ahead_with_them() {
        let (layout, now) = (line(1000), Instant::now());
        let mut commits = Commits::default();
        let asked = commits.want(&layout, 0..10, true, now).unwrap();
        assert_eq!(asked[0], layout.id(1), "row 0 is no commit");
        assert_eq!(asked.len(), 39, "9 on screen and 3 pages below");
        assert_eq!(commits.want(&layout, 0..10, true, now), None, "asked once");
        commits.answer(&summaries(&asked));
        assert_eq!(
            commits.get(&Key::new(&id(5))).unwrap().subject,
            "subject with a tab"
        );
        for start in 0..=20 {
            let rows = start..start + 10;
            assert_eq!(commits.want(&layout, rows, true, now), None, "all here");
        }
        let asked = commits.want(&layout, 21..31, true, now).unwrap();
        assert_eq!(asked[0], layout.id(40), "before it comes into view");
    }

    #[test]
    fn a_jump_replaces_the_question_only_after_a_moment() {
        let (layout, now) = (line(1000), Instant::now());
        let mut commits = Commits::default();
        let first = commits.want(&layout, 1..11, true, now).unwrap();
        assert_eq!(commits.want(&layout, 500..510, true, now), None);
        let later = now + PATIENCE;
        let second = commits.want(&layout, 500..510, true, later).unwrap();
        assert_eq!(second[0], layout.id(500));
        // The answer to the first can still come, and isn't taken for the second's.
        commits.answer(&summaries(&first));
        assert!(commits.get(&Key::new(&id(5))).is_some());
        assert_eq!(commits.want(&layout, 500..510, true, later), None);
        commits.answer(&summaries(&second));
        assert!(commits.get(&Key::new(&id(505))).is_some());
    }

    #[test]
    fn a_commit_that_never_comes_is_not_asked_for_forever() {
        let (layout, now) = (line(5), Instant::now());
        let mut commits = Commits::default();
        let mut asked = 0;
        while let Some(ids) = commits.want(&layout, 0..5, true, now) {
            commits.answer(&summaries(&ids[..ids.len() - 1]));
            asked += 1;
            assert!(asked < 10);
        }
        assert_eq!(asked, usize::from(TRIES));
    }

    #[test]
    fn the_cache_forgets_what_was_left_long_ago_and_keeps_what_is_in_use() {
        let mut commits = Commits::default();
        let oid = |row: usize| Layout::id(&line(row + 1), row);
        let watched = Key::new(&id(1));
        commits.answer(&[summary(&oid(1))]);
        let layout = line(3 * KEPT);
        for row in 2..3 * KEPT {
            commits.answer(&[summary(&layout.id(row))]);
            assert!(commits.get(&watched).is_some());
        }
        assert!(commits.recent.len() + commits.older.len() <= 2 * KEPT);
        assert!(commits.get(&Key::new(&id(2))).is_none());
    }
}
