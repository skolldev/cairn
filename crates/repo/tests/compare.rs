//! Which files differ between two commits, against what `git diff` lists.

mod common;

use std::path::Path;

use cairn_repo::{
    ChangeKind, Compared, Comparison, DiffBody, DiffRequest, DiffSource, Intent, LineStats, Oid,
    RepoPath, Snapshot,
};
use common::{Harness, Seen, git, open, small_fixture_clone, tip};

fn compare(harness: &Harness, comparison: &Comparison) -> Result<Compared, String> {
    harness
        .service
        .send(Intent::ShowComparison(Some(comparison.clone())));
    let mut answer = None;
    harness.drain_until(|s| {
        if let Snapshot::Comparison(s) = s {
            answer = Some(s.result.clone());
        }
        answer.is_some()
    });
    answer.unwrap()
}

/// `<letter> <path>[ <- <from>] <added> <removed>`, sorted by path.
fn listed(compared: &Compared) -> Vec<String> {
    let files = compared.files.iter().map(|file| {
        let lines = match file.lines {
            Some(LineStats { added, removed }) => format!("{added} {removed}"),
            None => "- -".to_owned(),
        };
        format!("{} {lines}", common::render(&file.change))
    });
    files.collect()
}

/// The same from `git diff`, whose arguments are `range`.
fn git_lists(repo: &Path, range: &[&str]) -> Vec<String> {
    let diff = |format| {
        let args = [&["diff", "-M", "-z", format][..], range, &["--"]].concat();
        String::from_utf8(common::git_read(repo, &args)).unwrap()
    };
    let (names, counts) = (diff("--name-status"), diff("--numstat"));
    let mut names = names.split_terminator('\0');
    let mut counts = counts.split_terminator('\0');
    let mut files = Vec::new();
    while let (Some(status), Some(count)) = (names.next(), counts.next()) {
        let mut path = names.next().unwrap().to_owned();
        if status.starts_with('R') {
            path = format!("{} <- {path}", names.next().unwrap());
            counts.nth(1);
        }
        let status = match &status[..1] {
            "R" => format!("R{}", status[1..].parse::<u8>().unwrap()),
            status => status.to_owned(),
        };
        let count: Vec<&str> = count.split('\t').collect();
        files.push((
            path.clone(),
            format!("{status} {path} {} {}", count[0], count[1]),
        ));
    }
    files.sort();
    files.into_iter().map(|(_, file)| file).collect()
}

#[test]
fn two_commits_far_apart_differ_as_git_diff_lists_it() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    open(&harness, &repo);
    let (from, to) = (tip(&repo, "HEAD~400"), tip(&repo, "HEAD"));
    let comparison = Comparison {
        from: from.clone(),
        to: to.clone(),
        merge_base: false,
    };

    let compared = compare(&harness, &comparison).unwrap();

    assert_eq!(compared.comparison, comparison);
    assert_eq!(compared.base, from);
    let expected = git_lists(&repo, &[from.as_str(), to.as_str()]);
    assert!(expected.len() > 50, "{expected:?}");
    assert_eq!(listed(&compared), expected);

    let same = Comparison {
        from: to,
        ..comparison
    };
    assert_eq!(compare(&harness, &same).unwrap().files, []);
}

/// A branch and the one it left, each with a commit of its own.
fn diverged() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    git(
        dir.path(),
        &["init", "--quiet", "-b", "main", repo.to_str().unwrap()],
    );
    let commit = |file: &str, content: &[u8]| {
        std::fs::write(repo.join(file), content).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "--quiet", "-m", file]);
    };
    commit("co[d]e.txt", b"one\ntwo\nthree\nfour\n");
    git(&repo, &["switch", "--quiet", "-c", "side"]);
    std::fs::rename(repo.join("co[d]e.txt"), repo.join("m\u{f6}ved.txt")).unwrap();
    commit("image.bin", &[0, 1, 2]);
    git(&repo, &["switch", "--quiet", "main"]);
    commit("only on main", b"main\n");
    (dir, repo)
}

