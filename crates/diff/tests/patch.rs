//! Patches cut from a diff, applied by the real `git apply`.
//!
//! What a patch must do is worked out here from the file's content alone, without hunk headers,
//! so a wrong header can't agree with itself. Each run of git handles hundreds of files.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use cairn_diff::{
    DiffBody, DiffLine, Direction, FileDiff, Hunk, LineKind, Selection, patch, split_rows,
};
use common::{Random, Repo, diff_with, parsed, write};

fn hunks(file: &FileDiff) -> &[Hunk] {
    match &file.body {
        DiffBody::Text(text) => &text.hunks,
        _ => &[],
    }
}

fn name(file: &FileDiff) -> String {
    let path = file.new_path.as_ref().or(file.old_path.as_ref());
    path.unwrap().to_string()
}

fn lines(picked: &[(usize, usize)]) -> Selection {
    let mut lines: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &(hunk, line) in picked {
        lines.entry(hunk).or_default().insert(line);
    }
    Selection::Lines(lines)
}

/// Every added or removed line of a file, as (hunk, line).
fn changes(file: &FileDiff) -> Vec<(usize, usize)> {
    let mut changes = Vec::new();
    for (h, hunk) in hunks(file).iter().enumerate() {
        for (l, line) in hunk.lines.iter().enumerate() {
            if line.kind != LineKind::Context {
                changes.push((h, l));
            }
        }
    }
    changes
}

/// The file after the selected lines have gone from `content` or come into it: `content` is the
/// old side for Stage and the new side otherwise. An empty file that nothing is left of is `None`
/// if the whole change is selected and the file isn't on the other side.
fn expected(
    file: &FileDiff,
    content: &[u8],
    picked: &BTreeSet<(usize, usize)>,
    direction: Direction,
) -> Option<Vec<u8>> {
    let stage = direction == Direction::Stage;
    let (goes, other_side) = if stage {
        (LineKind::Removed, &file.new_path)
    } else {
        (LineKind::Added, &file.old_path)
    };
    let source: Vec<&[u8]> = content.split_inclusive(|&b| b == b'\n').collect();
    let number = |line: &DiffLine| {
        if stage {
            line.old_number
        } else {
            line.new_number
        }
    };
    let mut result: Vec<&[u8]> = Vec::new();
    // How many lines of `source` are done.
    let mut done = 0;
    // Where a line needs the ending it lacks, and which: its hunk's first one.
    let mut endings: Vec<(usize, &[u8])> = Vec::new();
    for (h, hunk) in hunks(file).iter().enumerate() {
        let (start, count) = if stage {
            (hunk.old_start, hunk.old_lines)
        } else {
            (hunk.new_start, hunk.new_lines)
        };
        let start = start as usize - usize::from(count > 0);
        result.extend(&source[done..start]);
        done = start;
        let ended = hunk.lines.iter().find(|line| !line.no_newline);
        let crlf = ended.is_some_and(|line| line.content.ends_with(b"\r\n"));
        let ending: &[u8] = if crlf { b"\r\n" } else { b"\n" };
        for row in split_rows(hunk) {
            let right = row.right.filter(|_| row.right != row.left);
            for l in [row.left, right].into_iter().flatten() {
                let line = &hunk.lines[l];
                let picked = picked.contains(&(h, l));
                if line.kind == LineKind::Context || line.kind == goes {
                    assert_eq!(number(line), Some(done as u32 + 1));
                    assert_eq!(source[done], line.content);
                    done += 1;
                    if !picked {
                        result.push(&line.content);
                    }
                } else if picked {
                    result.push(&line.content);
                }
                if line.no_newline {
                    endings.push((result.len(), ending));
                }
            }
        }
    }
    result.extend(&source[done..]);
    if result.is_empty() && other_side.is_none() && picked.len() == changes(file).len() {
        return None;
    }
    // Two lines never become one.
    let last = result.len().saturating_sub(1);
    let mut out = Vec::new();
    for (index, line) in result.iter().enumerate() {
        out.extend_from_slice(line);
        if index < last && !line.ends_with(b"\n") {
            let ending = endings.iter().find(|(after, _)| *after == index + 1);
            out.extend_from_slice(ending.unwrap().1);
        }
    }
    Some(out)
}

