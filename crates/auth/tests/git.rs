//! Real git asking Cairn for tokens, against a server on this machine.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use cairn_auth::{Account, AuthFailureKind, Secret, TokenStatus, auth_failure};
use cairn_write::{GitVersion, Invocation, JobClass, Output};
use common::{Fixture, Server, basic, git};

const TOKEN: &str = "github_pat_0123456789abcdef";

fn fill(fixture: &Fixture, request: &str) -> Output {
    fixture.with_tokens(&["credential", "fill"], request)
}

/// The value git ended up with for `key` after `credential fill`.
fn filled<'a>(out: &'a Output, key: &str) -> Option<&'a str> {
    std::str::from_utf8(&out.stdout)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
}

#[test]
fn git_sends_the_saved_token_and_the_store_learns_that_it_worked() {
    let fixture = Fixture::new();
    let server = Server::private("octo", TOKEN, &fixture.head);
    fixture.save(&server.url(), "octo", TOKEN);
    assert_eq!(fixture.status(&server.url()), TokenStatus::Unused);

    let out = fixture.with_tokens(&["ls-remote", &server.url()], "");

    assert!(out.status.success(), "{}", out.stderr_text());
    assert!(String::from_utf8_lossy(&out.stdout).contains("refs/heads/main"));
    assert_eq!(server.credentials_seen(), [basic("octo", TOKEN)]);
    assert_eq!(fixture.status(&server.url()), TokenStatus::Accepted);
}

#[test]
fn one_fetch_all_uses_the_token_for_its_host_and_the_users_helper_for_the_rest() {
    let fixture = Fixture::new();
    fixture.users_own_helper();
    let ours = Server::private("octo", TOKEN, &fixture.head);
    let theirs = Server::private("me", "from-the-users-helper", &fixture.head);
    fixture.ok(&["remote", "add", "ours", &ours.url()]);
    fixture.ok(&["remote", "add", "theirs", &theirs.url()]);
    fixture.save(&ours.url(), "octo", TOKEN);

    let out = fixture.with_tokens(&["fetch", "--all", "--prune"], "");

    assert!(out.status.success(), "{}", out.stderr_text());
    // Seen red without the empty scoped helper: the user's answers first, for `ours` too.
    assert_eq!(ours.credentials_seen(), [basic("octo", TOKEN)]);
    // Seen red with an unscoped empty helper: nobody answers for `theirs`.
    assert_eq!(
        theirs.credentials_seen(),
        [basic("me", "from-the-users-helper")]
    );
    for main in ["refs/remotes/ours/main", "refs/remotes/theirs/main"] {
        assert_eq!(fixture.ok(&["rev-parse", main]).trim(), fixture.head);
    }
}

#[test]
fn a_refused_token_fails_fast_is_marked_and_stays_saved() {
    let fixture = Fixture::new();
    let server = Server::private("octo", TOKEN, &fixture.head);
    fixture.save(&server.url(), "octo", "expired");

    let started = Instant::now();
    let out = fixture.with_tokens(&["ls-remote", &server.url()], "");

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(!out.status.success());
    let failure = auth_failure(&out.stderr_text()).expect("an authentication failure");
    assert_eq!(failure.kind, AuthFailureKind::Rejected);
    assert_eq!(failure.host, Some(server.host()));
    assert_eq!(fixture.status(&server.url()), TokenStatus::Rejected);
    let kept = fixture.store.token_for(&server.url()).unwrap().unwrap();
    assert_eq!(kept.token.expose(), "expired");

    // A new token starts over, and works.
    fixture.save(&server.url(), "octo", TOKEN);
    assert_eq!(fixture.status(&server.url()), TokenStatus::Unused);
    let out = fixture.with_tokens(&["ls-remote", &server.url()], "");
    assert!(out.status.success(), "{}", out.stderr_text());
    assert_eq!(fixture.status(&server.url()), TokenStatus::Accepted);
}

#[test]
fn a_host_without_a_token_gets_nothing_from_cairn() {
    let fixture = Fixture::new();
    let known = Server::private("octo", TOKEN, &fixture.head);
    let other = Server::private("octo", TOKEN, &fixture.head);
    fixture.save(&known.url(), "octo", TOKEN);

    let out = fixture.with_tokens(&["ls-remote", &other.url()], "");

    assert!(!out.status.success());
    let failure = auth_failure(&out.stderr_text()).expect("an authentication failure");
    assert_eq!(failure.kind, AuthFailureKind::NoCredentials);
    assert_eq!(failure.host, Some(other.host()));
    assert_eq!(other.credentials_seen(), [""; 0]);
}

