//! What single commits say, against what `git log` prints of them, and searching them.

mod common;

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::AtomicBool;

use cairn_read::{CommitSummary, Oid, Repo, WalkOptions};
use common::{Scratch, assert_interrupted, hex};

fn summaries(repo: &Repo, ids: &[Oid]) -> Vec<Option<CommitSummary>> {
    repo.commits(ids, &AtomicBool::new(false)).unwrap()
}

/// Checks every field of the summaries, and the whole messages, against `git log`.
#[track_caller]
fn assert_says_what_git_says(scratch: &Scratch, revisions: &[&str]) -> Vec<CommitSummary> {
    let format = "--format=tformat:%H%x01%P%x01%an%x01%ae%x01%at%x01%ad%x01%cn%x01%ce%x01%ct%x01%cd%x01%s%x01%B";
    let args = [&["log", "-z", "--date=format:%z", format], revisions].concat();
    let log = scratch.git_bytes(&args);
    let log = String::from_utf8_lossy(&log);
    let expected: Vec<Vec<&str>> = log
        .split_terminator('\0')
        .map(|commit| commit.split('\u{1}').collect())
        .collect();
    let ids: Vec<Oid> = expected
        .iter()
        .map(|fields| Oid::from_hex(fields[0]))
        .collect();
    let repo = scratch.open();

    let commits: Vec<CommitSummary> = summaries(&repo, &ids)
        .into_iter()
        .map(|commit| commit.expect("git just listed it"))
        .collect();

    assert_eq!(commits.len(), expected.len());
    for (commit, expected) in commits.iter().zip(&expected) {
        let zone = |offset: i32| {
            let minutes = offset.abs() / 60;
            let sign = if offset < 0 { '-' } else { '+' };
            format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
        };
        let parents: Vec<&str> = commit.parents.iter().map(Oid::as_str).collect();
        let (author, committer) = (&commit.author, &commit.committer);
        let says = [
            commit.id.as_str(),
            &parents.join(" "),
            &author.name,
            &author.email,
            &author.time.to_string(),
            &zone(author.offset),
            &committer.name,
            &committer.email,
            &committer.time.to_string(),
            &zone(committer.offset),
            &commit.subject,
            &repo.commit_message(&commit.id).unwrap(),
        ];
        assert_eq!(says[..], expected[..]);
    }
    commits
}

#[test]
fn every_commit_of_ripgrep_says_what_git_log_says() {
    let commits = assert_says_what_git_says(&Scratch::small_fixture(), &["--all"]);
    assert!(commits.len() > 2300, "the fixture has its history");
}

#[test]
fn unusual_messages_and_signatures_read_as_git_reads_them() {
    let scratch = Scratch::new();
    let tree = scratch.git_stdin(&["mktree"], "");
    let commit = |header: &[u8], who: &[u8], message: &[u8]| {
        let tree = format!("tree {tree}");
        let object = [
            tree.as_bytes(),
            b"author ",
            who,
            b"\ncommitter ",
            who,
            b"\n",
            header,
            b"\n",
            message,
        ];
        scratch.commit_object(&object.concat())
    };
    let who = b"A U Thor <author@cairn.invalid> 1700000000 +0530";
    let ids = [
        commit(b"", who, b"a subject\nwrapped over\n  three lines \n\nbody\n\nmore\n"),
        commit(b"", who, b"\n\n  \nafter blank lines\n"),
        commit(b"", who, b"written on Windows\r\nin two lines\r\n\r\nbody\r\n"),
        commit(b"", who, b""),
        commit(b"", who, b"no line break at the end"),
        commit(b"", who, "caf\u{e9} \u{1f980}\n".as_bytes()),
        commit(b"", who, b"not UTF-8: caf\xe9\n"),
        commit(
            b"encoding ISO-8859-1\n",
            b"Ren\xe9 <rene@cairn.invalid> 1700000000 -0330",
            b"caf\xe9\n\nna\xefve\n",
        ),
        commit(b"encoding no-such-encoding\n", who, b"plain\n"),
        commit(b"encoding UTF-8\n", who, "\u{fc}ber\n".as_bytes()),
        commit(b"", b"Spaced  Out   <e@mail>  5 +0000", b"spaces\n"),
        commit(
            b"gpgsig -----BEGIN PGP SIGNATURE-----\n \n author not this one\n -----END PGP SIGNATURE-----\n",
            who,
            b"signed\n",
        ),
    ];
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();

    let commits =
        assert_says_what_git_says(&scratch, &[&["--no-walk=unsorted"], &ids[..]].concat());

    let subjects: Vec<&str> = commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert_eq!(subjects[0], "a subject wrapped over   three lines");
    // Seen red: the `encoding` header ignored.
    assert_eq!(subjects[7], "caf\u{e9}");
    assert_eq!(commits[7].author.name, "Ren\u{e9}");
    assert_eq!(commits[7].author.offset, -(3 * 60 + 30) * 60);
}

