//! The graph, the commits on its rows, one commit's details, and search.

mod common;

use std::path::Path;

use cairn_repo::{
    ChangeKind, CommitDetails, GraphOptions, History, Intent, LineStats, Oid, RefName, SearchQuery,
    SearchResults, Snapshot,
};
use common::{Harness, Seen, git, graph, ids, open, small_fixture_clone, write_commit_graph};

/// What git lists from these tips, in the graph's order.
fn rev_list(repo: &Path, tips: &[&str]) -> Vec<String> {
    let mut args = vec!["rev-list", "--topo-order", "--date-order"];
    args.extend(tips);
    git(repo, &args).lines().map(str::to_owned).collect()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn the_graph_holds_what_git_lists_below_the_working_tree_row_with_and_without_a_commit_graph() {
    for with_commit_graph in [false, true] {
        let (_dir, repo) = small_fixture_clone();
        if with_commit_graph {
            write_commit_graph(&repo);
        }
        let harness = Harness::start();
        harness.service.send(Intent::Open(repo.clone()));
        let history = graph(&mut Seen::default(), &harness, |_| true);

        let tips = ["--branches", "--remotes", "--tags", "HEAD"];
        assert_eq!(sorted(ids(&history)), sorted(rev_list(&repo, &tips)));
        assert_eq!(history.commit_graph, with_commit_graph);
        assert!(history.layout.id(0).as_str().bytes().all(|b| b == b'0'));
        // The working tree's line runs down column 0 to HEAD.
        let at_head = history.layout.row_of(&Oid::from_hex(head(&repo))).unwrap();
        assert_eq!(history.layout.rows(at_head..at_head + 1)[0].node, 0);
    }
}

#[test]
fn a_commit_made_in_a_terminal_shows_in_the_graph_and_a_staged_file_walks_nothing() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    let mut seen = Seen::default();
    harness.service.send(Intent::Open(repo.clone()));
    let before = graph(&mut seen, &harness, |_| true);

    std::fs::write(repo.join("new.txt"), "new\n").unwrap();
    git(&repo, &["add", "new.txt"]);
    seen.until(&harness, |seen| {
        seen.all.iter().any(|s| {
            matches!(s, Snapshot::Staged(staged)
                if staged.result.as_ref().is_ok_and(|files| files.len() == 1))
        })
    });
    let graphs = |seen: &Seen| {
        let graphs = seen.all.iter().filter_map(|s| match s {
            Snapshot::Graph(graph) => Some(graph.generation),
            _ => None,
        });
        graphs.max().unwrap().get()
    };
    let staged = graphs(&seen);
    git(&repo, &["commit", "--quiet", "-m", "new"]);
    let made = Oid::from_hex(head(&repo));
    let after = graph(&mut seen, &harness, |h| h.layout.row_of(&made).is_some());

    assert_eq!(after.layout.row_of(&made), Some(1));
    assert_eq!(after.layout.len(), before.layout.len() + 1);
    // The commit is the marker: had staging walked, its generation would lie between.
    // Seen red: with the check of the tips in `refs_read` gone, more than one walk follows.
    assert_eq!(graphs(&seen), staged + 1);
}

#[test]
fn the_graph_shows_the_refs_its_options_name() {
    let (_dir, repo) = small_fixture_clone();
    git(&repo, &["switch", "--quiet", "-c", "side"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "side"]);
    let side = Oid::from_hex(head(&repo));
    git(&repo, &["switch", "--quiet", "-"]);
    std::fs::write(repo.join("README.md"), "stashed\n").unwrap();
    git(&repo, &["stash", "--quiet"]);
    let stash = Oid::from_hex(git(&repo, &["rev-parse", "stash@{0}"]).trim());
    let harness = Harness::start();
    let mut seen = Seen::default();
    harness.service.send(Intent::Open(repo.clone()));

    let all = graph(&mut seen, &harness, |_| true);
    assert!(all.layout.row_of(&side).is_some() && all.layout.row_of(&stash).is_some());
    // The commit git keeps the stashed index in is not one the user made.
    let index = Oid::from_hex(git(&repo, &["rev-parse", "stash@{0}^2"]).trim());
    assert_eq!(all.layout.row_of(&index), None);

    let options = GraphOptions {
        stashes: false,
        only: vec![RefName::new("refs/heads/side")],
        ..GraphOptions::default()
    };
    harness.service.send(Intent::ShowGraph(options.clone()));
    let only = graph(&mut seen, &harness, |h| h.options == options);
    let expected = rev_list(&repo, &["side", "HEAD"]);
    assert_eq!(sorted(ids(&only)), sorted(expected));
}

