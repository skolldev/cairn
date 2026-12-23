//! Histories to lay out, and a painter's view of the rows that come back.

#![allow(dead_code)]

use std::collections::HashMap;

use cairn_graph::{Edge, EdgeKind, FIRST_LINE_COLOR, Layout, LayoutBuilder, RowLanes};

pub const HASH_LEN: usize = 20;

/// A commit with its parents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: Vec<u8>,
    pub parents: Vec<Vec<u8>>,
}

pub fn push(builder: &mut LayoutBuilder, commit: &Commit) {
    let parents: Vec<&[u8]> = commit.parents.iter().map(Vec::as_slice).collect();
    builder.push(&commit.id, &parents);
}

pub fn lay_out(history: &[Commit]) -> Layout {
    let mut builder = LayoutBuilder::new(HASH_LEN);
    for commit in history {
        push(&mut builder, commit);
    }
    builder.finish()
}

/// A small, fast generator (splitmix64), so that a failing seed is the same on every machine.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    pub fn id(&mut self) -> Vec<u8> {
        let mut id: Vec<u8> = (0..3).flat_map(|_| self.next().to_le_bytes()).collect();
        id.truncate(HASH_LEN);
        id
    }
}

/// A history as a busy repository grows one: branches fork, merge and go stale, a few commits
/// are octopus merges, criss-cross merges or new roots, and with `shallow` some have a parent
/// that isn't there. The working tree comes first, on top of one of the branches.
pub fn random_history(
    random: &mut Random,
    commits: usize,
    branches: usize,
    shallow: bool,
) -> Vec<Commit> {
    let mut heads: Vec<Vec<u8>> = Vec::new();
    let mut history: Vec<Commit> = Vec::new();
    for _ in 0..commits {
        let id = random.id();
        let what = random.below(100);
        let branch = random.below(heads.len().max(1));
        let parents = match what {
            _ if heads.is_empty() => Vec::new(),
            0 => Vec::new(),
            1 if shallow => vec![random.id()],
            2 if shallow => vec![heads[branch].clone(), random.id()],
            3..15 => {
                // A fork from something recent.
                let back = random.below(history.len().min(40));
                vec![history[history.len() - 1 - back].id.clone()]
            }
            15..35 if heads.len() > 1 => {
                let mut parents = vec![heads[branch].clone()];
                for _ in 0..if what < 18 { 1 + random.below(4) } else { 1 } {
                    parents.push(heads[random.below(heads.len())].clone());
                }
                parents
            }
            _ => vec![heads[branch].clone()],
        };
        // The commit moves the branch it was made on. A fork or a new root starts one, and past
        // the limit the one in its place goes stale. Half the merged branches live on.
        match heads.iter().position(|head| parents.first() == Some(head)) {
            Some(at) => heads[at].clone_from(&id),
            None if heads.len() < branches => heads.push(id.clone()),
            None => heads[branch].clone_from(&id),
        }
        if parents.len() > 1 && random.below(2) == 0 {
            heads.retain(|head| !parents[1..].contains(head));
        }
        history.push(Commit { id, parents });
    }
    let head = heads[random.below(heads.len())].clone();
    history.push(Commit {
        id: vec![0; HASH_LEN],
        parents: vec![head],
    });
    history.reverse();
    history
}

