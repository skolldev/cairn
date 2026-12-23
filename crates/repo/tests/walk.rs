//! The order of the graph's history, and the refs it starts from, in repositories where gix and
//! git could tell them apart: the walk goes through gix, and through `git rev-list` where gix
//! can't follow (`docs/gix-notes.md`). git is the oracle for both.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{GraphOptions, Intent, RefName};
use common::{
    Harness, Seen, commit_graph_exists, git, graph, ids, rev_list_order, small_fixture_clone,
    write_commit, write_commit_graph,
};

/// Opens `repo` and returns the commits its graph shows.
fn walk(repo: &Path) -> Vec<String> {
    let harness = Harness::start();
    harness.service.send(Intent::Open(repo.to_path_buf()));
    ids(&graph(&mut Seen::default(), &harness, |_| true))
}

/// A repository with one empty-tree commit object per call to [`History::commit`], each with
/// exactly the commit date asked for, and nothing else: no refs until a test adds them.
struct History {
    dir: tempfile::TempDir,
    repo: PathBuf,
    tree: String,
}

impl History {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("history");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "--quiet"]);
        let tree = git(&repo, &["mktree"]).trim().to_owned();
        Self { dir, repo, tree }
    }

    fn commit(&self, message: &str, date: u32, parents: &[&str]) -> String {
        write_commit(
            &self.repo,
            self.dir.path(),
            &self.tree,
            parents,
            date,
            message,
        )
    }

    /// Makes `tip` the commit of the branch `main`, and `main` HEAD's branch.
    fn check_out(&self, tip: &str) {
        self.git(&["update-ref", "refs/heads/main", tip]);
        self.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.repo, args)
    }
}

/// The walk of `history` by gix without a commit-graph, by gix with one, and by git: an empty
/// grafts file changes no history, and gix refuses one.
fn walk_every_way(history: &History) -> [Vec<String>; 3] {
    let repo = &history.repo;
    assert!(
        !commit_graph_exists(repo),
        "the fixture starts with no graph"
    );
    let without = walk(repo);
    write_commit_graph(repo);
    let with = walk(repo);
    std::fs::create_dir_all(repo.join(".git/info")).unwrap();
    std::fs::write(repo.join(".git/info/grafts"), "").unwrap();
    [without, with, walk(repo)]
}

/// `git log`'s manual draws this history to explain the orders, numbered by commit date:
///
/// ```text
/// ---1----2----4----7
///     \              \
///      3----5----6----8---
/// ```
///
/// Date order is 8 7 6 5 4 3 2 1, where `--topo-order` alone gives 8 6 5 3 7 4 2 1. Commit 9
/// is 8's child but has the oldest date of all, and still comes first: no parent before its
/// children, whatever the clock says.
#[test]
fn parents_follow_their_children_and_commit_date_breaks_the_ties() {
    let history = History::new();
    let c1 = history.commit("1", 2000, &[]);
    let c2 = history.commit("2", 2001, &[&c1]);
    let c3 = history.commit("3", 2002, &[&c1]);
    let c4 = history.commit("4", 2003, &[&c2]);
    let c5 = history.commit("5", 2004, &[&c3]);
    let c6 = history.commit("6", 2005, &[&c5]);
    let c7 = history.commit("7", 2006, &[&c4]);
    let c8 = history.commit("8", 2007, &[&c6, &c7]);
    let c9 = history.commit("9", 1000, &[&c8]);
    history.check_out(&c9);
    let expected = [c9, c8, c7, c6, c5, c4, c3, c2, c1];

    // Seen red: `--topo-order` in place of `--date-order` in the rev-list. `cairn-read`'s own
    // tests hold gix to it on random histories.
    for walked in walk_every_way(&history) {
        assert_eq!(walked, expected);
    }
}

