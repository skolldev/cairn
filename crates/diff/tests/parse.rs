//! The parser and the printer against what git really prints.

mod common;

use cairn_core::RepoPath;
use cairn_diff::{DiffBody, FileDiff, LineKind, TextDiff, parse, parse_limited, print};
use common::{Repo, diff_with, fixture, parsed, read};

fn text(file: &FileDiff) -> &TextDiff {
    match &file.body {
        DiffBody::Text(text) => text,
        body => panic!("not a text diff: {body:?}"),
    }
}

fn paths(file: &FileDiff) -> (Option<&[u8]>, Option<&[u8]>) {
    (
        file.old_path.as_ref().map(RepoPath::as_bytes),
        file.new_path.as_ref().map(RepoPath::as_bytes),
    )
}

/// Only the hunks of a patch, found without the parser under test: from each `@@` line, as many
/// lines as its counts say.
fn hunks_of(patch: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut lines = patch.split_inclusive(|&b| b == b'\n').peekable();
    while let Some(line) = lines.next() {
        if !line.starts_with(b"@@ -") {
            continue;
        }
        // The section can end in half a character, which the model can't hold.
        let header = String::from_utf8_lossy(line);
        out.extend_from_slice(header.as_bytes());
        let ranges = header.split(' ').skip(1).take(2);
        let mut left = ranges.map(|range| match range[1..].split_once(',') {
            Some((_, count)) => count.parse::<u32>().unwrap(),
            None => 1,
        });
        let (mut old, mut new) = (left.next().unwrap(), left.next().unwrap());
        while old > 0 || new > 0 || lines.peek().is_some_and(|line| line.starts_with(b"\\")) {
            let line = lines.next().unwrap();
            match line[0] {
                b'-' => old -= 1,
                b'+' => new -= 1,
                b'\\' => {}
                _ => (old, new) = (old - 1, new - 1),
            }
            out.extend_from_slice(line);
        }
    }
    out
}

fn assert_golden(patch: &[u8], what: &str) -> usize {
    let files = parsed(patch);
    let headers = patch
        .split(|&b| b == b'\n')
        .filter(|line| line.starts_with(b"diff --git "));
    assert!(headers.count() >= files.len(), "{what}");
    let printed: Vec<u8> = files.iter().flat_map(print).collect();
    let expected = hunks_of(patch);
    assert!(printed == expected, "the hunks of {what} print differently");
    files.len()
}

/// Seen red with the count of 1 printed, and with a `\ No newline` marker dropped.
#[test]
fn every_diff_of_the_fixtures_prints_back_byte_for_byte() {
    let ripgrep = fixture("ripgrep");
    let commits = String::from_utf8(read(
        &ripgrep,
        &["rev-list", "--no-merges", "--max-count=2000", "HEAD"],
    ))
    .unwrap();
    let commits: Vec<&str> = commits.lines().collect();
    let mut files = 0;
    // Over spans of history, so that most kinds of change are in a few runs of git.
    for (step, extra) in [
        (400, "-U3"),
        (150, "-U0"),
        (333, "-U12"),
        (90, "--patience"),
    ] {
        for pair in commits.iter().step_by(step).collect::<Vec<_>>().windows(2) {
            let patch = diff_with(&ripgrep, &["diff"], &[extra, pair[1], pair[0]]);
            files += assert_golden(&patch, &format!("{} {} {extra}", pair[1], pair[0]));
        }
    }
    assert!(files > 1000, "only {files} files");

    // The whole of a commit as one diff, as the Repo service asks for it.
    let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    for repo in [&ripgrep, &fixture("filters")] {
        let patch = diff_with(repo, &["diff-tree", "--no-commit-id"], &[empty, "HEAD"]);
        assert!(assert_golden(&patch, "the root") > 3);
        // Local changes to the fixture, if any, with line endings and filters applied.
        assert_golden(&diff_with(repo, &["diff"], &[]), "the working tree");
    }
}

#[test]
fn a_line_is_numbered_on_each_side_it_is_on() {
    let repo = Repo::new(&[]);
    repo.file("a", b"1\n2\n3\n4\n5\n6\n7\n");
    repo.commit();
    repo.file("a", b"1\n2\n3\nfour\nnew\n5\n6\n7\n");
    let files = repo.unstaged();
    let hunk = &text(&files[0]).hunks[0];
    let lines: Vec<_> = hunk
        .lines
        .iter()
        .map(|line| (line.kind, line.old_number, line.new_number))
        .collect();
    use LineKind::*;
    assert_eq!(
        lines,
        [
            (Context, Some(1), Some(1)),
            (Context, Some(2), Some(2)),
            (Context, Some(3), Some(3)),
            (Removed, Some(4), None),
            (Added, None, Some(4)),
            (Added, None, Some(5)),
            (Context, Some(5), Some(6)),
            (Context, Some(6), Some(7)),
            (Context, Some(7), Some(8)),
        ]
    );
    assert_eq!(hunk.lines[3].content, b"4\n");
}

