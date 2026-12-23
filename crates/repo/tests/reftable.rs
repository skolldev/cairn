//! A repository that keeps its refs in a reftable (`extensions.refStorage`), which git 2.45 and
//! later make: what the terminal does there shows as it does in any other.

mod common;

use std::path::Path;

use cairn_repo::{Head, History, InProgress, LocalWrite, Oid, Snapshot};
use cairn_write::{Git, GitVersion};
use common::sandbox::{Sandbox, Session, local, on_branch};
use common::{assert_filesystem_events_available, git, git_output};

/// A repository with one commit whose refs are in a reftable, or `None` on a git without them.
fn sandbox() -> Option<Sandbox> {
    let sandbox = Sandbox::new();
    let version = Git::shared().unwrap().version();
    let has_reftables = GitVersion {
        major: 2,
        minor: 45,
        patch: 0,
    };
    if version < has_reftables {
        return None;
    }
    drop(sandbox);
    let sandbox = Sandbox::init(&["--ref-format=reftable"]);
    sandbox.commit("file.txt", "one\n", "one");
    assert!(sandbox.repo.join(".git/reftable/tables.list").exists());
    Some(sandbox)
}

/// Waits until the graph's newest rows, below the working tree's, are these commits.
fn graph_where(session: &mut Session, commits: &[&Oid]) {
    session.until("the graph's rows", |seen| {
        let history: &History = seen.all.iter().rev().find_map(|s| match s {
            Snapshot::Graph(graph) => graph.result.as_ref().ok(),
            _ => None,
        })?;
        let rows = &history.layout;
        let shown: Vec<Oid> = (1..rows.len()).map(|row| rows.id(row)).collect();
        (history.complete && shown.iter().eq(commits.iter().copied())).then_some(())
    });
}

fn at(refs: &cairn_repo::Refs, branch: &str, target: &Oid) -> bool {
    local(refs, branch).is_some_and(|b| &b.target == target)
}

/// Commits, branches, switches, stashes and stops in a merge from a terminal in `repo`, on
/// `branch`, and waits for each to show.
fn assert_the_terminal_is_followed(sandbox: &Sandbox, repo: &Path, branch: &str) {
    let first = sandbox.id("main");
    let run = |args: &[&str]| git(repo, args).trim().to_owned();
    let mut session = Session::open(repo);
    session.refs_where("the refs", |refs| {
        on_branch(refs, branch) && at(refs, branch, &first)
    });
    graph_where(&mut session, &[&first]);

    std::fs::write(repo.join("file.txt"), "two\n").unwrap();
    run(&["commit", "--quiet", "-am", "two"]);
    let two = Oid::from_hex(run(&["rev-parse", "HEAD"]));
    session.refs_where("the commit", |refs| at(refs, branch, &two));
    graph_where(&mut session, &[&two, &first]);

    run(&["branch", "topic", first.as_str()]);
    session.refs_where("the branch", |refs| at(refs, "topic", &first));
    run(&["switch", "--quiet", "topic"]);
    session.refs_where("the switch", |refs| on_branch(refs, "topic"));
    run(&["switch", "--quiet", "--detach"]);
    session.refs_where("no branch", |refs| {
        refs.head
            == Head::Detached {
                target: first.clone(),
            }
    });
    run(&["switch", "--quiet", "topic"]);

    std::fs::write(repo.join("file.txt"), "topic\n").unwrap();
    run(&["stash"]);
    session.refs_where("the stash", |refs| refs.stashes.len() == 1);
    run(&["stash", "drop"]);
    session.refs_where("no stash", |refs| refs.stashes.is_empty());

    std::fs::write(repo.join("file.txt"), "topic\n").unwrap();
    run(&["commit", "--quiet", "-am", "on topic"]);
    assert!(
        !git_output(repo, &["cherry-pick", two.as_str()])
            .status
            .success()
    );
    session.state_where("the pick", |state| {
        state.in_progress
            == Some(InProgress::CherryPick {
                commit: two.clone(),
            })
    });
    session.succeeds(LocalWrite::Abort);
    session.state_where("its end", |state| state.in_progress.is_none());
}

#[test]
fn what_the_terminal_does_shows() {
    let Some(sandbox) = sandbox() else { return };
    assert_filesystem_events_available(&sandbox.repo);
    assert_the_terminal_is_followed(&sandbox, &sandbox.repo, "main");
}

#[test]
fn a_linked_worktree_follows_its_own_head_and_the_shared_refs() {
    let Some(sandbox) = sandbox() else { return };
    let linked = sandbox.dir.path().join("linked");
    let path = linked.to_str().unwrap();
    sandbox.git(&["worktree", "add", "--quiet", "-b", "linked", path]);
    assert_filesystem_events_available(&linked);
    assert_the_terminal_is_followed(&sandbox, &linked, "linked");
}
