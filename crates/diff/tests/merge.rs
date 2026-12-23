//! Conflicted files taken apart and put together again, against `git merge-file` and the files
//! `git merge` leaves.

mod common;

use cairn_diff::merge::{
    ChunkKind, Compared, Lines, MARKER_SIZE, Merge, Pick, Resolution, Source, compare, marker,
};
use common::{Random, Repo, write};

fn merge(versions: [&[u8]; 3], file: &[u8]) -> Merge {
    let [base, ours, theirs] = versions.map(Lines::new);
    Merge::new(base, ours, theirs, Lines::new(file), MARKER_SIZE)
}

/// What git makes of a merge, by itself or as `how` settles its conflicts.
fn git(repo: &Repo, versions: [&[u8]; 3], how: &[&str]) -> Vec<u8> {
    for (name, content) in ["base", "ours", "theirs"].iter().zip(versions) {
        repo.file(name, content);
    }
    let args = [
        &["merge-file", "-p", "-q"],
        how,
        &["ours", "base", "theirs"],
    ]
    .concat();
    // Its exit status is the number of conflicts.
    let args = format!("!git {}; true", args.join(" "));
    write(&repo.path, &["-c", &format!("alias.m={args}"), "m"], b"").unwrap()
}

fn resolved(merge: &Merge, sources: &[Source]) -> Vec<u8> {
    let resolutions: Vec<_> = (0..merge.conflicts())
        .map(|index| merge.take(index, sources))
        .collect();
    merge.resolve(&resolutions)
}

/// Everything that holds of every merge, whatever is in it.
fn check(merge: &Merge) {
    let mut at = (0, 0, 0);
    for chunk in &merge.chunks {
        assert_eq!((chunk.ours.start, chunk.theirs.start, chunk.file.start), at);
        at = (chunk.ours.end, chunk.theirs.end, chunk.file.end);
        let file = merge.file.slice(chunk.file.clone());
        let ours = merge.ours.slice(chunk.ours.clone());
        let theirs = merge.theirs.slice(chunk.theirs.clone());
        match chunk.kind {
            ChunkKind::Same => assert!(file == ours && file == theirs),
            ChunkKind::Ours => assert!(file == ours && file != theirs),
            ChunkKind::Theirs => assert!(file == theirs && file != ours),
            ChunkKind::Edited => assert!(file != ours && file != theirs),
            ChunkKind::Conflict => {}
        }
    }
    let lengths = (merge.ours.len(), merge.theirs.len(), merge.file.len());
    assert_eq!(at, lengths, "the chunks are the whole of every version");
    assert_eq!(merge.resolve(&[]), **merge.file.content());
}

const WORDS: [&str; 7] = [
    "}",
    "",
    "}",
    "return;",
    "let a = 1;",
    "fn b() {",
    "    c();",
];

/// Lines with many that are alike, which is where finding a conflict's place goes wrong.
fn version(random: &mut Random, base: &[String], words: &[&str]) -> Vec<String> {
    let mut lines = Vec::new();
    for line in base {
        match random.below(14) {
            0 => {}
            1 => lines.push(format!("{line} // {}", random.below(3))),
            2 => {
                lines.push(line.clone());
                lines.push((*random.pick(words)).to_owned());
            }
            _ => lines.push(line.clone()),
        }
    }
    lines
}

fn text(lines: &[String], eol: &str, ends: bool) -> Vec<u8> {
    let mut text = lines.join(eol);
    if ends && !lines.is_empty() {
        text += eol;
    }
    text.into_bytes()
}

