//! Pull Intent to its two Jobs: which remote the first fetches, when the second starts, and what
//! each case without anything to pull says.

mod common;

use cairn_repo::{Intent, JobKind, JobState, LocalWrite, PullMode};
use common::network::{Team, commit, run, tip};
use common::{
    Harness, Release, Seen, current_branch, git, is_ended, open, slow_remote, switch_to,
    wait_until_network_job_is_waiting,
};

const INTEGRATE: JobKind = JobKind::Write(LocalWrite::IntegrateUpstream(PullMode::FastForwardOnly));

fn pull() -> Intent {
    Intent::Pull(PullMode::FastForwardOnly)
}

/// Pulls, and waits for the first Job to end. Its second, if there is one, is queued by then.
fn pulled(harness: &Harness) -> Seen {
    harness.service.send(pull());
    let mut seen = Seen::default();
    seen.until(harness, |s| {
        s.job(&JobKind::PullFetch).is_some_and(|j| is_ended(j))
    });
    seen
}

/// The error of a Pull whose first Job fails, once a later Local write Job has shown that no
/// second one was queued before it.
fn refused(harness: &Harness) -> String {
    let mut seen = pulled(harness);
    let marker = JobKind::Write(LocalWrite::WriteCommitGraph);
    harness
        .service
        .send(Intent::Write(LocalWrite::WriteCommitGraph));
    seen.until(harness, |s| s.job(&marker).is_some_and(|j| is_ended(j)));
    // Seen red when the fetch succeeds without its upstream. The control is `a_pull_fetches_the_upstreams_remote_alone_and_then_integrates`.
    assert!(seen.job(&INTEGRATE).is_none(), "{:?}", seen.jobs);
    match &seen.job(&JobKind::PullFetch).unwrap().state {
        JobState::Done(Err(error)) => error.clone(),
        state => panic!("the pull's fetch ended {state:?}"),
    }
}

#[test]
fn a_pull_fetches_the_upstreams_remote_alone_and_then_integrates() {
    let team = Team::new();
    git(&team.repo, &["remote", "add", "other", "../remote.git"]);
    let new = team.coworker_pushes("main");
    let harness = Harness::start();
    open(&harness, &team.repo);

    let mut seen = pulled(&harness);

    let fetch = seen.job(&JobKind::PullFetch).unwrap().clone();
    assert_eq!(fetch.state, JobState::Done(Ok(())), "{fetch:?}");
    assert_eq!(tip(&team.repo, "refs/remotes/origin/main"), new);
    // Seen red with `--all` in place of the remote.
    assert_eq!(tip(&team.repo, "refs/remotes/other/main"), "");
    assert!(common::commit_graph_exists(&team.repo));
    seen.until(&harness, |s| s.job(&INTEGRATE).is_some_and(|j| is_ended(j)));
    let integrate = seen.job(&INTEGRATE).unwrap();
    assert_eq!(integrate.follows, Some(fetch.id));
    assert_eq!(integrate.state, JobState::Done(Ok(())), "{integrate:?}");
    assert_eq!(tip(&team.repo, "refs/heads/main"), new);
}

#[test]
fn a_pull_whose_fetch_is_stopped_or_fails_integrates_nothing() {
    let f = slow_remote();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);

    harness.service.send(pull());
    let mut seen = Seen::default();
    wait_until_network_job_is_waiting(&mut seen, &harness, &JobKind::PullFetch);
    let id = seen.job(&JobKind::PullFetch).unwrap().id;
    harness.service.send(Intent::Stop(id));
    seen.until(&harness, |s| s.jobs[&id].state == JobState::Stopped);

    std::fs::write(&f.release, "").unwrap();
    git(&f.repo, &["remote", "set-url", "origin", "../nowhere"]);
    let error = refused(&harness);
    assert!(
        error.contains("does not appear to be a git repository"),
        "{error}"
    );
    seen.drain_now(&harness);
    assert!(seen.job(&INTEGRATE).is_none(), "{:?}", seen.jobs);
}

#[test]
fn a_pull_with_nothing_to_pull_from_says_why() {
    let team = Team::new();
    team.coworker_pushes("feature");
    git(&team.repo, &["fetch", "-q"]);
    let harness = Harness::start();
    open(&harness, &team.repo);

    git(&team.repo, &["switch", "-q", "-c", "local"]);
    let error = refused(&harness);
    assert!(error.contains("local has no upstream"), "{error}");

    git(&team.repo, &["switch", "-q", "--detach"]);
    let error = refused(&harness);
    assert!(error.contains("HEAD is detached"), "{error}");

    // Deleted on the remote, which only a pruning fetch notices.
    git(&team.repo, &["switch", "-q", "feature"]);
    git(&team.coworker, &["push", "-q", "origin", ":feature"]);
    let error = refused(&harness);
    assert!(
        error.contains("The upstream of feature is gone") && error.contains("on origin"),
        "{error}"
    );

    // The remote's fetch refspecs leave the upstream out, so no ref here can stand for it.
    let refspec = "+refs/heads/other:refs/remotes/origin/other";
    git(&team.coworker, &["push", "-q", "origin", "main:other"]);
    git(&team.repo, &["config", "remote.origin.fetch", refspec]);
    git(&team.repo, &["switch", "-q", "main"]);
    let error = refused(&harness);
    assert!(
        error.contains("not stored as a remote-tracking branch"),
        "{error}"
    );
}

