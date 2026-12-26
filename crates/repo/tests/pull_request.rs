//! Fetching a pull request's commits: they are here afterwards, and nothing says that they came.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use cairn_repo::{Comparison, Intent, JobKind, JobState, Oid, PullFetch, Snapshot};
use common::network::{Team, commit, run, tip};
use common::{
    Harness, Release, Seen, git, git_output, is_ended, open, slash, slow_remote,
    wait_until_network_job_is_waiting, wrapper_runs,
};

/// What `team`'s pull request #7 is, with its head at `head` and its target at `target`.
fn seven(head: &str, target: &str) -> PullFetch {
    PullFetch {
        remote: "origin".to_owned(),
        number: 7,
        refs: vec!["refs/pull/7/head".to_owned()],
        target: "main".to_owned(),
        commits: vec![Oid::from_hex(head), Oid::from_hex(target)],
    }
}

/// Commits a file to HEAD as the coworker, and pushes it to `to` on the remote alone.
fn propose(team: &Team, file: &str, to: &str) -> String {
    std::fs::write(team.coworker.join(file), "new\n").unwrap();
    git(&team.coworker, &["add", "-A"]);
    let id = commit(&team.coworker, file);
    git(
        &team.coworker,
        &["push", "-q", "-f", "origin", &format!("HEAD:{to}")],
    );
    id
}

fn fetch(harness: &Harness, pull: &PullFetch) -> JobState {
    let kind = JobKind::FetchPull(pull.clone());
    run(harness, Intent::FetchPull(pull.clone()), &kind)
        .state
        .clone()
}

fn fails(harness: &Harness, pull: &PullFetch) -> String {
    match fetch(harness, pull) {
        JobState::Done(Err(error)) => error,
        state => panic!("it must fail: {state:?}"),
    }
}

const DONE: JobState = JobState::Done(Ok(()));

fn is_here(repo: &Path, commit: &str) -> bool {
    // Never `cat-file`, which would fetch it in a partial clone.
    let args = ["rev-list", "--no-walk", "--missing=allow-any"];
    let out = git_output(repo, &[&args[..], &["--ignore-missing", commit]].concat());
    !out.stdout.is_empty()
}

/// All that a fetch can leave behind but objects.
fn traces(repo: &Path) -> String {
    let refs = git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
        ],
    );
    let there = |file: &str| repo.join(".git").join(file).exists();
    format!(
        "{refs}{} {} {}",
        there("FETCH_HEAD"),
        there("shallow"),
        common::commit_graph_exists(repo)
    )
}

#[test]
fn its_commits_come_and_leave_no_trace() {
    let team = Team::new();
    team.coworker_pushes("old");
    git(&team.repo, &["fetch", "-q"]);
    std::fs::remove_file(team.repo.join(".git/FETCH_HEAD")).unwrap();
    // As after `git remote add`, which newer git fills in on a fetch.
    git(&team.repo, &["remote", "set-head", "origin", "--delete"]);
    for (key, value) in [
        ("fetch.prune", "true"),
        ("fetch.pruneTags", "true"),
        ("fetch.writeCommitGraph", "true"),
        ("remote.origin.tagOpt", "--tags"),
    ] {
        git(&team.repo, &["config", key, value]);
    }
    git(&team.repo, &["tag", "mine"]);
    // Everything a fetch would do something about.
    git(&team.coworker, &["switch", "-q", "main"]);
    let head = propose(&team, "proposed", "refs/pull/7/head");
    git(&team.coworker, &["reset", "-q", "--hard", "HEAD~"]);
    let target = propose(&team, "meanwhile", "refs/heads/main");
    git(&team.coworker, &["push", "-q", "origin", ":old"]);
    git(&team.coworker, &["tag", "v1"]);
    git(&team.coworker, &["push", "-q", "origin", "v1"]);
    let harness = Harness::start();
    open(&harness, &team.repo);
    let before = traces(&team.repo);

    assert_eq!(fetch(&harness, &seven(&head, &target)), DONE);

    assert!(is_here(&team.repo, &head) && is_here(&team.repo, &target));
    // Seen red: without `--refmap=`, origin/main moved, and without `--no-tags` v1 came.
    assert_eq!(traces(&team.repo), before);

    // They can be compared, though no ref has them.
    let comparison = Comparison {
        from: Oid::from_hex(&*target),
        to: Oid::from_hex(&*head),
        merge_base: true,
    };
    harness
        .service
        .send(Intent::ShowComparison(Some(comparison)));
    let seen = harness.drain_until(|s| matches!(s, Snapshot::Comparison(_)));
    let Some(Snapshot::Comparison(compared)) = seen.last() else {
        panic!("{seen:?}");
    };
    let compared = compared.result.as_ref().unwrap();
    assert_eq!(compared.files.len(), 1, "{:?}", compared.files);

    // The control: the user's own fetch does it all.
    let own = run(&harness, Intent::Fetch, &JobKind::Fetch);
    assert_eq!(own.state, DONE, "{own:?}");
    let tracked = |name: &str| tip(&team.repo, &format!("refs/remotes/origin/{name}"));
    assert_eq!((tracked("main"), tracked("old")), (target, String::new()));
    assert!(!tip(&team.repo, "refs/tags/v1").is_empty());
    assert!(tip(&team.repo, "refs/tags/mine").is_empty());
    assert!(team.repo.join(".git/FETCH_HEAD").exists());
}