#[test]
fn an_id_that_names_no_commit_has_no_summary() {
    let scratch = Scratch::new();
    let commit = Oid::from_hex(scratch.commit("here", 1000, &[]));
    let tree = Oid::from_hex(scratch.git_stdin(&["mktree"], "").trim());
    let working_tree = Oid::from_hex("0".repeat(40));
    let ids = [
        working_tree.clone(),
        commit.clone(),
        tree,
        Oid::from_hex("no id"),
    ];
    let repo = scratch.open();

    let found = summaries(&repo, &ids);

    let ids: Vec<Option<&Oid>> = found
        .iter()
        .map(|commit| commit.as_ref().map(|c| &c.id))
        .collect();
    // Seen red: any object parsed as a commit.
    assert_eq!(ids, [None, Some(&commit), None, None]);
    assert!(repo.commit_message(&working_tree).is_err());
    assert_interrupted(repo.commits(&[commit], &AtomicBool::new(true)));
}

/// Every commit of `scratch`, in walk order.
fn all(scratch: &Scratch) -> Vec<Vec<u8>> {
    let mut ids = Vec::new();
    let never = AtomicBool::new(false);
    let collect = |id: &[u8], _: &[&[u8]]| {
        ids.push(id.to_vec());
        ControlFlow::Continue(())
    };
    scratch
        .open()
        .walk_commits(&WalkOptions::default(), &never, collect)
        .unwrap();
    ids
}

fn search(scratch: &Scratch, ids: &[Vec<u8>], query: &str) -> Vec<String> {
    let mut hits = Vec::new();
    let never = AtomicBool::new(false);
    let collect = |at: usize, id: &[u8]| {
        assert_eq!(ids[at], id);
        hits.push(hex(id));
        ControlFlow::Continue(())
    };
    scratch
        .open()
        .search_commits(ids.iter(), query, &never, collect)
        .unwrap();
    hits
}

#[test]
fn a_search_finds_what_git_finds_in_messages_and_authors_in_the_order_of_the_rows() {
    let scratch = Scratch::small_fixture();
    let ids = all(&scratch);
    let rows: HashMap<String, usize> = ids.iter().map(|id| hex(id)).zip(0..).collect();
    for query in ["REGEX", "windows", "burntsushi", "Andrew", "[no such text]"] {
        let mut expected: Vec<String> = Vec::new();
        for by in ["--grep", "--author"] {
            let by = format!("{by}={query}");
            let found = scratch.git(&["log", "--all", "--format=%H", "-i", "-F", &by]);
            expected.extend(found.lines().map(str::to_owned));
        }
        expected.sort_by_key(|id| rows[id]);
        expected.dedup();
        assert_eq!(
            expected.is_empty(),
            query.starts_with('['),
            "{query} tests something"
        );
        // Seen red: each batch's hits given out as soon as it is read.
        assert_eq!(search(&scratch, &ids, query), expected, "{query}");
    }
}

#[test]
fn a_search_looks_past_case_line_breaks_and_encodings() {
    let scratch = Scratch::new();
    let tree = scratch.git_stdin(&["mktree"], "");
    let who = "Zo\u{eb} Quux <zoe@cairn.invalid> 1700000000 +0000";
    let mut commit = Vec::new();
    for (header, message) in [
        ("", &b"First\n\nthe \xc3\x9cber\nlong text\n"[..]),
        ("encoding ISO-8859-1\n", b"second, the \xdcBER one\n"),
    ] {
        let start = format!("tree {tree}author {who}\ncommitter {who}\n{header}\n");
        commit.push(scratch.commit_object(&[start.as_bytes(), message].concat()));
    }
    let [first, second] = &commit[..] else {
        unreachable!()
    };
    let bytes = |id: &str| {
        let digits = (0..id.len()).step_by(2);
        digits
            .map(|at| u8::from_str_radix(&id[at..at + 2], 16).unwrap())
            .collect()
    };
    // As the rows of a graph: the working tree's first.
    let ids: Vec<Vec<u8>> = vec![vec![0; 20], bytes(first), bytes(second)];
    let find = |query: &str| search(&scratch, &ids, query);

    assert_eq!(find("\u{fc}ber"), [first, second].map(String::as_str));
    // Seen red: without `spaced`.
    assert_eq!(find("  \u{dc}BER LONG "), [first.as_str()]);
    assert_eq!(
        find("ZO\u{cb} quux <zoe@"),
        [first.as_str()],
        "the other one's name isn't Latin-1"
    );
    assert_eq!(find("zoe@CAIRN"), [first, second].map(String::as_str));
    assert_eq!(find(&first[..7]), [first.as_str()]);
    assert_eq!(find(&second.to_uppercase()), [second.as_str()]);
    assert_eq!(
        find(&first[..3]),
        Vec::<String>::new(),
        "three digits don't name a commit"
    );
    assert_eq!(
        find("1700000000"),
        Vec::<String>::new(),
        "a date isn't text"
    );
    assert_eq!(
        find("0000"),
        Vec::<String>::new(),
        "the working tree isn't a commit"
    );
    assert_eq!(find(" \n"), Vec::<String>::new());
}

#[test]
fn a_search_ends_when_the_caller_has_enough_or_interrupts_it() {
    let scratch = Scratch::small_fixture();
    let ids = all(&scratch);
    let repo = scratch.open();
    let interrupt = AtomicBool::new(false);
    let mut hits = Vec::new();
    repo.search_commits(ids.iter(), "e", &interrupt, |at, _| {
        hits.push(at);
        if hits.len() == 3 {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(hits, [0, 1, 2]);

    interrupt.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_interrupted(repo.search_commits(ids.iter(), "e", &interrupt, |_, _| unreachable!()));
}