/// Every kind of start the graph has: a branch, a remote-tracking branch, a lightweight tag, an
/// annotated tag, a tag of a tag and a detached HEAD, each the only way to reach its commit. A
/// tag of a tree starts nothing, and neither do a ref outside the usual namespaces and another
/// worktree's HEAD, which Cairn shows nowhere. Every commit has its own date.
#[test]
fn the_graph_starts_from_every_ref_cairn_shows_and_head() {
    let history = History::new();
    let root = history.commit("root", 3000, &[]);
    let tip = |name: &str, date: u32| history.commit(name, date, &[&root]);
    let branch = tip("branch", 3001);
    let remote = tip("remote", 3002);
    let light = tip("lightweight tag", 3003);
    let annotated = tip("annotated tag", 3004);
    let nested = tip("tag of a tag", 3005);
    let custom = tip("custom ref", 3006);
    let linked = tip("linked worktree's HEAD", 3007);
    let head = tip("detached HEAD", 3008);
    for (name, id) in [
        ("refs/heads/branch", &branch),
        ("refs/remotes/origin/branch", &remote),
        ("refs/tags/light", &light),
        ("refs/custom/ref", &custom),
    ] {
        history.git(&["update-ref", name, id]);
    }
    let tagger = ["-c", "user.name=Cairn", "-c", "user.email=t@cairn.invalid"];
    let tag = |name: &str, target: &str| {
        let args = [&tagger[..], &["tag", "-a", "-m", name, name, target]].concat();
        history.git(&args);
    };
    tag("annotated", &annotated);
    tag("inner", &nested);
    tag("outer", "inner");
    history.git(&["update-ref", "-d", "refs/tags/inner"]);
    history.git(&["update-ref", "refs/tags/a-tree", &history.tree]);
    let worktree = history.dir.path().join("linked");
    history.git(&[
        "worktree",
        "add",
        "--quiet",
        "--detach",
        worktree.to_str().unwrap(),
        &linked,
    ]);
    history.git(&["update-ref", "--no-deref", "HEAD", &head]);

    let expected = [head, nested, annotated, light, remote, branch, root];
    assert_eq!(rev_list_order(&history.repo), expected, "git agrees");
    // Seen red: dropping `--tags` from the rev-list.
    for walked in walk_every_way(&history) {
        assert_eq!(walked, expected);
    }
}

#[test]
fn a_commit_graph_missing_the_newest_commits_hides_none_of_them() {
    let (_dir, repo) = small_fixture_clone();
    write_commit_graph(&repo);
    let message = "after the graph";
    git(
        &repo,
        &["commit", "--quiet", "--allow-empty", "-m", message],
    );
    let newest = git(&repo, &["rev-parse", "HEAD"]);

    let walked = walk(&repo);

    assert_eq!(walked.first().map(String::as_str), Some(newest.trim()));
    assert_eq!(walked, rev_list_order(&repo));
}

/// Three commits and a commit-graph of them, then `setup`, which makes git ignore the graph:
/// what it says isn't the history git shows. `setup` gets the tip and an unrelated commit.
fn assert_a_graph_git_ignores_is_ignored(setup: impl FnOnce(&History, &str, &str)) {
    let history = History::new();
    let root = history.commit("root", 4000, &[]);
    let middle = history.commit("middle", 4001, &[&root]);
    let tip = history.commit("tip", 4002, &[&middle]);
    let other = history.commit("other", 4003, &[]);
    history.check_out(&tip);
    write_commit_graph(&history.repo);
    setup(&history, &tip, &other);

    let harness = Harness::start();
    harness.service.send(Intent::Open(history.repo.clone()));
    let shown = graph(&mut Seen::default(), &harness, |_| true);

    // Seen red, for replace refs, grafts and the shallow boundary: `commit_graph()` in place of
    // `commit_graph_if_enabled()`, no check for grafts, and no shallow commits read.
    assert_eq!(ids(&shown), rev_list_order(&history.repo));
    assert!(!shown.commit_graph, "it speeds up nothing here");
}

