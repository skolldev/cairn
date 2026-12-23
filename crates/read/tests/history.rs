//! The history the graph shows: which commits, in which order, with which parents. git's own
//! `rev-list` is the oracle, with a commit-graph and without one.

mod common;

use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

use cairn_read::{RefName, WalkOptions};
use common::{Row, Scratch, assert_interrupted, collect};

/// What git calls everything `WalkOptions::default` starts from, stashes aside.
const EVERYTHING: [&str; 4] = ["--branches", "--remotes", "--tags", "HEAD"];

fn only(names: &[&str]) -> WalkOptions {
    WalkOptions {
        only: Some(names.iter().map(|name| RefName::new(*name)).collect()),
        ..WalkOptions::default()
    }
}

fn ids(rows: &[Row]) -> Vec<&str> {
    rows.iter()
        .map(|row| row.split(' ').next().unwrap())
        .collect()
}

/// Checks the walk against git with no commit-graph, and with one of what is reachable now.
#[track_caller]
fn assert_walks_as_git(scratch: &Scratch, options: &WalkOptions, tips: &[&str]) {
    let expected = scratch.rev_list(tips);
    scratch.remove_commit_graph();
    assert_eq!(scratch.walk(options), expected, "without a commit-graph");
    scratch.write_commit_graph();
    assert_eq!(scratch.walk(options), expected, "with a commit-graph");
}

#[test]
fn ripgreps_history_comes_as_git_lists_it_and_its_first_page_first() {
    let scratch = Scratch::small_fixture();
    assert_walks_as_git(&scratch, &WalkOptions::default(), &EVERYTHING);
    assert_walks_as_git(&scratch, &WalkOptions::head(), &["HEAD"]);

    let whole = scratch.rev_list(&EVERYTHING);
    assert!(whole.len() > 2300, "the fixture has its history");
    let page = scratch.first_page(&WalkOptions::default(), 500);
    assert_eq!(page, whole[..500], "with a commit-graph");
    scratch.remove_commit_graph();
    let page = scratch.first_page(&WalkOptions::default(), 500);
    assert_eq!(page, whole[..500], "without a commit-graph");
    let page = scratch.first_page(&WalkOptions::default(), usize::MAX);
    assert_eq!(page, whole, "a page longer than the history");
}

/// Histories made to be awkward: a handful of dates for hundreds of commits, so that nearly
/// every choice is a tie, children dated long before their parents, merges of up to five and
/// several roots.
#[test]
fn commits_of_one_date_and_commits_from_wrong_clocks_come_in_gits_order() {
    for seed in 0..6 {
        let scratch = Scratch::new();
        let mut state = seed + 1;
        let mut random = move |limit: u64| {
            state = u64::wrapping_mul(state, 6_364_136_223_846_793_005).wrapping_add(1);
            (state >> 33) % limit
        };
        let mut import = String::new();
        for commit in 1..=400_u64 {
            // Every seed's dates are spread differently, from all the same to all over.
            let date = 1_000_000 + commit / 10 + random(1 + seed * 8);
            write!(
                import,
                "commit refs/heads/b{}\nmark :{commit}\n\
                 committer C <c@cairn.invalid> {date} +0000\ndata 1\nx\n",
                random(12)
            )
            .unwrap();
            let mut parents: Vec<u64> = Vec::new();
            for _ in 0..[1, 1, 1, 2, 2, 5][random(6) as usize] {
                let parent = commit.saturating_sub(1 + random(15));
                if parent > 0 && !parents.contains(&parent) {
                    parents.push(parent);
                }
            }
            for (at, parent) in parents.iter().enumerate() {
                let link = if at == 0 { "from" } else { "merge" };
                writeln!(import, "{link} :{parent}").unwrap();
            }
        }
        scratch.git_stdin(&["fast-import", "--quiet", "--force"], import);
        scratch.git(&["symbolic-ref", "HEAD", "refs/heads/b0"]);

        // Seen red: commits of one date in the order of their positions.
        assert_walks_as_git(&scratch, &WalkOptions::default(), &EVERYTHING);

        // A page may differ from git's order here, but never puts a parent above its child.
        let page = scratch.first_page(&WalkOptions::default(), 50);
        assert_eq!(page.len(), 50);
        for (at, row) in page.iter().enumerate() {
            let id = ids(std::slice::from_ref(row))[0];
            assert!(!page[at + 1..].iter().any(|below| below.contains(id)));
        }
    }
}