/// A file before and after some edits. Few different lines, so that a hunk in the wrong place
/// often fits there, and everything that is awkward in a patch.
fn random_file(random: &mut Random, crlf: Option<bool>) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    const LINES: &[&[u8]] = &[
        b"",
        b"",
        b"}",
        b"x",
        b"x",
        b"a = 1",
        b"a = 2",
        b"\ta = 1  ",
        b"-- a/x",
        b"++ b/x",
        b"@@ -1 +1 @@",
        b"\\ No newline at end of file",
        b"diff --git a/x b/x",
        b"lone\rreturn",
        b"\xff\xfe\x80",
        "\u{e4}\u{1f980}".as_bytes(),
    ];
    // `None` for the ending mixes the two.
    let line = |random: &mut Random| -> Vec<u8> {
        let mut line = random.pick(LINES).to_vec();
        let crlf = crlf.unwrap_or_else(|| random.one_in(2));
        line.extend_from_slice(if crlf { b"\r\n" } else { b"\n" });
        line
    };
    let mut old: Vec<Vec<u8>> = Vec::new();
    for _ in 0..random.below(30) {
        old.push(line(random));
    }
    let mut new = Vec::new();
    let often = 2 + random.below(8);
    for old in &old {
        if random.one_in(often) {
            for _ in 0..random.below(4) {
                new.push(line(random));
            }
            if random.one_in(3) {
                new.push(old.clone());
            }
        } else {
            new.push(old.clone());
        }
    }
    if random.one_in(3) {
        new.push(line(random));
    }
    let mut join = |lines: Vec<Vec<u8>>| {
        let mut content = lines.concat();
        if random.one_in(3) && content.ends_with(b"\n") {
            content.pop();
            if content.ends_with(b"\r") && crlf != Some(false) {
                content.pop();
            }
        }
        content
    };
    let (old, new) = (join(old), join(new));
    match random.below(12) {
        0 if !new.is_empty() => (None, Some(new)),
        1 if !old.is_empty() => (Some(old), None),
        _ => (Some(old), Some(new)),
    }
}

/// Files, half of them in a directory, each with its two sides.
type Files = BTreeMap<String, (Option<Vec<u8>>, Option<Vec<u8>>)>;

fn random_files(seed: u64, count: usize, crlf: Option<bool>) -> Files {
    let mut random = Random::new(seed);
    let mut files = Files::new();
    while files.len() < count {
        let (old, new) = random_file(&mut random, crlf);
        if old != new {
            let dir = if files.len().is_multiple_of(2) {
                ""
            } else {
                "some dir/"
            };
            files.insert(format!("{dir}{:04}", files.len()), (old, new));
        }
    }
    files
}

/// The old side committed, and the new one in the working tree.
fn repo_with(files: &Files, config: &[(&str, &str)]) -> Repo {
    let repo = Repo::new(config);
    for (name, (old, _)) in files {
        if let Some(old) = old {
            repo.file(name, old);
        }
    }
    repo.commit();
    for (name, (_, new)) in files {
        match new {
            Some(new) => repo.file(name, new),
            None => repo.remove(name),
        }
    }
    // So that `git diff` shows the new files.
    repo.git(&["add", "-N", "--ignore-removal", "."]);
    repo
}

/// The random files are so alike that a deleted and a new one often look like a rename.
fn unstaged(repo: &Repo) -> Vec<FileDiff> {
    parsed(&diff_with(&repo.path, &["diff"], &["--no-renames"]))
}

fn staged(repo: &Repo) -> Vec<FileDiff> {
    let patch = diff_with(&repo.path, &["diff", "--cached"], &["--no-renames"]);
    parsed(&patch)
}

