//! Push Intent to a Network Job: the Snapshots say a push is running, so `app` can ask
//! before quitting, what each request sends, and why a remote turned it down.

mod common;

use cairn_repo::{Intent, JobKind, JobState, Oid, PushRejection, PushRequest};
use common::network::{Team, commit, push, tip};
use common::{
    Harness, Release, Seen, git, is_ended, make_executable, open, slow_remote,
    wait_until_network_job_is_waiting,
};

const ORIGIN: &str = "origin";

/// A push of `branch` to `to` on `origin`, with nothing else asked for.
fn branch(branch: &str, to: &str) -> PushRequest {
    PushRequest::Branch {
        branch: branch.to_owned(),
        remote: ORIGIN.to_owned(),
        to: to.to_owned(),
        set_upstream: false,
        force_with_lease: false,
        tags: false,
    }
}

fn forced(name: &str, to: &str) -> PushRequest {
    let mut request = branch(name, to);
    if let PushRequest::Branch {
        force_with_lease, ..
    } = &mut request
    {
        *force_with_lease = true;
    }
    request
}

fn overwrite(name: &str, to: &str, expected: &str) -> PushRequest {
    PushRequest::Overwrite {
        branch: name.to_owned(),
        remote: ORIGIN.to_owned(),
        to: to.to_owned(),
        expected: Oid::from_hex(expected),
    }
}

/// Opens the user's repository of `team`.
fn opened(team: &Team) -> Harness {
    let harness = Harness::start();
    open(&harness, &team.repo);
    harness
}

#[track_caller]
fn succeeds(harness: &Harness, request: PushRequest) {
    let job = push(harness, request);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_eq!(job.push_rejected(), None);
}

#[track_caller]
fn rejected(harness: &Harness, request: PushRequest) -> PushRejection {
    let job = push(harness, request);
    job.push_rejected()
        .unwrap_or_else(|| panic!("not recognised as rejected: {job:?}"))
}

#[test]
fn a_push_is_reported_as_running_and_updates_the_remote() {
    let f = slow_remote();
    let tip = f.commit_to_push();
    let harness = Harness::start();
    let _release = Release(&f.release);
    let opened = open(&harness, &f.repo);

    harness.service.send(Intent::Push(PushRequest::Configured));
    let mut seen = Seen::default();
    wait_until_network_job_is_waiting(&mut seen, &harness, &JobKind::Push(PushRequest::Configured));
    // Blocked in the wrapper, git on the remote hasn't run yet.
    assert!(!f.remote_has_pushed());

    std::fs::write(&f.release, "").unwrap();
    seen.until(&harness, |s| {
        s.job(&JobKind::Push(PushRequest::Configured))
            .is_some_and(|j| is_ended(j))
    });
    let job = seen.job(&JobKind::Push(PushRequest::Configured)).unwrap();
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    // Seen red: a Job that runs anything but `git push` leaves the remote without it.
    assert_eq!(git(&f.remote, &["rev-parse", "refs/heads/pushed"]), tip);
    // The refs shown follow, and with them the counts.
    seen.until(&harness, |s| {
        s.refs_after(opened.refs).is_some_and(|refs| {
            let remote = &refs.result.as_ref().unwrap().remote;
            remote.iter().any(|r| {
                r.name.as_str() == "refs/remotes/origin/pushed" && r.target.as_str() == tip.trim()
            })
        })
    });
}

#[test]
fn a_first_push_sets_the_upstream_and_brings_the_tags_along() {
    let team = Team::new();
    git(&team.repo, &["switch", "-q", "-c", "mine"]);
    // A tag of the same name, which a short refspec would be ambiguous with.
    git(&team.repo, &["tag", "mine", "HEAD"]);
    let new = commit(&team.repo, "new");
    git(&team.repo, &["tag", "-a", "-m", "release", "v1"]);
    git(&team.repo, &["tag", "lightweight"]);
    let harness = opened(&team);

    assert_eq!(
        rejected(&harness, PushRequest::Configured),
        PushRejection::NoUpstream
    );
    let mut request = branch("mine", "theirs");
    if let PushRequest::Branch {
        set_upstream, tags, ..
    } = &mut request
    {
        (*set_upstream, *tags) = (true, true);
    }
    succeeds(&harness, request);

    assert_eq!(team.on_remote("refs/heads/theirs"), new);
    assert_eq!(
        git(&team.repo, &["rev-parse", "--abbrev-ref", "mine@{u}"]).trim(),
        "origin/theirs"
    );
    assert_ne!(team.on_remote("refs/tags/v1"), "");
    assert_eq!(team.on_remote("refs/tags/lightweight"), "");
}

#[test]
fn a_push_behind_the_remote_is_rejected_whether_or_not_it_was_fetched() {
    let team = Team::new();
    team.coworker_pushes("main");
    commit(&team.repo, "mine");
    let harness = opened(&team);

    assert_eq!(
        rejected(&harness, branch("main", "main")),
        PushRejection::Behind
    );
    git(&team.repo, &["fetch", "-q"]);
    assert_eq!(
        rejected(&harness, branch("main", "main")),
        PushRejection::Behind
    );
}

