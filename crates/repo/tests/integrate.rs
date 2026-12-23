//! Merge, rebase, cherry-pick, revert, reset and the second half of a Pull as Local writes, and
//! going on from, skipping or aborting what git stopped in.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{
    ChangeKind, InProgress, LocalWrite, MergeMode, Oid, PullMode, RepoPath, ResetMode, Side,
    Snapshot,
};
use common::sandbox::{Sandbox, Session, identify, local, on_branch, paths};
use common::{git, git_output, git_read};

fn merge(what: &str, mode: MergeMode) -> LocalWrite {
    LocalWrite::Merge {
        what: what.to_owned(),
        mode,
    }
}

fn rebase(onto: &str) -> LocalWrite {
    LocalWrite::Rebase {
        onto: onto.to_owned(),
    }
}

fn go_on(message: Option<&str>) -> LocalWrite {
    LocalWrite::Continue {
        message: message.map(str::to_owned),
    }
}

/// Waits until State shows `operation` stopped, with the message git prepares just after.
fn stopped(session: &mut Session, operation: &InProgress) -> String {
    let state = session.state_where(&format!("{operation:?}"), |state| {
        state.in_progress.as_ref() == Some(operation) && state.prepared_message.is_some()
    });
    state.prepared_message.unwrap()
}

/// Resolves a conflict in `file.txt`, as a user would in an editor.
fn resolve(sandbox: &Sandbox, session: &mut Session) {
    sandbox.write("file.txt", "both\n");
    session.succeeds(LocalWrite::MarkResolved(paths(&["file.txt"])));
}

/// Waits until State shows nothing in progress and no message waiting, and checks on disk that
/// it is true.
fn over(sandbox: &Sandbox, session: &mut Session) {
    session.state_where("nothing in progress", |state| {
        state.in_progress.is_none() && state.prepared_message.is_none()
    });
    assert!(sandbox.is_clean(), "{}", sandbox.git(&["status"]));
}

fn authors(sandbox: &Sandbox) -> Vec<String> {
    let log = sandbox.git(&["log", "--format=%an", "--topo-order"]);
    log.lines().map(str::to_owned).collect()
}

#[test]
fn a_merge_that_conflicts_stops_and_goes_on_with_the_message_git_prepared() {
    let sandbox = Sandbox::diverged();
    let mut session = Session::open(&sandbox.repo);

    let error = session.fails(merge("topic", MergeMode::Default));
    assert!(error.contains("CONFLICT (content)"), "{error}");
    let prepared = stopped(&mut session, &InProgress::Merge);
    assert_eq!(prepared, "Merge branch 'topic'");
    session.until("the conflicted file", |seen| {
        seen.all
            .iter()
            .rev()
            .find_map(|s| match s {
                Snapshot::Unstaged(list) => list.result.as_ref().ok(),
                _ => None,
            })?
            .iter()
            .any(|c| c.kind == ChangeKind::Unmerged)
            .then_some(())
    });

    let error = session.fails(go_on(None));
    assert!(error.contains("unmerged files"), "{error}");
    let error = session.fails(LocalWrite::Skip);
    assert!(error.contains("one step"), "{error}");

    resolve(&sandbox, &mut session);
    session.succeeds(go_on(None));
    over(&sandbox, &mut session);
    assert_eq!(sandbox.message(), "Merge branch 'topic'");
    assert_eq!(sandbox.id("HEAD^2"), sandbox.id("topic"));
}

#[test]
fn a_merge_can_go_on_with_another_message_or_be_aborted() {
    let sandbox = Sandbox::diverged();
    let before = sandbox.id("HEAD");
    let mut session = Session::open(&sandbox.repo);

    session.fails(merge("topic", MergeMode::Default));
    session.succeeds(LocalWrite::Abort);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.id("HEAD"), before);

    session.fails(merge("topic", MergeMode::Default));
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(Some("Bring topic in\n\n#72 is why\n")));
    over(&sandbox, &mut session);
    assert_eq!(sandbox.message(), "Bring topic in\n\n#72 is why");
    assert_eq!(sandbox.id("HEAD^2"), sandbox.id("topic"));
}

// Seen red: without `commit.status=false`, `whitespace` commits git's help text for an editor. And
// on git 2.37, without `core.commentChar=#`, `auto` commits the list of conflicts.
#[test]
fn a_merge_goes_on_with_the_message_shown_whatever_the_cleanup() {
    for (key, value) in [
        ("commit.cleanup", "whitespace"),
        ("commit.cleanup", "verbatim"),
        ("commit.cleanup", "scissors"),
        ("core.commentChar", ";"),
        ("core.commentChar", "auto"),
    ] {
        let sandbox = Sandbox::diverged();
        sandbox.git(&["config", key, value]);
        let mut session = Session::open(&sandbox.repo);
        session.fails(merge("topic", MergeMode::Default));
        let shown = stopped(&mut session, &InProgress::Merge);
        resolve(&sandbox, &mut session);
        session.succeeds(go_on(None));
        assert_eq!(sandbox.message(), shown.trim_end(), "{value}");
    }
}

