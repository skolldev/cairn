//! Small histories and the picture each one gets, row by row. `common::draw` says how to read
//! them.

mod common;

use cairn_graph::{COLORS, FIRST_LINE_COLOR, LayoutBuilder};
use common::{Commit, HASH_LEN, assert_draws, draw, lay_out};

/// `id: parents`, a line each, from the top. An id is one letter.
fn history(text: &str) -> Vec<Commit> {
    let id = |letter: char| vec![letter as u8; HASH_LEN];
    text.split_whitespace()
        .map(|commit| {
            let (name, parents) = commit.split_once(':').unwrap();
            Commit {
                id: id(name.chars().next().unwrap()),
                parents: parents.chars().map(id).collect(),
            }
        })
        .collect()
}

#[track_caller]
fn assert_picture(text: &str, expected: &[&str]) {
    let history = history(text);
    let rows = lay_out(&history).rows(0..history.len());
    assert_eq!(draw(&rows), expected);
    assert_draws(&rows, &history);
}

#[test]
fn a_merged_branch_leaves_to_the_right_and_ends_in_the_commit_it_forked_from() {
    assert_picture(
        "w:m m:bf f:e b:a e:a a:",
        &["*", "*. >1", "|*", "*|", "|*", "*. <1"],
    );
}

#[test]
fn branches_that_nobody_merged_run_down_beside_the_one_checked_out() {
    // `x` and `y` are newer than HEAD, `h`.
    assert_picture(
        "w:h x:h y:g h:g g:",
        &["*", "|*", "||*", "*.| <1", "*.. <2"],
    );
}

#[test]
fn a_freed_column_is_used_again_and_the_nearest_first() {
    // By a merge, once `x` and `y` are done with it. Seen red: a new line always past every
    // old one.
    assert_picture(
        "w:m x:y y: m:bf f:b b:",
        &["*", "|*", "|*", "*. >1", "|*", "*. <1"],
    );
    assert_picture(
        "w:c x:c y:b z:b c:b b:a p:a a:",
        &[
            "*",
            "|*",
            "||*",
            "|||*",
            "*.|| <1",
            "*... <2 <3",
            "|*",
            "*. <1",
        ],
    );
}

#[test]
fn an_octopus_merge_sends_out_a_line_for_every_parent() {
    assert_picture(
        "o:abcd d:r c:r b:r a:r r:",
        &[
            "*... >1 >2 >3",
            "|||*",
            "||*|",
            "|*||",
            "*|||",
            "*... <1 <2 <3",
        ],
    );
}

#[test]
fn criss_cross_merges_join_the_lines_already_there() {
    // Two branches that merged each other. Seen red: a line of its own for every link.
    assert_picture(
        "w:m n:ba m:ab b:r a:r r:",
        &["*", "|*. >2", "*|| >1", "|*|", "*|. <2", "*. <1"],
    );
}

#[test]
fn a_second_history_takes_the_column_the_first_one_left() {
    assert_picture("w:a a: x:y y:", &["*", "*", "*", "*"]);
}

#[test]
fn a_commit_stays_on_its_branch_when_a_merge_reaches_it_too() {
    // `f` was merged into `m`, and `g` came after it on the same branch. Seen red: the leftmost
    // line taken, whichever it is.
    assert_picture(
        "w:m m:bf g:f f:b b:",
        &["*", "*. >1", "||*", "|.* <1", "*.. <2"],
    );
}

#[test]
fn a_parent_that_never_comes_keeps_its_line_to_the_end() {
    assert_picture("w:a a:zb b:c", &["*", "*. >1", "|*"]);
}

#[test]
fn a_parent_named_twice_gets_one_line() {
    assert_picture("m:aa a:", &["*", "*"]);
    assert!(!lay_out(&history("m:aa a:")).rows(0..1)[0].is_merge);
    assert!(lay_out(&history("m:ab b: a:")).rows(0..1)[0].is_merge);
}

#[test]
fn an_unborn_head_leaves_the_working_tree_alone_on_its_row() {
    assert_picture("w: x:y y:", &["*", "*", "*"]);
}

#[test]
fn lines_that_start_side_by_side_differ_in_color() {
    let history = history("o:abcdefghi i:r h:r g:r f:r e:r d:r c:r b:r a:r r:");
    let rows = lay_out(&history).rows(0..1);
    let colors: Vec<u16> = rows[0].edges.iter().map(|edge| edge.color).collect();
    assert!(colors.iter().all(|&color| color < COLORS));
    // Seen red: the first row's color for all that starts there.
    assert_eq!(colors[0], FIRST_LINE_COLOR);
    assert!(!colors[1..].contains(&FIRST_LINE_COLOR), "{colors:?}");
    assert!(
        colors.windows(2).all(|pair| pair[0] != pair[1]),
        "{colors:?}"
    );
}

#[test]
fn an_empty_history_has_nothing_to_show() {
    let layout = LayoutBuilder::new(HASH_LEN).finish();
    assert!(layout.is_empty());
    assert_eq!(layout.rows(0..10), []);
    assert_eq!(layout.width(0..10), 0);
    assert_eq!(layout.find_prefix("0", 5), Vec::<usize>::new());
}