#[test]
fn a_remote_that_refuses_a_good_token_is_told_apart_from_a_bad_token() {
    for (status, kind) in [
        ("403 Forbidden", AuthFailureKind::Forbidden),
        ("404 Not Found", AuthFailureKind::NotFound),
    ] {
        let fixture = Fixture::new();
        let server = Server::private_but("octo", TOKEN, status);
        fixture.save(&server.url(), "octo", TOKEN);

        let out = fixture.with_tokens(&["ls-remote", &server.url()], "");

        let failure = auth_failure(&out.stderr_text()).expect("an authentication failure");
        assert_eq!(failure.kind, kind);
        assert_eq!(failure.host, Some(server.host()));
        assert_eq!(fixture.status(&server.url()), TokenStatus::Unused);
    }
}

/// An installed app's path can hold spaces, quotes and letters outside ASCII, and on Windows it
/// has backslashes, which git's shell would eat.
#[test]
fn git_starts_the_helper_from_a_path_with_spaces_quotes_and_umlauts() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Jürgen's $HOME `apps`").join("Cairn & co");
    std::fs::create_dir_all(&app).unwrap();
    let built = Path::new(env!("CARGO_BIN_EXE_cairn-auth-test-helper"));
    let program = app.join(built.file_name().unwrap());
    std::fs::copy(built, &program).unwrap();
    let fixture = Fixture::with_paths(&program, "Jürgen's data/my accounts");
    let server = Server::private("octo", TOKEN, &fixture.head);
    fixture.save(&server.url(), "octo", TOKEN);

    let out = fixture.with_tokens(&["ls-remote", &server.url()], "");

    assert!(out.status.success(), "{}", out.stderr_text());
    assert_eq!(fixture.status(&server.url()), TokenStatus::Accepted);
}

/// `git credential fill` evaluates the config just as a fetch does, with no network.
#[test]
fn azure_devops_tokens_answer_for_their_own_organisation_only() {
    let fixture = Fixture::new();
    fixture.users_own_helper();
    fixture.save("https://dev.azure.com/Contoso", "octo", "contoso-token");
    fixture.save(
        "https://fabrikam.visualstudio.com/x/_git/x",
        "octo",
        "fabrikam-token",
    );

    for (url, token) in [
        (
            "https://dev.azure.com/Contoso/site/_git/site",
            "contoso-token",
        ),
        (
            "https://Contoso@dev.azure.com/Contoso/site/_git/site",
            "contoso-token",
        ),
        (
            "https://contoso.visualstudio.com/site/_git/site",
            "contoso-token",
        ),
        (
            "https://Contoso.visualstudio.com/DefaultCollection/_git/x",
            "contoso-token",
        ),
        ("https://dev.azure.com/fabrikam/x/_git/x", "fabrikam-token"),
        // The controls: the user's own helper still has these.
        (
            "https://dev.azure.com/other/x/_git/x",
            "from-the-users-helper",
        ),
        (
            "https://dev.azure.com/Contoso2/x/_git/x",
            "from-the-users-helper",
        ),
        (
            "https://other.visualstudio.com/x/_git/x",
            "from-the-users-helper",
        ),
        ("https://github.com/Contoso/x", "from-the-users-helper"),
        (
            "http://dev.azure.com/Contoso/x/_git/x",
            "from-the-users-helper",
        ),
    ] {
        let out = fill(&fixture, &format!("url={url}\n\n"));
        assert_eq!(
            filled(&out, "password"),
            Some(token),
            "{url}: {}",
            out.stderr_text()
        );
    }
}

#[test]
fn a_remote_that_spells_the_organisation_differently_still_gets_its_token() {
    let fixture = Fixture::new();
    fixture.save("https://dev.azure.com/contoso", "octo", TOKEN);
    let remote = "https://dev.azure.com/Contoso/site/_git/site";

    let config = fixture.helper.config_args(&fixture.store.list(), &[remote]);
    let out = fixture.run(
        Invocation::new(JobClass::Network, &fixture.repo)
            .args(config)
            .args(["credential", "fill"])
            .stdin(format!("url={remote}\n\n")),
    );

    assert_eq!(
        filled(&out, "password"),
        Some(TOKEN),
        "{}",
        out.stderr_text()
    );
}