#[test]
fn a_side_taken_everywhere_is_what_git_makes_of_it() {
    let repo = Repo::new(&[]);
    let mut random = Random::new(7);
    let mut conflicts = 0;
    for round in 0..8 {
        // Many small files in one, each between lines that nobody changes: a git costs more than
        // the merge.
        let mut versions = [Vec::new(), Vec::new(), Vec::new()];
        for part in 0..30 {
            // Of some parts nearly every line is the same.
            let (words, own) = match part % 2 {
                0 => (&WORDS[..3], 9),
                _ => (&WORDS[..], 3),
            };
            let lines: Vec<String> = (0..random.below(40))
                .map(|n| match random.one_in(own) {
                    true => format!("line {n}"),
                    false => (*random.pick(words)).to_owned(),
                })
                .collect();
            let changed = [
                lines.clone(),
                version(&mut random, &lines, words),
                version(&mut random, &lines, words),
            ];
            for (version, lines) in versions.iter_mut().zip(changed) {
                version.extend((0..5).map(|n| format!("// part {part} {n}")));
                version.extend(lines);
            }
        }
        let eol = if round % 3 == 2 { "\r\n" } else { "\n" };
        let versions = versions.map(|lines| text(&lines, eol, !random.one_in(3)));
        let [base, ours, theirs] = versions.each_ref().map(Vec::as_slice);
        let versions = [base, ours, theirs];

        for style in [&[][..], &["--diff3"], &["--zdiff3"]] {
            let merge = merge(versions, &git(&repo, versions, style));
            // Seen red: `anchors` taking the first place it guesses, without comparing the lines.
            check(&merge);
            conflicts += merge.conflicts();
            let same = |sources: &[Source], how: &str| {
                let git = git(&repo, versions, &[style, &[how]].concat());
                let own = resolved(&merge, sources);
                let [own, git] = [&own, &git].map(|text| String::from_utf8_lossy(text));
                // git ends ours' last line though nothing of theirs follows it.
                let ends = [&own, &git].map(|text| text.trim_end_matches(['\r', '\n']));
                match how {
                    "--union" => assert_eq!(ends[0], ends[1], "round {round}, {style:?}"),
                    _ => assert_eq!(own, git, "round {round}, {style:?} {how}"),
                }
            };
            same(&[Source::Ours], "--ours");
            same(&[Source::Theirs], "--theirs");
            same(&[Source::Ours, Source::Theirs], "--union");
            for index in 0..merge.conflicts() {
                for sources in [&[Source::Ours][..], &[Source::Theirs, Source::Ours]] {
                    let taken = merge.take(index, sources);
                    let text = merge.text(index, &taken).into_owned();
                    let again = merge.recognise(index, &text);
                    assert_eq!(*merge.text(index, &again), text);
                    assert!(matches!(again, Resolution::Lines(_)));
                }
            }
        }
    }
    assert!(conflicts > 500, "only {conflicts} conflicts");
}

/// The lines of a base that git prints in a conflict are those found through the sides.
#[test]
fn the_base_of_a_conflict_is_the_one_git_prints() {
    let base = b"fn a() {\n    one();\n    two();\n}\n\nfn b() {}\nend\n";
    let ours = b"fn a() {\n    one(1);\n    two(1);\n}\n\nfn b() {}\nend\n";
    let theirs = b"fn a() {\n    one(2);\n}\n\nfn b() {}\nend\n";
    let repo = Repo::new(&[]);
    let versions = [&base[..], ours, theirs];
    let merge = merge(versions, &git(&repo, versions, &[]));
    assert_eq!(merge.conflicts(), 1);
    let own = merge.base.slice(merge.base_of(0));
    let printed = git(&repo, versions, &["--diff3"]);
    let from = b"||||||| base\n";
    let at = printed.windows(from.len()).position(|w| w == from).unwrap() + from.len();
    assert!(printed[at..].starts_with(own));
    assert!(printed[at + own.len()..].starts_with(b"=======\n"));
    assert_eq!(own, b"    one();\n    two();\n");
}

#[test]
fn single_lines_are_picked_in_the_order_of_the_file() {
    let file = b"top\n<<<<<<< a\none\ntwo\nthree\n=======\nuno\ndos\n>>>>>>> b\nend\n";
    let merge = merge(
        [
            b"top\nold\nend\n",
            b"top\none\ntwo\nthree\nend\n",
            b"top\nuno\ndos\nend\n",
        ],
        file,
    );
    check(&merge);
    let ours = |line| Pick {
        source: Source::Ours,
        line,
    };
    let dos = Pick {
        source: Source::Theirs,
        line: 2,
    };
    let mut picked = Resolution::Open;
    for pick in [ours(3), dos, ours(1)] {
        picked = merge.toggle(0, &picked, pick);
    }
    assert_eq!(*merge.text(0, &picked), *b"one\nthree\ndos\n");
    assert_eq!(merge.recognise(0, b"one\nthree\ndos\n"), picked);
    picked = merge.toggle(0, &picked, ours(3));
    assert_eq!(merge.resolve(&[picked]), b"top\none\ndos\nend\n");

    let written = Resolution::Text(b"mine".to_vec());
    let more = merge.toggle(0, &written, dos);
    // Seen red: `end_line` leaving the last line as it is.
    assert_eq!(*merge.text(0, &more), *b"mine\ndos\n");
    assert_eq!(merge.recognise(0, b"mine\ndos\n"), more);
}

