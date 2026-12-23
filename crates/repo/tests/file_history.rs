//! One file's history across renames. Where `git log --follow` gets it right, it is the oracle.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{
    ChangeKind, FileHistory, FileHistoryRequest, Intent, LineCount, LineStats, Oid, RepoPath,
    Snapshot,
};
use common::{
    Harness, Release, Seen, git, git_read, import, open, slow_remote, small_fixture_clone,
    tag_needing_the_remote, tip, wait_for_wrapper_runs,
};

fn request(path: impl Into<Vec<u8>>, from: Option<Oid>) -> FileHistoryRequest {
    FileHistoryRequest {
        path: RepoPath::new(path),
        from,
    }
}

fn send(harness: &Harness, request: &FileHistoryRequest) {
    harness
        .service
        .send(Intent::ShowFileHistory(Some(request.clone())));
}

/// The newest whole history that answers `request` and that `wanted` accepts.
fn whole(
    seen: &mut Seen,
    harness: &Harness,
    request: &FileHistoryRequest,
    wanted: impl Fn(&FileHistory) -> bool,
) -> FileHistory {
    let find = |seen: &Seen| {
        seen.all.iter().rev().find_map(|s| match s {
            Snapshot::FileHistory(s) => {
                let history = s.result.as_ref().expect("the history is read");
                (history.complete && history.request == *request && wanted(history))
                    .then(|| history.clone())
            }
            _ => None,
        })
    };
    seen.until(harness, |seen| find(seen).is_some());
    find(seen).unwrap()
}

fn show(harness: &Harness, request: &FileHistoryRequest) -> FileHistory {
    send(harness, request);
    whole(&mut Seen::default(), harness, request, |_| true)
}

/// `<subject> <letter> <path>[ <- <from>] <added> <removed>` for each commit.
fn told(history: &FileHistory) -> Vec<String> {
    let commits = history.commits.iter().map(|c| {
        let lines = match c.lines {
            Some(LineCount::Counted(LineStats { added, removed })) => format!("{added} {removed}"),
            Some(LineCount::Binary) => "- -".to_owned(),
            None => "uncounted".to_owned(),
        };
        let change = common::render(&c.change);
        format!("{}: {change} {lines}", c.commit.subject)
    });
    commits.collect()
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

fn lines(range: std::ops::Range<u32>) -> String {
    range.map(|n| format!("line {n}\n")).collect()
}

/// Commits everything in the working tree a minute after the last commit made this way.
fn commit(repo: &Path, message: &str) -> Oid {
    git(repo, &["add", "-A"]);
    at_next_minute(repo, &["commit", "--quiet", "-m", message]);
    tip(repo, "HEAD")
}

/// Runs a git that commits, with both dates a minute after the newest commit's anywhere, so that
/// the order of commits is never a tie. Only the environment sets a commit date, so an alias
/// does.
fn at_next_minute(repo: &Path, args: &[&str]) {
    let newest = git(repo, &["log", "-1", "--all", "--format=%ct"]);
    let time = newest.trim().parse().unwrap_or(1_700_000_000) + 60;
    let alias = format!(
        "alias.dated=!GIT_AUTHOR_DATE='{time} +0000' GIT_COMMITTER_DATE='{time} +0000' git \
         -c user.name=T -c user.email=t@cairn.invalid"
    );
    git(repo, &[&["-c", &alias, "dated"][..], args].concat());
}

/// `--follow`'s answer: each commit's id, the letter of its change, its path and its counts.
fn git_follows(repo: &Path, path: &str) -> Vec<String> {
    let args = ["log", "--follow", "--format=>%H", "-z"];
    let read = |format| {
        let out = git_read(repo, &[&args[..], &[format, "--", path]].concat());
        String::from_utf8(out).unwrap()
    };
    let (names, counts) = (read("--name-status"), read("--numstat"));
    let commits = |out: &str| -> Vec<Vec<String>> {
        out.split('>')
            .skip(1)
            .map(|commit| {
                let fields = commit.split(['\0', '\n']).filter(|f| !f.is_empty());
                fields.map(str::to_owned).collect()
            })
            .collect()
    };
    let both = commits(&names).into_iter().zip(commits(&counts));
    both.map(|(names, counts)| {
        assert_eq!(names[0], counts[0]);
        let counts: Vec<&str> = counts[1].split('\t').collect();
        let (letter, path) = (&names[1][..1], names.last().unwrap());
        format!("{} {letter} {path} {} {}", names[0], counts[0], counts[1])
    })
    .collect()
}

/// The same of a history, without its merges, which `--follow` leaves out.
fn as_git_follows(history: &FileHistory) -> Vec<String> {
    let commits = history.commits.iter();
    let commits = commits.filter(|c| c.commit.parents.len() < 2).map(|c| {
        let Some(LineCount::Counted(LineStats { added, removed })) = c.lines else {
            panic!("uncounted: {c:?}")
        };
        let (id, letter) = (&c.commit.id, c.change.kind.letter());
        format!("{id} {letter} {} {added} {removed}", c.change.path)
    });
    commits.collect()
}

/// ripgrep's history is nearly linear, so `--follow` misses nothing in it.
#[test]
fn ripgreps_files_have_the_history_git_follows_with_and_without_path_filters() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    open(&harness, &repo);
    for filters in [false, true] {
        if filters {
            git(
                &repo,
                &["commit-graph", "write", "--reachable", "--changed-paths"],
            );
        }
        for (path, renames) in [
            ("Cargo.toml", 0),
            ("crates/core/main.rs", 1),
            ("crates/printer/src/standard.rs", 1),
        ] {
            let history = show(&harness, &request(path, None));
            let expected = git_follows(&repo, path);
            assert!(expected.len() > 30, "{path}: {}", expected.len());
            assert_eq!(as_git_follows(&history), expected, "{path}");
            let renamed = history
                .commits
                .iter()
                .filter(|c| c.renamed_from().is_some());
            assert!(renamed.count() >= renames, "{path}");
        }
    }
}