/// One random choice for every file: lines, hunks or everything.
fn random_selections(random: &mut Random, files: &[FileDiff]) -> Vec<Selection> {
    files
        .iter()
        .map(|file| match random.below(8) {
            0 => Selection::File,
            1 => Selection::Hunks(
                (0..hunks(file).len())
                    .filter(|_| random.one_in(2))
                    .collect(),
            ),
            _ => {
                let often = 1 + random.below(4);
                let mut picked = changes(file);
                picked.retain(|_| random.one_in(often));
                lines(&picked)
            }
        })
        .collect()
}

fn picked(file: &FileDiff, selection: &Selection) -> BTreeSet<(usize, usize)> {
    let mut picked: BTreeSet<_> = changes(file).into_iter().collect();
    picked.retain(|(h, l)| match selection {
        Selection::File => true,
        Selection::Hunks(hunks) => hunks.contains(h),
        Selection::Lines(lines) => lines.get(h).is_some_and(|lines| lines.contains(l)),
    });
    picked
}

/// Cuts a patch for every file and applies them all at once. If git refuses, finds the file.
fn apply_all(repo: &Repo, files: &[FileDiff], selections: &[Selection], direction: Direction) {
    let mut patches = Vec::new();
    for (file, selection) in files.iter().zip(selections) {
        let patch = patch(file, selection, direction);
        assert_eq!(
            patch.is_none(),
            picked(file, selection).is_empty(),
            "{file:?} {selection:?}"
        );
        patches.extend(patch);
    }
    let Err(error) = repo.apply(direction, &patches.concat()) else {
        return;
    };
    let refused = patches.iter().find_map(|patch| {
        let error = repo.apply(direction, patch).err()?;
        Some(format!("{error}\n{}", String::from_utf8_lossy(patch)))
    });
    panic!("{direction:?}: {}", refused.unwrap_or(error));
}

fn assert_same(what: &str, file: &FileDiff, got: Option<&Vec<u8>>, want: Option<Vec<u8>>) {
    let show = |content: Option<&Vec<u8>>| content.map(|c| String::from_utf8_lossy(c).into_owned());
    assert!(
        got == want.as_ref(),
        "{what} {}\n got {:?}\nwant {:?}\n{}",
        name(file),
        show(got),
        show(want.as_ref()),
        String::from_utf8_lossy(&cairn_diff::print(file))
    );
}

/// Stages a random part of every file and checks the index, then unstages a random part of
/// that, and then the rest.
fn stage_and_unstage(seed: u64, count: usize, crlf: Option<bool>, config: &[(&str, &str)]) {
    let files = random_files(seed, count, crlf);
    let repo = repo_with(&files, config);
    let head = parsed(&diff_with(&repo.path, &["diff", "HEAD"], &["--no-renames"]));
    let mut random = Random::new(seed + 1);
    let original = repo.index();

    let unstaged = unstaged(&repo);
    assert_eq!(unstaged.len(), count);
    let selections = random_selections(&mut random, &unstaged);
    let cached = |index: &BTreeMap<String, (String, Vec<u8>)>, name: &str| {
        index.get(name).map(|(_, content)| content.clone())
    };
    apply_all(&repo, &unstaged, &selections, Direction::Stage);
    let index = repo.index();
    for (file, selection) in unstaged.iter().zip(&selections) {
        let old = files[&name(file)].0.clone();
        let picked = picked(file, selection);
        let want = expected(file, &old.unwrap_or_default(), &picked, Direction::Stage);
        if file.old_path.is_none() && picked.is_empty() {
            // Still the empty entry `git add -N` made.
            continue;
        }
        assert_same("staging", file, cached(&index, &name(file)).as_ref(), want);
    }

    // A file only `git add -N` knows isn't staged, so drop those: a new file starts from nothing.
    let mut unknown = Vec::new();
    for (file, selection) in unstaged.iter().zip(&selections) {
        if file.old_path.is_none() && picked(file, selection).is_empty() {
            unknown.extend_from_slice(format!("{}\0", name(file)).as_bytes());
        }
    }
    let remove = ["update-index", "--force-remove", "-z", "--stdin"];
    write(&repo.path, &remove, &unknown).unwrap();
    let staged_files = staged(&repo);
    let before = repo.index();
    let selections = random_selections(&mut random, &staged_files);
    apply_all(&repo, &staged_files, &selections, Direction::Unstage);
    let after = repo.index();
    for (file, selection) in staged_files.iter().zip(&selections) {
        let new = cached(&before, &name(file)).unwrap_or_default();
        let picked = picked(file, selection);
        let want = if picked.is_empty() {
            cached(&before, &name(file))
        } else {
            expected(file, &new, &picked, Direction::Unstage)
        };
        assert_same(
            "unstaging",
            file,
            cached(&after, &name(file)).as_ref(),
            want,
        );
    }

    // Whatever is still staged comes out line by line, and the index is what it was.
    let rest = staged(&repo);
    let selections: Vec<_> = rest.iter().map(|file| lines(&changes(file))).collect();
    apply_all(&repo, &rest, &selections, Direction::Unstage);
    let committed: BTreeMap<_, _> = original
        .into_iter()
        .filter(|(name, _)| files[name].0.is_some())
        .collect();
    assert_eq!(repo.index(), committed);
    // None of it touched the working tree.
    let again = parsed(&diff_with(&repo.path, &["diff", "HEAD"], &["--no-renames"]));
    assert_eq!(
        again.len(),
        head.iter().filter(|f| f.old_path.is_some()).count()
    );
}

