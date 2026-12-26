//! What `cairn-forge` has to know of a repository on this computer: where its remotes are, and what
//! signs in to them. Both block, so neither belongs on the UI thread.
//!
//! Whoever git lets in has to set nothing up. So without a token of Cairn's own, git is asked
//! what it would send, with `git credential fill`, and it asks the user's own helpers: Git
//! Credential Manager, the keychain, or what `gh auth setup-git` left.

use std::fmt;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use cairn_auth::Account;
use cairn_write::{Git, Invocation, JobClass, RunError, Stop};

use cairn_core::Head;

use crate::Tokens;

/// Each remote of the repository in this folder with the URL git fetches from, as it is configured.
/// None if there is no repository any more.
pub fn remotes_in(folder: &Path) -> Vec<(String, String)> {
    cairn_read::Repo::open(folder).map_or_else(|_| Vec::new(), |repo| repo.remotes())
}

/// The branch the repository in this folder is on, by its short name. None without a commit on it,
/// and without a branch.
pub fn branch_in(folder: &Path) -> Option<String> {
    match cairn_read::Repo::open(folder).ok()?.head().ok()? {
        Head::Branch {
            name,
            target: Some(_),
        } => Some(name.short().to_owned()),
        _ => None,
    }
}

/// What signs in to a forge: a username and the password or token beside it.
#[derive(Clone, PartialEq, Eq)]
pub struct SignIn {
    pub username: String,
    pub secret: String,
}

/// Shows neither: a token can be the username too.
impl fmt::Debug for SignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignIn(..)")
    }
}

/// How long the helpers get. Git Credential Manager can need a few seconds to start and to renew
/// a token. One that takes longer waits for somebody, and nobody knows that it asks.
const PATIENCE: Duration = Duration::from_secs(20);

/// What git would send the https remote at `url` from this folder: Cairn's own token for it, or else
/// what the user's credential helpers have. Asks the user nothing. `None` if there is neither.
pub fn sign_in(
    folder: &Path,
    url: &str,
    tokens: Option<&Tokens>,
) -> Result<Option<SignIn>, String> {
    sign_in_within(PATIENCE, folder, url, tokens)
}

/// [`sign_in`] for a caller with a patience of its own, after which it is an error.
pub fn sign_in_within(
    patience: Duration,
    folder: &Path,
    url: &str,
    tokens: Option<&Tokens>,
) -> Result<Option<SignIn>, String> {
    let Some(account) = account(url) else {
        return Ok(None);
    };
    if let Some(tokens) = tokens
        && let Some(found) = tokens.store.token_for(url).map_err(|e| e.to_string())?
    {
        return Ok(Some(SignIn {
            username: found.username,
            secret: found.token.expose().to_owned(),
        }));
    }
    let url = own_spelling(folder, url, &account).unwrap_or_else(|| url.to_owned());
    ask_git(patience, folder, &url, &account)
}

/// Whose credentials `url` needs. `None` where none may go: over plain http, or to a URL with a
/// control character in it, encoded or not, which could end a line of git's credential protocol and
/// name another host.
fn account(url: &str) -> Option<Account> {
    let encoded = |rest: &str| {
        let code = rest.get(..2).unwrap_or(rest);
        code.starts_with(['0', '1']) || code.eq_ignore_ascii_case("7f")
    };
    if url.chars().any(char::is_control) || url.split('%').skip(1).any(encoded) {
        return None;
    }
    Account::for_url(url, None).ok()
}

/// The URL of the same repository as one of the folder's remotes has it, which is what git goes by:
/// a username in it says which of several accounts to use, and it can hold the password itself.
fn own_spelling(folder: &Path, url: &str, of: &Account) -> Option<String> {
    let path = |url: &str| {
        let (_, rest) = url.trim().split_once("://")?;
        let path = rest.split_once('/')?.1.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        Some(format!("/{}", path.to_ascii_lowercase()))
    };
    let wanted = path(url)?;
    remotes_in(folder)
        .into_iter()
        .map(|(_, remote)| remote)
        .find(|remote| {
            let same = |one: Account| one.to_string().eq_ignore_ascii_case(&of.to_string());
            account(remote).is_some_and(same)
                // The older address of an Azure DevOps organisation has it in its host alone.
                && path(remote).is_some_and(|path| wanted.ends_with(&path))
        })
}

/// What `git credential fill` finds for `url`. It gets the whole URL and leaves out of it what the
/// user's `credential.useHttpPath` says, as a fetch does.
fn ask_git(
    patience: Duration,
    folder: &Path,
    url: &str,
    account: &Account,
) -> Result<Option<SignIn>, String> {
    let git = Git::shared().map_err(|e| e.to_string())?;
    let stop = Stop::new();
    let (_answered, waiting) = mpsc::channel::<()>();
    let late = stop.clone();
    std::thread::spawn(move || {
        if waiting.recv_timeout(patience) == Err(RecvTimeoutError::Timeout) {
            late.stop();
        }
    });
    // Git Credential Manager can't answer for Azure DevOps without the path, which names the
    // organisation. It sets this when it is installed, but a config can have lost it. Asked second,
    // since a helper that keeps no paths finds nothing by one.
    let with_path = "credential.https://dev.azure.com.useHttpPath=true";
    let ways: &[&[&str]] = match account.organisation() {
        Some(_) => &[&[], &["-c", with_path]],
        None => &[&[]],
    };
    for config in ways {
        let fill = Invocation::new(JobClass::Read, folder)
            .args(config.iter().copied())
            .args(["credential", "fill"])
            .stdin(format!("url={}\n\n", url.trim()))
            .asks_nobody()
            .stop_on(&stop);
        let out = git.run(&fill).map_err(|e| match e {
            RunError::Stopped { .. } => format!(
                "git's credential helper gave no answer for {account} in {} seconds",
                patience.as_secs()
            ),
            e => e.to_string(),
        })?;
        // It fails when no helper knows and nobody can be asked. What a helper says of that stays
        // out of every log, since nobody can tell what is in it.
        if out.status.success()
            && let Some(found) = answer(&out.stdout)
        {
            return Ok(Some(found));
        }
    }
    tracing::debug!(%account, "no credential helper signs in");
    Ok(None)
}

/// The username and password git wrote. `None` without a password, and for one that no header can
/// carry.
fn answer(said: &[u8]) -> Option<SignIn> {
    let said = std::str::from_utf8(said).ok()?;
    let value = |key: &str| said.lines().find_map(|line| line.strip_prefix(key));
    let (username, secret) = (value("username=")?, value("password=")?);
    let usable =
        !secret.is_empty() && !(username.chars().chain(secret.chars())).any(char::is_control);
    usable.then(|| SignIn {
        username: username.to_owned(),
        secret: secret.to_owned(),
    })
}
