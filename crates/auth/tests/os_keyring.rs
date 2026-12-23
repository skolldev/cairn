//! The adapter to the OS keyring, on `keyring-core`'s own mock store. Alone in its binary, because
//! the store is set for the whole process. Not on Linux, where `keyring` refuses before it gets to
//! the mock if no Secret Service runs.

#![cfg(any(windows, target_os = "macos"))]

use cairn_auth::{Keyring, OsKeyring, Secret};

#[test]
fn a_token_can_be_saved_replaced_and_deleted() {
    // `keyring` sets the real store once, at first use. This uses it up without touching an
    // entry, and then the mock takes its place for good.
    assert!(keyring::Entry::store_status().is_ok());
    keyring_core::set_default_store(keyring_core::mock::Store::new().unwrap());
    let store = keyring_core::get_default_store().unwrap();
    assert!(
        store.as_any().is::<keyring_core::mock::Store>(),
        "refusing to run on a real keyring"
    );

    let get = |key: &str| {
        let token = OsKeyring.get(key).unwrap();
        token.map(|token| token.expose().to_owned())
    };
    assert_eq!(get("github.com"), None);
    OsKeyring.delete("github.com").unwrap();
    OsKeyring
        .set("github.com", &Secret::new("one").unwrap())
        .unwrap();
    OsKeyring
        .set("github.com", &Secret::new("two").unwrap())
        .unwrap();
    assert_eq!(get("github.com").as_deref(), Some("two"));
    assert_eq!(get("dev.azure.com/org"), None);
    OsKeyring.delete("github.com").unwrap();
    assert_eq!(get("github.com"), None);
}