/// Seen red with the start of a hunk not moved by the hunks before it, with an unselected
/// removed line dropped, and without the line ending a last line needs.
#[test]
fn staging_and_unstaging_any_part_gives_exactly_that_part() {
    std::thread::scope(|scope| {
        scope.spawn(|| stage_and_unstage(1, 150, Some(false), &[]));
        scope.spawn(|| stage_and_unstage(2, 100, Some(true), &[]));
        scope.spawn(|| stage_and_unstage(3, 100, None, &[]));
        // Without context there is only the line number to go by.
        scope.spawn(|| stage_and_unstage(4, 150, Some(false), &[("diff.context", "0")]));
        scope.spawn(|| stage_and_unstage(5, 100, None, &[("diff.context", "1")]));
        let strict = [
            ("apply.whitespace", "error-all"),
            ("apply.ignoreWhitespace", "change"),
            ("core.whitespace", "cr-at-eol,tab-in-indent"),
            ("diff.interHunkContext", "4"),
        ];
        scope.spawn(move || stage_and_unstage(6, 100, None, &strict));
    });
}

/// Seen red with the unselected added lines kept as context.
#[test]
fn staging_one_line_at_a_time_in_any_order_ends_at_the_whole_change() {
    let run = |seed, crlf, context: &str| {
        let files = random_files(seed, 50, crlf);
        let repo = repo_with(&files, &[("diff.context", context)]);
        let mut random = Random::new(seed + 1);
        for round in 0.. {
            assert!(round < 200, "staging never ends");
            let unstaged = repo.unstaged();
            if unstaged.is_empty() {
                break;
            }
            let mut one_line = |file: &FileDiff| {
                let changes = changes(file);
                match changes.len() {
                    // `git add -N` of a file that is empty for now.
                    0 => Selection::File,
                    _ => lines(&[*random.pick(&changes)]),
                }
            };
            let selections: Vec<_> = unstaged.iter().map(&mut one_line).collect();
            apply_all(&repo, &unstaged, &selections, Direction::Stage);
        }
        let index = repo.index();
        for (name, (_, new)) in &files {
            let staged = index.get(name).map(|(_, content)| content);
            assert_eq!(staged, new.as_ref(), "{name}");
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| run(10, Some(false), "3"));
        scope.spawn(|| run(11, None, "3"));
        scope.spawn(|| run(12, Some(false), "0"));
    });
}

