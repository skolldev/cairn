//! Blame, against what `git blame --line-porcelain` says of every line.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{Blame, BlameRequest, Intent, Oid, RepoPath, Snapshot};
use common::{
    Harness, Release, Seen, git, git_read, open, slow_remote, small_fixture_clone,
    tag_needing_the_remote, tip, wait_for_wrapper_runs,
};

fn request(path: &str, at: Option<Oid>) -> BlameRequest {
    BlameRequest {
        path: RepoPath::new(path),
        at,
        ignore_whitespace: false,
    }
}

fn send(harness: &Harness, request: &BlameRequest) {
    harness
        .service
        .send(Intent::ShowBlame(Some(request.clone())));
}

/// The newest whole blame that answers `request` and that `wanted` accepts.
fn whole(
    seen: &mut Seen,
    harness: &Harness,
    request: &BlameRequest,
    wanted: impl Fn(&Blame) -> bool,
) -> Blame {
    let find = |seen: &Seen| {
        seen.all.iter().rev().find_map(|s| match s {
            Snapshot::Blame(s) => {
                let blame = s.result.as_ref().expect("the blame is read");
                (blame.complete && blame.request == *request && wanted(blame))
                    .then(|| blame.clone())
            }
            _ => None,
        })
    };
    seen.until(harness, |seen| find(seen).is_some());
    find(seen).unwrap()
}

fn show(harness: &Harness, request: &BlameRequest) -> Blame {
    send(harness, request);
    whole(&mut Seen::default(), harness, request, |_| true)
}

fn error(harness: &Harness, request: &BlameRequest) -> String {
    send(harness, request);
    let mut error = None;
    harness.drain_until(|s| {
        if let Snapshot::Blame(s) = s {
            error = s.result.as_ref().err().cloned();
        }
        error.is_some()
    });
    error.unwrap()
}

/// What `git blame --line-porcelain` says of a line, or Cairn does: the commit's id, author, date
/// and subject, the file's path and the line in it, what came before, and the line itself.
#[derive(Debug, PartialEq, Eq)]
struct Line {
    commit: String,
    path: String,
    original: usize,
    previous: Option<String>,
    content: String,
}

fn git_blames(repo: &Path, args: &[&str]) -> Vec<Line> {
    let out = git_read(
        repo,
        &[
            &["-c", "core.quotePath=false", "blame", "--line-porcelain"][..],
            args,
        ]
        .concat(),
    );
    let out = String::from_utf8(out).unwrap();
    let mut lines = Vec::new();
    let mut fields: Vec<&str> = Vec::new();
    for line in out.split_terminator('\n') {
        let Some(content) = line.strip_prefix('\t') else {
            fields.push(line);
            continue;
        };
        let field = |name: &str| {
            let mut values = fields[1..].iter().map(|f| f.strip_prefix(name));
            values.find_map(|value| value?.strip_prefix(' '))
        };
        let ids: Vec<&str> = fields[0].split(' ').collect();
        let commit = if ids[0].bytes().all(|b| b == b'0') {
            "uncommitted".to_owned()
        } else {
            let names = [
                "author",
                "author-mail",
                "author-time",
                "author-tz",
                "summary",
            ];
            let said = names.map(|name| field(name).unwrap_or_default());
            format!("{} {}", ids[0], said.join(" "))
        };
        lines.push(Line {
            commit,
            path: field("filename").unwrap().to_owned(),
            original: ids[1].parse().unwrap(),
            previous: field("previous").map(str::to_owned),
            content: content.trim_end_matches('\r').to_owned(),
        });
        fields.clear();
    }
    lines
}

fn told(blame: &Blame) -> Vec<Line> {
    let zone = |offset: i32| {
        let minutes = offset.abs() / 60;
        let sign = if offset < 0 { '-' } else { '+' };
        format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
    };
    let lines = blame.lines.iter().enumerate().map(|(at, content)| {
        let run = blame.run_of(at).expect("every line has a run");
        let source = &run.source;
        let commit = source.commit.as_ref().map(|c| {
            let a = &c.author;
            let (time, zone) = (a.time, zone(a.offset));
            format!(
                "{} {} <{}> {time} {zone} {}",
                c.id, a.name, a.email, c.subject
            )
        });
        Line {
            commit: commit.unwrap_or_else(|| "uncommitted".to_owned()),
            path: source.path.to_string(),
            original: run.original + (at - run.lines.start) + 1,
            previous: source
                .previous
                .as_ref()
                .map(|(id, path)| format!("{id} {path}")),
            content: String::from_utf8_lossy(content).into_owned(),
        }
    });
    lines.collect()
}

