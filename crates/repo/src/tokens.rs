//! The user's tokens for https remotes, as the Repo service uses them: listed for the UI, tried
//! before they are kept, and offered to git in every Network Job (`cairn_auth`).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cairn_auth::{Account, Helper, SavedToken, Secret, TokenStore};

use crate::Outbox;
use crate::network::{Ended, Transfer};

/// Where Cairn keeps tokens, and the program git runs to ask for one.
#[derive(Debug)]
pub struct Tokens {
    pub(crate) store: TokenStore,
    pub(crate) helper: Helper,
}

impl Tokens {
    /// Tokens in the OS keyring, with the list of their accounts in the file at `index`, which
    /// needn't exist yet. git asks this same program for them, so its `main` must begin with
    /// `cairn_auth::helper_mode`.
    pub fn in_keyring(index: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            store: TokenStore::open(index.as_ref()),
            helper: Helper::this_program(index)?,
        })
    }

    /// Any store, with a `helper` that answers from the same one.
    pub fn new(store: TokenStore, helper: Helper) -> Self {
        Self { store, helper }
    }
}

/// The accounts Cairn has a token for, never the tokens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TokensSnapshot {
    /// In the order they were added, each with what its remote last said to the token.
    pub accounts: Vec<SavedToken>,
    /// Why the last removal failed, or why there can be no tokens.
    pub error: Option<String>,
}

const NO_STORE: &str = "Cairn has no place to keep tokens";

/// What the Repo service does with [`Tokens`]. Every call blocks on files or on the keyring, which
/// may ask the user to unlock it, so all of it happens on service threads.
pub(crate) struct Accounts {
    tokens: Option<Tokens>,
    outbox: Arc<Outbox>,
    /// The accounts last published, if the UI has asked for them. Held while a Snapshot is read and
    /// published, so that an older one never follows a newer.
    shown: Mutex<Option<Vec<SavedToken>>>,
}

impl Accounts {
    pub(crate) fn new(tokens: Option<Tokens>, outbox: Arc<Outbox>) -> Self {
        Self {
            tokens,
            outbox,
            shown: Mutex::new(None),
        }
    }

    pub(crate) fn tokens(&self) -> Option<&Tokens> {
        self.tokens.as_ref()
    }

    /// Where to try a token when no repository is open.
    pub(crate) fn directory(&self) -> PathBuf {
        self.tokens
            .as_ref()
            .and_then(|tokens| tokens.store.index().parent())
            .map(Path::to_owned)
            .unwrap_or_default()
    }

    /// Publishes the accounts, with why the last change failed.
    pub(crate) fn publish(&self, error: Option<String>) {
        let mut shown = self.shown.lock().unwrap();
        let accounts = self.list();
        *shown = Some(accounts.clone());
        let error = error.or_else(|| self.tokens.is_none().then(|| NO_STORE.to_owned()));
        self.outbox
            .publish_tokens(Arc::new(TokensSnapshot { accounts, error }));
    }

    /// Publishes the accounts if the UI has asked for them before and they are different now, as
    /// after a remote refused a token.
    pub(crate) fn publish_changes(&self) {
        let mut shown = self.shown.lock().unwrap();
        let Some(before) = shown.as_mut() else { return };
        let accounts = self.list();
        if *before != accounts {
            before.clone_from(&accounts);
            self.outbox.publish_tokens(Arc::new(TokensSnapshot {
                accounts,
                error: None,
            }));
        }
    }

    pub(crate) fn remove(&self, account: &Account) {
        let removed = match &self.tokens {
            Some(tokens) => tokens.store.remove(account).map_err(|e| e.to_string()),
            None => Err(NO_STORE.to_owned()),
        };
        self.publish(removed.err());
    }

    fn list(&self) -> Vec<SavedToken> {
        self.tokens
            .as_ref()
            .map(|tokens| tokens.store.list())
            .unwrap_or_default()
    }
}