fn discard(seed: u64, count: usize, crlf: Option<bool>, config: &[(&str, &str)]) {
    let files = random_files(seed, count, crlf);
    let repo = repo_with(&files, config);
    let mut random = Random::new(seed + 1);
    let index = repo.index();
    let unstaged = unstaged(&repo);
    assert_eq!(unstaged.len(), count);
    let selections = random_selections(&mut random, &unstaged);
    apply_all(&repo, &unstaged, &selections, Direction::Discard);
    for (file, selection) in unstaged.iter().zip(&selections) {
        let name = name(file);
        let new = &files[&name].1;
        let picked = picked(file, selection);
        let want = if picked.is_empty() {
            new.clone()
        } else {
            expected(
                file,
                new.as_deref().unwrap_or_default(),
                &picked,
                Direction::Discard,
            )
        };
        assert_same("discarding in", file, repo.on_disk(&name).as_ref(), want);
    }
    assert_eq!(repo.index(), index, "discarding left the index alone");
}

/// Seen red with the header of a reversed patch counted from the old side.
#[test]
fn discarding_a_part_leaves_the_rest_of_the_working_tree_alone() {
    std::thread::scope(|scope| {
        scope.spawn(|| discard(20, 150, Some(false), &[]));
        scope.spawn(|| discard(21, 100, Some(true), &[]));
        scope.spawn(|| discard(22, 100, None, &[]));
        scope.spawn(|| discard(23, 150, Some(false), &[("diff.context", "0")]));
    });
}

/// With `core.autocrlf=true` the diff has `\n` where the working tree has `\r\n`.
#[test]
fn discarding_from_a_crlf_working_tree_keeps_its_line_endings() {
    let run = |config: &[(&str, &str)], attributes: &[u8]| {
        let files = random_files(30, 100, Some(false));
        // `\r` is only at the end of lines here: git doesn't convert a file with others.
        let crlf = |content: &Vec<u8>| {
            let content: Vec<u8> = content.iter().copied().filter(|&b| b != b'\r').collect();
            let lines = content.split_inclusive(|&b| b == b'\n');
            lines
                .flat_map(|line| match line.strip_suffix(b"\n") {
                    Some(text) => [text, b"\r\n"].concat(),
                    None => line.to_vec(),
                })
                .collect::<Vec<u8>>()
        };
        let files: Files = files
            .iter()
            .map(|(name, (old, new))| {
                (
                    name.clone(),
                    (old.as_ref().map(crlf), new.as_ref().map(crlf)),
                )
            })
            .filter(|(_, (old, new))| old != new)
            .collect();
        let repo = Repo::new(config);
        repo.file(".gitattributes", attributes);
        for (name, (old, _)) in &files {
            if let Some(old) = old {
                repo.file(name, old);
            }
        }
        repo.commit();
        for (name, (_, new)) in &files {
            match new {
                Some(new) => repo.file(name, new),
                None => repo.remove(name),
            }
        }
        repo.git(&["add", "-N", "--ignore-removal", "."]);
        let unstaged = unstaged(&repo);
        assert_eq!(unstaged.len(), files.len());
        let has_cr = |file: &FileDiff| {
            let mut lines = hunks(file).iter().flat_map(|hunk| &hunk.lines);
            lines.any(|line| line.content.contains(&b'\r'))
        };
        assert!(!unstaged.iter().any(has_cr), "the diff is normalised");
        let mut random = Random::new(31);
        let selections = random_selections(&mut random, &unstaged);
        apply_all(&repo, &unstaged, &selections, Direction::Discard);
        for (file, selection) in unstaged.iter().zip(&selections) {
            let name = name(file);
            let new = &files[&name].1;
            let picked = picked(file, selection);
            let want = if picked.is_empty() {
                new.clone()
            } else {
                let new: Vec<u8> = new
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|&b| b != b'\r')
                    .collect();
                expected(file, &new, &picked, Direction::Discard).map(|content| crlf(&content))
            };
            assert_same("discarding in", file, repo.on_disk(&name).as_ref(), want);
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| run(&[("core.autocrlf", "true")], b""));
        let safe = [("core.autocrlf", "true"), ("core.safecrlf", "true")];
        scope.spawn(move || run(&safe, b""));
        scope.spawn(|| run(&[], b"* text eol=crlf\n.gitattributes text eol=lf\n"));
    });
}