/// Follows every line of the picture from the node it leaves to the node it ends in, seeing
/// only the edges of one row at a time, and checks that they are exactly the links of `history`.
pub fn assert_draws(rows: &[RowLanes], history: &[Commit]) {
    assert_eq!(rows.len(), history.len());
    let row_of: HashMap<&[u8], usize> = history
        .iter()
        .enumerate()
        .map(|(row, commit)| (commit.id.as_slice(), row))
        .collect();
    // For each column with a line at the border: the line's color, and the parents it's for.
    let mut border: HashMap<u16, (u16, Vec<&[u8]>)> = HashMap::new();
    for (row, (lanes, commit)) in rows.iter().zip(history).enumerate() {
        let at = format!("row {row}: {lanes:?}");
        let mut below: HashMap<u16, (u16, Vec<&[u8]>)> = HashMap::new();
        let mut parents = commit
            .parents
            .iter()
            .enumerate()
            .filter(|(at, parent)| !commit.parents[..*at].contains(parent));
        for edge in &lanes.edges {
            match edge.kind {
                EdgeKind::Pass => {
                    assert_ne!(edge.to, lanes.node, "a line under the node, {at}");
                    let line = border
                        .remove(&edge.from)
                        .unwrap_or_else(|| panic!("a line from nowhere, {at}"));
                    assert_eq!(line.0, edge.color, "a line changes color, {at}");
                    assert_eq!(
                        below.insert(edge.to, line),
                        None,
                        "two lines in one column, {at}"
                    );
                }
                EdgeKind::IntoNode => {
                    assert_eq!(edge.to, lanes.node, "{at}");
                    let line = border
                        .remove(&edge.from)
                        .unwrap_or_else(|| panic!("a line from nowhere, {at}"));
                    assert_eq!(line.0, edge.color, "a line changes color, {at}");
                    assert!(
                        line.1.iter().all(|parent| *parent == commit.id),
                        "a line ends in the wrong commit, {at}"
                    );
                }
                EdgeKind::FromNode => {
                    assert_eq!(edge.from, lanes.node, "{at}");
                    let (which, parent) = parents
                        .next()
                        .unwrap_or_else(|| panic!("a line to no parent, {at}"));
                    if which == 0 {
                        assert_eq!(edge.to, lanes.node, "the first parent's line bends, {at}");
                        assert_eq!(edge.color, lanes.color, "{at}");
                    }
                    let line = below.entry(edge.to).or_insert((edge.color, Vec::new()));
                    assert_eq!(
                        line.0, edge.color,
                        "a line joins one of another color, {at}"
                    );
                    line.1.push(parent);
                }
            }
        }
        assert_eq!(parents.next(), None, "a parent without a line, {at}");
        assert!(border.is_empty(), "a line stops at the top of {at}");
        border = below;
    }
    for (_, parents) in border.values() {
        for parent in parents {
            assert!(!row_of.contains_key(parent), "a line misses its commit");
        }
    }
}

/// The first-parent line of the first commit is in column 0 down to its root, and is the only
/// line in its color.
pub fn assert_first_line_stays_left(rows: &[RowLanes], history: &[Commit]) {
    let mut next = Some(&history[0].id);
    for (row, (lanes, commit)) in rows.iter().zip(history).enumerate() {
        let on_line = next == Some(&commit.id);
        if on_line {
            assert_eq!(lanes.node, 0, "row {row}");
            next = commit.parents.first();
        }
        assert_eq!(
            lanes.color == FIRST_LINE_COLOR,
            on_line,
            "row {row}: {lanes:?}"
        );
        for edge in &lanes.edges {
            let on_line = edge.color == FIRST_LINE_COLOR;
            assert!(
                !on_line || edge.from == 0 || edge.to == 0,
                "row {row}: {lanes:?}"
            );
        }
    }
}

/// Lines in columns next to each other never have the same color.
pub fn assert_neighbours_differ(rows: &[RowLanes]) {
    for (row, lanes) in rows.iter().enumerate() {
        let below = lanes
            .edges
            .iter()
            .filter(|edge| edge.kind != EdgeKind::IntoNode);
        let mut below: Vec<(u16, u16)> = below.map(|edge| (edge.to, edge.color)).collect();
        below.sort_unstable();
        for pair in below.windows(2) {
            let next_to = pair[0].0 + 1 == pair[1].0;
            assert!(!next_to || pair[0].1 != pair[1].1, "row {row}: {lanes:?}");
        }
    }
}

/// How many columns a row takes, by what there is to paint.
pub fn columns(row: &RowLanes) -> usize {
    let rightmost = |edge: &Edge| edge.from.max(edge.to);
    usize::from(row.edges.iter().map(rightmost).fold(row.node, u16::max)) + 1
}

/// Rows as text. `*` is the node, `|` a line passing it, `<2` a line from column 2 that ends in
/// the node and `>1` one from the node to column 1.
pub fn draw(rows: &[RowLanes]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let mut cells = vec!['.'; columns(row)];
            cells[usize::from(row.node)] = '*';
            let mut bends = String::new();
            for edge in &row.edges {
                match edge.kind {
                    EdgeKind::Pass => cells[usize::from(edge.from)] = '|',
                    EdgeKind::IntoNode if edge.from != edge.to => {
                        bends += &format!(" <{}", edge.from)
                    }
                    EdgeKind::FromNode if edge.from != edge.to => {
                        bends += &format!(" >{}", edge.to)
                    }
                    _ => {}
                }
            }
            cells.into_iter().collect::<String>() + &bends
        })
        .collect()
}
