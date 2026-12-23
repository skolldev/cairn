//! What holds for every history, checked on generated ones and on ripgrep's.

mod common;

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use cairn_core::Oid;
use cairn_graph::{Edge, LayoutBuilder};
use cairn_read::{Repo, WalkOptions};
use common::{
    Commit, HASH_LEN, Random, assert_draws, assert_first_line_stays_left, assert_neighbours_differ,
    columns, lay_out, push, random_history,
};

/// Histories of every size around a block's and a chunk's, narrow and wide.
fn histories() -> impl Iterator<Item = (u64, Vec<Commit>)> {
    [
        (1, 1),
        (30, 3),
        (255, 5),
        (256, 8),
        (700, 60),
        (4095, 12),
        (4096, 4),
        (9000, 30),
        (9000, 400),
    ]
    .into_iter()
    .flat_map(|(commits, branches)| (0..4).map(move |seed| (commits, branches, seed)))
    .map(|(commits, branches, seed)| {
        let mut random = Random(seed * 1000 + commits as u64 + branches as u64);
        let history = random_history(&mut random, commits, branches, seed % 2 == 1);
        (seed, history)
    })
}

#[test]
fn every_link_to_a_parent_is_one_unbroken_line() {
    let mut merges = 0;
    let mut widest = 0;
    for (_, history) in histories() {
        let layout = lay_out(&history);
        let rows = layout.rows(0..layout.len());
        // Seen red: `head_for` forgetting the line that already went to the same parent.
        assert_draws(&rows, &history);
        assert_first_line_stays_left(&rows, &history);
        // Seen red: `color_for` without its check of the neighbours.
        assert_neighbours_differ(&rows);
        merges += rows.iter().filter(|row| row.is_merge).count();
        widest = widest.max(layout.width(0..layout.len()));
    }
    assert!(
        merges > 1000 && widest > 200,
        "{merges} merges, {widest} wide"
    );
}

#[test]
fn rows_read_from_anywhere_are_the_rows_read_from_the_top() {
    let mut random = Random(7);
    for (_, history) in histories() {
        let layout = lay_out(&history);
        let all = layout.rows(0..usize::MAX);
        for _ in 0..30 {
            let start = random.below(layout.len() + 1);
            let end = start + random.below(600);
            let expected = &all[start..end.min(layout.len())];
            assert_eq!(layout.rows(start..end), expected);
            let width = expected.iter().map(columns).max().unwrap_or(0);
            // Seen red: a block's width taken from its last row.
            assert_eq!(layout.width(start..end), width, "rows {start}..{end}");
        }
        assert_eq!(
            layout.width(0..layout.len()),
            all.iter().map(columns).max().unwrap()
        );
    }
}

#[test]
fn a_capped_row_leaves_out_only_what_lies_past_the_cap_and_says_so() {
    let mut overflows = 0;
    for (_, history) in histories() {
        let layout = lay_out(&history);
        let all = layout.rows(0..layout.len());
        for cap in [0, 1, 5, 40] {
            let capped = layout.rows_capped(0..layout.len(), cap);
            for (full, capped) in all.iter().zip(&capped) {
                let cap = cap as u16;
                let visible = |edge: &&Edge| edge.from < cap || edge.to < cap;
                let edges: Vec<Edge> = full.edges.iter().filter(visible).copied().collect();
                assert_eq!(capped.edges, edges);
                // Seen red: `>=` in place of `>`.
                assert_eq!(capped.overflow, columns(full) > usize::from(cap));
                assert_eq!((capped.node, capped.color), (full.node, full.color));
                overflows += usize::from(capped.overflow);
            }
        }
    }
    assert!(overflows > 0);
}

#[test]
fn a_snapshot_is_the_history_so_far_and_changes_nothing_after_it() {
    let mut random = Random(11);
    for (_, history) in histories() {
        let whole = lay_out(&history);
        let mut builder = LayoutBuilder::new(HASH_LEN);
        let mut snapshots = vec![builder.snapshot()];
        for (row, commit) in history.iter().enumerate() {
            assert_eq!(builder.len(), row);
            push(&mut builder, commit);
            if random.below(500) == 0 || [255, 256, 4095, 4096].contains(&row) {
                snapshots.push(builder.snapshot());
            }
        }
        snapshots.push(builder.finish());
        for snapshot in snapshots {
            let len = snapshot.len();
            assert!(snapshot.ids().eq(whole.ids().take(len)));
            assert_eq!(snapshot.rows(0..len), whole.rows(0..len));
            // Seen red: a snapshot without the index of its last rows.
            for row in (0..len).step_by(97) {
                assert_eq!(snapshot.row_of(&whole.id(row)), Some(row));
            }
            if len < whole.len() {
                assert_eq!(snapshot.row_of(&whole.id(len)), None, "not there yet");
            }
        }
    }
}