#[test]
fn each_merge_mode_does_what_it_says_whatever_the_config_says() {
    let sandbox = Sandbox::new();
    let one = sandbox.id("HEAD");
    sandbox.git(&["switch", "--quiet", "-c", "ahead"]);
    let ahead = sandbox.commit("new.txt", "new\n", "ahead");
    sandbox.git(&["switch", "--quiet", "main"]);
    let mut session = Session::open(&sandbox.repo);
    let back = || sandbox.git(&["reset", "--quiet", "--hard", one.as_str()]);

    session.succeeds(merge("ahead", MergeMode::Default));
    assert_eq!(sandbox.id("HEAD"), ahead);
    back();

    sandbox.git(&["config", "merge.ff", "only"]);
    // A full name, which git would put in the message as it is.
    session.succeeds(merge("refs/heads/ahead", MergeMode::NoFastForward));
    assert_eq!(sandbox.message(), "Merge branch 'ahead'");
    assert_eq!(sandbox.id("HEAD^2"), ahead);
    back();

    // Seen red: without `--ff` git says it can't combine a squash with `--no-ff`.
    sandbox.git(&["config", "merge.ff", "false"]);
    session.succeeds(merge("ahead", MergeMode::Squash));
    assert_eq!(sandbox.id("HEAD"), one);
    assert_eq!(sandbox.git(&["diff", "--cached", "--name-only"]), "new.txt");
    let state = session.state_where("the squashed message", |s| s.prepared_message.is_some());
    assert_eq!(state.in_progress, None);
    let message = state.prepared_message.unwrap();
    assert!(
        message.starts_with("Squashed commit of the following:"),
        "{message}"
    );
    back();

    session.succeeds(merge("ahead", MergeMode::FastForwardOnly));
    assert_eq!(sandbox.id("HEAD"), ahead);

    back();
    sandbox.commit("other.txt", "other\n", "main moves");
    let error = session.fails(merge("ahead", MergeMode::FastForwardOnly));
    assert!(error.contains("Not possible to fast-forward"), "{error}");
    let error = session.fails(merge("--abort", MergeMode::Default));
    assert!(error.contains("not something we can merge"), "{error}");
}

/// `topic` holds three commits, `first`, `middle` and `last`. `middle` is by Ada and conflicts
/// with `main`. On `topic`, with this `rebase.backend`.
fn to_rebase(backend: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.git(&["config", "rebase.backend", backend]);
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    sandbox.commit("first.txt", "first\n", "first");
    sandbox.write("file.txt", "topic\n");
    sandbox.git(&[
        "commit",
        "--quiet",
        "--author=Ada <ada@cairn.invalid>",
        "--date=@1700000000 -0330",
        "-am",
        "middle\n\nwith a body",
    ]);
    sandbox.commit("last.txt", "last\n", "last");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("file.txt", "main\n", "on main");
    sandbox.git(&["switch", "--quiet", "topic"]);
    sandbox
}

fn stop_in_a_rebase(sandbox: &Sandbox, session: &mut Session) {
    let error = session.fails(rebase("main"));
    assert!(error.contains("CONFLICT (content)"), "{error}");
    let onto = sandbox.id("main");
    let second = InProgress::Rebase {
        branch: Some("topic".to_owned()),
        onto: Some(onto),
        step: 2,
        total: 3,
    };
    assert_eq!(stopped(session, &second), "middle\n\nwith a body");
}

fn rebase_cycle(backend: &str) {
    let sandbox = to_rebase(backend);
    let before = sandbox.id("topic");
    let mut session = Session::open(&sandbox.repo);

    stop_in_a_rebase(&sandbox, &mut session);
    session.succeeds(LocalWrite::Abort);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.id("topic"), before);

    stop_in_a_rebase(&sandbox, &mut session);
    session.succeeds(LocalWrite::Skip);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects(), ["last", "first", "on main", "one"]);
    sandbox.git(&["reset", "--quiet", "--hard", before.as_str()]);

    stop_in_a_rebase(&sandbox, &mut session);
    session.fails(go_on(None));
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(None));
    over(&sandbox, &mut session);
    assert_eq!(
        sandbox.subjects(),
        ["last", "middle", "first", "on main", "one"]
    );
    assert_eq!(
        sandbox.git(&[
            "log",
            "-1",
            "--format=%an <%ae> %ad",
            "--date=raw",
            "HEAD~1"
        ]),
        "Ada <ada@cairn.invalid> 1700000000 -0330"
    );
    let tip = sandbox.id("HEAD");
    session.refs_where("topic at its new tip", |refs| {
        on_branch(refs, "topic") && local(refs, "topic").unwrap().target == tip
    });
}

#[test]
fn a_rebase_that_conflicts_goes_on_skips_or_aborts() {
    rebase_cycle("merge");
}

#[test]
fn a_rebase_on_the_apply_backend_goes_on_skips_or_aborts() {
    rebase_cycle("apply");
}

#[test]
fn a_rebased_commit_given_another_message_keeps_its_author_and_the_rebase_goes_on() {
    let sandbox = to_rebase("merge");
    // A rebase runs no commit hooks of its own, so neither does this commit.
    let hook = sandbox.repo.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    common::make_executable(&hook);
    let mut session = Session::open(&sandbox.repo);

    stop_in_a_rebase(&sandbox, &mut session);
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(Some("reworded\n\n#72\n")));
    over(&sandbox, &mut session);
    assert_eq!(
        sandbox.subjects(),
        ["last", "reworded", "first", "on main", "one"]
    );
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%B", "HEAD~1"]),
        "reworded\n\n#72"
    );
    assert_eq!(
        sandbox.git(&[
            "log",
            "-1",
            "--format=%an <%ae> %ad",
            "--date=raw",
            "HEAD~1"
        ]),
        "Ada <ada@cairn.invalid> 1700000000 -0330"
    );
}

