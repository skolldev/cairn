//! Tokens through the Repo service: added, tried, listed, used by every Network Job, and never
//! shown. The remotes are git's own http server on this machine, and the tokens are in a file.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use cairn_repo::{
    AuthFailureKind, Intent, JobKind, JobSnapshot, JobState, PushRequest, Secret, Snapshot,
    TokenStatus, TokensSnapshot,
};
use common::network::{GitServer, Team, commit, push, run, tip, tokens};
use common::{Harness, Seen, git, is_ended, open};

const TOKEN: &str = "github_pat_0123456789abcdef";

/// Everything this binary's tests trace, spans and all.
fn traced() -> &'static Mutex<Vec<u8>> {
    static TRACED: OnceLock<Mutex<Vec<u8>>> = OnceLock::new();
    struct Writer;
    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            TRACED.get().unwrap().lock().unwrap().extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    static INSTALLED: OnceLock<()> = OnceLock::new();
    let traced = TRACED.get_or_init(Mutex::default);
    INSTALLED.get_or_init(|| {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .with_writer(|| Writer)
            .init();
    });
    traced
}

fn add(harness: &Harness, url: &str, token: &str) -> Arc<JobSnapshot> {
    run(
        harness,
        Intent::AddToken {
            url: url.to_owned(),
            username: Some(GitServer::USER.to_owned()),
            token: Secret::new(token).unwrap(),
        },
        &JobKind::AddToken {
            url: url.to_owned(),
        },
    )
}

/// The next list of accounts the service publishes.
fn next_list(harness: &Harness) -> Arc<TokensSnapshot> {
    let seen = harness.drain_until(|s| matches!(s, Snapshot::Tokens(_)));
    seen.into_iter()
        .rev()
        .find_map(|s| match s {
            Snapshot::Tokens(tokens) => Some(tokens),
            _ => None,
        })
        .unwrap()
}

fn list(harness: &Harness) -> Vec<(String, TokenStatus)> {
    harness.service.send(Intent::ShowTokens);
    statuses(&next_list(harness))
}

fn statuses(tokens: &TokensSnapshot) -> Vec<(String, TokenStatus)> {
    assert_eq!(tokens.error, None);
    tokens
        .accounts
        .iter()
        .map(|saved| (saved.account.host().to_owned(), saved.status))
        .collect()
}

#[test]
fn a_token_lets_every_network_job_in_and_shows_nowhere() {
    let traced = traced();
    let team = Team::new();
    let server = GitServer::start(team.dir.path(), TOKEN);
    let url = server.url("remote.git");
    let host = url.split('/').nth(2).unwrap().to_owned();
    git(&team.repo, &["remote", "set-url", "origin", &url]);
    let harness = Harness::start_with_tokens(tokens(team.dir.path()));
    let mut jobs = Vec::new();
    open(&harness, &team.repo);

    // The control: without the token there is no way in.
    let fetch = run(&harness, Intent::Fetch, &JobKind::Fetch);
    let failure = fetch.auth_failure().expect("an authentication failure");
    assert_eq!(failure.kind, AuthFailureKind::NoCredentials);
    assert_eq!(failure.host, Some(host.clone()));
    jobs.push(fetch);

    let added = add(&harness, &url, TOKEN);
    assert_eq!(added.state, JobState::Done(Ok(())), "{added:?}");
    jobs.push(added);
    assert_eq!(list(&harness), [(host.clone(), TokenStatus::Accepted)]);

    let new = team.coworker_pushes("main");
    let fetch = run(&harness, Intent::Fetch, &JobKind::Fetch);
    assert_eq!(fetch.state, JobState::Done(Ok(())), "{fetch:?}");
    assert_eq!(tip(&team.repo, "refs/remotes/origin/main"), new);
    jobs.push(fetch);

    git(&team.repo, &["switch", "-q", "-c", "mine"]);
    let mine = commit(&team.repo, "mine");
    let pushed = push(
        &harness,
        PushRequest::Branch {
            branch: "mine".to_owned(),
            remote: "origin".to_owned(),
            to: "mine".to_owned(),
            set_upstream: true,
            force_with_lease: false,
            tags: false,
        },
    );
    assert_eq!(pushed.state, JobState::Done(Ok(())), "{pushed:?}");
    assert_eq!(team.on_remote("refs/heads/mine"), mine);
    jobs.push(pushed);

    // Credentials in the URL itself are used as git uses them, and shown no more than the token.
    for (name, url) in [
        ("with", url.replace("://", &format!("://octo:{TOKEN}@"))),
        ("without", url.clone()),
    ] {
        let into = team.dir.path().join(name);
        let kind = JobKind::Clone {
            url: server.url("remote.git"),
            into: into.clone(),
        };
        let cloned = run(
            &harness,
            Intent::Clone {
                url,
                into: into.clone(),
            },
            &kind,
        );
        assert_eq!(cloned.state, JobState::Done(Ok(())), "{cloned:?}");
        assert_eq!(tip(&into, "refs/remotes/origin/mine"), mine);
        jobs.push(cloned);
    }

    // The remote stops taking it. The list says so without being asked for again.
    server.change_password("another");
    harness.service.send(Intent::Fetch);
    let mut seen = Seen::default();
    seen.until(&harness, |s| s.nth(0).is_some_and(|j| is_ended(j)));
    let fetch = seen.nth(0).unwrap().clone();
    let failure = fetch.auth_failure().expect("an authentication failure");
    assert_eq!(failure.kind, AuthFailureKind::Rejected);
    jobs.push(fetch);
    let listed = seen.all.iter().find_map(|s| match s {
        Snapshot::Tokens(tokens) => Some(statuses(tokens)),
        _ => None,
    });
    assert_eq!(listed, Some(vec![(host, TokenStatus::Rejected)]));

    // Nor in the error of a clone whose URL holds it.
    let into = team.dir.path().join("refused");
    let kind = JobKind::Clone {
        url: url.clone(),
        into: into.clone(),
    };
    let url = url.replace("://", &format!("://octo:{TOKEN}@"));
    let refused = run(&harness, Intent::Clone { url, into }, &kind);
    assert!(refused.auth_failure().is_some(), "{refused:?}");
    jobs.push(refused);

    let shown = format!("{jobs:?}");
    let log = String::from_utf8_lossy(&traced.lock().unwrap()).into_owned();
    // The controls: the Jobs hold git's output, and the log their spans.
    assert!(shown.contains("Authentication failed"), "{shown}");
    assert!(log.contains("add_token") && log.contains("network_job"));
    // Seen red when a clone's Job keeps the URL as it was given.
    for text in [shown, log] {
        assert!(!text.contains(TOKEN), "{text}");
    }
}