#[test]
fn a_commit_graph_turned_off_by_config_is_ignored() {
    assert_a_graph_git_ignores_is_ignored(|history, _, _| {
        history.git(&["config", "core.commitGraph", "false"]);
    });
}

#[test]
fn a_commit_graph_alongside_a_replace_ref_is_ignored() {
    assert_a_graph_git_ignores_is_ignored(|history, tip, other| {
        history.git(&["replace", tip, other]);
    });
}

#[test]
fn a_commit_graph_alongside_grafts_is_ignored() {
    assert_a_graph_git_ignores_is_ignored(|history, tip, _| {
        let grafts = history.repo.join(".git/info/grafts");
        std::fs::create_dir_all(grafts.parent().unwrap()).unwrap();
        std::fs::write(grafts, format!("{tip}\n")).unwrap();
    });
}

#[test]
fn a_commit_graph_at_a_shallow_boundary_is_ignored() {
    assert_a_graph_git_ignores_is_ignored(|history, tip, _| {
        let parent = history.git(&["rev-parse", &format!("{tip}^")]);
        std::fs::write(history.repo.join(".git/shallow"), parent).unwrap();
    });
}

#[test]
fn a_commit_graph_nobody_can_read_is_done_without() {
    let (_dir, repo) = small_fixture_clone();
    git(&repo, &["commit-graph", "write", "--reachable"]);
    let chain = repo.join(".git/objects/info/commit-graph");
    let chained = repo.join(".git/objects/info/commit-graphs/commit-graph-chain");
    assert!(
        chain.exists() || chained.exists(),
        "the fixture has a graph"
    );
    // git warns and ignores it, and gix reports an error.
    let path = if chain.exists() { chain } else { chained };
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&path, permissions).unwrap();
    std::fs::write(&path, b"this is not a commit-graph").unwrap();

    // Seen red: an error for a commit-graph that doesn't open, and no second try through git.
    assert_eq!(walk(&repo), rev_list_order(&repo));
}

/// HEAD names a branch with no commits yet, while other refs have history.
#[test]
fn an_unborn_head_doesnt_stop_the_walk_of_the_refs() {
    let history = History::new();
    let tip = history.commit("tip", 5000, &[]);
    history.git(&["update-ref", "refs/heads/main", &tip]);
    history.git(&["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    // Seen red: `HEAD` named to a rev-list that ignores nothing missing.
    for walked in walk_every_way(&history) {
        assert_eq!(walked, [tip.as_str()]);
    }
}

/// Most reads of a partial clone go through git. The walk needs only commits, which it has.
#[test]
fn a_partial_clone_shows_its_history() {
    let history = History::new();
    let root = history.commit("root", 6000, &[]);
    let tip = history.commit("tip", 6001, &[&root]);
    history.check_out(&tip);
    history.git(&["config", "core.repositoryFormatVersion", "1"]);
    history.git(&["config", "extensions.partialClone", "origin"]);
    for walked in walk_every_way(&history) {
        assert_eq!(walked, [tip.as_str(), root.as_str()]);
    }
}

#[test]
fn a_graph_asked_for_with_no_repository_open_shows_in_the_next_one() {
    let history = History::new();
    let root = history.commit("root", 7000, &[]);
    let main = history.commit("main", 7001, &[&root]);
    let side = history.commit("side", 7002, &[&root]);
    history.check_out(&main);
    history.git(&["update-ref", "refs/heads/side", &side]);
    let harness = Harness::start();
    let only = GraphOptions {
        only: vec![RefName::new("refs/heads/main")],
        ..GraphOptions::default()
    };
    harness.service.send(Intent::ShowGraph(only.clone()));
    harness.service.send(Intent::Open(history.repo.clone()));

    let shown = graph(&mut Seen::default(), &harness, |_| true);

    // Seen red: an Open that forgets the options.
    assert_eq!(shown.options, only);
    assert_eq!(ids(&shown), [main, root]);
}
