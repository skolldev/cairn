//! Shared helpers: hermetic git, a store the credential helper can open too, and a git server on
//! this machine that asks for a password.

#![allow(dead_code)]

mod file_keyring;
mod server;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cairn_auth::{Account, Helper, Secret, TokenStatus, TokenStore};
use cairn_write::{Git, Invocation, JobClass, Output};

pub use file_keyring::store;
pub use server::{Server, basic};

/// git with an empty user config, no system config, and no askpass or proxy from the developer's
/// environment. Every test gets git here, so this runs before anything spawns it.
pub fn git() -> &'static Git {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let home = tempfile::tempdir().expect("temp home");
        // SAFETY: this runs inside `OnceLock::get_or_init`, which blocks every other test thread
        // at the same call until it returns, and no test spawns git before it.
        unsafe {
            std::env::set_var("HOME", home.path());
            std::env::set_var("XDG_CONFIG_HOME", home.path().join(".config"));
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
            for name in [
                "SSH_ASKPASS",
                "SSH_ASKPASS_REQUIRE",
                "GIT_ASKPASS",
                "http_proxy",
                "HTTP_PROXY",
                "ALL_PROXY",
                "all_proxy",
            ] {
                std::env::remove_var(name);
            }
        }
        home
    });
    Git::shared().expect("a usable git is installed")
}

/// A repository with one commit, and a store for the test's tokens beside it.
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub repo: PathBuf,
    pub store: TokenStore,
    pub helper: Helper,
    pub head: String,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_paths(
            Path::new(env!("CARGO_BIN_EXE_cairn-auth-test-helper")),
            "accounts",
        )
    }

    /// With git running the helper at `program`, on an index called `index`.
    pub fn with_paths(program: &Path, index: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let index = dir.path().join(index);
        std::fs::create_dir_all(index.parent().unwrap()).unwrap();
        let mut fixture = Self {
            helper: Helper::new(program, &index).unwrap(),
            store: store(index),
            head: String::new(),
            repo,
            dir,
        };
        fixture.ok(&["init", "-q"]);
        fixture.ok(&["config", "user.name", "Cairn Test"]);
        fixture.ok(&["config", "user.email", "test@cairn.invalid"]);
        fixture.ok(&["commit", "-q", "--allow-empty", "-m", "one"]);
        fixture.head = fixture.ok(&["rev-parse", "HEAD"]).trim().to_owned();
        fixture
    }

    pub fn save(&self, url: &str, username: &str, token: &str) -> Account {
        let account = Account::for_url(url, Some(username)).unwrap();
        self.store
            .add(&account, &Secret::new(token).unwrap())
            .unwrap();
        account
    }

    pub fn status(&self, url: &str) -> TokenStatus {
        self.store.saved_for(url).expect("a saved token").status
    }

    /// Runs git as Cairn would, with the arguments that offer it the saved tokens.
    pub fn with_tokens(&self, args: &[&str], stdin: &str) -> Output {
        let config = self.helper.config_args(&self.store.list(), &[]);
        self.run(
            Invocation::new(JobClass::Network, &self.repo)
                .args(config)
                .args(args)
                .stdin(stdin),
        )
    }

    pub fn run(&self, invocation: Invocation) -> Output {
        git().run(&invocation).expect("git runs")
    }

    /// Runs git with nothing of Cairn's, and returns its stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(Invocation::new(JobClass::LocalWrite, &self.repo).args(args));
        assert!(out.status.success(), "git {args:?}: {}", out.stderr_text());
        String::from_utf8(out.stdout).unwrap()
    }

    /// A credential helper of the user's own, which answers every host.
    pub fn users_own_helper(&self) {
        self.ok(&[
            "config",
            "credential.helper",
            "!f() { if [ \"$1\" = get ]; then echo username=me; echo password=from-the-users-helper; fi; }; f",
        ]);
    }
}