#[test]
fn a_pull_from_a_local_upstream_fetches_nothing() {
    let team = Team::new();
    git(
        &team.repo,
        &["switch", "-q", "-c", "topic", "--track", "main"],
    );
    git(&team.repo, &["switch", "-q", "main"]);
    let new = commit(&team.repo, "on main");
    git(&team.repo, &["switch", "-q", "topic"]);
    // A fetch of anything would fail.
    git(&team.repo, &["remote", "set-url", "origin", "../nowhere"]);
    let harness = Harness::start();
    open(&harness, &team.repo);

    let mut seen = pulled(&harness);

    let fetch = seen.job(&JobKind::PullFetch).unwrap();
    assert_eq!(fetch.state, JobState::Done(Ok(())), "{fetch:?}");
    seen.until(&harness, |s| s.job(&INTEGRATE).is_some_and(|j| is_ended(j)));
    assert_eq!(tip(&team.repo, "refs/heads/topic"), new);

    // A branch of the same repository can be gone too.
    git(&team.repo, &["branch", "-q", "-D", "main"]);
    let error = refused(&harness);
    assert!(error.contains("in this repository"), "{error}");
}

#[test]
fn a_switch_during_the_fetch_keeps_the_pull_off_the_other_branch() {
    let f = slow_remote();
    let branch = &f.branch;
    git(
        &f.repo,
        &[
            "branch",
            "-q",
            "--track",
            "other",
            &format!("origin/{branch}"),
        ],
    );
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);

    harness.service.send(pull());
    let mut seen = Seen::default();
    wait_until_network_job_is_waiting(&mut seen, &harness, &JobKind::PullFetch);
    harness.service.send(Intent::Switch("other".to_owned()));
    seen.until(&harness, |s| {
        s.job(&switch_to("other")).is_some_and(|j| is_ended(j))
    });
    std::fs::write(&f.release, "").unwrap();
    seen.until(&harness, |s| s.job(&INTEGRATE).is_some_and(|j| is_ended(j)));

    // Seen red without the look at HEAD before integrating.
    let JobState::Done(Err(error)) = &seen.job(&INTEGRATE).unwrap().state else {
        panic!("{:?}", seen.job(&INTEGRATE));
    };
    assert!(
        error.contains(&format!("left the branch {branch}")),
        "{error}"
    );
    assert_eq!(current_branch(&f.repo), "refs/heads/other");
    // The upstream did arrive, so only the check kept `other` where it was.
    assert_eq!(
        tip(&f.repo, &format!("refs/remotes/origin/{branch}")),
        f.new
    );
    assert_eq!(tip(&f.repo, "refs/heads/other"), f.old);
}

#[test]
fn a_pull_into_an_unborn_branch_finds_what_the_remote_got_since() {
    let team = Team::new();
    git(
        team.dir.path(),
        &["init", "-q", "--bare", "-b", "main", "empty.git"],
    );
    git(team.dir.path(), &["init", "-q", "unborn"]);
    let repo = team.dir.path().join("unborn");
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&repo, &["remote", "add", "origin", "../empty.git"]);
    git(&repo, &["config", "branch.main.remote", "origin"]);
    git(&repo, &["config", "branch.main.merge", "refs/heads/main"]);
    let new = commit(&team.coworker, "first");
    git(
        &team.coworker,
        &["push", "-q", "../empty.git", "main:refs/heads/main"],
    );
    let harness = Harness::start();
    open(&harness, &repo);

    let mut seen = pulled(&harness);

    let fetch = seen.job(&JobKind::PullFetch).unwrap();
    assert_eq!(fetch.state, JobState::Done(Ok(())), "{fetch:?}");
    assert_eq!(tip(&repo, "refs/remotes/origin/main"), new);
    seen.until(&harness, |s| s.job(&INTEGRATE).is_some_and(|j| is_ended(j)));
    assert_eq!(tip(&repo, "refs/heads/main"), new);
}

#[test]
fn a_pull_of_diverged_branches_fails_unless_it_may_merge_or_rebase() {
    let team = Team::new();
    let theirs = team.coworker_pushes("main");
    let mine = commit(&team.repo, "mine");
    let harness = Harness::start();
    open(&harness, &team.repo);

    let mut seen = pulled(&harness);
    seen.until(&harness, |s| s.job(&INTEGRATE).is_some_and(|j| is_ended(j)));
    let state = &seen.job(&INTEGRATE).unwrap().state;
    assert!(
        matches!(state, JobState::Done(Err(error)) if error.contains("fast-forward")),
        "{state:?}"
    );
    assert_eq!(tip(&team.repo, "refs/heads/main"), mine);

    for (mode, parents) in [
        (PullMode::Merge, format!("{mine} {theirs}")),
        (PullMode::Rebase, theirs.clone()),
    ] {
        git(&team.repo, &["reset", "-q", "--hard", &mine]);
        let kind = JobKind::Write(LocalWrite::IntegrateUpstream(mode));
        let job = run(&harness, Intent::Pull(mode), &kind);
        assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
        let got = git(&team.repo, &["log", "-1", "--format=%P"]);
        assert_eq!(got.trim(), parents, "{mode:?}");
    }
}
