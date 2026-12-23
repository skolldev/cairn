//! Tokens in the OS keyring, and the accounts they belong to.

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::account::{Url, key_for};
use crate::index::{self, SavedToken, TokenStatus};
use crate::{Account, Secret};

/// Why a token couldn't be saved, read or removed. Never holds any part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The OS keyring refused, or this machine has none. The text is the keyring's own.
    Keyring(String),
    /// The index file couldn't be written.
    Index { path: PathBuf, reason: String },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Keyring(reason) => write!(f, "the system keyring failed: {reason}"),
            StoreError::Index { path, reason } => {
                write!(f, "couldn't write {}: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// Somewhere to keep tokens by name.
pub trait Keyring: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Secret>, StoreError>;
    fn set(&self, key: &str, token: &Secret) -> Result<(), StoreError>;
    /// Succeeds if there is nothing to delete.
    fn delete(&self, key: &str) -> Result<(), StoreError>;
}

/// macOS' Keychain, Windows' Credential Manager or Linux's Secret Service. A locked keyring shows
/// the system's own unlock dialog, and the call waits for it.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsKeyring;

/// What the entries are filed under. Credential Manager lists them as `<account>.cairn-git-token`.
const SERVICE: &str = "cairn-git-token";

impl OsKeyring {
    fn entry(key: &str) -> Result<keyring::Entry, StoreError> {
        // `Entry::new` says only that there is no store. The reason is kept here.
        if let Err(e) = keyring::Entry::store_status() {
            return Err(keyring_error(e));
        }
        keyring::Entry::new(SERVICE, key).map_err(|e| keyring_error(&e))
    }
}

/// Only its `Display`: the `Debug` of an encoding error holds the bytes it couldn't decode.
fn keyring_error(e: &keyring::Error) -> StoreError {
    StoreError::Keyring(e.to_string())
}

impl Keyring for OsKeyring {
    fn get(&self, key: &str) -> Result<Option<Secret>, StoreError> {
        match Self::entry(key)?.get_password() {
            Ok(token) => Secret::new(&token)
                .map(Some)
                .map_err(|e| StoreError::Keyring(e.to_string())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(&e)),
        }
    }

    fn set(&self, key: &str, token: &Secret) -> Result<(), StoreError> {
        Self::entry(key)?
            .set_password(token.expose())
            .map_err(|e| keyring_error(&e))
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(&e)),
        }
    }
}

/// Tokens that last as long as this value, for tests: a test must never reach [`OsKeyring`].
#[derive(Debug, Default)]
pub struct MemoryKeyring(Mutex<BTreeMap<String, Secret>>);

impl MemoryKeyring {
    fn tokens(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Secret>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Keyring for MemoryKeyring {
    fn get(&self, key: &str) -> Result<Option<Secret>, StoreError> {
        Ok(self.tokens().get(key).cloned())
    }

    fn set(&self, key: &str, token: &Secret) -> Result<(), StoreError> {
        self.tokens().insert(key.to_owned(), token.clone());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        self.tokens().remove(key);
        Ok(())
    }
}

/// What git sends a remote: the account's username, and its token as the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub token: Secret,
}

/// The user's tokens. Every call reads or writes files, and most reach the keyring, so none belongs
/// on the UI thread.
pub struct TokenStore {
    keyring: Box<dyn Keyring>,
    index: PathBuf,
}

impl fmt::Debug for TokenStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenStore")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl TokenStore {
    /// Tokens in the OS keyring, with the list of accounts in the file at `index`. Neither has to
    /// exist yet.
    pub fn open(index: impl Into<PathBuf>) -> Self {
        Self::with_keyring(index, OsKeyring)
    }

    pub fn with_keyring(index: impl Into<PathBuf>, keyring: impl Keyring + 'static) -> Self {
        Self {
            keyring: Box::new(keyring),
            index: index.into(),
        }
    }

    pub fn index(&self) -> &Path {
        &self.index
    }

    /// Every account with a token, in the order they were added. Doesn't touch the keyring. A
    /// damaged index file reads as an empty one.
    pub fn list(&self) -> Vec<SavedToken> {
        index::read(&self.index)
    }

    /// Saves `token` for `account`, replacing the one it had.
    pub fn add(&self, account: &Account, token: &Secret) -> Result<(), StoreError> {
        let key = account.key();
        let known = self.find(&key).is_some();
        self.keyring.set(&key, token)?;
        let added = self.update(|saved| {
            let entry = SavedToken {
                account: account.clone(),
                status: TokenStatus::Unused,
            };
            match saved.iter_mut().find(|s| s.account.key() == key) {
                Some(old) => *old = entry,
                None => saved.push(entry),
            }
        });
        if added.is_err() && !known {
            // Nothing lists it, so nobody could remove it later.
            let _ = self.keyring.delete(&key);
        }
        added
    }

    /// Deletes `account`'s token. If the keyring refuses, the account stays listed.
    pub fn remove(&self, account: &Account) -> Result<(), StoreError> {
        let key = account.key();
        self.keyring.delete(&key)?;
        self.update(|saved| saved.retain(|s| s.account.key() != key))
    }

    /// The account whose token git would use for the remote at `url`, and how it last fared.
    /// Doesn't touch the keyring.
    pub fn saved_for(&self, url: &str) -> Option<SavedToken> {
        let url = Url::parse(url)?;
        self.find(&key_for(url.scheme, url.host, url.path)?)
    }

    /// What git would send the remote at `url`, or `None` if its account has no token.
    pub fn token_for(&self, url: &str) -> Result<Option<Credentials>, StoreError> {
        let Some(url) = Url::parse(url) else {
            return Ok(None);
        };
        match key_for(url.scheme, url.host, url.path) {
            Some(key) => self.credentials(&key),
            None => Ok(None),
        }
    }

    pub(crate) fn credentials(&self, key: &str) -> Result<Option<Credentials>, StoreError> {
        let Some(saved) = self.find(key) else {
            return Ok(None);
        };
        Ok(self.keyring.get(key)?.map(|token| Credentials {
            username: saved.account.username().to_owned(),
            token,
        }))
    }

    /// Records how a remote took `token`, unless the user has replaced it since.
    pub(crate) fn mark(
        &self,
        key: &str,
        token: &str,
        status: TokenStatus,
    ) -> Result<(), StoreError> {
        // Most fetches repeat what is already known, and need neither the keyring nor the lock.
        if self.find(key).is_none_or(|saved| saved.status == status) {
            return Ok(());
        }
        if self
            .keyring
            .get(key)?
            .is_none_or(|ours| ours.expose() != token)
        {
            return Ok(());
        }
        self.update(|saved| {
            if let Some(entry) = saved.iter_mut().find(|s| s.account.key() == key) {
                entry.status = status;
            }
        })
    }

    fn find(&self, key: &str) -> Option<SavedToken> {
        self.list().into_iter().find(|s| s.account.key() == key)
    }

    fn update(&self, change: impl FnOnce(&mut Vec<SavedToken>)) -> Result<(), StoreError> {
        index::update(&self.index, change).map_err(|e: io::Error| StoreError::Index {
            path: self.index.clone(),
            reason: e.to_string(),
        })
    }
}