/// No Slot shows what came, so no Slot is read again.
#[test]
fn nothing_is_read_again_afterwards() {
    common::trace::install();
    let team = Team::new();
    let head = propose(&team, "proposed", "refs/pull/7/head");
    let target = team.on_remote("refs/heads/main");
    let harness = Harness::start();
    open(&harness, &team.repo);
    // Each Snapshot names what asked for it, so the watcher's don't count.
    let read_by = |seen: &Seen, kind: &JobKind| {
        let job = seen.job(kind).filter(|job| job.state == DONE);
        let asked = job.map(|job| job.span.id().expect("a subscriber is installed"));
        let mut refs = seen.all.iter().filter_map(common::refs_of);
        asked.is_some() && refs.any(|refs| refs.span.id() == asked)
    };
    let mut seen = Seen::default();

    let pull = seven(&head, &target);
    let kind = JobKind::FetchPull(pull.clone());
    harness.service.send(Intent::FetchPull(pull));
    seen.until(&harness, |s| s.job(&kind).is_some_and(|j| is_ended(j)));
    // Nothing marks a refresh that was never queued, so this waits.
    std::thread::sleep(Duration::from_millis(300));
    seen.drain_now(&harness);
    // Seen red: with the refresh of refs that every other Network Job ends with.
    assert!(!read_by(&seen, &kind));
    assert_eq!(seen.job(&kind).unwrap().state, DONE);
    // The control.
    harness.service.send(Intent::Fetch);
    seen.until(&harness, |seen| read_by(seen, &JobKind::Fetch));
}

#[test]
fn a_pull_request_that_is_here_needs_no_network() {
    let team = Team::new();
    let head = propose(&team, "proposed", "refs/pull/7/head");
    let target = team.on_remote("refs/heads/main");
    let harness = Harness::start();
    open(&harness, &team.repo);
    let pull = seven(&head, &target);
    assert_eq!(fetch(&harness, &pull), DONE);
    std::fs::rename(&team.remote, team.dir.path().join("moved")).unwrap();

    assert_eq!(fetch(&harness, &pull), DONE);

    // The control, which also shows that git explains what isn't about this pull request.
    let error = fails(&harness, &seven(&"1".repeat(40), &target));
    assert!(
        error.contains("does not appear to be a git repository"),
        "{error}"
    );
}

#[test]
fn a_ref_without_the_head_isnt_the_end() {
    let team = Team::new();
    let head = propose(&team, "proposed", "refs/heads/proposed");
    propose(&team, "merged", "refs/pull/7/merge");
    git(&team.coworker, &["push", "-q", "origin", ":proposed"]);
    let target = team.on_remote("refs/heads/main");
    let harness = Harness::start();
    open(&harness, &team.repo);
    // A server that gives out nothing but what its refs have, so that no id helps.
    git(&team.repo, &["config", "protocol.version", "0"]);
    let mut pull = seven(&head, &target);

    // The first is gone, as when the branch was deleted. The second one never had it.
    pull.refs = vec!["refs/heads/gone".to_owned(), "refs/heads/main".to_owned()];
    let error = fails(&harness, &pull);
    let said = format!("origin has no {} any more", &head[..8]);
    assert!(error.starts_with(&said), "{error}");

    pull.refs.push("refs/pull/7/merge".to_owned());
    assert_eq!(fetch(&harness, &pull), DONE);
    assert!(is_here(&team.repo, &head));
}

