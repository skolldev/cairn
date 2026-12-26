//! What signs in to a forge: Cairn's token, or what git's own credential helpers say, asked by the
//! real git. The helper here is a small script of sh that writes down what it was asked.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cairn_auth::{Account, Secret};
use cairn_repo::{SignIn, sign_in, sign_in_within};
use common::network::tokens;
use common::{Release, git, slash, wait_for_release};

const URL: &str = "https://forge.test/ada/tool.git";
const SECRET: &str = "gho_0123456789";

struct Clone {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl Clone {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        git(dir.path(), &["init", "-q", "repo"]);
        Self { dir, repo }
    }

    fn config(&self, key: &str, value: &str) {
        git(&self.repo, &["config", key, value]);
    }

    /// Has `script` answer for the remotes at `scope`, or for all of them.
    fn helper(&self, scope: Option<&str>, script: &str) {
        let file = self.dir.path().join("helper.sh");
        let log = slash(&self.log());
        let text = format!("asked=$(cat)\nprintf '%s\\n' \"$1\" \"$asked\" >> '{log}'\n{script}\n");
        std::fs::write(&file, text).unwrap();
        let key = match scope {
            Some(scope) => format!("credential.{scope}.helper"),
            None => "credential.helper".to_owned(),
        };
        self.config(&key, &format!("!sh '{}'", slash(&file)));
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("asked")
    }

    /// The lines git has sent the helper so far.
    fn asked(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.log()).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn sign_in(&self, url: &str) -> Option<SignIn> {
        sign_in(&self.repo, url, None).unwrap()
    }
}

fn answers(username: &str) -> String {
    format!("echo username={username}\necho password={SECRET}")
}

fn found(username: &str) -> Option<SignIn> {
    Some(SignIn {
        username: username.to_owned(),
        secret: SECRET.to_owned(),
    })
}

#[test]
fn whoever_git_lets_in_is_signed_in() {
    let clone = Clone::new();
    clone.helper(None, &answers("ada"));

    let signed_in = clone.sign_in(URL);

    assert_eq!(signed_in, found("ada"));
    assert_eq!(format!("{signed_in:?}"), "Some(SignIn(..))");
    let asked = clone.asked();
    // `get` and nothing else: only a remote's answer says whether to keep it.
    assert_eq!(asked.iter().filter(|line| !line.contains('=')).count(), 1);
    assert!(asked.contains(&"host=forge.test".to_owned()), "{asked:?}");
    assert!(!asked.iter().any(|line| line.starts_with("path=")));

    // The path goes along where the user has told git so.
    clone.config("credential.https://forge.test.useHttpPath", "true");
    assert_eq!(clone.sign_in(URL), found("ada"));
    let path = "path=ada/tool.git".to_owned();
    assert!(clone.asked().contains(&path), "{:?}", clone.asked());
}

#[test]
fn nobody_is_asked_where_the_helpers_know_nothing() {
    let clone = Clone::new();
    let prompted = clone.dir.path().join("prompted");
    let askpass = clone.dir.path().join("askpass.sh");
    let script = format!("#!/bin/sh\necho x >> '{}'\necho x\n", slash(&prompted));
    std::fs::write(&askpass, script).unwrap();
    common::make_executable(&askpass);
    clone.config("core.askPass", &slash(&askpass));
    assert_eq!(clone.sign_in(URL), None);

    for script in ["true", "echo oops >&2; exit 1", "echo username=ada"] {
        clone.helper(None, script);
        assert_eq!(clone.sign_in(URL), None, "{script}");
    }
    assert!(!clone.asked().is_empty());
    // `a_run_that_asks_nobody_takes_no_askpass...` in cairn-write has the user's own askpass.
    assert!(!prompted.exists(), "somebody was asked");
}

#[test]
fn an_answer_no_request_can_carry_is_none() {
    let clone = Clone::new();
    for password in ["", "a\\001b"] {
        let script = format!("echo username=ada\nprintf 'password={password}\\n'");
        clone.helper(None, &script);
        assert_eq!(clone.sign_in(URL), None, "{password:?}");
    }
}