#[test]
fn a_commit_is_found_by_its_id_and_by_the_start_of_it() {
    // Seeds with ids that share their first four bytes, as a few do in a large repository.
    let mut random = Random(3);
    let mut history = random_history(&mut random, 9000, 10, false);
    let twin = {
        let mut id = history[5].id.clone();
        id[4] ^= 1;
        id
    };
    history.push(Commit {
        id: twin.clone(),
        parents: Vec::new(),
    });
    let last = history.len() - 1;
    let layout = lay_out(&history);

    for (row, commit) in history.iter().enumerate() {
        assert_eq!(layout.id_bytes(row), commit.id);
        // Seen red: the first commit that shares four bytes taken for the one.
        assert_eq!(layout.row_of(&layout.id(row)), Some(row));
    }
    let id = layout.id(5);
    let hex = id.as_str();
    assert_eq!(layout.find_prefix(hex, 9), [5]);
    assert_eq!(layout.find_prefix(&hex.to_uppercase(), 9), [5]);
    assert_eq!(layout.find_prefix(&hex[..8], 9), [5, last]);
    assert_eq!(layout.find_prefix(&hex[..8], 1), [5]);
    assert_eq!(layout.find_prefix(&hex[..11], 9), [5]);
    for digits in 1..4 {
        let expected: Vec<usize> = (0..layout.len())
            .filter(|&row| layout.id(row).as_str().starts_with(&hex[..digits]))
            .collect();
        assert_eq!(layout.find_prefix(&hex[..digits], usize::MAX), expected);
        assert_eq!(
            layout.find_prefix(&hex[..digits], 3),
            expected[..3.min(expected.len())]
        );
    }

    for nothing in ["", "xyz", &format!("{hex}0"), "é"] {
        assert_eq!(
            layout.find_prefix(nothing, 9),
            Vec::<usize>::new(),
            "{nothing:?}"
        );
    }
    let other = random
        .id()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    for unknown in [
        String::new(),
        "00".to_owned(),
        hex[..39].to_owned(),
        "g".repeat(40),
        other,
    ] {
        assert_eq!(
            layout.row_of(&Oid::from_hex(unknown.as_str())),
            None,
            "{unknown:?}"
        );
    }
}

/// `scripts/fixtures.sh small` makes it, as for the other crates' tests.
fn small_fixture() -> PathBuf {
    let home = || {
        std::env::home_dir()
            .expect("a home directory")
            .join("cairn-fixtures")
    };
    let root = std::env::var_os("CAIRN_FIXTURES").map_or_else(home, PathBuf::from);
    let path = root.join("ripgrep");
    assert!(
        path.join(".git").exists(),
        "no small fixture at {}",
        path.display()
    );
    path
}

#[test]
fn ripgreps_history_is_drawn_as_it_is_under_the_working_tree() {
    let repo = Repo::open(&small_fixture()).unwrap();
    let never = AtomicBool::new(false);
    let mut history = Vec::new();
    let walk = |options: &WalkOptions, history: &mut Vec<Commit>| {
        repo.walk_commits(options, &never, |id, parents| {
            history.push(Commit {
                id: id.to_vec(),
                parents: parents.iter().map(|parent| parent.to_vec()).collect(),
            });
            ControlFlow::Continue(())
        })
        .unwrap();
    };
    walk(&WalkOptions::head(), &mut history);
    let head = history[0].id.clone();
    history.clear();
    history.push(Commit {
        id: vec![0; HASH_LEN],
        parents: vec![head],
    });
    walk(&WalkOptions::default(), &mut history);

    let layout = lay_out(&history);

    assert!(layout.len() > 2300, "the fixture has its history");
    let rows = layout.rows(0..layout.len());
    assert_draws(&rows, &history);
    assert_first_line_stays_left(&rows, &history);
}
