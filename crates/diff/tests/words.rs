//! Which lines are paired, and what is marked as changed in them.

mod common;

use std::ops::Range;
use std::time::Duration;

use cairn_diff::{DiffBody, Hunk, LineKind, SplitRow, TextDiff, mark_changes, split_rows};
use common::{Random, parsed};

/// A diff of one hunk with these lines, each with its mark, as git would print it.
fn diff(lines: &[&[u8]]) -> TextDiff {
    let count = |mark| lines.iter().filter(|line| line[0] != mark).count();
    let (old, new) = (count(b'+'), count(b'-'));
    let mut patch = format!("diff --git a/a b/a\n@@ -1,{old} +1,{new} @@\n").into_bytes();
    for line in lines {
        patch.extend_from_slice(line);
        patch.push(b'\n');
    }
    match parsed(&patch).remove(0).body {
        DiffBody::Text(text) => text,
        body => panic!("{body:?}"),
    }
}

/// The lines with their changed parts in brackets, or `None` for a line without any.
fn marked(lines: &[&str]) -> Vec<Option<String>> {
    let lines: Vec<&[u8]> = lines.iter().map(|line| line.as_bytes()).collect();
    let mut diff = diff(&lines);
    mark_changes(&mut diff);
    let mark = |content: &[u8], changed: &[Range<usize>]| {
        let mut out = String::new();
        let mut at = 0;
        for range in changed {
            out += std::str::from_utf8(&content[at..range.start]).unwrap();
            out += &format!(
                "[{}]",
                std::str::from_utf8(&content[range.clone()]).unwrap()
            );
            at = range.end;
        }
        out + std::str::from_utf8(&content[at..])
            .unwrap()
            .trim_end_matches('\n')
    };
    diff.hunks[0]
        .lines
        .iter()
        .map(|line| (!line.changed.is_empty()).then(|| mark(&line.content, &line.changed)))
        .collect()
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

#[test]
fn only_the_words_that_differ_are_marked() {
    assert_eq!(
        marked(&["-let total = count(items);", "+let sum = count(items, 0);"]),
        [
            some("let [total] = count(items);"),
            some("let [sum] = count(items[, 0]);")
        ]
    );
    // One range over changed words with only a space between them.
    assert_eq!(
        marked(&[
            "-see the old name here, please",
            "+see the new title here, please"
        ]),
        [
            some("see the [old name] here, please"),
            some("see the [new title] here, please")
        ]
    );
    // Indentation, a line ending, and text without spaces between words.
    assert_eq!(
        marked(&["-  a = b", "+    a = b"]),
        [some("[  ]a = b"), some("[    ]a = b")]
    );
    assert_eq!(marked(&["-a = b\r", "+a = b"]), [some("a = b[\r]"), None]);
    assert_eq!(
        marked(&[
            "-\u{6771}\u{4eac}\u{90fd}\u{5e81}",
            "+\u{6771}\u{4eac}\u{5e02}\u{5e81}"
        ]),
        [
            some("\u{6771}\u{4eac}[\u{90fd}]\u{5e81}"),
            some("\u{6771}\u{4eac}[\u{5e02}]\u{5e81}")
        ]
    );
}

#[test]
fn lines_with_little_in_common_are_left_unmarked() {
    let lines = [
        "-return cache.get(key);",
        "+throw new Error(\"no such thing\");",
    ];
    assert_eq!(marked(&lines), [None, None]);
    // Punctuation alone doesn't make two lines alike.
    assert_eq!(marked(&["-alpha(beta);", "+gamma(delta);"]), [None, None]);
}

/// Seen red pairing by position only.
#[test]
fn a_line_is_paired_with_the_one_it_became() {
    let lines = [
        "-fn first(a: u32) {}",
        "-fn second(b: u32) {}",
        "+/// New documentation.",
        "+fn first(a: u64) {}",
        "+",
        "+/// More of it.",
        "+fn second(b: u64) {}",
    ];
    assert_eq!(
        marked(&lines),
        [
            some("fn first(a: [u32]) {}"),
            some("fn second(b: [u32]) {}"),
            None,
            some("fn first(a: [u64]) {}"),
            None,
            None,
            some("fn second(b: [u64]) {}"),
        ]
    );
}

fn row(left: usize, right: usize) -> SplitRow {
    let some = |line| (line != usize::MAX).then_some(line);
    SplitRow {
        left: some(left),
        right: some(right),
    }
}

#[test]
fn the_side_by_side_view_puts_a_line_beside_what_it_became() {
    const NONE: usize = usize::MAX;
    let hunk = &diff(&[
        b" context",
        b"-alpha = 1",
        b"-dropped entirely",
        b"-omega = 1",
        b"+alpha = 2",
        b"+omega = 2",
        b"+brand new",
        b" context",
        b"+only added",
        b" context",
    ])
    .hunks[0];
    assert_eq!(
        split_rows(hunk),
        [
            row(0, 0),
            row(1, 4),
            row(2, NONE),
            row(3, 5),
            row(NONE, 6),
            row(7, 7),
            row(NONE, 8),
            row(9, 9),
        ]
    );
    // Without anything alike, lines share rows from the top.
    let hunk = &diff(&[b"-alpha", b"-beta", b"+gamma", b"+delta", b"+epsilon"]).hunks[0];
    assert_eq!(split_rows(hunk), [row(0, 2), row(1, 3), row(NONE, 4)]);
}

fn assert_all_lines_in_order(hunk: &Hunk) {
    let rows = split_rows(hunk);
    let of = |without| -> Vec<usize> {
        let lines = hunk.lines.iter().enumerate();
        lines
            .filter(|(_, line)| line.kind != without)
            .map(|(at, _)| at)
            .collect()
    };
    let left: Vec<usize> = rows.iter().filter_map(|row| row.left).collect();
    let right: Vec<usize> = rows.iter().filter_map(|row| row.right).collect();
    assert_eq!(left, of(LineKind::Added));
    assert_eq!(right, of(LineKind::Removed));
}

/// Long enough that the pairing goes window by window.
#[test]
fn every_line_has_its_row_in_a_run_of_any_shape() {
    let mut random = Random::new(1);
    for (removed, added) in [(1, 0), (0, 3), (200, 1), (1, 3000), (130, 170), (700, 60)] {
        let mut lines: Vec<Vec<u8>> = Vec::new();
        for (count, mark) in [(removed, '-'), (added, '+')] {
            for _ in 0..count {
                let words = [(); 3].map(|()| random.below(6));
                lines.push(
                    format!("{mark}name{} = call{}({})", words[0], words[1], words[2]).into(),
                );
            }
        }
        let lines: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
        assert_all_lines_in_order(&diff(&lines).hunks[0]);
    }
}

/// A run far longer than one window still pairs most lines with their own successors.
#[test]
fn a_long_rewritten_run_is_paired_all_the_way_down() {
    let line =
        |mark: char, n: usize, value: &str| format!("{mark}setting_{n} = {value}").into_bytes();
    let mut lines: Vec<Vec<u8>> = (0..1000).map(|n| line('-', n, "old_value")).collect();
    for n in 0..1000 {
        if n % 100 == 50 {
            lines.push(b"+// Something new in between.".to_vec());
        }
        lines.push(line('+', n, "old_value + 1"));
    }
    let lines: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
    let mut diff = diff(&lines);
    mark_changes(&mut diff);
    let marked = diff.hunks[0].lines.iter().filter(|line| {
        let end = line.content.len() - 1;
        line.changed.len() == 1 && line.changed[0] == (end - 4..end)
    });
    let marked = marked.count();
    assert!(
        marked > 950,
        "only {marked} of 1000 have just the end marked"
    );
}

/// What would take hours if every line or word were compared with every other. Generous, for a
/// debug build on a busy machine.
#[test]
fn huge_lines_and_runs_take_bounded_time() {
    let start = std::time::Instant::now();
    let mut random = Random::new(2);
    let mut minified = |mark: u8, len: usize| {
        let mut line = vec![mark];
        while line.len() < len {
            line.extend_from_slice(
                format!("a{}(b,{});", random.below(50), random.below(9)).as_bytes(),
            );
        }
        line
    };
    // One changed word in a megabyte is found.
    let old = minified(b'-', 1_000_000);
    let mut new = old.clone();
    new[0] = b'+';
    new.splice(500_000..500_000, *b"XX");
    let mut one = diff(&[&old, &new]);
    mark_changes(&mut one);
    let changed = &one.hunks[0].lines[1].changed;
    assert_eq!((changed.len(), &changed[0]), (1, &(499_999..500_001)));

    let old: Vec<_> = (0..40).map(|_| minified(b'-', 50_000)).collect();
    let new: Vec<_> = (0..40).map(|_| minified(b'+', 50_000)).collect();
    let lines: Vec<&[u8]> = old.iter().chain(&new).map(Vec::as_slice).collect();
    mark_changes(&mut diff(&lines));

    let old: Vec<_> = (0..5000).map(|_| minified(b'-', 60)).collect();
    let new: Vec<_> = (0..5000).map(|_| minified(b'+', 60)).collect();
    let lines: Vec<&[u8]> = old.iter().chain(&new).map(Vec::as_slice).collect();
    let mut diff = diff(&lines);
    mark_changes(&mut diff);
    assert_all_lines_in_order(&diff.hunks[0]);
    assert!(
        start.elapsed() < Duration::from_secs(30),
        "{:?}",
        start.elapsed()
    );
}