#[test]
fn the_commits_come_before_the_history_is_whole_and_stay_where_they_are() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    open(&harness, &repo);
    let mut seen = Seen::default();
    let request = request("crates/core/main.rs", None);
    send(&harness, &request);
    let history = whole(&mut seen, &harness, &request, |_| true);

    let ids = |history: &FileHistory| -> Vec<Oid> {
        history
            .commits
            .iter()
            .map(|c| c.commit.id.clone())
            .collect()
    };
    let answers: Vec<&FileHistory> = seen
        .all
        .iter()
        .filter_map(|s| match s {
            Snapshot::FileHistory(s) => s.result.as_ref().ok(),
            _ => None,
        })
        .collect();
    // Seen red: nothing published before the end.
    assert!(answers.len() > 1);
    assert!(!answers[0].complete && !answers[0].commits.is_empty());
    let whole = ids(&history);
    for answer in answers {
        let mut rest = whole.iter();
        let ids = ids(answer);
        assert!(
            ids.iter().all(|id| rest.any(|other| other == id)),
            "in order"
        );
    }
}

/// One branch renames the file while the other goes on changing it under its old name. `git log
/// --follow` has one name at a time, and so misses the changes on one side or the other.
#[test]
fn a_file_renamed_on_one_branch_and_changed_on_another_has_the_history_of_both() {
    let (_dir, repo) = new_repo();
    let old = repo.join("old.txt");
    std::fs::write(&old, lines(0..40)).unwrap();
    commit(&repo, "add");
    git(&repo, &["switch", "--quiet", "-c", "side"]);
    git(&repo, &["mv", "old.txt", "new.txt"]);
    commit(&repo, "rename");
    let new = repo.join("new.txt");
    git(&repo, &["switch", "--quiet", "main"]);
    std::fs::write(&old, lines(0..41)).unwrap();
    commit(&repo, "change the old");
    git(&repo, &["switch", "--quiet", "side"]);
    std::fs::write(&new, format!("first\n{}", lines(0..40))).unwrap();
    commit(&repo, "change the new");
    git(&repo, &["switch", "--quiet", "main"]);
    at_next_minute(&repo, &["merge", "--quiet", "--no-edit", "side"]);
    std::fs::write(&new, format!("first\nsecond\n{}", lines(0..41))).unwrap();
    commit(&repo, "change it after");
    let harness = Harness::start();
    open(&harness, &repo);

    let history = show(&harness, &request("new.txt", None));

    // Seen red: a merge's parents not asked for the file's older name, which loses `change the
    // old`.
    assert_eq!(
        told(&history),
        [
            "change it after: M new.txt 1 0",
            "Merge branch 'side': R95 new.txt <- old.txt 1 0",
            "change the new: M new.txt 1 0",
            "change the old: M old.txt 1 0",
            "rename: R100 new.txt <- old.txt 0 0",
            "add: A old.txt 40 0",
        ]
        .map(|line| line.replace("R95", &similarity(&history)))
    );
}

/// git's own score of the merge's rename, which isn't what the test is about.
fn similarity(history: &FileHistory) -> String {
    let score = history.commits.iter().find_map(|c| match c.change.kind {
        ChangeKind::Renamed { score, .. } if score < 100 => Some(score),
        _ => None,
    });
    format!("R{}", score.expect("the merge renames"))
}