/// Saves `token` for the account that the remote at `url` belongs to, if git gets in with it. git
/// asks the store for it, so it is saved first, and if git doesn't get in for any reason, what
/// was there before comes back.
///
/// A `url` that names only the account, such as `https://github.com`, is no repository to try it
/// on. The token is then saved untried, as its [`TokenStatus`](cairn_auth::TokenStatus) says.
pub(crate) fn add(
    transfer: &mut Transfer,
    url: &str,
    username: Option<&str>,
    token: &Secret,
) -> Result<(), Ended> {
    let failed = |e: &dyn std::fmt::Display| Ended::Failed(e.to_string());
    let Some(Tokens { store, helper }) = transfer.tokens else {
        return Err(Ended::Failed(NO_STORE.to_owned()));
    };
    let account = Account::for_url(url, username).map_err(|e| failed(&e))?;
    let before = store.token_for(url).map_err(|e| failed(&e))?;
    store.add(&account, token).map_err(|e| failed(&e))?;
    if !names_a_repository(url, &account) {
        return Ok(());
    }
    let check = helper
        .check_args(&account, url)
        .map_err(|e| failed(&e))
        .and_then(|args| transfer.run(Vec::new(), args));
    if check.is_ok() {
        return Ok(());
    }
    let undone = match before {
        Some(before) => Account::for_url(url, Some(&before.username))
            .map_err(|e| failed(&e))
            .and_then(|old| store.add(&old, &before.token).map_err(|e| failed(&e))),
        None => store.remove(&account).map_err(|e| failed(&e)),
    };
    match (check, undone) {
        (Err(Ended::Failed(refused)), Err(Ended::Failed(e))) => Err(Ended::Failed(format!(
            "{}\nThe token is still saved: {e}",
            refused.trim_end()
        ))),
        (check, _) => check,
    }
}

/// Whether `url` goes on after the host, and after the organisation on Azure DevOps.
fn names_a_repository(url: &str, account: &Account) -> bool {
    let path = url
        .trim()
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map_or("", |(_, path)| path);
    let mut parts = path
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .split('/')
        .filter(|part| !part.is_empty());
    let in_path = |organisation: &str| {
        path.split('/')
            .next()
            .is_some_and(|first| first.eq_ignore_ascii_case(organisation))
    };
    if account.organisation().is_some_and(in_path) {
        parts.next();
    }
    parts.next().is_some()
}

/// `url` without the username and password that an https URL can hold: either may be a token.
/// Other URLs, such as `ssh://git@host`, only lose the password.
pub(crate) fn without_credentials(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let Some((user, host)) = authority.rsplit_once('@') else {
        return url.to_owned();
    };
    let user = match user.split(':').next() {
        Some(name) if !scheme.trim().to_ascii_lowercase().starts_with("http") => {
            format!("{name}@")
        }
        _ => String::new(),
    };
    format!("{scheme}://{user}{host}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_shown_never_holds_a_password_or_a_token() {
        for (url, shown) in [
            ("https://github.com/o/r", "https://github.com/o/r"),
            ("https://ghp_token@github.com/o/r", "https://github.com/o/r"),
            ("HTTPS://me:p@ss@host:8443/r", "HTTPS://host:8443/r"),
            ("ssh://git:secret@host/r", "ssh://git@host/r"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            ("https://host/a@b", "https://host/a@b"),
            (r"C:\repos\r", r"C:\repos\r"),
        ] {
            assert_eq!(without_credentials(url), shown);
        }
    }

    #[test]
    fn only_a_repository_can_try_a_token() {
        for (url, repository) in [
            ("https://github.com", false),
            ("https://github.com/", false),
            ("https://github.com/o/r", true),
            ("https://dev.azure.com/Contoso", false),
            ("https://dev.azure.com/contoso/site/_git/site", true),
            ("https://contoso.visualstudio.com/", false),
            ("https://contoso.visualstudio.com/site/_git/site", true),
        ] {
            let account = Account::for_url(url, None).unwrap();
            assert_eq!(names_a_repository(url, &account), repository, "{url}");
        }
    }
}