#[test]
fn a_branch_is_compared_with_the_commit_it_left() {
    let (_dir, repo) = diverged();
    let harness = Harness::start();
    open(&harness, &repo);
    let (main, side) = (tip(&repo, "main"), tip(&repo, "side"));

    let compared = compare(
        &harness,
        &Comparison {
            from: main.clone(),
            to: side.clone(),
            merge_base: true,
        },
    )
    .unwrap();

    // Seen red: the branches' tips compared, which deletes `only on main`.
    assert_eq!(compared.base, tip(&repo, "main~1"));
    assert_eq!(
        listed(&compared),
        ["A image.bin - -", "R100 m\u{f6}ved.txt <- co[d]e.txt 0 0"]
    );
    assert_eq!(listed(&compared), git_lists(&repo, &["main...side"]));

    // One file of it, as the UI asks for its diff.
    let file = &compared.files[0].change;
    harness.service.send(Intent::ShowDiff(Some(DiffRequest {
        source: DiffSource::Between {
            from: compared.base.clone(),
            to: side,
        },
        path: file.path.clone(),
        from: None,
        context: 3,
        ignore_whitespace: false,
        unlimited: false,
    })));
    let mut seen = Seen::default();
    seen.until(&harness, |seen| {
        seen.all.iter().any(|s| match s {
            Snapshot::Diff(diff) => {
                let diff = diff.result.as_ref().unwrap().diff.as_ref().unwrap();
                matches!(diff.body, DiffBody::Binary { .. })
            }
            _ => false,
        })
    });
}

#[test]
fn commits_with_nothing_in_common_have_no_merge_base_but_can_be_compared() {
    let (_dir, repo) = diverged();
    git(&repo, &["switch", "--quiet", "--orphan", "other"]);
    std::fs::write(repo.join("other"), "other\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "other"]);
    let harness = Harness::start();
    open(&harness, &repo);
    let mut comparison = Comparison {
        from: tip(&repo, "main"),
        to: tip(&repo, "other"),
        merge_base: true,
    };

    let error = compare(&harness, &comparison).unwrap_err();
    assert!(error.contains("no commit in common"), "{error}");
    comparison.merge_base = false;
    let compared = compare(&harness, &comparison).unwrap();
    assert_eq!(listed(&compared), git_lists(&repo, &["main", "other"]));
}

#[test]
fn names_that_arent_unicode_come_as_git_stores_them() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    git(dir.path(), &["init", "--quiet", repo.to_str().unwrap()]);
    let commits = common::import(
        &repo,
        &[
            "M 100644 inline \"caf\\351.txt\"\ndata 9\none\ntwo\n\n",
            "R \"caf\\351.txt\" \"th\\351.txt\"\n",
        ],
    );
    let harness = Harness::start();
    open(&harness, &repo);

    let compared = compare(
        &harness,
        &Comparison {
            from: commits[0].clone(),
            to: commits[1].clone(),
            merge_base: false,
        },
    )
    .unwrap();

    let change = &compared.files[0].change;
    assert_eq!(change.path, RepoPath::new(*b"th\xe9.txt"));
    assert!(matches!(&change.kind, ChangeKind::Renamed { from, .. }
        if *from == RepoPath::new(*b"caf\xe9.txt")));
}

/// An error stays until the user looks again (ADR 0009), and a commit fetched since is there.
#[test]
fn a_comparison_that_failed_is_read_again_by_a_recheck() {
    let (_dir, repo) = diverged();
    let harness = Harness::start();
    open(&harness, &repo);
    let (id, write) = common::commit_to_come(&repo);
    let comparison = Comparison {
        from: tip(&repo, "main"),
        to: id,
        merge_base: false,
    };
    compare(&harness, &comparison).unwrap_err();
    write();

    harness.service.send(Intent::Recheck);

    // Seen red: the comparison left out of `Reads::recheck`.
    let mut seen = Seen::default();
    seen.until(&harness, |seen| {
        seen.all
            .iter()
            .any(|s| matches!(s, Snapshot::Comparison(s) if s.result.is_ok()))
    });
}