#[test]
fn a_repository_without_commits_has_a_graph_of_the_working_tree_alone() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "--quiet"]);
    let harness = Harness::start();
    harness.service.send(Intent::Open(dir.path().to_path_buf()));
    let history = graph(&mut Seen::default(), &harness, |_| true);
    assert_eq!(history.layout.len(), 1);
}

#[test]
fn grafts_which_gix_cant_follow_are_walked_by_git() {
    let (_dir, repo) = small_fixture_clone();
    let (tip, base) = (head(&repo), git(&repo, &["rev-parse", "HEAD~20"]));
    std::fs::write(
        repo.join(".git/info/grafts"),
        format!("{tip} {}\n", base.trim()),
    )
    .unwrap();
    let harness = Harness::start();
    harness.service.send(Intent::Open(repo.clone()));
    let history = graph(&mut Seen::default(), &harness, |_| true);
    let tips = ["--branches", "--remotes", "--tags", "HEAD"];
    assert_eq!(sorted(ids(&history)), sorted(rev_list(&repo, &tips)));
}

#[test]
fn the_rows_asked_for_say_what_git_log_says() {
    let (_dir, repo) = small_fixture_clone();
    let harness = Harness::start();
    open(&harness, &repo);
    let asked: Vec<Oid> = rev_list(&repo, &["-40", "HEAD"])
        .into_iter()
        .map(Oid::from_hex)
        .collect();
    let mut with_working_tree = vec![Oid::from_hex("0".repeat(40))];
    with_working_tree.extend(asked.iter().cloned());
    harness.service.send(Intent::ShowCommits(with_working_tree));

    let mut found = Vec::new();
    harness.drain_until(|s| match s {
        Snapshot::Commits(commits) => {
            found = commits.result.clone().expect("commits are read");
            true
        }
        _ => false,
    });
    let format = "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%ct%x1f%s";
    let expected = git(
        &repo,
        &["log", "-40", "--topo-order", "--date-order", format],
    );
    let said: Vec<String> = found
        .iter()
        .map(|c| {
            let parents: Vec<&str> = c.parents.iter().map(Oid::as_str).collect();
            [
                c.id.as_str(),
                &parents.join(" "),
                &c.author.name,
                &c.author.email,
                &c.author.time.to_string(),
                &c.committer.time.to_string(),
                &c.subject,
            ]
            .join("\u{1f}")
        })
        .collect();
    assert_eq!(said, expected.lines().collect::<Vec<_>>());
}

fn details(harness: &Harness, id: &str) -> CommitDetails {
    harness.service.send(Intent::ShowCommit(Oid::from_hex(id)));
    let mut found = None;
    harness.drain_until(|s| {
        if let Snapshot::Commit(commit) = s {
            found = Some(commit.result.clone());
        }
        found.is_some()
    });
    found.unwrap().expect("the commit is read")
}

#[test]
fn a_commits_details_hold_its_message_and_files_with_renames_binaries_and_odd_names() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "--quiet"]);
    let body = (0..20).map(|n| format!("line {n}\n")).collect::<String>();
    std::fs::write(repo.join("old name.txt"), &body).unwrap();
    std::fs::write(repo.join("gone.txt"), "gone\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "--quiet", "-m", "root"]);
    let root = head(repo);
    git(repo, &["mv", "old name.txt", "näw name.txt"]);
    std::fs::write(repo.join("näw name.txt"), body + "one more\n").unwrap();
    std::fs::write(repo.join("image.bin"), [0u8, 1, 2, 0]).unwrap();
    std::fs::remove_file(repo.join("gone.txt")).unwrap();
    git(repo, &["add", "-A"]);
    git(
        repo,
        &["commit", "--quiet", "-m", "subject\n\nbody one\n\nbody two"],
    );
    let harness = Harness::start();
    open(&harness, repo);

    let commit = details(&harness, &head(repo));
    assert_eq!(commit.message, "subject\n\nbody one\n\nbody two");
    assert_eq!(commit.summary.subject, "subject");
    let files: Vec<(String, char, Option<LineStats>)> = commit
        .files
        .iter()
        .map(|f| (f.change.path.to_string(), f.change.kind.letter(), f.lines))
        .collect();
    let counted = |added, removed| Some(LineStats { added, removed });
    assert_eq!(
        files,
        [
            ("gone.txt".to_owned(), 'D', counted(0, 1)),
            ("image.bin".to_owned(), 'A', None),
            ("näw name.txt".to_owned(), 'R', counted(1, 0)),
        ]
    );
    assert!(matches!(&commit.files[2].change.kind,
        ChangeKind::Renamed { from, .. } if from.to_string() == "old name.txt"));

    // A root commit is compared with nothing.
    let first = details(&harness, &root);
    assert!(
        first
            .files
            .iter()
            .all(|f| f.change.kind == ChangeKind::Added)
    );
    assert_eq!(first.files.len(), 2);
}