/// A repository on `main`.
fn new_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    git(
        dir.path(),
        &["init", "--quiet", "-b", "main", repo.to_str().unwrap()],
    );
    (dir, repo)
}

fn commit(repo: &Path, message: &str) -> Oid {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "--quiet", "-m", message]);
    tip(repo, "HEAD")
}

/// The subject of each line's commit, `-` for a line that isn't committed.
fn subjects(blame: &Blame) -> Vec<&str> {
    let lines = 0..blame.lines.len();
    let subject = |at| {
        let commit = blame.run_of(at).unwrap().source.commit.as_deref();
        commit.map_or("-", |commit| commit.subject.as_str())
    };
    lines.map(subject).collect()
}

#[test]
fn ripgreps_files_are_blamed_as_git_blames_them_now_and_at_an_old_commit() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    open(&harness, &repo);
    let old = tip(&repo, "HEAD~300");
    for path in ["crates/core/main.rs", "Cargo.toml", "README.md"] {
        let blame = show(&harness, &request(path, None));
        assert_eq!(told(&blame), git_blames(&repo, &["--", path]), "{path}");
        // git groups the same lines: those that came together. Seen red: runs left as git found
        // them.
        let grouped = git(&repo, &["blame", "--porcelain", "--", path]);
        let heads = grouped.lines().filter(|line| {
            let fields: Vec<&str> = line.split(' ').collect();
            !line.starts_with('\t') && fields.len() == 4 && fields[0].len() == 40
        });
        assert_eq!(blame.runs.len(), heads.count(), "{path}");

        let blame = show(&harness, &request(path, Some(old.clone())));
        let expected = git_blames(&repo, &[old.as_str(), "--", path]);
        assert_eq!(told(&blame), expected, "{path} at {old}");
    }
}

#[test]
fn a_blame_fills_in_while_git_is_still_reading() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    open(&harness, &repo);
    let mut seen = Seen::default();
    let request = request("crates/core/main.rs", Some(tip(&repo, "HEAD")));
    send(&harness, &request);
    let whole = whole(&mut seen, &harness, &request, |_| true);

    // The first runs go out as soon as there are any. Seen red: nothing published before the end.
    let first = seen.all.iter().find_map(|s| match s {
        Snapshot::Blame(s) => s.result.as_ref().ok(),
        _ => None,
    });
    let first = first.unwrap();
    assert!(!first.complete && !first.runs.is_empty());
    assert_eq!(first.lines, whole.lines);
    for run in &first.runs {
        let same = whole.run_of(run.lines.start).unwrap();
        assert_eq!(run.source, same.source);
        assert!(run.lines.end <= same.lines.end);
    }
}

#[test]
fn lines_nobody_committed_are_marked_as_the_file_is_saved_and_committed() {
    let (_dir, repo) = new_repo();
    let file = repo.join("file.txt");
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    commit(&repo, "add");
    common::assert_filesystem_events_available(&repo);
    let harness = Harness::start();
    open(&harness, &repo);
    let request = request("file.txt", None);
    let mut seen = Seen::default();
    send(&harness, &request);
    let committed = whole(&mut seen, &harness, &request, |_| true);
    assert_eq!(subjects(&committed), ["add"; 3]);

    std::fs::write(&file, "one\n2\nthree\nfour").unwrap();
    // Seen red: a blame that no worktree change asks for again.
    let edited = whole(&mut seen, &harness, &request, |b| b.lines.len() == 4);
    assert_eq!(subjects(&edited), ["add", "-", "add", "-"]);
    assert_eq!(told(&edited), git_blames(&repo, &["--", "file.txt"]));
    assert_eq!(edited.lines[3], b"four");
    // What an uncommitted line replaced is in HEAD.
    let before = edited.before(1).unwrap();
    assert_eq!(before.at, Some(tip(&repo, "HEAD")));

    commit(&repo, "edit");
    let committed = whole(&mut seen, &harness, &request, |b| {
        b.lines.len() == 4 && !subjects(b).contains(&"-")
    });
    assert_eq!(subjects(&committed), ["add", "edit", "add", "edit"]);
}