#[test]
fn commits_newer_than_the_commit_graph_are_walked_with_the_rest() {
    let scratch = Scratch::small_fixture();
    scratch.write_commit_graph();
    let old = scratch.git(&["rev-parse", "HEAD~40"]);
    let head = scratch.git(&["rev-parse", "HEAD"]);
    let side = scratch.commit("side", 2_000_000_000, &[old.trim()]);
    let merge = scratch.commit("merge", 2_000_000_001, &[head.trim(), &side]);
    scratch.git(&["update-ref", "refs/heads/new", &merge]);

    let walked = scratch.walk(&WalkOptions::default());

    // Seen red: positions of commits outside the graph that start at 0.
    assert_eq!(ids(&walked)[..2], [&merge, &side]);
    assert_eq!(walked, scratch.rev_list(&EVERYTHING));
}

/// One commit under each kind of ref, each only reachable through it.
fn one_commit_a_ref() -> (Scratch, impl Fn(&str) -> String) {
    let scratch = Scratch::new();
    let root = scratch.commit("root", 1000, &[]);
    let names = [
        "refs/heads/main",
        "refs/heads/topic",
        "refs/remotes/origin/main",
        "refs/tags/light",
        "refs/tags/annotated",
        "refs/pull/1/head",
        "refs/notes/commits",
    ];
    let mut commits = Vec::new();
    for (name, date) in names.into_iter().zip(1001..) {
        let id = scratch.commit(name, date, &[&root]);
        if name.ends_with("annotated") {
            scratch.git(&["tag", "-a", "-m", "message", "annotated", &id]);
        } else {
            scratch.git(&["update-ref", name, &id]);
        }
        commits.push((name, id));
    }
    let commit_of = move |name: &str| {
        let found = commits.iter().find(|(of, _)| *of == name);
        found.expect("one of the names").1.clone()
    };
    (scratch, commit_of)
}

#[test]
fn the_options_choose_which_refs_the_walk_starts_from() {
    let (scratch, commit_of) = one_commit_a_ref();
    assert_walks_as_git(&scratch, &WalkOptions::default(), &EVERYTHING);
    for (include_remotes, include_tags) in [(false, false), (true, false), (false, true)] {
        let options = WalkOptions {
            include_remotes,
            include_tags,
            ..WalkOptions::default()
        };
        let mut tips = vec!["--branches", "HEAD"];
        tips.extend(include_remotes.then_some("--remotes"));
        tips.extend(include_tags.then_some("--tags"));
        // Seen red: tags walked whatever the option says.
        assert_walks_as_git(&scratch, &options, &tips);
    }

    let walked = scratch.walk(&WalkOptions::default());
    for hidden in ["refs/pull/1/head", "refs/notes/commits"] {
        assert!(
            !ids(&walked).contains(&commit_of(hidden).as_str()),
            "{hidden}"
        );
    }
}

#[test]
fn only_the_named_refs_and_head_are_walked_when_there_are_names() {
    let (scratch, _) = one_commit_a_ref();
    let names = ["refs/heads/topic", "refs/tags/annotated"];
    // Seen red: HEAD left out, as in `a_detached_head_is_walked_and_an_unborn_one_isnt`.
    assert_walks_as_git(&scratch, &only(&names), &[&names[..], &["HEAD"]].concat());
    // One was deleted since, and one was never a ref's name.
    let gone = only(&["refs/heads/gone", "not a..name", "refs/heads/topic"]);
    assert_walks_as_git(&scratch, &gone, &["refs/heads/topic", "HEAD"]);
    assert_walks_as_git(&scratch, &WalkOptions::head(), &["HEAD"]);
}