#[test]
fn a_step_resolved_to_nothing_leaves_the_rebase_even_with_a_message() {
    let sandbox = to_rebase("merge");
    let mut session = Session::open(&sandbox.repo);
    stop_in_a_rebase(&sandbox, &mut session);
    session.succeeds(LocalWrite::TakeSide {
        paths: paths(&["file.txt"]),
        side: Side::Ours,
    });
    session.succeeds(go_on(Some("for nothing")));
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects(), ["last", "first", "on main", "one"]);
}

#[test]
fn a_rebase_stopped_to_edit_a_commit_amends_it() {
    let sandbox = Sandbox::new();
    sandbox.commit("two.txt", "two\n", "two");
    sandbox.commit("three.txt", "three\n", "three");
    // What the terminal's `edit` line does, with an `exec` that stops in its place.
    sandbox.git_stops(&[
        "-c",
        "rebase.instructionFormat=%s",
        "rebase",
        "--exec",
        "false",
        "HEAD~2",
    ]);
    let mut session = Session::open(&sandbox.repo);
    session.state_where("the rebase", |s| {
        matches!(s.in_progress, Some(InProgress::Rebase { .. }))
    });
    // `exec` leaves no commit to amend, so git's own mark for `edit` is set by hand.
    let amend = sandbox.repo.join(".git/rebase-merge/amend");
    std::fs::write(&amend, format!("{}\n", sandbox.id("HEAD"))).unwrap();
    let error = session.fails(go_on(Some("two, reworded")));
    // The next `exec` stops it again.
    assert!(error.contains("false"), "{error}");
    assert_eq!(sandbox.subjects(), ["three", "two, reworded", "one"]);
    session.succeeds(LocalWrite::Abort);
    assert_eq!(sandbox.subjects(), ["three", "two", "one"]);
}

/// `topic` holds `a`, `clash` (by Ada, against `main`'s `file.txt`), a merge of `side`, and `z`.
/// On `main`.
fn to_pick() -> (Sandbox, Vec<Oid>) {
    let sandbox = Sandbox::new();
    sandbox.git(&["switch", "--quiet", "-c", "side"]);
    sandbox.commit("side.txt", "side\n", "on side");
    sandbox.git(&["switch", "--quiet", "-c", "topic", "main"]);
    let a = sandbox.commit("a.txt", "a\n", "a");
    sandbox.write("file.txt", "topic\n");
    sandbox.git(&[
        "commit",
        "--quiet",
        "--author=Ada <ada@cairn.invalid>",
        "--date=@1700000000 -0330",
        "-am",
        "clash",
    ]);
    let clash = sandbox.id("HEAD");
    sandbox.git(&["merge", "--quiet", "--no-ff", "--no-edit", "side"]);
    let merged = sandbox.id("HEAD");
    let z = sandbox.commit("z.txt", "z\n", "z");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("file.txt", "main\n", "on main");
    (sandbox, vec![a, clash, merged, z])
}

#[test]
fn picks_run_in_order_a_merge_among_them_and_go_on_after_a_conflict() {
    let (sandbox, commits) = to_pick();
    let before = sandbox.id("HEAD");
    let mut session = Session::open(&sandbox.repo);
    let clash = InProgress::CherryPick {
        commit: commits[1].clone(),
    };
    let stop = |session: &mut Session| {
        let error = session.fails(LocalWrite::CherryPick(commits.clone()));
        assert!(error.contains("CONFLICT (content)"), "{error}");
        assert_eq!(stopped(session, &clash), "clash");
    };

    stop(&mut session);
    session.succeeds(LocalWrite::Abort);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.id("HEAD"), before);

    stop(&mut session);
    session.succeeds(LocalWrite::Skip);
    over(&sandbox, &mut session);
    assert_eq!(
        sandbox.subjects(),
        ["z", "Merge branch 'side' into topic", "a", "on main", "one"]
    );
    // Seen red: without `-m 1` git refuses the merge commit.
    assert_eq!(sandbox.read("side.txt"), "side\n");
    assert_eq!(sandbox.git(&["rev-list", "--merges", "HEAD"]), "");
    sandbox.git(&["reset", "--quiet", "--hard", before.as_str()]);

    stop(&mut session);
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(None));
    over(&sandbox, &mut session);
    let picked = [
        "z",
        "Merge branch 'side' into topic",
        "clash",
        "a",
        "on main",
        "one",
    ];
    assert_eq!(sandbox.subjects(), picked);
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%B", "HEAD~2"]),
        "clash"
    );
    sandbox.git(&["reset", "--quiet", "--hard", before.as_str()]);

    stop(&mut session);
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(Some("reworded")));
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects()[2], "reworded");
    assert_eq!(sandbox.subjects().len(), picked.len());
    assert_eq!(authors(&sandbox)[2], "Ada");
}