/// The blame before a change is of the file as the change found it, under the name it had, and
/// ends at the commit that made it.
#[test]
fn the_blame_before_a_change_follows_a_rename_back_to_the_files_start() {
    let (_dir, repo) = new_repo();
    let line =
        |range: std::ops::Range<u32>| -> String { range.map(|n| format!("line {n}\n")).collect() };
    std::fs::write(repo.join("old na\u{ef}ve.txt"), line(0..30)).unwrap();
    commit(&repo, "add");
    let text = line(0..30).replace("line 7\n", "line seven\n");
    std::fs::write(repo.join("old na\u{ef}ve.txt"), &text).unwrap();
    let changed = commit(&repo, "change");
    git(&repo, &["mv", "old na\u{ef}ve.txt", "new.txt"]);
    let text = text.replace("line seven\n", "line 7, again\n");
    std::fs::write(repo.join("new.txt"), text).unwrap();
    commit(&repo, "rename and change");
    let harness = Harness::start();
    open(&harness, &repo);

    let blame = show(&harness, &request("new.txt", None));
    assert_eq!(subjects(&blame)[6..9], ["add", "rename and change", "add"]);
    assert_eq!(told(&blame), git_blames(&repo, &["--", "new.txt"]));

    let before = blame.before(7).unwrap();
    // Seen red: the path as it is now.
    assert_eq!(before, request("old na\u{ef}ve.txt", Some(changed)));
    let blame = show(&harness, &before);
    assert_eq!(subjects(&blame)[6..9], ["add", "change", "add"]);
    assert_eq!(blame.lines[7], b"line seven");

    let blame = show(&harness, &blame.before(7).unwrap());
    assert_eq!(subjects(&blame), ["add"; 30]);
    assert_eq!(blame.before(7), None, "nothing came before the file");
}

#[test]
fn the_configs_list_of_commits_to_ignore_and_the_whitespace_asked_about_are_left_out() {
    let (_dir, repo) = new_repo();
    let file = repo.join("file.c");
    std::fs::write(&file, "if (a) {\nb();\n}\n").unwrap();
    commit(&repo, "add");
    std::fs::write(&file, "if (a) {\n    b();\n}\n").unwrap();
    let formatted = commit(&repo, "format");
    let harness = Harness::start();
    open(&harness, &repo);
    let mut request = request("file.c", None);
    assert_eq!(
        subjects(&show(&harness, &request)),
        ["add", "format", "add"]
    );

    request.ignore_whitespace = true;
    // Seen red: without `-w`.
    assert_eq!(subjects(&show(&harness, &request)), ["add"; 3]);
    request.ignore_whitespace = false;
    std::fs::write(
        repo.join(".git-blame-ignore-revs"),
        format!("{formatted}\n"),
    )
    .unwrap();
    git(
        &repo,
        &["config", "blame.ignoreRevsFile", ".git-blame-ignore-revs"],
    );
    // Seen red: asking again answered from the last blame, whose file and HEAD are the same.
    assert_eq!(subjects(&show(&harness, &request)), ["add"; 3]);
}

/// git converts a working tree file before it compares it, and so do the lines shown.
#[test]
fn a_files_line_endings_are_nobodys_change_and_are_not_shown() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("stored.txt"), "one\r\ntwo\r\n").unwrap();
    commit(&repo, "add with CRLF");
    git(&repo, &["config", "core.autocrlf", "true"]);
    std::fs::write(repo.join("converted.txt"), "one\r\ntwo\r\n").unwrap();
    commit(&repo, "add converted");
    std::fs::write(repo.join("converted.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
    let harness = Harness::start();
    open(&harness, &repo);

    let stored = show(&harness, &request("stored.txt", None));
    assert_eq!(subjects(&stored), ["add with CRLF"; 2]);
    assert_eq!(*stored.lines, [b"one", b"two"]);
    let converted = show(&harness, &request("converted.txt", None));
    assert_eq!(
        subjects(&converted),
        ["add converted", "add converted", "-"]
    );
    assert_eq!(
        told(&converted),
        git_blames(&repo, &["--", "converted.txt"])
    );
}

/// What a clean filter makes of a file is what git stores, and so what it blames.
#[test]
fn the_lines_are_those_a_clean_filter_leaves() {
    let (_dir, repo) = new_repo();
    let clean = "sed -e /^secret/d";
    git(&repo, &["config", "filter.secrets.clean", clean]);
    std::fs::write(repo.join(".gitattributes"), "*.conf filter=secrets\n").unwrap();
    std::fs::write(repo.join("a.conf"), "one\nsecret 1\ntwo\n").unwrap();
    commit(&repo, "add");
    std::fs::write(repo.join("a.conf"), "one\nsecret 2\nsecret 3\n2\n").unwrap();
    let harness = Harness::start();
    open(&harness, &repo);

    let blame = show(&harness, &request("a.conf", None));

    // Seen red: the lines as they are on disk, two more than git has a commit for.
    assert_eq!(*blame.lines, [&b"one"[..], b"2"]);
    assert_eq!(subjects(&blame), ["add", "-"]);
}

/// git blames neither an untracked file nor any file before the first commit. Nobody has
/// committed their lines.
#[test]
fn a_file_that_is_new_or_on_an_unborn_branch_is_wholly_uncommitted() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("staged.txt"), "one\ntwo\n").unwrap();
    git(&repo, &["add", "staged.txt"]);
    std::fs::write(repo.join("untracked.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("empty.txt"), "").unwrap();
    std::fs::write(repo.join("binary.bin"), [1u8, 0, b'\n', 2]).unwrap();
    let harness = Harness::start();
    open(&harness, &repo);
    let uncommitted = || {
        for path in ["staged.txt", "untracked.txt"] {
            let blame = show(&harness, &request(path, None));
            assert_eq!(subjects(&blame), ["-", "-"], "{path}");
            assert_eq!(blame.before(0), None);
        }
        let empty = show(&harness, &request("empty.txt", None));
        assert!(empty.lines.is_empty() && empty.runs.is_empty() && !empty.binary);
        let binary = show(&harness, &request("binary.bin", None));
        assert!(binary.binary && binary.lines.is_empty());
    };
    uncommitted();
    git(
        &repo,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "--only",
            "-m",
            "empty",
        ],
    );
    git(&repo, &["ls-files", "--error-unmatch", "staged.txt"]);
    // Seen red: git's own error, `no such path 'untracked.txt' in HEAD`.
    uncommitted();
}