#[test]
fn what_the_user_did_to_the_file_stays() {
    let base = b"a\nb\nc\nd\ne\nf\ng\n";
    let ours = b"a\nB1\nc\nd\ne\nF1\ng\n";
    let theirs = b"a\nB2\nc\nd\ne\nF2\ng\n";
    // The first conflict was resolved by hand, and a line was added after it.
    let file = b"a\nB1 and B2\nc\nnew\nd\ne\n<<<<<<< HEAD\nF1\n=======\nF2\n>>>>>>> topic\ng\n";
    let merge = merge([base, ours, theirs], file);
    check(&merge);
    assert_eq!(merge.conflicts(), 1);
    let kinds: Vec<_> = merge.chunks.iter().map(|chunk| chunk.kind).collect();
    use ChunkKind::{Conflict, Edited, Same};
    assert_eq!(kinds, [Same, Edited, Same, Edited, Same, Conflict, Same]);
    assert_eq!(
        resolved(&merge, &[Source::Theirs]),
        b"a\nB1 and B2\nc\nnew\nd\ne\nF2\ng\n"
    );
    // Lines written between the markers are part of the conflict as it stands.
    let file = b"a\nB1\nc\nd\ne\n<<<<<<< HEAD\nF1\nmine\n=======\nF2\n>>>>>>> topic\ng\n";
    let edited = self::merge([base, ours, theirs], file);
    check(&edited);
    assert_eq!(edited.lines_of(0, Source::Ours), 5..6);
}

#[test]
fn markers_a_file_has_of_its_own_are_no_conflict() {
    let own = "<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> z\n";
    let file = |middle: &str| format!("doc\n{own}\nTitle\n=======\n{middle}end\n").into_bytes();
    let (base, ours, theirs) = (file("0\n"), file("1\n=======\n"), file("2\n"));
    let repo = Repo::new(&[]);
    let versions = [&base[..], &ours, &theirs];
    let merge = merge(versions, &git(&repo, versions, &[]));
    check(&merge);
    assert_eq!(merge.conflicts(), 1);
    // Seen red: `blocks` taking the first row of `=` for the separator.
    // Which of the two rows of `=` between the markers is git's shows by what fits the sides.
    assert_eq!(resolved(&merge, &[Source::Ours]), ours);
    assert_eq!(resolved(&merge, &[Source::Theirs]), theirs);
    assert_eq!(merge.markers(&Lines::new(ours)), []);
    assert_eq!(merge.markers(&merge.file).len(), 2);
}

#[test]
fn bytes_that_are_no_text_come_through() {
    let base = b"caf\xe9\nx\n\xff\xfe\n";
    let ours = b"caf\xe9 1\nx\n\xff\xfe\n";
    let theirs = b"caf\xe9 2\nx\n\xff\xfe\n";
    let repo = Repo::new(&[]);
    let versions = [&base[..], ours, theirs];
    let merge = merge(versions, &git(&repo, versions, &[]));
    check(&merge);
    assert_eq!(resolved(&merge, &[Source::Theirs]), theirs);
}

/// Mixed line endings: every line keeps its own.
#[test]
fn each_line_keeps_its_line_ending() {
    let base = b"a\r\nb\nc\r\n";
    let ours = b"a\r\nb1\nc\r\n";
    let theirs = b"a\r\nb2\r\nc\r\nd";
    let repo = Repo::new(&[]);
    let versions = [&base[..], ours, theirs];
    let merge = merge(versions, &git(&repo, versions, &[]));
    check(&merge);
    let both = resolved(&merge, &[Source::Theirs, Source::Ours]);
    assert_eq!(String::from_utf8_lossy(&both), "a\r\nb2\r\nb1\nc\r\nd");
}

#[test]
fn a_marker_is_exactly_as_long_as_the_path_has_it() {
    assert!(marker(b"<<<<<<< HEAD\n", 7).is_some());
    assert!(marker(b"=======\r\n", 7).is_some());
    for line in [&b"<<<<<<<< HEAD\n"[..], b"<<<<<<\n", b"=======x\n", b""] {
        assert!(marker(line, 7).is_none());
    }
}

#[test]
fn both_sides_stand_line_by_line() {
    let left = Lines::new(&b"fn a(x: u8) {\n    same();\n    old(1);\n}\n"[..]);
    let right = Lines::new(&b"fn a(x: u16) {\n    extra();\n    same();\n}\n"[..]);
    let compared = compare(&left, &right, [0..4, 0..4]);
    let rows: Vec<_> = compared.rows.iter().map(|r| (r.left, r.right)).collect();
    assert_eq!(
        rows,
        [
            (Some(0), Some(0)),
            (None, Some(1)),
            (Some(1), Some(2)),
            (Some(2), None),
            (Some(3), Some(3)),
        ]
    );
    let words = |line: &Compared| line.words.iter().map(|w| (w.start, w.end)).collect();
    let words: [Vec<_>; 2] = [&compared.left[0], &compared.right[0]].map(words);
    assert_eq!(words, [[(8, 10)], [(8, 11)]]);
    assert!(compared.left[0].differs && !compared.left[1].differs);
}