#[test]
fn one_pick_goes_on_with_another_message_and_an_empty_one_can_be_skipped() {
    let (sandbox, commits) = to_pick();
    let mut session = Session::open(&sandbox.repo);
    session.fails(LocalWrite::CherryPick(vec![commits[1].clone()]));
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(Some("alone")));
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects(), ["alone", "on main", "one"]);

    session.succeeds(LocalWrite::CherryPick(vec![commits[0].clone()]));
    let error = session.fails(LocalWrite::CherryPick(vec![commits[0].clone()]));
    assert!(error.contains("now empty"), "{error}");
    session.state_where("the empty pick", |s| s.in_progress.is_some());
    session.succeeds(LocalWrite::Skip);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects().len(), 4);
}

#[test]
fn reverts_run_in_order_and_go_on_after_a_conflict() {
    let sandbox = Sandbox::new();
    let two = sandbox.commit("file.txt", "two\n", "two");
    let other = sandbox.commit("other.txt", "other\n", "other");
    sandbox.commit("file.txt", "three\n", "three");
    let before = sandbox.id("HEAD");
    let mut session = Session::open(&sandbox.repo);
    let stop = |session: &mut Session| {
        // `two` clashes with `three`, and `other` waits behind it.
        session.fails(LocalWrite::Revert(vec![two.clone(), other.clone()]));
        let clash = InProgress::Revert {
            commit: two.clone(),
        };
        let message = stopped(session, &clash);
        assert!(
            message.starts_with("Revert \"two\"\n\nThis reverts commit"),
            "{message}"
        );
        assert!(!message.contains('#'), "{message}");
        message
    };

    stop(&mut session);
    session.succeeds(LocalWrite::Abort);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.id("HEAD"), before);

    let prepared = stop(&mut session);
    resolve(&sandbox, &mut session);
    session.succeeds(go_on(None));
    over(&sandbox, &mut session);
    assert_eq!(
        sandbox.git(&["log", "-1", "--format=%B", "HEAD~1"]),
        prepared
    );
    assert_eq!(sandbox.subjects()[0], "Revert \"other\"");
    assert!(!sandbox.repo.join("other.txt").exists());
    sandbox.git(&["reset", "--quiet", "--hard", before.as_str()]);

    stop(&mut session);
    session.succeeds(LocalWrite::Skip);
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects()[..2], ["Revert \"other\"", "three"]);

    // A merge, undone as what it brought in.
    sandbox.git(&["switch", "--quiet", "-c", "side", "HEAD~1"]);
    sandbox.commit("side.txt", "side\n", "side");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.git(&["merge", "--quiet", "--no-edit", "side"]);
    session.succeeds(LocalWrite::Revert(vec![sandbox.id("HEAD")]));
    assert!(!sandbox.repo.join("side.txt").exists());
}

#[test]
fn each_reset_moves_the_branch_and_only_what_it_says() {
    let sandbox = Sandbox::new();
    let one = sandbox.id("HEAD");
    let two = sandbox.commit("file.txt", "two\n", "two");
    let mut session = Session::open(&sandbox.repo);
    let mut reset = |mode, to: &Oid| {
        session.succeeds(LocalWrite::Reset {
            to: to.clone(),
            mode,
        });
        assert_eq!(sandbox.id("main"), *to);
        sandbox.git(&["status", "--porcelain"])
    };
    assert_eq!(reset(ResetMode::Soft, &one), "M  file.txt");
    reset(ResetMode::Soft, &two);
    assert_eq!(reset(ResetMode::Mixed, &one), "M file.txt");
    assert_eq!(sandbox.read("file.txt"), "two\n");
    assert_eq!(reset(ResetMode::Hard, &one), "");
    assert_eq!(sandbox.read("file.txt"), "one\n");
}

#[test]
fn a_hard_reset_ends_a_merge() {
    let sandbox = Sandbox::diverged();
    let mut session = Session::open(&sandbox.repo);
    session.fails(merge("topic", MergeMode::Default));
    session.state_where("the merge", |s| s.in_progress.is_some());
    session.succeeds(LocalWrite::Reset {
        to: sandbox.id("HEAD"),
        mode: ResetMode::Hard,
    });
    over(&sandbox, &mut session);
}

#[test]
fn with_nothing_in_progress_there_is_nothing_to_go_on_skip_or_abort() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    for write in [
        go_on(None),
        go_on(Some("x")),
        LocalWrite::Skip,
        LocalWrite::Abort,
    ] {
        let error = session.fails(write);
        assert!(error.contains("isn't in the middle of anything"), "{error}");
    }
    assert_eq!(sandbox.subjects(), ["one"]);
}

/// Patches of `topic`'s commit, half applied to `main` by `git am` in a terminal.
fn stopped_in_am() -> Sandbox {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["switch", "--quiet", "topic"]);
    sandbox.commit("after.txt", "after\n", "after");
    let patches = sandbox.dir.path().join("patches");
    let patches = patches.to_str().unwrap();
    sandbox.git(&["format-patch", "--quiet", "-o", patches, "main..topic"]);
    sandbox.git(&["switch", "--quiet", "main"]);
    let mut args = vec!["am".to_owned(), "--3way".to_owned()];
    let mut files: Vec<_> = std::fs::read_dir(patches)
        .unwrap()
        .map(|file| file.unwrap().path().to_str().unwrap().to_owned())
        .collect();
    files.sort();
    args.extend(files);
    sandbox.git_stops(&args.iter().map(String::as_str).collect::<Vec<_>>());
    sandbox
}