#[test]
fn a_merges_files_are_those_that_differ_from_its_first_parent() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "--quiet", "--initial-branch=main"]);
    let commit = |file: &str| {
        std::fs::write(repo.join(file), file).unwrap();
        git(repo, &["add", file]);
        git(repo, &["commit", "--quiet", "-m", file]);
    };
    commit("base");
    git(repo, &["switch", "--quiet", "-c", "side"]);
    commit("theirs");
    git(repo, &["switch", "--quiet", "main"]);
    commit("ours");
    git(repo, &["merge", "--quiet", "--no-edit", "side"]);
    let harness = Harness::start();
    open(&harness, repo);
    let merge = details(&harness, &head(repo));
    let files: Vec<String> = merge
        .files
        .iter()
        .map(|f| f.change.path.to_string())
        .collect();
    assert_eq!(files, ["theirs"]);
    assert_eq!(merge.summary.parents.len(), 2);
}

#[test]
fn a_search_finds_what_a_message_an_author_and_an_id_hold_in_the_graphs_order() {
    let (_dir, repo) = small_fixture_clone();
    git(
        &repo,
        &["commit", "--quiet", "--allow-empty", "-m", "Needle one"],
    );
    git(
        &repo,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "hay\n\nwith a neeDLE in it",
        ],
    );
    let tip = head(&repo);
    let harness = Harness::start();
    let mut seen = Seen::default();
    // Asked before the graph exists: the search waits for it.
    harness.service.send(Intent::Open(repo.clone()));
    let mut search = |text: &str| -> SearchResults {
        let query = SearchQuery {
            text: text.to_owned(),
        };
        harness.service.send(Intent::Search(Some(query.clone())));
        let find = |seen: &Seen| {
            seen.all.iter().rev().find_map(|s| match s {
                Snapshot::Search(search) => {
                    let results = search.result.as_ref().expect("the search succeeds");
                    (results.complete && results.query == query).then(|| results.clone())
                }
                _ => None,
            })
        };
        seen.until(&harness, |seen| find(seen).is_some());
        find(&seen).unwrap()
    };
    let hits = |results: SearchResults| -> Vec<String> {
        results.hits.iter().map(ToString::to_string).collect()
    };
    let parent = git(&repo, &["rev-parse", "HEAD~1"]).trim().to_owned();
    assert_eq!(hits(search("needle")), [tip.clone(), parent]);
    assert_eq!(hits(search(&tip[..12])), [tip]);
    assert_eq!(hits(search("no commit says this")), Vec::<String>::new());
    assert_eq!(
        hits(search("Cairn Test <test@cairn.invalid>")).len(),
        2,
        "the author the tests commit as"
    );
}

/// Every row as it is drawn: the commit, its column and its lines.
fn picture(history: &History) -> Vec<String> {
    let rows = history.layout.rows(0..history.layout.len());
    let ids = (0..).map(|row| history.layout.id(row));
    ids.zip(rows)
        .map(|(id, row)| format!("{id} {row:?}"))
        .collect()
}