#[test]
fn line_endings_and_missing_ones_are_part_of_the_content() {
    let repo = Repo::new(&[("core.autocrlf", "false")]);
    repo.file("both", b"a\r\nb\rc\r\nlast");
    repo.file("lost", b"last\n");
    repo.file("gained", b"last");
    repo.file("odd", b"\xff\xfe one\n\n");
    repo.commit();
    repo.file("both", b"a\nb\rc\r\nother");
    repo.file("lost", b"last");
    repo.file("gained", b"last\n");
    repo.file("odd", b"\xff\xfe two\n\n");
    let patch = diff_with(&repo.path, &["diff"], &[]);
    assert_golden(&patch, "line endings");
    let files = parsed(&patch);
    let lines = |name: &[u8]| -> Vec<(LineKind, &[u8], bool)> {
        let file = files.iter().find(|file| paths(file).1 == Some(name));
        let lines = &text(file.unwrap()).hunks[0].lines;
        lines
            .iter()
            .map(|line| (line.kind, line.content.as_slice(), line.no_newline))
            .collect()
    };
    use LineKind::*;
    assert_eq!(
        lines(b"both"),
        [
            (Removed, &b"a\r\n"[..], false),
            (Added, b"a\n", false),
            (Context, b"b\rc\r\n", false),
            (Removed, b"last", true),
            (Added, b"other", true),
        ]
    );
    assert_eq!(
        lines(b"lost"),
        [(Removed, &b"last\n"[..], false), (Added, b"last", true)]
    );
    assert_eq!(
        lines(b"gained"),
        [(Removed, &b"last"[..], true), (Added, b"last\n", false)]
    );
    assert_eq!(lines(b"odd")[0], (Removed, &b"\xff\xfe one\n"[..], false));
}

/// Lines that start like git's own headers, once their mark is in front of them.
#[test]
fn content_that_looks_like_a_header_stays_content() {
    let repo = Repo::new(&[]);
    let old = b"-- a/x\n@@ -1 +1 @@\ndiff --git a/q b/q\n\\ No newline at end of file\n";
    let new = b"++ b/x\n@@ -9 +9 @@\ndiff --git a/q b/z\nBinary files a and b differ\n";
    repo.file("a", old);
    repo.file("b", b"x\n");
    repo.commit();
    repo.file("a", new);
    repo.file("b", b"y\n");
    let patch = diff_with(&repo.path, &["diff"], &[]);
    let files = parsed(&patch);
    assert_eq!(files.len(), 2);
    let lines = &text(&files[0]).hunks[0].lines;
    let side = |kind| -> Vec<u8> {
        let lines = lines.iter().filter(|line| line.kind == kind);
        lines.flat_map(|line| line.content.clone()).collect()
    };
    assert_eq!(side(LineKind::Removed), old);
    assert_eq!(side(LineKind::Added), new);
}

#[test]
fn a_file_without_hunks_still_says_what_happened() {
    let repo = Repo::new(&[]);
    repo.file("bin", b"\0\x01\x02");
    repo.file("from here", b"1\n2\n3\n");
    repo.file("mode", b"x\n");
    repo.commit();
    repo.git(&["mv", "from here", "to there"]);
    repo.git(&["update-index", "--chmod=+x", "mode"]);
    repo.file("new b/new", b"");
    repo.file("bin", b"\0\x01\x02\x03\x04");
    repo.git(&["add", "new b/new", "bin"]);
    let files = repo.staged();
    assert_eq!(files.len(), 4);
    let file = |new: Option<&[u8]>| files.iter().find(|file| paths(file).1 == new).unwrap();
    let mode = Some("100644".to_owned());

    let moved = file(Some(b"to there"));
    assert_eq!(paths(moved).0, Some(&b"from here"[..]));
    assert_eq!(moved.body, DiffBody::Empty);

    let changed = file(Some(b"mode"));
    assert_eq!(changed.old_mode, mode);
    assert_eq!(changed.new_mode.as_deref(), Some("100755"));
    assert_eq!(changed.body, DiffBody::Empty);

    // Only `diff --git` names it, and its name holds what separates the two names there.
    let new = file(Some(b"new b/new"));
    assert_eq!(new.old_path, None);
    assert_eq!((&new.old_mode, &new.new_mode), (&None, &mode));
    assert_eq!(new.body, DiffBody::Empty);

    let unknown = DiffBody::Binary {
        old_size: None,
        new_size: None,
    };
    assert_eq!(file(Some(b"bin")).body, unknown);

    // With `--binary`, git prints the content, so the sizes are known.
    let patch = diff_with(&repo.path, &["diff", "--cached"], &["--binary"]);
    let files = parsed(&patch);
    let bin = files.iter().find(|file| paths(file).1 == Some(b"bin"));
    let known = DiffBody::Binary {
        old_size: Some(3),
        new_size: Some(5),
    };
    assert_eq!(bin.unwrap().body, known);

    repo.git(&["commit", "-q", "-m", "x"]);
    repo.git(&["rm", "-q", "new b/new"]);
    let gone = &repo.staged()[0];
    assert_eq!(paths(gone), (Some(&b"new b/new"[..]), None));
    assert_eq!((&gone.old_mode, &gone.new_mode), (&mode, &None));
    assert_eq!(gone.body, DiffBody::Empty);
}

