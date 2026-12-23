//! Finds a commit's row by its id.
//!
//! An entry is the id's first four bytes above its row, in one `u64`, so sorting and merging
//! never look at an id. The few commits that share four bytes are told apart by the caller,
//! which has the ids. Entries come in sorted runs that are merged as they grow, as a log-structured
//! store does, so a snapshot shares nearly all of them and a lookup searches only a few runs.

use std::ops::RangeInclusive;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(crate) struct Index {
    /// Each at least twice as long as the next.
    runs: Vec<Arc<Vec<u64>>>,
}

pub(crate) fn entry(id: &[u8], row: usize) -> u64 {
    u64::from(prefix(id)) << 32 | row as u64
}

/// An id's first four bytes, as a number that sorts as the id does.
pub(crate) fn prefix(id: &[u8]) -> u32 {
    let first: [u8; 4] = id[..4].try_into().expect("an id has at least 4 bytes");
    u32::from_be_bytes(first)
}

impl Index {
    /// Adds the entries of rows not in the index yet.
    pub(crate) fn add(&mut self, mut entries: Vec<u64>) {
        if entries.is_empty() {
            return;
        }
        entries.sort_unstable();
        while let Some(last) = self.runs.pop_if(|last| last.len() < 2 * entries.len()) {
            entries = merge(&last, &entries);
        }
        self.runs.push(Arc::new(entries));
    }

    /// One run, for a layout that is finished.
    pub(crate) fn into_one_run(mut self) -> Self {
        while let Some(last) = self.runs.pop() {
            let Some(before) = self.runs.pop() else {
                self.runs.push(last);
                break;
            };
            self.runs.push(Arc::new(merge(&before, &last)));
        }
        self
    }

    /// The rows whose id has its first four bytes in `prefixes`, in no particular order.
    pub(crate) fn rows(&self, prefixes: RangeInclusive<u32>) -> impl Iterator<Item = usize> {
        let first = u64::from(*prefixes.start()) << 32;
        let last = u64::from(*prefixes.end()) << 32 | u64::from(u32::MAX);
        self.runs.iter().flat_map(move |run| {
            let start = run.partition_point(|&entry| entry < first);
            run[start..]
                .iter()
                .take_while(move |&&entry| entry <= last)
                .map(|&entry| entry as u32 as usize)
        })
    }

    pub(crate) fn heap_size(&self) -> usize {
        self.runs.iter().map(|run| run.capacity() * 8).sum()
    }
}

fn merge(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut merged = Vec::with_capacity(a.len() + b.len());
    let (mut at_a, mut at_b) = (0, 0);
    while at_a < a.len() && at_b < b.len() {
        let from_a = a[at_a] < b[at_b];
        merged.push(if from_a { a[at_a] } else { b[at_b] });
        at_a += usize::from(from_a);
        at_b += usize::from(!from_a);
    }
    merged.extend_from_slice(&a[at_a..]);
    merged.extend_from_slice(&b[at_b..]);
    merged
}
