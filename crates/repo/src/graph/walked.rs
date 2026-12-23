//! A whole history kept with its layout, so that commits on top of it don't need another walk.
//!
//! Reading a history again costs as much as reading it once: about 40 ms for two thousand commits
//! without a commit-graph, and a second for the kernel. Yet after a commit, a merge or a fetch, all
//! but a few of its rows are the ones that were there. [`Walked::extended`] reads those few and
//! lays out the rest from memory. It gives up, for a full walk to take over, unless it can tell
//! that the walk would give the same rows in the same order.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::atomic::AtomicBool;

use cairn_graph::{Layout, LayoutBuilder};
use cairn_read::Repo;

use super::{Tips, start, unhex};
use crate::{CommitSummary, GraphOptions, Oid};

/// More new commits than this are walked for: a first fetch in months, or another history.
const MOST_NEW: usize = 2_000;

/// Every row below the working tree's, and what a walk knew of them.
#[derive(Clone)]
pub(super) struct Walked {
    pub(super) layout: Layout,
    /// The parents of each row's commit, one after the other, and how many each has.
    parents: Vec<u8>,
    counts: Vec<u16>,
    /// The commits no other row is a child of. Each has to be a tip, or it wouldn't be here.
    tops: HashSet<Vec<u8>>,
    /// The tips this was read for.
    tips: HashSet<Oid>,
}

/// Takes a walk's commits, children before parents, as [`LayoutBuilder::push`] does.
pub(super) struct Recorder {
    builder: LayoutBuilder,
    parents: Vec<u8>,
    counts: Vec<u16>,
    tops: HashSet<Vec<u8>>,
    /// Parents still to come. As many as the graph is wide.
    awaited: HashSet<Vec<u8>>,
}

impl Recorder {
    pub(super) fn new(head: Option<&Oid>) -> Self {
        Self {
            builder: start(head),
            parents: Vec::new(),
            counts: Vec::new(),
            tops: HashSet::new(),
            awaited: HashSet::new(),
        }
    }

    pub(super) fn push(&mut self, id: &[u8], parents: &[&[u8]]) {
        self.builder.push(id, parents);
        if !self.awaited.remove(id) {
            self.tops.insert(id.to_vec());
        }
        for parent in parents {
            self.parents.extend_from_slice(parent);
            if !self.awaited.contains(*parent) {
                self.awaited.insert(parent.to_vec());
            }
        }
        self.counts.push(parents.len() as u16);
    }

    pub(super) fn len(&self) -> usize {
        self.builder.len()
    }

    pub(super) fn snapshot(&self) -> Layout {
        self.builder.snapshot()
    }

    pub(super) fn finish(self, tips: HashSet<Oid>) -> Walked {
        Walked {
            layout: self.builder.finish(),
            parents: self.parents,
            counts: self.counts,
            tops: self.tops,
            tips,
        }
    }
}

impl Walked {
    /// What a walk from `tips` would give now, or `None` when only a walk can tell.
    pub(super) fn extended(
        &self,
        repo: &Repo,
        tips: &Tips,
        options: &GraphOptions,
        interrupt: &AtomicBool,
    ) -> Option<Self> {
        if !options.only.is_empty() || self.layout.len() < 2 {
            return None;
        }
        let from = tips.commits(options);
        let new = self.new_commits(repo, &from, tips, interrupt)?;
        // Nothing went: every commit without a child is a tip still, or has a new child.
        let gained: HashSet<&Oid> = new.iter().flat_map(|commit| &commit.parents).collect();
        let stays = |top: &Vec<u8>| {
            let id = hex(top);
            from.contains(&id) || gained.contains(&id)
        };
        if !self.tops.iter().all(stays) {
            return None;
        }
        // The walk takes the newest commit whose children are all out. The first row is the newest
        // of the old ones that can come first, so commits newer than it all come before it, and leave
        // the walk where it started the last time. Of two as old as each other either can be first.
        let first = repo.commits(&[self.layout.id(1)], interrupt).ok()?;
        let newest = first.into_iter().flatten().next()?.committer.time;
        if new.iter().any(|commit| commit.committer.time <= newest) {
            return None;
        }
        let mut recorder = Recorder::new(tips.head.as_ref());
        for commit in in_order(new) {
            let parents: Vec<Vec<u8>> = commit.parents.iter().map(bytes).collect();
            let parents: Vec<&[u8]> = parents.iter().map(Vec::as_slice).collect();
            recorder.push(&bytes(&commit.id), &parents);
        }
        let hash_len = self.layout.id_bytes(0).len();
        let mut at = 0;
        for (id, &count) in self.layout.ids().skip(1).zip(&self.counts) {
            let end = at + usize::from(count) * hash_len;
            let parents: Vec<&[u8]> = self.parents[at..end].chunks(hash_len).collect();
            recorder.push(id, &parents);
            at = end;
        }
        Some(recorder.finish(from))
    }