/// git quotes some of these and adds a tab after others. The names go in through the index, so
/// that Windows can have them too.
#[test]
fn every_path_comes_back_as_git_stores_it() {
    let repo = Repo::new(&[("core.protectNTFS", "false")]);
    let names: [&[u8]; 9] = [
        b"plain",
        b"with space",
        b"tab\there",
        "\u{e4}\u{1f980}.rs".as_bytes(),
        b"not \xff utf-8",
        b"quote\" and \\ backslash",
        b"new\nline\r\x01",
        b"a/b/ b/a",
        b" b/ b",
    ];
    for quote in ["true", "false"] {
        repo.git(&["config", "core.quotePath", quote]);
        repo.git(&["read-tree", "--empty"]);
        let blob = |content: &[u8]| {
            let args = ["hash-object", "-w", "--stdin"];
            let id = common::write(&repo.path, &args, content).unwrap();
            String::from_utf8(id).unwrap().trim().to_owned()
        };
        let entries = |id: &str| -> Vec<u8> {
            let entry = |name: &&[u8]| [format!("100644 {id}\t").as_bytes(), name, b"\0"].concat();
            names.iter().flat_map(entry).collect()
        };
        let add = ["update-index", "-z", "--add", "--index-info"];
        common::write(&repo.path, &add, &entries(&blob(b"x\n"))).unwrap();
        let tree = String::from_utf8(repo.git(&["write-tree"])).unwrap();
        common::write(&repo.path, &add, &entries(&blob(b"y\n"))).unwrap();

        let modified = diff_with(&repo.path, &["diff", "--cached"], &[tree.trim()]);
        let empty = blob(b"");
        common::write(&repo.path, &add, &entries(&empty)).unwrap();
        let none = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        repo.git(&["hash-object", "-t", "tree", "-w", "--stdin"]);
        let added = diff_with(&repo.path, &["diff", "--cached"], &[none]);
        let mut sorted = names;
        sorted.sort();
        for (patch, old) in [(modified, true), (added, false)] {
            let files = parsed(&patch);
            let found: Vec<_> = files.iter().map(|file| paths(file).1.unwrap()).collect();
            assert_eq!(found, sorted, "core.quotePath={quote}");
            assert!(files.iter().all(|file| file.old_path.is_some() == old));
        }
    }
}

#[test]
fn an_untracked_file_is_a_new_one() {
    let repo = Repo::new(&[]);
    repo.file("sub dir/new file", b"one\ntwo");
    repo.file("empty", b"");
    let diff = |name| {
        let patch = diff_with(
            &repo.path,
            &["diff", "--no-index"],
            &["--", "/dev/null", name],
        );
        parsed(&patch).remove(0)
    };
    let new = diff("sub dir/new file");
    assert_eq!(paths(&new), (None, Some(&b"sub dir/new file"[..])));
    assert_eq!(text(&new).hunks[0].lines.len(), 2);
    let empty = diff("empty");
    assert_eq!(paths(&empty), (None, Some(&b"empty"[..])));
    assert_eq!(empty.body, DiffBody::Empty);
}

/// Everything in the user's config that would print something else.
#[test]
fn the_users_diff_config_changes_nothing_the_parser_reads() {
    let config = [
        ("color.ui", "always"),
        ("color.diff", "always"),
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.external", "false"),
        ("diff.submodule", "log"),
        ("diff.renames", "copies"),
        ("diff.colorMoved", "zebra"),
        ("diff.wsErrorHighlight", "all"),
        ("diff.relative", "true"),
    ];
    let plain = Repo::new(&[]);
    let configured = Repo::new(&config);
    let mut diffs = Vec::new();
    for repo in [&plain, &configured] {
        let commit = "1111111111111111111111111111111111111111";
        repo.file("a", b"1\n2\n3\n4\n5\n");
        repo.git(&["add", "a"]);
        let link = format!("160000,{commit},module");
        repo.git(&["update-index", "--add", "--cacheinfo", &link]);
        repo.git(&["commit", "-q", "-m", "x"]);
        let link = link.replace('1', "2").replace("260000", "160000");
        repo.git(&["update-index", "--cacheinfo", &link]);
        repo.file("a", b"1\n2\n3\n4\nfive\n");
        repo.file("copy", b"1\n2\n3\n4\n5\n");
        repo.git(&["add", "a", "copy"]);
        diffs.push(repo.staged());
    }
    assert_eq!(diffs[0], diffs[1]);
    assert_eq!(diffs[0].len(), 3);
    let module = &diffs[0][2];
    assert_eq!(module.old_mode.as_deref(), Some("160000"));
    let lines = &text(module).hunks[0].lines;
    assert!(lines[1].content.starts_with(b"Subproject commit 2222"));
}