#[test]
fn mailed_patches_go_on_skip_or_abort() {
    let sandbox = stopped_in_am();
    let mut session = Session::open(&sandbox.repo);
    let state = session.state_where("am", |s| s.in_progress == Some(InProgress::ApplyMailbox));
    assert_eq!(state.prepared_message.as_deref(), Some("on topic"));
    resolve(&sandbox, &mut session);
    let error = session.fails(go_on(Some("another")));
    assert!(error.contains("from its patch"), "{error}");
    session.succeeds(go_on(Some("on topic\n")));
    over(&sandbox, &mut session);
    assert_eq!(sandbox.subjects(), ["after", "on topic", "on main", "one"]);

    for (write, subjects) in [
        (LocalWrite::Skip, vec!["after", "on main", "one"]),
        (LocalWrite::Abort, vec!["on main", "one"]),
    ] {
        let sandbox = stopped_in_am();
        let mut session = Session::open(&sandbox.repo);
        session.succeeds(write);
        over(&sandbox, &mut session);
        assert_eq!(sandbox.subjects(), subjects);
    }
}

#[test]
fn a_bisect_started_in_the_terminal_is_shown_skipped_and_ended() {
    let sandbox = Sandbox::new();
    for n in 2..8 {
        sandbox.commit("file.txt", &format!("{n}\n"), &n.to_string());
    }
    let mut session = Session::open(&sandbox.repo);
    sandbox.git(&["bisect", "start", "main", "main~5"]);
    session.state_where("the bisect", |s| s.in_progress == Some(InProgress::Bisect));
    let at = sandbox.id("HEAD");
    session.succeeds(LocalWrite::Skip);
    assert_ne!(sandbox.id("HEAD"), at);
    let error = session.fails(go_on(None));
    assert!(error.contains("good or bad"), "{error}");
    session.succeeds(LocalWrite::Abort);
    over(&sandbox, &mut session);
    session.refs_where("HEAD back on main", |refs| on_branch(refs, "main"));
}

/// What each commit from HEAD back holds, then everything else a pull leaves behind. Not a
/// merge's message, which `git pull` words with the remote's URL.
fn outcome(repo: &Path) -> String {
    let log = git_output(repo, &["log", "--topo-order", "--format=%T"]);
    let merges = git_output(repo, &["rev-list", "--count", "--merges", "HEAD"]);
    let read = |args: &[&str]| String::from_utf8(git_read(repo, args)).unwrap();
    format!(
        "{}merges {}{}{}{}merging {} rebasing {}",
        String::from_utf8_lossy(&log.stdout),
        String::from_utf8_lossy(&merges.stdout),
        read(&["rev-parse", "--symbolic-full-name", "HEAD"]),
        read(&["ls-files", "--stage"]),
        read(&["status", "--porcelain"]),
        repo.join(".git/MERGE_HEAD").exists(),
        repo.join(".git/rebase-merge").exists(),
    )
}

/// How the branch and its upstream stand before a pull.
#[derive(Clone, Copy, Debug)]
enum Before {
    Behind,
    Ahead,
    Diverged,
    Conflicting,
    /// The upstream dropped a commit the branch still has, in a force push.
    Rewritten,
    /// The branch has no commit yet.
    Unborn,
}