#[test]
fn a_merge_under_way_blames_each_side_for_its_lines() {
    let (_dir, repo) = new_repo();
    let file = repo.join("file.txt");
    std::fs::write(&file, "one\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
    commit(&repo, "add");
    git(&repo, &["switch", "--quiet", "-c", "side"]);
    std::fs::write(&file, "one\ntwo\nthree\nfour\nfive\nsix\ntheirs\n").unwrap();
    commit(&repo, "theirs");
    git(&repo, &["switch", "--quiet", "main"]);
    std::fs::write(&file, "ours\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
    commit(&repo, "ours");
    git(&repo, &["merge", "--quiet", "--no-commit", "side"]);
    let harness = Harness::start();
    open(&harness, &repo);

    let blame = show(&harness, &request("file.txt", None));

    let expected = ["ours", "add", "add", "add", "add", "add", "theirs"];
    assert_eq!(subjects(&blame), expected);
}

#[test]
fn a_file_that_isnt_there_is_an_error_in_words() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("gone.txt"), "one\n").unwrap();
    let first = commit(&repo, "add");
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    let deleted = commit(&repo, "delete");
    let harness = Harness::start();
    open(&harness, &repo);

    let now = error(&harness, &request("gone.txt", None));
    assert!(now.starts_with("couldn't read gone.txt: "), "{now}");
    let after = error(&harness, &request("gone.txt", Some(deleted)));
    assert!(after.contains("path 'gone.txt' does not exist"), "{after}");
    let blame = show(&harness, &request("gone.txt", Some(first)));
    assert_eq!(subjects(&blame), ["add"]);
}

/// The contents of a file at a tag of a commit only the slowed remote has wait there.
#[test]
fn a_newer_question_and_an_open_stop_the_blame_being_read() {
    let f = slow_remote();
    let tag = Oid::from_hex(tag_needing_the_remote(&f, "refs/held/blame"));
    let (_other_dir, other) = small_fixture_clone();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    let held = request("README.md", Some(tag));
    send(&harness, &held);
    wait_for_wrapper_runs(&f.log, 1);

    // Seen red: `Running::Finish` for a new question, which waits for the release.
    show(&harness, &request("Cargo.toml", Some(tip(&f.repo, "HEAD"))));

    send(&harness, &held);
    wait_for_wrapper_runs(&f.log, 2);
    open(&harness, &other);
    // Seen red: the Slot left out of `Reads::opened`.
    show(&harness, &request("Cargo.toml", None));
}

#[test]
fn a_blame_that_failed_is_read_again_by_a_recheck() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("file.txt"), "one\n").unwrap();
    commit(&repo, "one");
    let harness = Harness::start();
    open(&harness, &repo);
    let (id, write) = common::commit_to_come(&repo);
    let request = request("file.txt", Some(id));
    error(&harness, &request);
    write();

    harness.service.send(Intent::Recheck);

    let blame = whole(&mut Seen::default(), &harness, &request, |_| true);
    assert_eq!(subjects(&blame), ["one"]);
}