#[test]
fn opening_another_repository_forgets_the_comparison() {
    common::trace::install();
    let (_dir, repo) = diverged();
    let (_other_dir, other) = diverged();
    let harness = Harness::start();
    open(&harness, &repo);
    let broken = Comparison {
        from: Oid::from_hex("1".repeat(40)),
        to: tip(&repo, "main"),
        merge_base: false,
    };
    compare(&harness, &broken).unwrap_err();
    open(&harness, &other);
    // The commit fails too, so that the Recheck has something to do: its read is the marker.
    harness
        .service
        .send(Intent::ShowCommit(Oid::from_hex("1".repeat(40))));
    harness.drain_until(|s| matches!(s, Snapshot::Commit(_)));
    harness.service.send(Intent::Recheck);
    harness.drain_until(|s| matches!(s, Snapshot::Commit(_)));

    let next = Comparison {
        from: tip(&other, "main"),
        to: tip(&other, "side"),
        merge_base: false,
    };
    compare(&harness, &next).unwrap();

    // Seen red: `Shown` kept by an Open.
    let rechecked = common::trace::read_jobs()
        .into_iter()
        .filter(|job| common::trace::about(job, &other) && job["refresh"] == "recheck");
    let slots: Vec<String> = rechecked.map(|job| job["slot"].clone()).collect();
    assert_eq!(slots, ["commit"]);
}

/// The blob of each file is what says that a file was viewed as it is, so it has to be git's own.
#[test]
fn each_file_has_the_version_it_is_at() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    git(dir.path(), &["init", "--quiet", repo.to_str().unwrap()]);
    let text = |lines: &str| format!("inline {{}}\ndata {}\n{lines}\n", lines.len());
    let file = |path: &str, lines: &str| format!("M 100644 {}", text(lines).replace("{}", path));
    let submodule = |id: &str| format!("M 160000 {} library\n", id.repeat(40));
    let first = [
        file("\"to move\"", "one\ntwo\nthree\nfour\n"),
        file("gone", "gone\n"),
        file("\"caf\\351 x\"", "one\n"),
        file("mode", "same\n"),
        file("same", "same\n"),
        submodule("1"),
    ];
    let same_blob = "M 100755 inline mode\ndata 5\nsame\n\n".to_owned();
    let second = [
        "R \"to move\" \"moved to here\"\n".to_owned(),
        "D gone\n".to_owned(),
        file("\"caf\\351 x\"", "two\n"),
        file("a", "new\n"),
        same_blob,
        submodule("2"),
    ];
    let commits = common::import(&repo, &[&first.concat(), &second.concat()]);
    // git shortens ids for people, and `--raw` is for them too.
    git(&repo, &["config", "core.abbrev", "7"]);
    let harness = Harness::start();
    open(&harness, &repo);

    let compared = compare(
        &harness,
        &Comparison {
            from: commits[0].clone(),
            to: commits[1].clone(),
            merge_base: false,
        },
    )
    .unwrap();

    let listed: Vec<_> = (compared.files.iter().zip(&compared.versions))
        .map(|(file, version)| (common::render(&file.change), version.as_str().to_owned()))
        .collect();
    let tree = common::git_read(&repo, &["ls-tree", "-r", "-z", commits[1].as_str()]);
    let in_tree = |path: &[u8]| {
        let mut entries = tree.split(|&b| b == 0);
        let entry = entries.find(|entry| entry.ends_with(&[b"\t", path].concat()));
        let entry = String::from_utf8_lossy(entry.unwrap()).into_owned();
        entry.split([' ', '\t']).nth(2).unwrap().to_owned()
    };
    let at = |file: &str, path: &[u8]| (file.to_owned(), in_tree(path));
    assert_eq!(compared.versions.len(), compared.files.len());
    // Seen red: with the ids of the older side.
    assert_eq!(
        listed,
        [
            at("A a", b"a"),
            at(&listed[1].0, b"caf\xe9 x"),
            ("D gone".to_owned(), "0".repeat(40)),
            ("M library".to_owned(), "2".repeat(40)),
            at("M mode", b"mode"),
            at("R100 moved to here <- to move", b"moved to here"),
        ]
    );
    assert_eq!(compared.files[1].change.path, RepoPath::new(*b"caf\xe9 x"));
}