    /// The commits reached from `from` that aren't on a row yet.
    fn new_commits(
        &self,
        repo: &Repo,
        from: &HashSet<Oid>,
        tips: &Tips,
        interrupt: &AtomicBool,
    ) -> Option<Vec<CommitSummary>> {
        let here = |id: &Oid| self.layout.row_of(id).is_some();
        let mut wanted: Vec<Oid> = from.iter().filter(|id| !here(id)).cloned().collect();
        let mut seen: HashSet<Oid> = wanted.iter().cloned().collect();
        let mut new = Vec::new();
        while !wanted.is_empty() {
            if seen.len() > MOST_NEW {
                return None;
            }
            let read = repo.commits(&wanted, interrupt).ok()?;
            let asked = std::mem::take(&mut wanted);
            for (id, commit) in asked.iter().zip(read) {
                let Some(mut commit) = commit else {
                    // A tag of a tree, say, which the last walk left out as well.
                    if self.tips.contains(id) {
                        continue;
                    }
                    // Something else, or not in this clone: the walk knows what to do about it.
                    return None;
                };
                if tips.stashes.contains(&commit.id) {
                    // The commits git keeps a stash's index and untracked files in are no rows.
                    commit.parents.truncate(1);
                }
                for parent in &commit.parents {
                    if !here(parent) && seen.insert(parent.clone()) {
                        wanted.push(parent.clone());
                    }
                }
                new.push(commit);
            }
        }
        Some(new)
    }
}

/// Children before parents, and the newest first otherwise.
fn in_order(commits: Vec<CommitSummary>) -> Vec<CommitSummary> {
    let mut children: HashMap<Oid, usize> = HashMap::new();
    for parent in commits.iter().flat_map(|commit| &commit.parents) {
        *children.entry(parent.clone()).or_default() += 1;
    }
    let mut waiting: HashMap<Oid, CommitSummary> = HashMap::new();
    let mut ready = BinaryHeap::new();
    for commit in commits {
        if !children.contains_key(&commit.id) {
            ready.push((commit.committer.time, Reverse(commit.id.clone())));
        }
        waiting.insert(commit.id.clone(), commit);
    }
    let mut ordered = Vec::with_capacity(waiting.len());
    while let Some((_, Reverse(id))) = ready.pop() {
        let Some(commit) = waiting.remove(&id) else {
            continue;
        };
        for parent in &commit.parents {
            let left = children.entry(parent.clone()).or_default();
            *left = left.saturating_sub(1);
            if *left == 0
                && let Some(next) = waiting.get(parent)
            {
                ready.push((next.committer.time, Reverse(parent.clone())));
            }
        }
        ordered.push(commit);
    }
    ordered
}

fn bytes(id: &Oid) -> Vec<u8> {
    unhex(id.as_str().as_bytes())
}

fn hex(id: &[u8]) -> Oid {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(id.len() * 2);
    for byte in id {
        let _ = write!(text, "{byte:02x}");
    }
    Oid::from_hex(text)
}