/// Also where the branch has another name on the remote, for which git's own check looks in the
/// wrong reflog.
#[test]
fn a_forced_push_replaces_what_the_branch_had_and_never_a_coworkers_commit() {
    for to in ["main", "renamed"] {
        let team = Team::new();
        let harness = opened(&team);
        commit(&team.repo, "mine");
        // Nothing to replace yet, where the name is new.
        succeeds(&harness, forced("main", to));

        git(
            &team.repo,
            &["commit", "-q", "--amend", "--allow-empty", "-m", "amended"],
        );
        let amended = tip(&team.repo, "refs/heads/main");
        assert_eq!(
            rejected(&harness, branch("main", to)),
            PushRejection::Behind
        );
        succeeds(&harness, forced("main", to));
        let on_remote = format!("refs/heads/{to}");
        assert_eq!(team.on_remote(&on_remote), amended);

        let theirs = team.coworker_pushes(to);
        assert_eq!(
            rejected(&harness, forced("main", to)),
            PushRejection::StaleLease
        );
        // As an automatic fetch would. Seen red with `--force-with-lease` alone for one name, and
        // without the search in the reflog for the other: it replaces the coworker's commit.
        git(&team.repo, &["fetch", "-q"]);
        assert_eq!(
            rejected(&harness, forced("main", to)),
            PushRejection::StaleLease
        );
        assert_eq!(team.on_remote(&on_remote), theirs);

        // The user has seen that commit and confirmed, but not what came after it.
        let later = team.coworker_pushes(to);
        assert_eq!(
            rejected(&harness, overwrite("main", to, &theirs)),
            PushRejection::StaleLease
        );
        succeeds(&harness, overwrite("main", to, &later));
        assert_eq!(team.on_remote(&on_remote), amended);
    }
}

#[test]
fn a_remote_branch_is_deleted_only_with_the_commits_the_user_saw() {
    let team = Team::new();
    let seen = team.coworker_pushes("old");
    git(&team.repo, &["fetch", "-q"]);
    let later = team.coworker_pushes("old");
    // Only the branch goes, and not this.
    git(&team.coworker, &["tag", "old"]);
    git(&team.coworker, &["push", "-q", "origin", "refs/tags/old"]);
    let harness = opened(&team);
    let request = |expected: &str| PushRequest::DeleteBranch {
        remote: ORIGIN.to_owned(),
        branch: "old".to_owned(),
        expected: Oid::from_hex(expected),
    };

    // Seen red without the lease: the coworker's second commit goes with the branch. And after the
    // fetch with a lease that names no commit: nobody had looked at what it brought.
    for fetched in [false, true] {
        if fetched {
            git(&team.repo, &["fetch", "-q"]);
        }
        assert_eq!(
            rejected(&harness, request(&seen)),
            PushRejection::StaleLease
        );
        assert_eq!(team.on_remote("refs/heads/old"), later);
    }
    succeeds(&harness, request(&later));
    assert_eq!(team.on_remote("refs/heads/old"), "");
    assert_eq!(tip(&team.repo, "refs/remotes/origin/old"), "");
    assert_ne!(team.on_remote("refs/tags/old"), "");
}

#[test]
fn a_tag_is_pushed_and_deleted_alone_and_never_replaced() {
    let team = Team::new();
    git(&team.repo, &["branch", "v1"]);
    git(&team.repo, &["tag", "v1"]);
    let harness = opened(&team);
    let tag = PushRequest::Tag {
        remote: ORIGIN.to_owned(),
        tag: "v1".to_owned(),
    };

    succeeds(&harness, tag.clone());
    let pushed = team.on_remote("refs/tags/v1");
    assert_eq!(pushed, tip(&team.repo, "refs/tags/v1"));
    assert_eq!(team.on_remote("refs/heads/v1"), "");

    commit(&team.repo, "later");
    git(&team.repo, &["tag", "-f", "v1"]);
    assert_eq!(rejected(&harness, tag), PushRejection::TagExists);
    assert_eq!(team.on_remote("refs/tags/v1"), pushed);

    succeeds(
        &harness,
        PushRequest::DeleteTag {
            remote: ORIGIN.to_owned(),
            tag: "v1".to_owned(),
        },
    );
    assert_eq!(team.on_remote("refs/tags/v1"), "");
    assert_ne!(tip(&team.repo, "refs/tags/v1"), "");
}

#[test]
fn what_the_remote_prints_gives_links_and_its_refusal_a_reason() {
    let team = Team::new();
    let hook = team.remote.join("hooks/update");
    std::fs::write(
        &hook,
        "#!/bin/sh\n\
         echo 'Create a pull request by visiting:'\n\
         echo \"  https://forge.example/pull/new/${1#refs/heads/}\"\n\
         [ \"$1\" != refs/heads/protected ]\n",
    )
    .unwrap();
    make_executable(&hook);
    let harness = opened(&team);

    let job = push(&harness, branch("main", "topic"));
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_eq!(
        job.remote_links(),
        ["https://forge.example/pull/new/topic"],
        "{}",
        job.output
    );

    let job = push(&harness, branch("main", "protected"));
    assert_eq!(
        job.push_rejected(),
        Some(PushRejection::Refused("hook declined".to_owned())),
        "{job:?}"
    );
    assert_eq!(job.auth_failure(), None);

    let deletion = PushRequest::DeleteBranch {
        remote: ORIGIN.to_owned(),
        branch: "main".to_owned(),
        expected: Oid::from_hex(tip(&team.repo, "refs/remotes/origin/main")),
    };
    assert_eq!(
        rejected(&harness, deletion),
        PushRejection::Refused("deletion of the current branch prohibited".to_owned())
    );
}