#[test]
fn the_token_never_shows_in_arguments_the_environment_traces_or_config() {
    let fixture = Fixture::new();
    let server = Server::private("octo", TOKEN, &fixture.head);
    fixture.save(&server.url(), "octo", TOKEN);
    let traced = format!(
        "alias.traced=!GIT_TRACE=1 GIT_TRACE2=1 GIT_TRACE_CURL=1 git ls-remote {} && env",
        server.url()
    );

    let out = fixture.with_tokens(&["-c", &traced, "traced"], "");

    assert!(out.status.success(), "{}", out.stderr_text());
    assert_eq!(server.credentials_seen(), [basic("octo", TOKEN)]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let config = std::fs::read_to_string(fixture.repo.join(".git/config")).unwrap();
    let index = std::fs::read_to_string(fixture.store.index()).unwrap();
    // The controls: the trace has git's arguments, and `env` the config they became.
    assert!(out.stderr_text().contains("credential-helper"));
    assert!(stdout.contains("GIT_CONFIG_PARAMETERS="));
    let encoded = basic("octo", TOKEN);
    for text in [&*out.stderr_text(), &*stdout, &config, &index] {
        assert!(!text.contains(TOKEN), "{text}");
        assert!(
            !text.contains(encoded.trim_start_matches("Basic ")),
            "{text}"
        );
    }
}

fn check(fixture: &Fixture, account: &Account, url: &str) -> Output {
    let args = fixture.helper.check_args(account, url).unwrap();
    fixture.run(Invocation::new(JobClass::Network, &fixture.repo).args(args))
}

#[test]
fn a_check_uses_only_the_saved_token() {
    let fixture = Fixture::new();
    fixture.users_own_helper();
    let server = Server::private("me", "from-the-users-helper", &fixture.head);
    let account = fixture.save(&server.url(), "octo", TOKEN);
    // A token pasted into the URL would be tried first, and would show in git's arguments.
    let url = server
        .url()
        .replace("http://", "http://me:from-the-users-helper@");

    let out = check(&fixture, &account, &url);

    assert!(!out.status.success());
    assert_eq!(server.credentials_seen(), [basic("octo", TOKEN)]);
    assert_eq!(fixture.status(&server.url()), TokenStatus::Rejected);
    let args = fixture.helper.check_args(&account, &url).unwrap();
    assert!(!format!("{args:?}").contains("from-the-users-helper"));

    // Nor may the user's helper answer where the token doesn't apply, as after a redirect.
    let elsewhere = Server::private("me", "from-the-users-helper", &fixture.head);
    let out = check(&fixture, &account, &elsewhere.url());
    assert!(!out.status.success());
    assert_eq!(elsewhere.credentials_seen(), [""; 0]);
}

/// Without `http.proactiveAuth` a wrong token looks fine on a public repository, because the server
/// never asks for one.
#[test]
fn a_check_on_a_public_repository_never_calls_a_wrong_token_good() {
    let fixture = Fixture::new();
    let server = Server::public("octo", TOKEN, &fixture.head);
    let account = fixture.save(&server.url(), "octo", "wrong");
    let sends_it_anyway = git().version()
        >= GitVersion {
            major: 2,
            minor: 46,
            patch: 0,
        };

    let out = check(&fixture, &account, &server.url());

    if sends_it_anyway {
        assert!(!out.status.success());
        assert_eq!(fixture.status(&server.url()), TokenStatus::Rejected);
    } else {
        assert!(out.status.success(), "{}", out.stderr_text());
        assert_eq!(fixture.status(&server.url()), TokenStatus::Unused);
    }

    fixture
        .store
        .add(&account, &Secret::new(TOKEN).unwrap())
        .unwrap();
    let out = check(&fixture, &account, &server.url());
    assert!(out.status.success(), "{}", out.stderr_text());
    let expected = if sends_it_anyway {
        TokenStatus::Accepted
    } else {
        TokenStatus::Unused
    };
    assert_eq!(fixture.status(&server.url()), expected);
}