#[test]
fn a_target_that_was_deleted_or_pushed_over_is_asked_for_by_its_id() {
    let team = Team::new();
    let head = propose(&team, "proposed", "refs/pull/7/head");
    git(&team.coworker, &["reset", "-q", "--hard", "HEAD~"]);
    let target = propose(&team, "pushed over", "refs/heads/main");
    git(&team.coworker, &["reset", "-q", "--hard", "HEAD~"]);
    propose(&team, "instead", "refs/heads/main");
    git(&team.repo, &["config", "protocol.version", "0"]);
    let harness = Harness::start();
    open(&harness, &team.repo);
    let pull = seven(&head, &target);

    // Only a server that gives it out.
    let error = fails(&harness, &pull);
    let said = format!("origin has no {} any more", &target[..8]);
    assert!(error.starts_with(&said), "{error}");
    assert!(is_here(&team.repo, &head), "what there was has come");
    git(
        &team.remote,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    assert_eq!(fetch(&harness, &pull), DONE);
    assert!(is_here(&team.repo, &target));

    // With the target here, a branch that is gone keeps nothing back.
    git(&team.remote, &["update-ref", "-d", "refs/heads/main"]);
    git(
        &team.remote,
        &["config", "uploadpack.allowAnySHA1InWant", "false"],
    );
    git(&team.coworker, &["reset", "-q", "--hard", &head]);
    let newer = propose(&team, "newer", "refs/pull/7/head");
    assert_eq!(fetch(&harness, &seven(&newer, &target)), DONE);
}

#[test]
fn it_can_be_stopped() {
    let f = slow_remote();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    let before = traces(&f.repo);
    let mut pull = seven(&f.new, &f.old);
    pull.refs = vec![format!("refs/heads/{}", f.branch)];
    let kind = JobKind::FetchPull(pull.clone());
    harness.service.send(Intent::FetchPull(pull));
    let mut seen = Seen::default();
    wait_until_network_job_is_waiting(&mut seen, &harness, &kind);

    harness
        .service
        .send(Intent::Stop(seen.job(&kind).unwrap().id));

    seen.until(&harness, |s| s.job(&kind).is_some_and(|j| is_ended(j)));
    assert_eq!(seen.job(&kind).unwrap().state, JobState::Stopped);
    assert!(!is_here(&f.repo, &f.new));
    assert_eq!(traces(&f.repo), before);
    // It ends there, and doesn't go on with the next way to ask.
    assert_eq!(wrapper_runs(&f.log), 1);
}

#[test]
fn none_starts_after_a_quit() {
    let team = Team::new();
    let head = propose(&team, "proposed", "refs/pull/7/head");
    let target = team.on_remote("refs/heads/main");
    let harness = Harness::start();
    open(&harness, &team.repo);
    harness.service.send(Intent::Quit);

    let error = fails(&harness, &seven(&head, &target));

    assert_eq!(error, "no repository is open");
    assert!(!is_here(&team.repo, &head));
}

#[test]
fn its_submodules_stay_as_they_are() {
    let team = Team::new();
    let library = team.dir.path().join("library");
    git(team.dir.path(), &["init", "-q", "-b", "main", "library"]);
    commit(&library, "first");
    let allow = ["-c", "protocol.file.allow=always"];
    let url = slash(&library);
    let add = ["submodule", "--quiet", "add", &url, "library"];
    git(&team.coworker, &[&allow[..], &add].concat());
    let target = propose(&team, "with a library", "refs/heads/main");
    git(&team.repo, &["pull", "-q"]);
    let init = ["submodule", "--quiet", "update", "--init"];
    git(&team.repo, &[&allow[..], &init].concat());
    git(&team.repo, &["config", "fetch.recurseSubmodules", "true"]);
    git(&team.repo, &["config", "protocol.file.allow", "always"]);
    let newer = commit(&library, "second");
    git(&team.coworker.join("library"), &["pull", "-q"]);
    let head = propose(&team, "a newer library", "refs/pull/7/head");
    let harness = Harness::start();
    open(&harness, &team.repo);

    assert_eq!(fetch(&harness, &seven(&head, &target)), DONE);

    // Seen red: without `--no-recurse-submodules`.
    assert!(!is_here(&team.repo.join("library"), &newer));
    // The control.
    run(&harness, Intent::Fetch, &JobKind::Fetch);
    assert!(is_here(&team.repo.join("library"), &newer));
}

/// A clone of the remote through its server, which a plain path would leave out, and a file with
/// a line for each time it was asked.
fn clone_with(team: &Team, options: &[&str]) -> (PathBuf, PathBuf) {
    let url = format!("file://{}", slash(&team.remote));
    let clone = ["clone", "-q"];
    git(
        team.dir.path(),
        &[&clone[..], options, &[&url, "other"]].concat(),
    );
    let repo = team.dir.path().join("other");
    let (log, script) = (team.dir.path().join("log"), team.dir.path().join("pack.sh"));
    let text = format!(
        "echo run >> '{}'\nexec git upload-pack \"$@\"\n",
        slash(&log)
    );
    std::fs::write(&script, text).unwrap();
    let wrapper = format!("sh '{}'", slash(&script));
    git(&repo, &["config", "remote.origin.uploadpack", &wrapper]);
    (repo, log)
}

/// A clone without its files gets a commit it lacks from the remote when somebody only looks for
/// it, with all of its history.
#[test]
fn a_partial_clone_is_asked_for_what_it_lacks_and_fetches_nothing_else() {
    let team = Team::new();
    git(&team.remote, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &team.remote,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let (repo, log) = clone_with(&team, &["--filter=blob:none"]);
    let head = propose(&team, "proposed", "refs/pull/7/head");
    let target = team.on_remote("refs/heads/main");
    let harness = Harness::start();
    open(&harness, &repo);

    assert_eq!(fetch(&harness, &seven(&head, &target)), DONE);

    // Seen red: with a `cat-file -e` for each commit in `missing`, which fetched them first.
    assert_eq!(wrapper_runs(&log), 1);
    let blob = format!("{head}:proposed");
    let id = git(&team.coworker, &["rev-parse", &blob]);
    let missing = git(&repo, &["rev-list", "--objects", "--missing=print", &head]);
    assert!(missing.contains(&format!("?{}", id.trim())), "{missing}");
}

#[test]
fn a_shallow_clone_that_ends_too_early_says_so() {
    let team = Team::new();
    let early = propose(&team, "early", "refs/pull/7/head");
    git(&team.coworker, &["reset", "-q", "--hard", "HEAD~"]);
    let target = propose(&team, "meanwhile", "refs/heads/main");
    let late = propose(&team, "late", "refs/pull/8/head");
    let (repo, _) = clone_with(&team, &["--depth=1"]);
    let harness = Harness::start();
    open(&harness, &repo);
    let shallow = || std::fs::read_to_string(repo.join(".git/shallow")).unwrap();
    let before = (shallow(), traces(&repo));

    let mut pull = seven(&late, &target);
    pull.refs = vec!["refs/pull/8/head".to_owned()];
    assert_eq!(fetch(&harness, &pull), DONE);
    let error = fails(&harness, &seven(&early, &target));

    assert!(error.contains("git fetch --unshallow origin"), "{error}");
    assert_eq!((shallow(), traces(&repo)), before);
    // What it says to do helps.
    git(&repo, &["fetch", "-q", "--unshallow", "origin"]);
    assert_eq!(fetch(&harness, &seven(&early, &target)), DONE);
}

/// A forge is somebody else's computer, and git takes much more than names where it takes one.
#[test]
fn what_the_forge_says_is_never_a_refspec_or_an_option() {
    let team = Team::new();
    let head = propose(&team, "proposed", "refs/pull/7/head");
    let target = team.on_remote("refs/heads/main");
    let harness = Harness::start();
    open(&harness, &team.repo);
    let good = seven(&head, &target);
    let written = team.dir.path().join("written");
    let hostile = [
        PullFetch {
            refs: vec!["refs/pull/7/head:refs/heads/owned".to_owned()],
            ..good.clone()
        },
        PullFetch {
            refs: vec!["--upload-pack=touch owned".to_owned()],
            ..good.clone()
        },
        PullFetch {
            target: "main:refs/heads/owned".to_owned(),
            commits: vec![Oid::from_hex(&*head), Oid::from_hex("1".repeat(40))],
            ..good.clone()
        },
        PullFetch {
            commits: vec![Oid::from_hex(format!("--output={}", slash(&written)))],
            ..good.clone()
        },
        PullFetch {
            commits: vec![Oid::from_hex("")],
            ..good.clone()
        },
    ];
    let before = traces(&team.repo);
    for pull in &hostile {
        let error = fails(&harness, pull);
        assert!(error.starts_with("The forge describes #7"), "{error}");
    }
    // Seen red: without `is_plain_ref`, the first made the branch.
    assert_eq!(traces(&team.repo), before);
    assert!(!written.exists());
}