/// Two clones of one remote that stand as `before` says, alike but for commit times.
fn two_clones(before: Before) -> (Sandbox, [PathBuf; 2]) {
    let remote = match before {
        Before::Unborn => Sandbox::empty(),
        _ => Sandbox::new(),
    };
    if matches!(before, Before::Rewritten) {
        remote.commit("dropped.txt", "dropped\n", "dropped");
    }
    let clones = ["pulled", "cairn"].map(|name| {
        let clone = remote.dir.path().join(name);
        let from = remote.repo.to_str().unwrap();
        git(
            remote.dir.path(),
            &["clone", "--quiet", from, clone.to_str().unwrap()],
        );
        identify(&clone);
        if matches!(before, Before::Unborn) {
            git(&clone, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            git(&clone, &["config", "branch.main.remote", "origin"]);
            git(&clone, &["config", "branch.main.merge", "refs/heads/main"]);
        }
        if !matches!(before, Before::Behind | Before::Unborn) {
            std::fs::write(clone.join("mine.txt"), "mine\n").unwrap();
            git(&clone, &["add", "."]);
            git(&clone, &["commit", "--quiet", "-m", "mine"]);
        }
        clone
    });
    match before {
        Before::Ahead => {}
        Before::Behind | Before::Diverged | Before::Unborn => {
            remote.commit("theirs.txt", "theirs\n", "theirs");
        }
        Before::Conflicting => {
            remote.commit("mine.txt", "theirs\n", "theirs");
        }
        Before::Rewritten => {
            remote.git(&["reset", "--quiet", "--hard", "HEAD~1"]);
            remote.commit("theirs.txt", "theirs\n", "theirs");
        }
    }
    (remote, clones)
}

/// Pulls in one clone with `git pull <flag>`, and in the other fetches and has Cairn integrate,
/// with `config` set in both, and checks that they end up alike.
fn assert_pulls_as_git_does(before: Before, mode: PullMode, config: Option<(&str, &str)>) {
    let (_remote, [pulled, cairn]) = two_clones(before);
    if let Some((key, value)) = config {
        for clone in [&pulled, &cairn] {
            git(clone, &["config", key, value]);
        }
    }
    let flag = match mode {
        PullMode::FastForwardOnly => "--ff-only",
        PullMode::Merge => "--no-rebase",
        PullMode::Rebase => "--rebase",
    };
    let pull = git_output(&pulled, &["pull", flag]);
    git(&cairn, &["fetch", "--quiet"]);
    let job = Session::open(&cairn).write(LocalWrite::IntegrateUpstream(mode));

    let what = format!("{before:?}, {mode:?}, {config:?}");
    let ended_well = job.state == cairn_repo::JobState::Done(Ok(()));
    assert_eq!(
        ended_well,
        pull.status.success(),
        "{what}: git pull says {} and the Job says {job:?}",
        pull.stderr_text()
    );
    assert_eq!(outcome(&cairn), outcome(&pulled), "{what}");
}

#[test]
fn a_fast_forward_only_pull_ends_as_git_pull_does() {
    use Before::*;
    for before in [Behind, Ahead, Diverged, Unborn] {
        assert_pulls_as_git_does(before, PullMode::FastForwardOnly, None);
    }
}

#[test]
fn a_merging_pull_ends_as_git_pull_does() {
    use Before::*;
    for before in [Behind, Diverged, Conflicting, Unborn] {
        assert_pulls_as_git_does(before, PullMode::Merge, None);
    }
}

// Seen red: without `pull_ff`, `pull.ff=false` fast-forwards where `git pull` merges.
#[test]
fn a_merging_pull_reads_the_config_git_pull_reads() {
    for (before, key, value) in [
        (Before::Behind, "pull.ff", "false"),
        (Before::Behind, "merge.ff", "false"),
        (Before::Diverged, "pull.ff", "only"),
        (Before::Diverged, "merge.ff", "only"),
    ] {
        assert_pulls_as_git_does(before, PullMode::Merge, Some((key, value)));
    }
}

// Seen red: without `--fork-point` the commit the upstream dropped comes back, and without the
// unborn arm git has nothing to rebase.
#[test]
fn a_rebasing_pull_ends_as_git_pull_does() {
    use Before::*;
    for before in [Behind, Diverged, Conflicting, Rewritten, Unborn] {
        assert_pulls_as_git_does(before, PullMode::Rebase, None);
    }
}

/// Two branches that each changed another file, with `file.txt` changed and not committed.
fn dirty() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    sandbox.commit("file.txt", "topic\n", "topic");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("other.txt", "main\n", "main");
    sandbox.write("other.txt", "mine\n");
    sandbox
}

/// The Intent a failed Job offers for local changes, as the write it sends.
fn autostash(job: &cairn_repo::JobSnapshot) -> LocalWrite {
    match job.autostash() {
        Some(cairn_repo::Intent::Write(write)) => write,
        other => panic!("{job:?} offers {other:?}"),
    }
}

// The refusals `autostash` knows, as the installed git writes them. Seen red: with `DIRTY` empty
// no Job offers it.
#[test]
fn a_rebase_and_a_merge_refused_for_local_changes_go_through_with_them_stashed() {
    let sandbox = dirty();
    let mut session = Session::open(&sandbox.repo);
    let refused = session.write(rebase("topic"));
    session.succeeds(autostash(&refused));
    assert_eq!(sandbox.subjects(), ["main", "topic", "one"]);
    assert_eq!(sandbox.read("other.txt"), "mine\n");

    let sandbox = dirty();
    sandbox.git(&["add", "other.txt"]);
    let mut session = Session::open(&sandbox.repo);
    let refused = session.write(rebase("topic"));
    session.succeeds(autostash(&refused));
    assert_eq!(sandbox.read("other.txt"), "mine\n");

    let sandbox = dirty();
    sandbox.write("file.txt", "mine\n");
    let mut session = Session::open(&sandbox.repo);
    let refused = session.write(merge("topic", MergeMode::Default));
    // `file.txt` can't come back over what was merged, so git keeps it in the stash, and calls
    // that a success. Seen red: without `still_stashed` the Job does too.
    let error = session.fails(autostash(&refused));
    // The second is how git 2.55 and newer say it.
    let kept = ["safe in the stash", "are stashed, however applying them"];
    assert!(kept.iter().any(|said| error.contains(said)), "{error}");
    assert_eq!(sandbox.git(&["stash", "list"]).lines().count(), 1);
    assert_eq!(sandbox.git(&["show", "HEAD:file.txt"]), "topic");
}

#[test]
fn nothing_is_offered_to_stash_where_that_is_not_what_stopped_it() {
    let sandbox = Sandbox::diverged();
    let mut session = Session::open(&sandbox.repo);
    let conflicts = session.write(merge("topic", MergeMode::Default));
    assert!(conflicts.stopped_in_conflicts());
    assert!(conflicts.autostash().is_none());
    session.succeeds(LocalWrite::Abort);

    // An untracked file in the way, which a stash would leave where it is.
    sandbox.git(&["switch", "--quiet", "-c", "adds"]);
    sandbox.commit("new.txt", "theirs\n", "adds");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.write("new.txt", "mine\n");
    let refused = session.write(merge("adds", MergeMode::Default));
    assert!(matches!(&refused.state, cairn_repo::JobState::Done(Err(_))));
    assert!(!refused.stopped_in_conflicts());
    assert!(refused.autostash().is_none());
}

