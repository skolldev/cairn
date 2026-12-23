//! Accounts, and the store's list of them. Tokens stay in memory.

use std::path::Path;
use std::sync::Arc;

use cairn_auth::{
    Account, AccountError, Keyring, MemoryKeyring, Secret, SecretError, StoreError, TokenStatus,
    TokenStore,
};

fn open(index: &Path) -> TokenStore {
    TokenStore::with_keyring(index, MemoryKeyring::default())
}

fn account(url: &str) -> Account {
    Account::for_url(url, Some("octo")).unwrap()
}

fn secret(token: &str) -> Secret {
    Secret::new(token).unwrap()
}

fn listed(store: &TokenStore) -> Vec<String> {
    store.list().iter().map(|s| s.account.to_string()).collect()
}

#[test]
fn urls_of_one_host_or_one_azure_organisation_share_an_account() {
    for (url, expected) in [
        ("https://github.com/a/b.git", "github.com"),
        ("https://user:pw@GitHub.com:443/a/b", "github.com"),
        ("HTTPS://git.example.com:8443", "git.example.com:8443"),
        ("https://[2001:db8::1]:8443/a", "[2001:db8::1]:8443"),
        (
            "https://dev.azure.com/Org/proj/_git/repo",
            "dev.azure.com/Org",
        ),
        (
            "https://Org@dev.azure.com/Org/proj/_git/repo",
            "dev.azure.com/Org",
        ),
        (
            "https://org.visualstudio.com/proj/_git/repo",
            "dev.azure.com/org",
        ),
        ("http://localhost:8080/a", "localhost:8080"),
        ("http://127.0.0.1/a", "127.0.0.1"),
    ] {
        let account = Account::for_url(url, None).map(|a| a.to_string());
        assert_eq!(account.as_deref(), Ok(expected), "{url}");
    }
}

#[test]
fn urls_that_cannot_carry_a_token_safely_have_no_account() {
    for (url, why) in [
        ("git@github.com:a/b.git", AccountError::NotHttps),
        ("ssh://git@github.com/a/b", AccountError::NotHttps),
        ("C:/repos/a", AccountError::NotHttps),
        ("http://github.com/a", AccountError::NotHttps),
        ("http://localhost.evil.example/a", AccountError::NotHttps),
        ("https:///a", AccountError::BadHost),
        (
            "https://evil.example%2f@github.com%2f/a",
            AccountError::BadHost,
        ),
        ("https://a=b/c", AccountError::BadHost),
        ("https://dev.azure.com", AccountError::NoOrganisation),
        (
            "https://dev.azure.com/a%0ab/c",
            AccountError::NoOrganisation,
        ),
    ] {
        assert_eq!(Account::for_url(url, None), Err(why), "{url}");
    }
}

#[test]
fn the_username_is_the_users_then_the_urls_then_any() {
    let name = |url, username| Account::for_url(url, username).map(|a| a.username().to_owned());
    assert_eq!(
        name("https://me@github.com/a", Some("octo")).unwrap(),
        "octo"
    );
    assert_eq!(name("https://me@github.com/a", None).unwrap(), "me");
    assert_eq!(name("https://github.com/a", None).unwrap(), "git");
    for bad in ["", " ", "a\nb", "a\tb"] {
        assert_eq!(
            name("https://github.com/a", Some(bad)),
            Err(AccountError::BadUsername)
        );
    }
}

#[test]
fn a_store_opened_again_lists_the_accounts_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("not there yet").join("accounts");
    let store = open(&index);
    assert_eq!(store.list(), []);
    store
        .add(&account("https://github.com/a"), &secret("one"))
        .unwrap();
    store
        .add(&account("https://dev.azure.com/Org"), &secret("two"))
        .unwrap();
    // The same organisation again, so its token is replaced.
    store
        .add(&account("https://org.visualstudio.com"), &secret("three"))
        .unwrap();

    let token = store
        .token_for("https://dev.azure.com/ORG/x/_git/x")
        .unwrap()
        .unwrap();
    assert_eq!(token.token.expose(), "three");
    assert_eq!(
        store.token_for("https://dev.azure.com/else/x").unwrap(),
        None
    );

    let again = open(&index);
    assert_eq!(listed(&again), ["github.com", "dev.azure.com/org"]);
    assert_eq!(again.list(), store.list());
    assert!(again.list().iter().all(|s| s.status == TokenStatus::Unused));

    store.remove(&account("https://github.com/other")).unwrap();
    assert_eq!(listed(&open(&index)), ["dev.azure.com/org"]);
    assert_eq!(store.token_for("https://github.com/a").unwrap(), None);
}