#[test]
fn refs_that_lead_to_no_commit_are_passed_over() {
    let (scratch, _) = one_commit_a_ref();
    let expected = scratch.rev_list(&EVERYTHING);
    // A pruned default branch, as a fetch leaves it, a tag of a tree, a tag of a commit that is
    // gone, and a branch whose commit is.
    scratch.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/gone",
    ]);
    let tree = scratch.git_stdin(&["mktree"], "");
    scratch.git(&["update-ref", "refs/tags/tree", tree.trim()]);
    let gone = "1234567890123456789012345678901234567890";
    let tag =
        format!("object {gone}\ntype commit\ntag t\ntagger T <t@cairn.invalid> 1 +0000\n\nt\n");
    let tag = scratch.git_stdin(&["hash-object", "-t", "tag", "-w", "--stdin"], tag);
    std::fs::write(scratch.path.join(".git/refs/tags/broken"), tag).unwrap();
    std::fs::write(
        scratch.path.join(".git/refs/heads/broken"),
        format!("{gone}\n"),
    )
    .unwrap();

    // Seen red: every failure to peel a ref an error.
    assert_eq!(scratch.walk(&WalkOptions::default()), expected);
    assert_eq!(scratch.first_page(&WalkOptions::default(), 100), expected);
}

#[test]
fn a_detached_head_is_walked_and_an_unborn_one_isnt() {
    let (scratch, _) = one_commit_a_ref();
    let detached = scratch.commit("detached", 5000, &[]);
    scratch.git(&["update-ref", "--no-deref", "HEAD", &detached]);
    assert_eq!(scratch.walk(&WalkOptions::head()), [detached.as_str()]);

    scratch.git(&["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    assert_eq!(scratch.walk(&WalkOptions::head()), Vec::<Row>::new());
    let branches = scratch.rev_list(&EVERYTHING[..3]);
    assert_eq!(scratch.walk(&WalkOptions::default()), branches);

    let empty = Scratch::new();
    assert_eq!(empty.walk(&WalkOptions::default()), Vec::<Row>::new());
    assert_eq!(
        empty.first_page(&WalkOptions::default(), 10),
        Vec::<Row>::new()
    );
}

#[test]
fn a_stash_is_one_commit_on_top_of_the_one_it_was_made_on() {
    let scratch = Scratch::new();
    let write = |name: &str, text: &str| std::fs::write(scratch.path.join(name), text).unwrap();
    write("tracked", "one\n");
    scratch.git(&["add", "."]);
    scratch.git(&["commit", "--quiet", "-m", "base"]);
    write("tracked", "two\n");
    scratch.git(&["stash", "push", "--quiet"]);
    write("tracked", "three\n");
    write("untracked", "new\n");
    scratch.git(&[
        "stash",
        "push",
        "--quiet",
        "-u",
        "-m",
        "with a message of its own",
    ]);
    let base = scratch.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let stashes = scratch.git(&["log", "-g", "--format=%H %P", "refs/stash"]);
    let stashes: Vec<Vec<&str>> = stashes
        .lines()
        .map(|line| line.split(' ').collect())
        .collect();
    assert_eq!(
        [stashes[0].len(), stashes[1].len()],
        [4, 3],
        "with untracked files, and without"
    );

    for graph in [false, true] {
        if graph {
            scratch.write_commit_graph();
        }
        let mut walked = scratch.walk(&WalkOptions::default());
        assert_eq!(walked.pop(), Some(base.clone()));
        // Both can be from the same second, so their order is anyone's.
        walked.sort();
        let mut expected = [&stashes[0], &stashes[1]].map(|stash| format!("{} {base}", stash[0]));
        expected.sort();
        // Seen red: without `is_stash`, the helper commits come too.
        assert_eq!(walked, expected);
        let without = WalkOptions {
            include_stashes: false,
            ..WalkOptions::default()
        };
        assert_eq!(scratch.walk(&without), [base.as_str()]);
    }
}

#[test]
fn a_merge_kept_as_a_stash_keeps_the_history_it_merged() {
    let scratch = Scratch::new();
    let base = scratch.commit("base", 1000, &[]);
    let merged = scratch.commit("merged", 1001, &[&base]);
    let merge = scratch.commit("merge", 1002, &[&base, &merged]);
    scratch.git(&["update-ref", "refs/heads/main", &base]);
    scratch.git(&["stash", "store", "-m", "a merge", &merge]);

    // Seen red: `is_stash` going by the parents alone.
    assert_eq!(
        ids(&scratch.walk(&WalkOptions::default())),
        [&merge, &merged, &base]
    );
}

#[test]
fn a_shallow_clone_ends_where_git_ends_it() {
    let origin = Scratch::new();
    let mut tip = origin.commit("0", 1000, &[]);
    for date in 1001..1010 {
        tip = origin.commit("next", date, &[&tip]);
    }
    origin.git(&["update-ref", "refs/heads/main", &tip]);
    let clone = Scratch::new();
    let url = format!(
        "file://{}",
        origin.path.to_str().unwrap().replace('\\', "/")
    );
    clone.git(&[
        "fetch",
        "--quiet",
        "--depth=3",
        &url,
        "main:refs/heads/copy",
    ]);

    let walked = clone.walk(&WalkOptions::default());

    // Seen red: reading the last one's parents.
    assert_eq!(walked, clone.rev_list(&["--branches"]));
    assert_eq!(walked.len(), 3);
    // The last one's parent isn't there, and isn't named.
    assert!(!walked[2].contains(' '), "{walked:?}");
    assert_eq!(clone.first_page(&WalkOptions::default(), 10), walked);
}

#[test]
fn a_replaced_commit_has_the_parents_of_what_replaces_it() {
    let scratch = Scratch::new();
    let root = scratch.commit("root", 1000, &[]);
    let middle = scratch.commit("middle", 1001, &[&root]);
    let tip = scratch.commit("tip", 1002, &[&middle]);
    let shortcut = scratch.commit("tip", 1002, &[&root]);
    scratch.git(&["update-ref", "refs/heads/main", &tip]);
    scratch.write_commit_graph();
    scratch.git(&["replace", &tip, &shortcut]);
    // Seen red: `commit_graph()` in place of `commit_graph_if_enabled()`.

    assert_eq!(
        scratch.walk(&WalkOptions::default()),
        scratch.rev_list(&EVERYTHING)
    );
    assert_eq!(scratch.walk(&WalkOptions::default()).len(), 2);
}

#[test]
fn a_commit_graph_nobody_can_read_is_done_without() {
    let (scratch, _) = one_commit_a_ref();
    let info = scratch.path.join(".git/objects/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("commit-graph"), "this is not a commit-graph").unwrap();
    // Seen red: an error for a commit-graph that doesn't open.
    assert!(scratch.open().has_commit_graph().is_err());
    assert_eq!(
        scratch.walk(&WalkOptions::default()),
        scratch.rev_list(&EVERYTHING)
    );
}

/// gix doesn't know them, so its history would be wrong. The Repo service asks git instead.
/// Seen red: without the check for the file.
#[test]
fn grafts_are_refused() {
    let (scratch, _) = one_commit_a_ref();
    let info = scratch.path.join(".git/info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("grafts"), "").unwrap();
    let options = WalkOptions::default();
    let never = AtomicBool::new(false);
    let walked = scratch
        .open()
        .walk_commits(&options, &never, collect(&mut Vec::new(), 1));
    assert!(walked.unwrap_err().message().contains("grafts"));
}

#[test]
fn a_walk_ends_when_the_caller_has_enough_or_interrupts_it() {
    let scratch = Scratch::small_fixture();
    let options = WalkOptions::default();
    for graph in [false, true] {
        if graph {
            scratch.write_commit_graph();
        }
        let repo = scratch.open();
        let interrupt = AtomicBool::new(false);
        let mut rows = Vec::new();
        repo.walk_commits(&options, &interrupt, collect(&mut rows, 7))
            .unwrap();
        assert_eq!(rows.len(), 7);

        let mut given = 0;
        assert_interrupted(repo.walk_commits(&options, &interrupt, |_, _| {
            given += 1;
            interrupt.store(given == 9, std::sync::atomic::Ordering::Relaxed);
            std::ops::ControlFlow::Continue(())
        }));
        assert_eq!(given, 9, "nothing more once it was interrupted");
        assert_interrupted(repo.walk_commits(&options, &interrupt, |_, _| unreachable!()));
        assert_interrupted(repo.first_page(&options, 10, &interrupt, |_, _| unreachable!()));
    }
}