#[test]
fn a_refused_token_isnt_kept_and_leaves_the_one_before_in_place() {
    let team = Team::new();
    let server = GitServer::start(team.dir.path(), TOKEN);
    let url = server.url("remote.git");
    let harness = Harness::start_with_tokens(tokens(team.dir.path()));
    // No repository is open: none is needed.

    let refused = add(&harness, &url, "wrong");
    let failure = refused.auth_failure().expect("an authentication failure");
    assert_eq!(failure.kind, AuthFailureKind::Rejected);
    assert!(!format!("{refused:?}").contains("wrong"));
    // Seen red without the removal after a failed check.
    assert_eq!(list(&harness), []);

    let added = add(&harness, &url, TOKEN);
    assert_eq!(added.state, JobState::Done(Ok(())), "{added:?}");
    assert!(add(&harness, &url, "wrong").auth_failure().is_some());
    // The old one still opens the door.
    let into = team.dir.path().join("clone");
    let kind = JobKind::Clone {
        url: url.clone(),
        into: into.clone(),
    };
    let cloned = run(&harness, Intent::Clone { url, into }, &kind);
    assert_eq!(cloned.state, JobState::Done(Ok(())), "{cloned:?}");
}

#[test]
fn a_token_for_a_whole_host_is_saved_untried_and_can_be_removed() {
    let team = Team::new();
    let harness = Harness::start_with_tokens(tokens(team.dir.path()));

    // Nothing listens there, so trying it would fail.
    let added = add(&harness, "https://localhost:1", TOKEN);
    assert_eq!(added.state, JobState::Done(Ok(())), "{added:?}");
    let ssh = add(&harness, "ssh://git@localhost/r", TOKEN);
    assert_eq!(
        ssh.state,
        JobState::Done(Err("a token needs an https:// URL".to_owned()))
    );

    harness.service.send(Intent::ShowTokens);
    let listed = next_list(&harness);
    assert_eq!(
        statuses(&listed),
        [("localhost:1".to_owned(), TokenStatus::Unused)]
    );
    harness
        .service
        .send(Intent::RemoveToken(listed.accounts[0].account.clone()));
    assert_eq!(statuses(&next_list(&harness)), []);
    let kept = std::fs::read_to_string(team.dir.path().join("accounts.tokens")).unwrap();
    assert!(!kept.contains(TOKEN), "{kept}");
}

#[test]
fn a_service_with_no_place_for_tokens_says_so() {
    let harness = Harness::start();

    let added = add(&harness, "https://localhost:1", TOKEN);
    assert!(matches!(added.state, JobState::Done(Err(_))), "{added:?}");
    harness.service.send(Intent::ShowTokens);
    let listed = next_list(&harness);

    assert!(listed.error.is_some() && listed.accounts.is_empty());
}