/// The three ways a file can hold line endings git wouldn't give it itself.
#[test]
fn staging_under_autocrlf_stages_what_the_diff_shows() {
    let repo = Repo::new(&[("core.autocrlf", "true")]);
    repo.file("lf", b"1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    repo.file("crlf", b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n");
    repo.commit();
    // Committed with `\r\n` inside, as if by a git without autocrlf.
    let blob = write(
        &repo.path,
        &["hash-object", "-w", "--stdin", "--no-filters"],
        b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n",
    );
    let blob = String::from_utf8(blob.unwrap()).unwrap();
    let entry = format!("100644,{},raw", blob.trim());
    repo.git(&["update-index", "--add", "--cacheinfo", &entry]);
    repo.git(&["commit", "-q", "-m", "x"]);
    repo.file("lf", b"one\n2\n3\n4\n5\n6\n7\n8\nnine\n");
    let edited = b"one\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\nnine\r\n";
    repo.file("crlf", edited);
    repo.file("raw", edited);

    let unstaged = repo.unstaged();
    assert_eq!(unstaged.len(), 3);
    let first = Selection::Hunks([0].into());
    let selections = vec![first; 3];
    apply_all(&repo, &unstaged, &selections, Direction::Stage);
    let index = repo.index();
    assert_eq!(index["lf"].1, b"one\n2\n3\n4\n5\n6\n7\n8\n9\n");
    assert_eq!(index["crlf"].1, b"one\n2\n3\n4\n5\n6\n7\n8\n9\n");
    assert_eq!(
        index["raw"].1,
        b"one\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n"
    );

    // Only the last line is left to discard, and the first one stays.
    let unstaged = repo.unstaged();
    let selections = vec![Selection::File; 3];
    apply_all(&repo, &unstaged, &selections, Direction::Discard);
    assert!(repo.unstaged().is_empty());
    let kept = b"one\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n";
    assert_eq!(repo.on_disk("crlf").unwrap(), kept);
    assert_eq!(repo.on_disk("raw").unwrap(), kept);
}

/// The Repo service gets an untracked file's diff from `git diff --no-index`.
#[test]
fn a_part_of_an_untracked_file_is_staged_or_discarded() {
    for autocrlf in ["false", "true"] {
        let repo = Repo::new(&[("core.autocrlf", autocrlf)]);
        let ending = if autocrlf == "true" { "\r\n" } else { "\n" };
        let content = |lines: &str| lines.replace('\n', ending).into_bytes();
        repo.file("a dir/new", &content("1\n2\n3\n"));
        let untracked = || {
            let args = ["--", "/dev/null", "a dir/new"];
            parsed(&diff_with(&repo.path, &["diff", "--no-index"], &args)).remove(0)
        };
        let part = patch(&untracked(), &lines(&[(0, 0), (0, 2)]), Direction::Stage);
        repo.apply(Direction::Stage, &part.unwrap()).unwrap();
        assert_eq!(repo.index()["a dir/new"].1, b"1\n3\n");
        let part = patch(&untracked(), &lines(&[(0, 1)]), Direction::Discard);
        repo.apply(Direction::Discard, &part.unwrap()).unwrap();
        assert_eq!(repo.on_disk("a dir/new").unwrap(), content("1\n3\n"));
        let whole = patch(&untracked(), &Selection::File, Direction::Discard);
        repo.apply(Direction::Discard, &whole.unwrap()).unwrap();
        assert_eq!(repo.on_disk("a dir/new"), None);
    }
}

/// The first added line of a rewritten block goes where the first removed one was.
#[test]
fn a_staged_line_stays_beside_the_line_it_replaces() {
    let repo = Repo::new(&[]);
    repo.file("a", b"start\nfirst = 1\nsecond = 2\nend\n");
    repo.commit();
    repo.file("a", b"start\nfirst = 10\nsecond = 20\nend\n");
    let file = &repo.unstaged()[0];
    let added = |text: &[u8]| {
        let mut lines = hunks(file)[0].lines.iter();
        (0, lines.position(|line| line.content == text).unwrap())
    };
    let picked = lines(&[added(b"first = 1\n"), added(b"first = 10\n")]);
    let patch = patch(file, &picked, Direction::Stage).unwrap();
    repo.apply(Direction::Stage, &patch).unwrap();
    assert_eq!(repo.index()["a"].1, b"start\nfirst = 10\nsecond = 2\nend\n");
}