/// After a change only the new commits are read. Whatever the change, the graph has to be the one
/// that opening the repository now would show.
#[test]
fn a_graph_brought_up_to_date_is_the_one_a_fresh_open_shows() {
    use common::trace;
    trace::install();
    let (_dir, repo) = small_fixture_clone();
    let start = git(&repo, &["symbolic-ref", "--short", "HEAD"])
        .trim()
        .to_owned();
    let start = start.as_str();
    // A tag of a tree names no commit, and is there throughout.
    git(&repo, &["tag", "a-tree", "HEAD^{tree}"]);
    let harness = Harness::start();
    let mut seen = Seen::default();
    harness.service.send(Intent::Open(repo.clone()));
    graph(&mut seen, &harness, |_| true);

    let empty = |message: &str| {
        git(
            &repo,
            &["commit", "--quiet", "--allow-empty", "-m", message],
        );
    };
    let run = |args: &[&str]| {
        git(&repo, args);
    };
    let old = "2001-01-01T00:00:00";
    type Change<'a> = (&'a str, Box<dyn Fn() + 'a>);
    let changes: Vec<Change> = vec![
        ("a commit", Box::new(|| empty("one"))),
        ("two at once", Box::new(|| (empty("two"), empty("three")).0)),
        (
            "an amend",
            Box::new(|| run(&["commit", "--quiet", "--amend", "--allow-empty", "-m", "3"])),
        ),
        (
            "a branch elsewhere",
            Box::new(|| {
                run(&["switch", "--quiet", "-c", "side", "HEAD~5"]);
                empty("side");
            }),
        ),
        (
            "a merge",
            Box::new(|| run(&["merge", "--quiet", "--no-edit", start])),
        ),
        (
            "a deleted branch whose commits go",
            Box::new(|| {
                run(&["switch", "--quiet", start]);
                run(&["branch", "--quiet", "-D", "side"]);
            }),
        ),
        (
            "a reset",
            Box::new(|| run(&["reset", "--quiet", "--hard", "HEAD~2"])),
        ),
        (
            "a tag on a commit nothing else has",
            Box::new(|| {
                run(&["switch", "--quiet", "--detach"]);
                empty("tagged");
                run(&["tag", "-a", "-m", "annotated", "kept"]);
                run(&["switch", "--quiet", start]);
            }),
        ),
        (
            "a stash with untracked files",
            Box::new(|| {
                std::fs::write(repo.join("README.md"), "stashed\n").unwrap();
                std::fs::write(repo.join("untracked"), "stashed\n").unwrap();
                run(&["stash", "--quiet", "-u"]);
            }),
        ),
        (
            "a dropped stash",
            Box::new(|| run(&["stash", "drop", "--quiet"])),
        ),
        (
            "a commit from long ago",
            Box::new(|| {
                let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
                let scratch = tempfile::tempdir().unwrap();
                let parent = head(&repo);
                let made = common::write_commit(
                    &repo,
                    scratch.path(),
                    tree.trim(),
                    &[&parent],
                    978_307_200,
                    old,
                );
                run(&["update-ref", "refs/heads/old", &made]);
            }),
        ),
        (
            "another root",
            Box::new(|| {
                run(&["switch", "--quiet", "--orphan", "root"]);
                empty("root");
            }),
        ),
        (
            "a renamed branch",
            Box::new(|| run(&["branch", "-m", "root", "renamed"])),
        ),
    ];
    let mut reused = 0;
    for (what, change) in changes {
        change();
        // The marker: a ref of its own that nothing else moves.
        let mark = format!("refs/heads/mark-{}", what.replace(' ', "-"));
        git(&repo, &["update-ref", &mark, "HEAD"]);
        seen.until(&harness, |seen| {
            seen.all.iter().rev().any(|s| {
                matches!(s, Snapshot::Refs(refs) if refs.result.as_ref()
                    .is_ok_and(|refs| refs.local.iter().any(|b| b.name.as_str() == mark)))
            })
        });
        let fresh = Harness::start();
        fresh.service.send(Intent::Open(repo.clone()));
        let fresh = picture(&graph(&mut Seen::default(), &fresh, |_| true));
        // Seen red: without the check that nothing went, after the dropped stash, and with commits as old
        // as the first row put above it, after the branch elsewhere.
        let same = |seen: &Seen| {
            seen.all.iter().rev().any(|s| {
                matches!(s, Snapshot::Graph(graph) if graph.result.as_ref()
                    .is_ok_and(|history| history.complete && picture(history) == fresh))
            })
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !same(&seen) {
            assert!(std::time::Instant::now() < deadline, "after {what}");
            seen.drain_now(&harness);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        seen.all.clear();
        // The next commit is a second newer, so that it is added to the graph that is there.
        std::thread::sleep(std::time::Duration::from_millis(1_000));
        reused += 1;
    }
    assert_eq!(reused, 13);
}