/// The name of a renamed file belonged to another one before, on a line of commits alone and
/// beside a merge.
#[test]
fn a_file_that_had_the_name_before_is_left_out() {
    let (_dir, repo) = new_repo();
    let (a, b) = (repo.join("a.txt"), repo.join("b.txt"));
    std::fs::write(&a, "another file\n").unwrap();
    commit(&repo, "add another a");
    std::fs::write(&b, lines(0..40)).unwrap();
    commit(&repo, "add b");
    std::fs::write(&a, "another file, changed\n").unwrap();
    commit(&repo, "change another a");
    std::fs::remove_file(&a).unwrap();
    commit(&repo, "delete another a");
    std::fs::rename(&b, &a).unwrap();
    commit(&repo, "rename");
    let harness = Harness::start();
    open(&harness, &repo);
    let alone = ["rename: R100 a.txt <- b.txt 0 0", "add b: A b.txt 40 0"];
    assert_eq!(told(&show(&harness, &request("a.txt", None))), alone);

    // Both sides change the file, so the merge is one of its commits, and the walk goes down
    // both of its parents.
    git(&repo, &["switch", "--quiet", "-c", "side"]);
    std::fs::write(&a, lines(0..41)).unwrap();
    commit(&repo, "side");
    git(&repo, &["switch", "--quiet", "main"]);
    std::fs::write(&a, format!("first\n{}", lines(0..40))).unwrap();
    commit(&repo, "main");
    at_next_minute(&repo, &["merge", "--quiet", "--no-edit", "side"]);

    let merged = [
        "Merge branch 'side': M a.txt 1 0",
        "main: M a.txt 1 0",
        "side: M a.txt 1 0",
    ];
    let from_head = request("a.txt", None);
    send(&harness, &from_head);
    let history = whole(&mut Seen::default(), &harness, &from_head, |history| {
        history.commits.iter().any(|c| c.commit.parents.len() == 2)
    });
    // Seen red: `is_older` always false, which brings another a's commits back.
    assert_eq!(told(&history), [&merged[..], &alone].concat());
    // From before the rename, the name is the other file's.
    let before = show(&harness, &request("a.txt", Some(tip(&repo, "main~2^"))));
    assert_eq!(
        told(&before),
        [
            "delete another a: D a.txt 0 1",
            "change another a: M a.txt 1 1",
            "add another a: A a.txt 1 0",
        ]
    );
}

#[test]
fn a_deleted_file_a_binary_one_and_one_whose_mode_changed_have_their_history() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("gone.txt"), "one\r\ntwo\r\n").unwrap();
    std::fs::write(repo.join("image.bin"), [0u8, 1, 2]).unwrap();
    std::fs::write(repo.join("code.txt"), "a glob would match this\n").unwrap();
    commit(&repo, "add");
    std::fs::write(repo.join("image.bin"), [0u8, 1, 3]).unwrap();
    git(&repo, &["rm", "--quiet", "gone.txt"]);
    git(&repo, &["mv", "code.txt", "c[o]de.txt"]);
    commit(&repo, "change");
    std::fs::write(repo.join("code.txt"), "another file the glob matches\n").unwrap();
    commit(&repo, "add code");
    git(&repo, &["update-index", "--chmod=+x", "c[o]de.txt"]);
    at_next_minute(&repo, &["commit", "--quiet", "-m", "chmod"]);
    let harness = Harness::start();
    open(&harness, &repo);
    let history = |path: &str| told(&show(&harness, &request(path, None)));

    assert_eq!(
        history("gone.txt"),
        ["change: D gone.txt 0 2", "add: A gone.txt 2 0"]
    );
    assert_eq!(
        history("image.bin"),
        ["change: M image.bin - -", "add: A image.bin - -"]
    );

    assert_eq!(
        history("c[o]de.txt"),
        [
            "chmod: M c[o]de.txt 0 0",
            "change: R100 c[o]de.txt <- code.txt 0 0",
            "add: A code.txt 1 0"
        ]
    );
}

#[test]
fn a_file_that_no_commit_has_has_no_history_until_a_rename_of_it_is_staged() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("untracked.txt"), "new\n").unwrap();
    let harness = Harness::start();
    open(&harness, &repo);
    // On an unborn branch.
    let untracked = request("untracked.txt", None);
    assert_eq!(told(&show(&harness, &untracked)), Vec::<String>::new());
    common::assert_filesystem_events_available(&repo);

    std::fs::write(repo.join("tracked.txt"), lines(0..9)).unwrap();
    git(&repo, &["add", "tracked.txt"]);
    at_next_minute(&repo, &["commit", "--quiet", "-m", "add"]);
    git(&repo, &["add", "untracked.txt"]);
    assert_eq!(told(&show(&harness, &untracked)), Vec::<String>::new());
    let renamed = request("renamed.txt", None);
    assert_eq!(told(&show(&harness, &renamed)), Vec::<String>::new());

    git(&repo, &["mv", "tracked.txt", "renamed.txt"]);

    // Seen red twice: HEAD asked for the new name, which it doesn't have, and the last history
    // kept because HEAD hasn't moved.
    let history = whole(&mut Seen::default(), &harness, &renamed, |history| {
        !history.commits.is_empty()
    });
    assert_eq!(told(&history), ["add: A tracked.txt 9 0"]);
}

