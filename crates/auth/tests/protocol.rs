//! What Cairn answers git's credential protocol, for requests that git itself wouldn't send too.

use cairn_auth::{Account, MemoryKeyring, Secret, TokenStatus, TokenStore, helper_mode, serve};

const TOKEN: &str = "github_pat_0123456789abcdef";
const ANSWER: &str = "username=octo\npassword=github_pat_0123456789abcdef\n";

fn github_store(dir: &tempfile::TempDir) -> TokenStore {
    let store = TokenStore::with_keyring(dir.path().join("accounts"), MemoryKeyring::default());
    let account = Account::for_url("https://github.com/a/b", Some("octo")).unwrap();
    store.add(&account, &Secret::new(TOKEN).unwrap()).unwrap();
    store
}

fn answer(store: &TokenStore, action: &str, request: &str) -> String {
    let mut out = Vec::new();
    serve(action, request.as_bytes(), &mut out, store).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn get_answers_whatever_else_git_sends_along() {
    let dir = tempfile::tempdir().unwrap();
    let store = github_store(&dir);
    for request in [
        "protocol=https\nhost=github.com\n",
        "protocol=https\nhost=github.com\n\n",
        "protocol=https\nhost=GitHub.com:443\npath=a/b.git\nusername=someone\n",
        // git 2.46's.
        "capability[]=authtype\ncapability[]=state\nprotocol=https\nhost=github.com\n\
         wwwauth[]=Basic realm=\"GitHub\"\n",
    ] {
        assert_eq!(answer(&store, "get", request), ANSWER, "{request:?}");
    }
}

#[test]
fn get_answers_nothing_to_a_request_for_another_host_or_one_that_was_tampered_with() {
    let dir = tempfile::tempdir().unwrap();
    let store = github_store(&dir);
    for request in [
        "",
        "protocol=https\n",
        "host=github.com\n",
        "protocol=http\nhost=github.com\n",
        "protocol=ssh\nhost=github.com\n",
        "protocol=https\nhost=github.com.evil.example\n",
        "protocol=https\nhost=evil.example\npath=github.com\n",
        "protocol=https\nhost=github.com:8443\n",
        "protocol=https\nhost=github.com/\n",
        "protocol=https\nhost=octo@github.com\n",
        // CVE-2020-5260's shape: a line break in a URL adds a second host.
        "protocol=https\nhost=evil.example\nhost=github.com\n",
        "protocol=https\nhost=github.com\nhost=evil.example\n",
        // CVE-2024-52006's: a carriage return that some helpers take for a line's end.
        "protocol=https\nhost=evil.example\rhost=github.com\n",
        "protocol=https\nhost=github.com\r\n",
        "protocol=https\nhost=github.com\0\n",
        "protocol=https\nnonsense\nhost=github.com\n",
        "protocol=https\n\nhost=github.com\n",
        "url=https://github.com/a/b\n",
    ] {
        assert_eq!(answer(&store, "get", request), "", "{request:?}");
    }
}

#[test]
fn store_and_erase_change_the_status_and_never_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let store = github_store(&dir);
    let url = "https://github.com/a/b";
    let status = || store.saved_for(url).unwrap().status;
    let request =
        |token: &str| format!("protocol=https\nhost=github.com\nusername=octo\npassword={token}\n");

    assert_eq!(answer(&store, "erase", &request(TOKEN)), "");
    assert_eq!(status(), TokenStatus::Rejected);
    assert_eq!(answer(&store, "get", &request(TOKEN)), ANSWER);

    // A refusal can arrive after the user has saved another token, and isn't about that one.
    assert_eq!(answer(&store, "store", &request(TOKEN)), "");
    assert_eq!(status(), TokenStatus::Accepted);
    answer(&store, "erase", &request("the one before"));
    assert_eq!(status(), TokenStatus::Accepted);

    // Credentials Cairn doesn't have are none of its business.
    answer(
        &store,
        "store",
        "protocol=https\nhost=example.com\nusername=me\npassword=mine\n",
    );
    answer(&store, "a-later-gits", &request(TOKEN));
    assert_eq!(store.list().len(), 1);
    let kept = store.token_for(url).unwrap().unwrap();
    assert_eq!(kept.token.expose(), TOKEN);
}

/// If the app took these for its own arguments, git would wait on a window.
#[test]
fn only_the_first_argument_decides_whether_this_is_the_helper() {
    let mode = |args: &[&str]| helper_mode(args.iter().map(Into::into)).is_some();
    assert!(mode(&["cairn", "credential-helper"]));
    assert!(mode(&["cairn", "credential-helper", "only-an-index"]));
    assert!(!mode(&["cairn"]));
    assert!(!mode(&["cairn", "C:/repos/credential-helper"]));
    assert!(!mode(&["credential-helper", "C:/repos/a"]));
}