#[test]
fn a_damaged_index_keeps_what_still_makes_sense_and_can_be_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("accounts");
    for garbage in [
        &b"\xff\xfe\0\0"[..],
        b"{\"json\": true}\n",
        b"\t\t\t\n",
        b"a\tb\n",
    ] {
        std::fs::write(&index, garbage).unwrap();
        assert_eq!(open(&index).list(), [], "{garbage:?}");
    }
    // A host with `=` or a line break in it would change git's config.
    std::fs::write(
        &index,
        "a=b\t\tunused\tme\ngithub.com\t\taccepted\tme\ngithub.com\t\tunused\ttwice\n",
    )
    .unwrap();
    let store = open(&index);
    assert_eq!(listed(&store), ["github.com"]);
    assert_eq!(store.list()[0].status, TokenStatus::Accepted);
    store
        .add(&account("https://example.com"), &secret("t"))
        .unwrap();
    assert_eq!(listed(&open(&index)), ["github.com", "example.com"]);
}

/// The app and the helpers of a parallel fetch write the same index.
#[test]
fn stores_that_write_at_once_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("accounts");
    std::thread::scope(|scope| {
        for i in 0..16 {
            let index = &index;
            scope.spawn(move || {
                let url = format!("https://host{i}.example/a");
                open(index).add(&account(&url), &secret("t")).unwrap();
            });
        }
    });
    // Seen red without the lock: some of the accounts are missing, or a rename fails.
    assert_eq!(open(&index).list().len(), 16);
}

/// A keyring that is locked, or that this machine doesn't have.
struct NoKeyring;

impl Keyring for NoKeyring {
    fn get(&self, _: &str) -> Result<Option<Secret>, StoreError> {
        Err(StoreError::Keyring("locked".into()))
    }
    fn set(&self, _: &str, _: &Secret) -> Result<(), StoreError> {
        Err(StoreError::Keyring("locked".into()))
    }
    fn delete(&self, _: &str) -> Result<(), StoreError> {
        Err(StoreError::Keyring("locked".into()))
    }
}

#[test]
fn an_account_stays_listed_exactly_as_long_as_its_token_exists() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("accounts");
    let github = account("https://github.com/a");
    let locked = TokenStore::with_keyring(&index, NoKeyring);
    assert!(locked.add(&github, &secret("t")).is_err());
    assert_eq!(locked.list(), []);

    open(&index).add(&github, &secret("t")).unwrap();
    assert!(locked.remove(&github).is_err());
    assert_eq!(listed(&locked), ["github.com"]);
}

/// Lets a test look into the keyring after giving it to a store.
struct Shared(Arc<MemoryKeyring>);

impl Keyring for Shared {
    fn get(&self, key: &str) -> Result<Option<Secret>, StoreError> {
        self.0.get(key)
    }
    fn set(&self, key: &str, token: &Secret) -> Result<(), StoreError> {
        self.0.set(key, token)
    }
    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.0.delete(key)
    }
}

#[test]
fn a_token_that_could_not_be_listed_is_not_left_in_the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    // A directory where the index should be.
    let index = dir.path().join("accounts");
    std::fs::create_dir(&index).unwrap();
    let keyring = Arc::new(MemoryKeyring::default());
    let store = TokenStore::with_keyring(&index, Shared(keyring.clone()));

    let added = store.add(&account("https://github.com/a"), &secret("t"));

    assert!(matches!(added, Err(StoreError::Index { .. })), "{added:?}");
    assert_eq!(keyring.get("github.com").unwrap(), None);
}

#[test]
fn a_secret_is_trimmed_checked_and_never_printed() {
    let token = secret("  hunter2\r\n");
    assert_eq!(token.expose(), "hunter2");
    assert!(!format!("{token:?}").contains("hunter2"));
    assert_eq!(Secret::new(" \n"), Err(SecretError::Empty));
    assert_eq!(Secret::new("a\nhost=b"), Err(SecretError::ControlCharacter));

    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir.path().join("accounts"));
    let github = account("https://github.com/a");
    store.add(&github, &token).unwrap();
    let credentials = store.token_for("https://github.com/a").unwrap();
    assert!(!format!("{store:?} {credentials:?}").contains("hunter2"));
}
