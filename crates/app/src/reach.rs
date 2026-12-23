//! Which commits a ref leads to and nothing else does, read from the lines of the graph that is
//! already in memory. It answers what a dialog has to say before something is deleted, without
//! asking git.

use cairn_graph::{EdgeKind, Layout};
use cairn_repo::{History, Oid};

/// How many rows to follow the lines through before giving up: a few milliseconds' worth, since
/// this runs as a dialog opens.
const FAR_ENOUGH: usize = 20_000;

const ROWS_AT_ONCE: usize = 256;

/// How many commits `from` leads to that none of `others` does. `None` when the graph doesn't
/// show them all, as when some refs are hidden or it is still loading, or when the answer lies
/// too deep.
pub fn only_from(history: &History, from: &Oid, others: &[Oid]) -> Option<usize> {
    const FROM: u8 = 1;
    let layout = &history.layout;
    let from = layout.row_of(from)?;
    let mut tips = vec![(from, FROM)];
    for other in others {
        tips.push((layout.row_of(other)?, !FROM));
    }
    let mut only = 0;
    let done = follow(layout, tips, |row, mark, marks| {
        only += usize::from(mark == FROM);
        // Past the tip, a commit only it leads to is on a line only it leads to.
        row >= from && !marks.contains(&FROM)
    });
    (done || history.complete && layout.len() <= FAR_ENOUGH).then_some(only)
}

/// Which of `tips` `head` leads to, each being `head` itself or a commit before it. One too
/// deep to tell isn't among them. `None` when the graph doesn't show `head`.
pub fn led_to(history: &History, head: &Oid, tips: &[Oid]) -> Option<Vec<bool>> {
    let layout = &history.layout;
    let head = layout.row_of(head)?;
    let rows: Vec<Option<usize>> = tips.iter().map(|tip| layout.row_of(tip)).collect();
    let last = rows.iter().flatten().max().copied().unwrap_or(0);
    let mut reached = vec![false; tips.len()];
    follow(layout, vec![(head, 1)], |row, mark, _| {
        if mark != 0 {
            for (at, tip) in rows.iter().enumerate() {
                reached[at] |= *tip == Some(row);
            }
        }
        row >= last
    });
    Some(reached)
}