#[test]
fn a_branch_with_no_upstream_has_nothing_to_integrate() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    for mode in [PullMode::FastForwardOnly, PullMode::Merge, PullMode::Rebase] {
        let error = session.fails(LocalWrite::IntegrateUpstream(mode));
        assert!(error.contains("no upstream configured"), "{error}");
    }
}

/// A merge of `topic` into `main` that leaves these conflicts, among names that could be read as
/// patterns: both changed `[ab].txt`, only `main` still has `deleted by them.txt`, and only
/// `topic` has `deleted by us.txt`. A file each pattern would match, changed locally, stands by.
fn conflicted() -> Sandbox {
    let sandbox = Sandbox::new();
    let both = |text: &str| {
        for file in ["[ab].txt", "deleted by them.txt", "deleted by us.txt"] {
            sandbox.write(file, text);
        }
    };
    both("base\n");
    sandbox.write("a.txt", "bystander\n");
    sandbox.git(&["add", "."]);
    sandbox.git(&["commit", "--quiet", "-m", "base"]);
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    both("topic\n");
    std::fs::remove_file(sandbox.repo.join("deleted by them.txt")).unwrap();
    sandbox.git(&["commit", "--quiet", "-am", "topic"]);
    sandbox.git(&["switch", "--quiet", "main"]);
    both("main\n");
    std::fs::remove_file(sandbox.repo.join("deleted by us.txt")).unwrap();
    sandbox.git(&["commit", "--quiet", "-am", "main"]);
    sandbox.git_stops(&["merge", "topic"]);
    sandbox.write("a.txt", "local\n");
    sandbox
}

const CONFLICTED: [&str; 3] = ["[ab].txt", "deleted by them.txt", "deleted by us.txt"];

#[test]
fn taking_a_side_takes_its_whole_version_or_its_deletion() {
    for (side, branch, kept, gone) in [
        (
            Side::Ours,
            "main",
            "deleted by them.txt",
            "deleted by us.txt",
        ),
        (
            Side::Theirs,
            "topic",
            "deleted by us.txt",
            "deleted by them.txt",
        ),
    ] {
        let sandbox = conflicted();
        let mut session = Session::open(&sandbox.repo);
        let error = session.fails(LocalWrite::TakeSide {
            paths: paths(&["[ab].txt", "a.txt"]),
            side,
        });
        assert!(error.contains("a.txt has no conflict"), "{error}");

        session.succeeds(LocalWrite::TakeSide {
            paths: paths(&CONFLICTED),
            side,
        });
        let text = format!("{branch}\n");
        assert_eq!(sandbox.git(&["ls-files", "--unmerged"]), "");
        assert_eq!(sandbox.read("[ab].txt"), text);
        assert_eq!(sandbox.read(kept), text);
        assert!(!sandbox.repo.join(gone).exists());
        assert_eq!(sandbox.read("a.txt"), "local\n");
        // The index holds exactly the side's files, and nobody staged the bystander.
        let tree = |tree: &str| sandbox.git(&["diff", "--cached", "--name-only", tree]);
        assert_eq!(tree(branch), "");
        session.succeeds(go_on(None));
    }
}

#[test]
fn taking_a_side_keeps_its_line_endings_and_a_submodules_commit() {
    let sandbox = Sandbox::diverged();
    let ours = sandbox.id("main");
    let theirs = sandbox.id("topic");
    // Conflicts git itself writes when a file or a submodule changed on both sides.
    let crlf = sandbox.dir.path().join("crlf");
    std::fs::write(&crlf, "one\r\ntwo\r\n").unwrap();
    let blob = sandbox.git(&["hash-object", "-w", "--no-filters", crlf.to_str().unwrap()]);
    let lf = sandbox.git(&["rev-parse", "main:file.txt"]);
    let entries = format!(
        "100644 {lf} 2\tcrlf.txt\0100644 {blob} 3\tcrlf.txt\0\
         160000 {ours} 2\tsub\0160000 {theirs} 3\tsub\0"
    );
    let file = sandbox.dir.path().join("entries");
    std::fs::write(&file, entries).unwrap();
    let alias = format!(
        "alias.conflict=!git update-index -z --index-info < '{}'",
        common::slash(&file)
    );
    sandbox.git(&["-c", &alias, "conflict"]);
    sandbox.git(&["config", "core.autocrlf", "input"]);
    let mut session = Session::open(&sandbox.repo);

    // Seen red: with `git add` the file is staged with LF, and the submodule isn't there to add.
    session.succeeds(LocalWrite::TakeSide {
        paths: paths(&["crlf.txt", "sub"]),
        side: Side::Theirs,
    });
    assert_eq!(sandbox.read("crlf.txt"), "one\r\ntwo\r\n");
    assert_eq!(sandbox.git(&["rev-parse", ":crlf.txt"]), blob);
    assert_eq!(sandbox.id(":sub"), theirs);
}