#[test]
fn blank_context_lines_are_read_with_and_without_their_space() {
    let mut files = Vec::new();
    for suppress in ["false", "true"] {
        let repo = Repo::new(&[("diff.suppressBlankEmpty", suppress)]);
        repo.file("a", b"\n1\n\n\n");
        repo.commit();
        repo.file("a", b"\n2\n\n\n");
        files.push(repo.unstaged());
    }
    assert_eq!(files[0], files[1]);
    assert_eq!(text(&files[0][0]).hunks[0].lines.len(), 5);
}

/// A repository in the middle of a merge, with a conflict in `both`.
fn conflicted() -> Repo {
    let repo = Repo::new(&[]);
    repo.file("both", b"1\n2\n3\n");
    repo.file("other", b"x\n");
    repo.commit();
    repo.git(&["switch", "-q", "-c", "side"]);
    repo.file("both", b"1\nside\n3\n");
    repo.commit();
    repo.git(&["switch", "-q", "-"]);
    repo.file("both", b"1\nmain\n3\n");
    repo.commit();
    assert!(common::write(&repo.path, &["merge", "-q", "side"], b"").is_err());
    repo.file("other", b"y\n");
    repo
}

#[test]
fn a_conflicted_file_is_kept_apart_from_the_files_around_it() {
    let repo = conflicted();
    let files = repo.unstaged();
    assert_eq!(files.len(), 2);
    assert_eq!(paths(&files[0]).1, Some(&b"both"[..]));
    let DiffBody::Combined { text: combined } = &files[0].body else {
        panic!("{:?}", files[0].body);
    };
    assert!(combined.starts_with(b"@@@ -1,3 -1,3 +1,7 @@@"));
    assert!(combined.ends_with(b"  3\n"));
    assert_eq!(text(&files[1]).hunks.len(), 1);

    // `git diff --cached` only names it.
    let staged = repo.staged();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].body, DiffBody::Combined { text: Vec::new() });
}

#[test]
fn a_changed_type_is_a_deletion_and_an_addition() {
    let repo = Repo::new(&[]);
    repo.file("a", b"target");
    repo.commit();
    let id = String::from_utf8(repo.git(&["rev-parse", "HEAD:a"])).unwrap();
    let link = format!("120000,{},a", id.trim());
    repo.git(&["update-index", "--cacheinfo", &link]);
    let files = repo.staged();
    assert_eq!(files.len(), 2);
    assert_eq!(paths(&files[0]), (Some(&b"a"[..]), None));
    assert_eq!(paths(&files[1]), (None, Some(&b"a"[..])));
    assert_eq!(files[1].new_mode.as_deref(), Some("120000"));
}

#[test]
fn a_diff_over_the_limit_is_counted_and_not_kept() {
    let repo = Repo::new(&[]);
    repo.file("big", b"");
    repo.file("small", b"");
    repo.commit();
    repo.file("big", &b"x\n".repeat(501));
    repo.file("small", &b"x\n".repeat(500));
    let patch = diff_with(&repo.path, &["diff"], &[]);
    let files = parse_limited(&patch, 500).unwrap();
    assert_eq!(files[0].body, DiffBody::TooLarge { lines: 501 });
    assert_eq!(text(&files[1]).hunks[0].lines.len(), 500);
}

#[test]
fn a_damaged_patch_is_an_error_with_its_line() {
    let repo = Repo::new(&[]);
    repo.file("a", b"1\n2\n3\n");
    repo.commit();
    repo.file("a", b"1\nx\n3\n");
    let patch = diff_with(&repo.path, &["diff"], &[]);
    let cut = &patch[..patch.len() - 3];
    let error = parse(cut).unwrap_err();
    assert_eq!(
        (error.line, error.reason),
        (8, "the diff ends inside a hunk")
    );
    assert_eq!(parse(b"fatal: no\n").unwrap_err().line, 1);
    // Whatever is cut or changed, it is an error or a diff, never a panic.
    for at in 0..patch.len() {
        let _ = parse(&patch[..at]);
        let mut changed = patch.clone();
        changed[at] = b'9';
        let _ = parse(&changed);
    }
}