#[test]
fn a_helper_that_hangs_is_given_up_with_what_it_started() {
    let clone = Clone::new();
    let release = clone.dir.path().join("release");
    let _release = Release(&release);
    let gone = clone.dir.path().join("went-on");
    let hangs = format!(
        "{}\necho password={SECRET}\ntouch '{}'",
        wait_for_release(&release),
        slash(&gone)
    );
    clone.helper(None, &hangs);
    let started = Instant::now();

    let given_up = sign_in_within(Duration::from_secs(1), &clone.repo, URL, None);

    let error = given_up.unwrap_err();
    assert!(error.contains("no answer for forge.test"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(clone.asked().first().map(String::as_str), Some("get"));
    // It is gone, and not only given up on: the answer it waits for has no effect any more.
    // A helper that lived would see the file within its 50 ms.
    std::fs::write(&release, "").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!gone.exists(), "the helper went on");
}

#[test]
fn cairns_own_token_comes_first_and_for_its_host_alone() {
    let clone = Clone::new();
    clone.helper(None, &answers("ada"));
    let tokens = tokens(clone.dir.path());
    let store = common::network::store(clone.dir.path());
    let account = Account::for_url(URL, Some("mira")).unwrap();
    store.add(&account, &Secret::new("own").unwrap()).unwrap();

    let own = sign_in(&clone.repo, URL, Some(&tokens)).unwrap().unwrap();
    assert_eq!((&*own.username, &*own.secret), ("mira", "own"));
    assert_eq!(clone.asked(), Vec::<String>::new());

    let other = "https://other.test/ada/tool.git";
    let other = sign_in(&clone.repo, other, Some(&tokens)).unwrap();
    assert_eq!(other, found("ada"));
}

#[test]
fn a_host_the_helper_isnt_for_gets_nothing() {
    let clone = Clone::new();
    clone.helper(Some("https://forge.test"), &answers("ada"));
    assert_eq!(clone.sign_in("https://other.test/ada/tool.git"), None);
    assert_eq!(clone.sign_in("https://forge.test.evil/ada/tool.git"), None);
    assert_eq!(clone.asked(), Vec::<String>::new());
    // The control.
    assert_eq!(clone.sign_in(URL), found("ada"));
}

/// A line break would end a line of the credential protocol, and the next could name another host.
#[test]
fn no_helper_is_asked_for_a_url_that_isnt_what_it_seems() {
    let clone = Clone::new();
    clone.helper(None, &answers("ada"));
    for url in [
        "http://forge.test/ada/tool",
        "git@forge.test:ada/tool",
        "https:///ada/tool",
        "https://evil.test/a\nhost=forge.test\n",
        "https://evil.test%0ahost=forge.test/a",
        "https://evil.test/a%0Dhost=forge.test",
        "https://evil.test/a%7F",
        "https://x%0a@evil.test/a",
    ] {
        // Seen red: without the check for control characters.
        assert_eq!(clone.sign_in(url), None, "{url:?}");
    }
    assert_eq!(clone.asked(), Vec::<String>::new());
}

/// One computer often has two accounts at a forge, told apart by the username in the remote.
#[test]
fn the_remotes_own_url_says_which_account() {
    let clone = Clone::new();
    clone.helper(None, &format!("echo password={SECRET}"));
    let remote = |url: &str| clone.config("remote.origin.url", url);
    remote("https://ada-at-work@Forge.test/Ada/tool/");
    assert_eq!(clone.sign_in(URL), found("ada-at-work"));
    let asked = "username=ada-at-work".to_owned();
    assert!(clone.asked().contains(&asked), "{:?}", clone.asked());

    remote("https://ada:in%40url@forge.test/ada/tool.git");
    let own = clone.sign_in(URL).unwrap();
    assert_eq!((&*own.username, &*own.secret), ("ada", "in@url"));
    // Another repository's sign-in is its own.
    assert_eq!(clone.sign_in("https://forge.test/ada/other.git"), None);
}

/// Git Credential Manager can't answer without the organisation, and a keychain that keeps no paths
/// finds nothing with one.
#[test]
fn azure_devops_is_asked_for_with_its_organisation_if_need_be() {
    let url = "https://dev.azure.com/contoso/Web%20Shop/_git/site";
    let clone = Clone::new();
    clone.helper(
        None,
        "case \"$asked\" in *path=contoso/*) echo username=x; echo password=pat;; esac",
    );
    let own = clone.sign_in(url).unwrap();
    assert_eq!(own.secret, "pat");
    let asked = clone.asked();
    let path = "path=contoso/Web Shop/_git/site";
    let paths = asked.iter().filter(|line| line.starts_with("path="));
    assert_eq!(paths.collect::<Vec<_>>(), [path]);
    assert_eq!(asked.iter().filter(|line| *line == "get").count(), 2);
}

#[test]
fn a_folder_that_is_gone_signs_nobody_in() {
    let clone = Clone::new();
    let gone: &Path = &clone.dir.path().join("gone");
    assert_eq!(sign_in(gone, URL, None), Ok(None));
}