#[test]
fn nothing_selected_is_no_patch() {
    let repo = Repo::new(&[]);
    repo.file("a", b"1\n2\n3\n");
    repo.file("bin", b"\0");
    repo.commit();
    repo.file("a", b"1\nx\n3\n");
    repo.file("bin", b"\0\0");
    let files = repo.unstaged();
    for direction in [Direction::Stage, Direction::Unstage, Direction::Discard] {
        let context = lines(&[(0, 0), (0, 3)]);
        let absent = lines(&[(0, 99), (7, 0)]);
        for selection in [context, absent, Selection::Hunks([1].into()), lines(&[])] {
            assert_eq!(patch(&files[0], &selection, direction), None);
        }
        // A binary file has no lines to cut.
        assert_eq!(patch(&files[1], &Selection::File, direction), None);
    }
}

/// `Selection::File` takes what isn't a line along: names, modes, and files that are empty.
#[test]
fn a_whole_file_round_trips_through_the_index_without_its_lines() {
    let repo = Repo::new(&[("core.protectNTFS", "false")]);
    let content: Vec<u8> = (0..30)
        .flat_map(|n| format!("{n}\n").into_bytes())
        .collect();
    for name in [
        "gone empty",
        "mode",
        "mode and lines",
        "\"q\u{e4}\" from",
        "renamed",
    ] {
        let content = if name == "gone empty" {
            &b""[..]
        } else {
            &content
        };
        let blob = write(&repo.path, &["hash-object", "-w", "--stdin"], content).unwrap();
        let entry = format!("100644,{},{name}", String::from_utf8(blob).unwrap().trim());
        repo.git(&["update-index", "--add", "--cacheinfo", &entry]);
    }
    repo.git(&["commit", "-q", "-m", "x"]);
    let old = repo.index();

    let edited = [&content[2..], b"more\n"].concat();
    let mut new = old.clone();
    new.remove("gone empty");
    new.insert(
        "new full".into(),
        ("100755".into(), b"unlike the others\n".to_vec()),
    );
    new.get_mut("mode").unwrap().0 = "100755".into();
    *new.get_mut("mode and lines").unwrap() = ("100755".into(), edited.clone());
    new.remove("renamed");
    new.insert("moved".into(), ("100644".into(), content.clone()));
    new.remove("\"q\u{e4}\" from");
    new.insert("sub/\ttab \u{e4}".into(), ("100644".into(), edited));
    let set = |index: &BTreeMap<String, (String, Vec<u8>)>| {
        repo.git(&["read-tree", "--empty"]);
        for (name, (mode, content)) in index {
            let blob = write(&repo.path, &["hash-object", "-w", "--stdin"], content).unwrap();
            let id = String::from_utf8(blob).unwrap();
            let entry = format!("{mode},{},{name}", id.trim());
            repo.git(&["update-index", "--add", "--cacheinfo", &entry]);
        }
    };
    let whole = |files: &[FileDiff], direction| {
        assert!(files.len() >= 6, "{files:?}");
        apply_whole(&repo, files, direction);
    };
    set(&new);
    let staged = repo.staged();
    let renames = staged.iter().filter(|file| {
        file.old_path.is_some() && file.new_path.is_some() && file.old_path != file.new_path
    });
    assert_eq!(renames.count(), 2);
    whole(&staged, Direction::Unstage);
    assert_eq!(repo.index(), old);
    whole(&staged, Direction::Stage);
    assert_eq!(repo.index(), new);

    // And an empty file that is new.
    repo.git(&["read-tree", "HEAD"]);
    let empty = repo.index()["gone empty"].clone();
    let mut with_empty = old.clone();
    with_empty.insert("new empty".into(), empty);
    set(&with_empty);
    let staged = repo.staged();
    apply_whole(&repo, &staged, Direction::Unstage);
    assert_eq!(repo.index(), old);
    apply_whole(&repo, &staged, Direction::Stage);
    assert_eq!(repo.index(), with_empty);
}