#[test]
fn marking_resolved_stages_the_file_as_it_is_or_its_deletion() {
    let sandbox = conflicted();
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("[ab].txt", "resolved\n");
    std::fs::remove_file(sandbox.repo.join("deleted by us.txt")).unwrap();
    session.succeeds(LocalWrite::MarkResolved(paths(&CONFLICTED)));
    assert_eq!(sandbox.git(&["ls-files", "--unmerged"]), "");
    // Seen red: without `--literal-pathspecs`, `[ab].txt` stages `a.txt` too.
    assert_eq!(
        sandbox.git(&["status", "--porcelain"]),
        "M  [ab].txt\n M a.txt"
    );
    session.succeeds(go_on(None));
}

#[cfg(target_os = "linux")]
#[test]
fn a_conflicted_path_that_is_not_utf8_resolves() {
    use std::os::unix::ffi::OsStrExt as _;
    let sandbox = Sandbox::diverged();
    let name = b"caf\xe9.txt";
    let path = sandbox.repo.join(std::ffi::OsStr::from_bytes(name));
    for (branch, text) in [("topic", "topic\n"), ("main", "main\n")] {
        sandbox.git(&["switch", "--quiet", branch]);
        std::fs::write(&path, text).unwrap();
        sandbox.git(&["add", "."]);
        sandbox.git(&["commit", "--quiet", "-m", "a name in Latin-1"]);
    }
    sandbox.git_stops(&["merge", "topic"]);
    let mut session = Session::open(&sandbox.repo);
    session.succeeds(LocalWrite::TakeSide {
        paths: vec![RepoPath::new(*name)],
        side: Side::Theirs,
    });
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "topic\n");
    session.succeeds(LocalWrite::MarkResolved(paths(&["file.txt"])));
    assert_eq!(sandbox.git(&["ls-files", "--unmerged"]), "");
}

/// Sets a merge tool that takes their version, as a script a user might configure.
fn set_mergetool(sandbox: &Sandbox) {
    sandbox.git(&["config", "merge.tool", "theirs"]);
    sandbox.git(&["config", "mergetool.theirs.trustExitCode", "true"]);
    sandbox.git(&[
        "config",
        "mergetool.theirs.cmd",
        "cp \"$REMOTE\" \"$MERGED\"",
    ]);
}

#[test]
fn the_users_mergetool_resolves_one_file_and_keeps_a_backup_as_its_config_says() {
    // git's own default keeps one.
    let kept = &["M  a file.txt", "?? a file.txt.orig"][..];
    for (keep_backup, status) in [(None, kept), (Some("false"), &kept[..1])] {
        let sandbox = Sandbox::new();
        sandbox.git(&["switch", "--quiet", "-c", "topic"]);
        sandbox.commit("a file.txt", "topic\n", "topic");
        sandbox.git(&["switch", "--quiet", "main"]);
        sandbox.commit("a file.txt", "main\n", "main");
        set_mergetool(&sandbox);
        if let Some(keep) = keep_backup {
            sandbox.git(&["config", "mergetool.keepBackup", keep]);
        }
        sandbox.git_stops(&["merge", "topic"]);
        let mut session = Session::open(&sandbox.repo);

        let file = RepoPath::new("a file.txt");
        session.succeeds(LocalWrite::OpenMergetool(file.clone()));
        assert_eq!(sandbox.read("a file.txt"), "topic\n");
        let left = sandbox.git(&["status", "--porcelain", "-z"]);
        assert_eq!(left.split_terminator('\0').collect::<Vec<_>>(), status);

        let error = session.fails(LocalWrite::OpenMergetool(file));
        assert!(error.contains("has no conflict"), "{error}");
    }
}

#[test]
fn a_mergetool_never_calls_a_file_it_left_in_conflict_resolved() {
    let sandbox = conflicted();
    set_mergetool(&sandbox);
    let mut session = Session::open(&sandbox.repo);
    // Seen red on git 2.52 for Windows, which exits 0 here: it reads the name as a pattern.
    session.fails(LocalWrite::OpenMergetool(RepoPath::new("[ab].txt")));
    assert_eq!(sandbox.read("a.txt"), "local\n");
    // git would ask which of the two to keep.
    let error = session.fails(LocalWrite::OpenMergetool(RepoPath::new(CONFLICTED[1])));
    assert!(error.contains("One side deleted"), "{error}");
    assert_ne!(sandbox.git(&["ls-files", "--unmerged"]), "");
}

#[test]
fn a_mergetool_that_is_missing_needs_a_terminal_or_gives_up_fails_and_leaves_the_conflict() {
    let sandbox = Sandbox::diverged();
    sandbox.git_stops(&["merge", "topic"]);
    let mut session = Session::open(&sandbox.repo);
    let open = LocalWrite::OpenMergetool(RepoPath::new("file.txt"));

    let error = session.fails(open.clone());
    assert!(error.contains("No merge tool is set"), "{error}");
    sandbox.git(&["config", "merge.tool", "vimdiff"]);
    let error = session.fails(open.clone());
    assert!(error.contains("runs in a terminal"), "{error}");
    // `merge.guitool` wins over it.
    sandbox.git(&["config", "merge.guitool", "nobody-has-this"]);
    let error = session.fails(open.clone());
    assert!(error.contains("nobody-has-this"), "{error}");
    // A tool that changes nothing, whose exit status isn't trusted: git asks on stdin.
    sandbox.git(&["config", "mergetool.nobody-has-this.cmd", "true"]);
    session.fails(open);

    assert_ne!(sandbox.git(&["ls-files", "--unmerged"]), "");
}