/// Names no file here can have: an old commit can be from another system.
#[test]
fn a_file_is_followed_to_names_that_arent_unicode_or_that_git_reads_as_magic() {
    let (_dir, repo) = new_repo();
    let commits = import(
        &repo,
        &[
            "M 100644 inline \"caf\\351.txt\"\ndata 9\none\ntwo\n\n",
            "M 100644 inline \"caf\\351.txt\"\ndata 15\none\ntwo\nthree\n\n",
            "R \"caf\\351.txt\" \"new \\303\\251.txt\"\n",
            "M 100644 inline odd.txt\ndata 4\none\n\nM 100644 inline :odd.txt\ndata 4\ntwo\n\n",
        ],
    );
    let harness = Harness::start();
    open(&harness, &repo);

    let history = show(&harness, &request("new \u{e9}.txt", None));

    let ids: Vec<&Oid> = history.commits.iter().map(|c| &c.commit.id).collect();
    assert_eq!(ids, [&commits[2], &commits[1], &commits[0]]);
    let old = &history.commits[1];
    assert_eq!(old.change.path, RepoPath::new(*b"caf\xe9.txt"));
    let counted = LineStats {
        added: 1,
        removed: 0,
    };
    assert_eq!(old.lines, Some(LineCount::Counted(counted)));

    // Seen red: without `--literal-pathspecs`, which finds a magic nobody knows in it.
    let magic = show(&harness, &request(":odd.txt", None));
    assert_eq!(told(&magic), ["change 3: A :odd.txt 1 0"]);
}

#[test]
fn a_history_from_head_grows_with_it_and_one_from_a_commit_doesnt() {
    let (_dir, repo) = new_repo();
    let file = repo.join("file.txt");
    std::fs::write(&file, lines(0..3)).unwrap();
    let first = commit(&repo, "one");
    common::assert_filesystem_events_available(&repo);
    let harness = Harness::start();
    open(&harness, &repo);
    let mut seen = Seen::default();
    let from_head = request("file.txt", None);
    send(&harness, &from_head);
    whole(&mut seen, &harness, &from_head, |_| true);

    std::fs::write(&file, lines(0..4)).unwrap();
    commit(&repo, "two");

    let grown = whole(&mut seen, &harness, &from_head, |h| h.commits.len() == 2);
    assert_eq!(told(&grown)[0], "two: M file.txt 1 0");
    // Seen red: a history already shown published as it grows back.
    let shrunk = seen.all.iter().any(|s| match s {
        Snapshot::FileHistory(s) => {
            let history = s.result.as_ref().unwrap();
            s.generation.get() > 1 && !history.complete
        }
        _ => false,
    });
    assert!(!shrunk);

    let fixed = show(&harness, &request("file.txt", Some(first)));
    assert_eq!(told(&fixed), ["one: A file.txt 3 0"]);
}

/// `git log` from a tag of a commit only the slowed remote has waits there.
#[test]
fn a_newer_question_stops_the_history_being_read() {
    let f = slow_remote();
    let tag = Oid::from_hex(tag_needing_the_remote(&f, "refs/held/history"));
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    let held = request("README.md", Some(tag));
    send(&harness, &held);
    wait_for_wrapper_runs(&f.log, 1);

    // Seen red: `Running::Finish` for a new question, which waits for the release.
    let history = show(&harness, &request("README.md", Some(tip(&f.repo, "HEAD"))));
    assert!(!history.commits.is_empty());
}

#[test]
fn a_history_that_failed_is_read_again_by_a_recheck() {
    let (_dir, repo) = new_repo();
    std::fs::write(repo.join("file.txt"), "one\n").unwrap();
    commit(&repo, "one");
    let harness = Harness::start();
    open(&harness, &repo);
    let (id, write) = common::commit_to_come(&repo);
    let request = request("file.txt", Some(id));
    send(&harness, &request);
    harness.drain_until(|s| matches!(s, Snapshot::FileHistory(s) if s.result.is_err()));
    write();

    harness.service.send(Intent::Recheck);

    let history = whole(&mut Seen::default(), &harness, &request, |_| true);
    assert_eq!(told(&history), ["one: A file.txt 1 0"]);
}