fn apply_whole(repo: &Repo, files: &[FileDiff], direction: Direction) {
    for file in files {
        let patch = patch(file, &Selection::File, direction).expect("there is something to do");
        if let Err(error) = repo.apply(direction, &patch) {
            panic!(
                "{direction:?}: {error}\n{}",
                String::from_utf8_lossy(&patch)
            );
        }
    }
}

/// Lines alone take neither the mode nor the name with them.
#[test]
fn unstaging_lines_of_a_renamed_file_keeps_the_new_name() {
    let repo = Repo::new(&[]);
    let content: Vec<u8> = (0..30)
        .flat_map(|n| format!("{n}\n").into_bytes())
        .collect();
    repo.file("old", &content);
    repo.commit();
    repo.git(&["mv", "old", "new"]);
    let edited = [b"zero\n", &content[2..], b"more\n"].concat();
    repo.file("new", &edited);
    repo.git(&["add", "new"]);
    repo.git(&["update-index", "--chmod=+x", "new"]);
    let file = &repo.staged()[0];
    assert_ne!(file.old_path, file.new_path);
    let last = Selection::Hunks([1].into());
    let all = Selection::Hunks([0, 1].into());
    for (selection, want) in [(last, edited[..edited.len() - 5].to_vec()), (all, content)] {
        let patch = patch(file, &selection, Direction::Unstage).unwrap();
        repo.apply(Direction::Unstage, &patch).unwrap();
        assert_eq!(
            repo.index(),
            [("new".into(), ("100755".into(), want))].into()
        );
        repo.git(&["add", "new"]);
        repo.git(&["update-index", "--chmod=+x", "new"]);
    }
}

#[test]
fn a_submodule_is_staged_and_unstaged_by_its_commit() {
    let repo = Repo::new(&[]);
    let [one, two] = ["1", "2"].map(|digit| digit.repeat(40));
    let entry = |commit: &str| format!("160000,{commit},module");
    repo.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    let mut before: Option<&str> = None;
    // Added, moved to another commit, and removed.
    for after in [Some(one.as_str()), Some(&two), None] {
        let set = |commit: Option<&str>| {
            match commit {
                Some(commit) => repo.git(&["update-index", "--add", "--cacheinfo", &entry(commit)]),
                None => repo.git(&["update-index", "--force-remove", "module"]),
            };
        };
        set(after);
        let file = &repo.staged()[0];
        let picked = lines(&changes(file)[..1]);
        let index = |commit: Option<&str>| {
            let entry = |commit: &str| ("160000".to_owned(), commit.as_bytes().to_vec());
            commit
                .map(|commit| ("module".to_owned(), entry(commit)))
                .into_iter()
                .collect::<BTreeMap<_, _>>()
        };
        for (direction, want) in [(Direction::Unstage, before), (Direction::Stage, after)] {
            let patch = patch(file, &picked, direction).unwrap();
            if let Err(error) = repo.apply(direction, &patch) {
                panic!(
                    "{direction:?}: {error}\n{}",
                    String::from_utf8_lossy(&patch)
                );
            }
            assert_eq!(repo.index(), index(want));
        }
        assert_eq!(patch(file, &picked, Direction::Discard), None);
        repo.git(&["commit", "-q", "-m", "x"]);
        before = after;
    }

    // Changes inside the submodule aren't something the index can hold.
    let dirty = format!(
        "diff --git a/module b/module\n--- a/module\n+++ b/module\n@@ -1 +1 @@\n\
         -Subproject commit {one}\n+Subproject commit {one}-dirty\n"
    );
    let dirty = dirty.replacen("--- a", &format!("index {one}..{one} 160000\n--- a"), 1);
    let file = &parsed(dirty.as_bytes())[0];
    assert_eq!(patch(file, &Selection::File, Direction::Stage), None);
}
