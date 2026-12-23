//! Fetches nobody asked for: when the service starts one, and what keeps it from it.

mod common;

use std::time::Duration;

use cairn_repo::{Intent, JobId, JobKind, JobState, Snapshot};
use common::network::{Server, Team, run, tip, tokens};
use common::{
    Harness, Release, Seen, git, is_ended, open, slow_remote, wait_until_network_job_is_waiting,
    wrapper_runs,
};

const OFTEN: Option<Duration> = Some(Duration::from_millis(100));
/// Long enough for several automatic fetches to begin.
const A_WHILE: Duration = Duration::from_millis(800);

/// The ids of the automatic fetches seen that ended.
fn automatic(seen: &Seen) -> Vec<JobId> {
    seen.jobs
        .values()
        .filter(|job| job.automatic && is_ended(job))
        .map(|job| job.id)
        .collect()
}

#[test]
fn an_automatic_fetch_brings_new_commits_until_it_is_turned_off() {
    let team = Team::new();
    let new = team.coworker_pushes("main");
    let harness = Harness::start();
    let opened = open(&harness, &team.repo);

    harness.service.send(Intent::AutoFetch(OFTEN));
    let mut seen = Seen::default();
    seen.until(&harness, |s| {
        automatic(s).len() > 1
            && s.refs_after(opened.refs).is_some_and(|refs| {
                let refs = refs.result.as_ref().unwrap();
                refs.remote.iter().any(|r| r.target.as_str() == new)
            })
    });

    assert!(seen.jobs.values().all(|j| j.kind == JobKind::Fetch));
    // What the user fetched last is still what `git merge FETCH_HEAD` merges. Seen red without
    // `--no-write-fetch-head`.
    assert!(!team.repo.join(".git/FETCH_HEAD").exists());

    harness.service.send(Intent::AutoFetch(None));
    // One may be running, and it ends before the user's own, which isn't marked.
    let own = run(&harness, Intent::Fetch, &JobKind::Fetch);
    let own = if own.automatic {
        let mut seen = Seen::default();
        seen.until(&harness, |s| {
            s.jobs.values().any(|j| !j.automatic && is_ended(j))
        });
        seen.jobs.values().next_back().unwrap().clone()
    } else {
        own
    };
    assert!(!own.automatic);
    // Nothing marks a fetch that doesn't start, so this waits. The control is the start of this
    // test, where two ended.
    std::thread::sleep(A_WHILE);
    seen.drain_now(&harness);
    assert!(seen.jobs.keys().all(|id| *id <= own.id), "{:?}", seen.jobs);
    assert!(team.repo.join(".git/FETCH_HEAD").exists());
}

#[test]
fn no_automatic_fetch_starts_while_a_network_job_runs() {
    let f = slow_remote();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    harness.service.send(Intent::Fetch);
    let mut seen = Seen::default();
    wait_until_network_job_is_waiting(&mut seen, &harness, &JobKind::Fetch);

    harness.service.send(Intent::AutoFetch(OFTEN));
    // Seen red when the timer doesn't look for other Jobs. The control is the end of this test: as soon as it may, one starts.
    std::thread::sleep(A_WHILE);
    seen.drain_now(&harness);
    assert_eq!(seen.jobs.len(), 1, "{:?}", seen.jobs);
    assert_eq!(wrapper_runs(&f.log), 1);

    std::fs::write(&f.release, "").unwrap();
    seen.until(&harness, |s| !automatic(s).is_empty());
}

#[test]
fn a_remote_that_refuses_is_asked_again_only_after_the_user_fetches() {
    let team = Team::new();
    let head = tip(&team.repo, "refs/heads/main");
    let server = Server::private("octo", "secret", &head);
    git(&team.repo, &["remote", "set-url", "origin", &server.url()]);
    let harness = Harness::start_with_tokens(tokens(team.dir.path()));
    open(&harness, &team.repo);

    harness.service.send(Intent::AutoFetch(OFTEN));
    let mut seen = Seen::default();
    seen.until(&harness, |s| !automatic(s).is_empty());
    let first = &seen.jobs[&automatic(&seen)[0]];
    assert!(first.auth_failure().is_some(), "{first:?}");
    // Seen red when a refusal isn't remembered. The controls are the ends of this test and of the one above.
    let asked = server.seen().len();
    std::thread::sleep(A_WHILE);
    seen.drain_now(&harness);
    assert_eq!(seen.jobs.len(), 1, "{:?}", seen.jobs);
    assert_eq!(server.seen().len(), asked);

    // The user's own is refused as well, so it starts nothing either.
    let own = run(&harness, Intent::Fetch, &JobKind::Fetch);
    assert!(!own.automatic && own.auth_failure().is_some(), "{own:?}");
    std::thread::sleep(A_WHILE);
    let mut later = Seen::default();
    later.drain_now(&harness);
    assert!(later.jobs.is_empty(), "{:?}", later.jobs);

    // With a token there is a reason to try again.
    harness.service.send(Intent::AddToken {
        url: server.url(),
        username: Some("octo".to_owned()),
        token: cairn_repo::Secret::new("secret").unwrap(),
    });
    later.until(&harness, |s| !automatic(s).is_empty());
    let fetched = &later.jobs[&automatic(&later)[0]];
    assert_eq!(fetched.state, JobState::Done(Ok(())), "{fetched:?}");
}

#[test]
fn a_quit_stops_the_automatic_fetch_and_the_ones_to_come() {
    let f = slow_remote();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    harness.service.send(Intent::AutoFetch(OFTEN));
    let mut seen = Seen::default();
    wait_until_network_job_is_waiting(&mut seen, &harness, &JobKind::Fetch);

    harness.service.send(Intent::Quit);
    seen.until(&harness, |s| {
        s.all.iter().any(|s| matches!(s, Snapshot::Quit))
    });

    assert_eq!(seen.nth(0).unwrap().state, JobState::Stopped);
    // Seen red when neither the timer nor its callback heeds the Quit. The control is the first
    // test: without the Quit the next one starts.
    std::thread::sleep(A_WHILE);
    seen.drain_now(&harness);
    assert_eq!(seen.jobs.len(), 1, "{:?}", seen.jobs);
    assert_eq!(wrapper_runs(&f.log), 1);
}