/// Goes down the rows from the topmost of `tips`, each with its mark, and carries the marks
/// along the lines to every commit they lead to. `row` gets each row, its commit's mark and
/// those of the lines that go on below it, and says when that is enough. Whether it did.
fn follow(
    layout: &Layout,
    mut tips: Vec<(usize, u8)>,
    mut row: impl FnMut(usize, u8, &[u8]) -> bool,
) -> bool {
    tips.sort_unstable();
    let Some((top, _)) = tips.first().copied() else {
        return false;
    };
    let mut tips = tips.into_iter().peekable();
    // By column, the marks of the line that crosses the border above the row, and below it.
    let (mut above, mut below) = (Vec::new(), Vec::new());
    let end = layout.len().min(top + FAR_ENOUGH);
    let mut at = top;
    while at < end {
        for lanes in layout.rows(at..(at + ROWS_AT_ONCE).min(end)) {
            let mut mark = 0;
            while let Some((_, tip)) = tips.next_if(|(tip, _)| *tip == at) {
                mark |= tip;
            }
            let of =
                |marks: &[u8], column: u16| marks.get(usize::from(column)).copied().unwrap_or(0);
            for edge in &lanes.edges {
                if edge.kind == EdgeKind::IntoNode {
                    mark |= of(&above, edge.from);
                }
            }
            below.clear();
            for edge in &lanes.edges {
                let carried = match edge.kind {
                    EdgeKind::Pass => of(&above, edge.from),
                    EdgeKind::FromNode => mark,
                    EdgeKind::IntoNode => continue,
                };
                let to = usize::from(edge.to);
                if below.len() <= to {
                    below.resize(to + 1, 0);
                }
                below[to] |= carried;
            }
            if row(at, mark, &below) {
                return true;
            }
            std::mem::swap(&mut above, &mut below);
            at += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use cairn_graph::LayoutBuilder;
    use cairn_repo::GraphOptions;

    use super::*;

    /// A history given as each commit's parents, by their places in the list, children first.
    struct Commits(Vec<Vec<usize>>);

    impl Commits {
        fn id(ix: usize) -> [u8; 20] {
            let mut id = [0; 20];
            // Spread out, as real ids are, and never the working tree's.
            id[..8].copy_from_slice(
                &(ix as u64 + 1)
                    .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                    .to_be_bytes(),
            );
            id
        }

        fn oid(ix: usize) -> Oid {
            Oid::from_hex(
                Self::id(ix)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>(),
            )
        }

        fn history(&self) -> History {
            let mut layout = LayoutBuilder::new(20);
            for (ix, parents) in self.0.iter().enumerate() {
                let ids: Vec<[u8; 20]> = parents.iter().map(|parent| Self::id(*parent)).collect();
                let parents: Vec<&[u8]> = ids.iter().map(<[u8; 20]>::as_slice).collect();
                layout.push(&Self::id(ix), &parents);
            }
            History {
                options: GraphOptions::default(),
                layout: layout.finish(),
                complete: true,
                commit_graph: false,
            }
        }

        /// Every commit `tip` leads to, itself included.
        fn before(&self, tip: usize) -> HashSet<usize> {
            let mut seen = HashSet::new();
            let mut left = vec![tip];
            while let Some(ix) = left.pop() {
                if seen.insert(ix) {
                    left.extend(&self.0[ix]);
                }
            }
            seen
        }
    }

    #[test]
    fn a_branch_is_told_from_what_it_shares_with_others() {
        // 0 and 1 are a branch from 4; 2 is a merge of 3 into the other branch.
        let commits = Commits(vec![vec![1], vec![4], vec![4, 3], vec![5], vec![5], vec![]]);
        let history = commits.history();
        let oid = Commits::oid;
        assert_eq!(only_from(&history, &oid(0), &[oid(2)]), Some(2));
        assert_eq!(only_from(&history, &oid(2), &[oid(0)]), Some(2));
        assert_eq!(only_from(&history, &oid(4), &[oid(0)]), Some(0));
        assert_eq!(only_from(&history, &oid(0), &[]), Some(4));
        assert_eq!(
            led_to(&history, &oid(2), &[oid(0), oid(3), oid(2), oid(5)]),
            Some(vec![false, true, true, true])
        );
        // A ref the graph doesn't show might lead to all of it.
        assert_eq!(only_from(&history, &oid(0), &[oid(99)]), None);
    }

    #[test]
    fn it_agrees_with_walking_the_parents_of_histories_made_at_random() {
        let mut seed = 7_u64;
        let mut random = move |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        };
        for _ in 0..200 {
            let len = 2 + random(60);
            let commits = Commits(
                (0..len)
                    .map(|ix| {
                        let left = len - ix - 1;
                        let count = [1, 1, 1, 2, 2, 3, 0][random(7)].min(left);
                        let mut parents: Vec<usize> = Vec::new();
                        for _ in 0..count {
                            let parent = ix + 1 + random(left.min(8));
                            if !parents.contains(&parent) {
                                parents.push(parent);
                            }
                        }
                        parents
                    })
                    .collect(),
            );
            let history = commits.history();
            let from = random(len);
            let others: Vec<usize> = (0..random(4)).map(|_| random(len)).collect();
            let shared: HashSet<usize> = (others.iter())
                .flat_map(|other| commits.before(*other))
                .collect();
            let only = commits.before(from).difference(&shared).count();
            let oids: Vec<Oid> = others.iter().map(|other| Commits::oid(*other)).collect();
            assert_eq!(
                only_from(&history, &Commits::oid(from), &oids),
                Some(only),
                "from {from} but {others:?} in {:?}",
                commits.0
            );
            let before = commits.before(from);
            let expected: Vec<bool> = others.iter().map(|other| before.contains(other)).collect();
            assert_eq!(led_to(&history, &Commits::oid(from), &oids), Some(expected));
        }
    }
}
