//! The list of accounts that have a token: a text file with nothing secret in it.
//!
//! Both the app and the helpers git starts change it, several at once during a parallel fetch, so
//! a change is made under a lock and replaces the file in one step.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::Account;

/// What the remote said the last time git sent it a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenStatus {
    /// No remote has asked for it since it was saved.
    Unused,
    /// It let git in.
    Accepted,
    /// The remote refused it: it is wrong, expired or revoked.
    Rejected,
}

/// An account in the store. Its token stays in the keyring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedToken {
    pub account: Account,
    pub status: TokenStatus,
}

/// `host`, organisation (or nothing), status and username, with tabs between them. The username
/// comes last because it is the only free text, and none of them can hold a tab.
fn to_line(saved: &SavedToken) -> String {
    let status = match saved.status {
        TokenStatus::Unused => "unused",
        TokenStatus::Accepted => "accepted",
        TokenStatus::Rejected => "rejected",
    };
    let account = &saved.account;
    format!(
        "{}\t{}\t{status}\t{}\n",
        account.host(),
        account.organisation().unwrap_or(""),
        account.username()
    )
}

fn from_line(line: &str) -> Option<SavedToken> {
    let mut fields = line.split('\t');
    let (host, organisation) = (fields.next()?, fields.next()?);
    let status = match fields.next()? {
        "unused" => TokenStatus::Unused,
        "accepted" => TokenStatus::Accepted,
        "rejected" => TokenStatus::Rejected,
        _ => return None,
    };
    let username = fields.next()?;
    let organisation = (!organisation.is_empty()).then(|| organisation.to_owned());
    let account = Account::from_parts(host.to_owned(), organisation, username)?;
    fields
        .next()
        .is_none()
        .then_some(SavedToken { account, status })
}

/// The accounts in the file at `path`. A missing or unreadable file holds none, and a line that
/// makes no sense is skipped.
pub(crate) fn read(path: &Path) -> Vec<SavedToken> {
    let bytes = fs::read(path).unwrap_or_default();
    let mut saved: Vec<SavedToken> = Vec::new();
    for line in String::from_utf8_lossy(&bytes).lines() {
        if let Some(entry) = from_line(line)
            && !saved.iter().any(|s| s.account.key() == entry.account.key())
        {
            saved.push(entry);
        }
    }
    saved
}

/// Lets `change` edit the list, and writes it back if that changed it.
pub(crate) fn update(path: &Path, change: impl FnOnce(&mut Vec<SavedToken>)) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // Held only while this function runs, and the OS drops it with the process.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(beside(path, "lock"))?;
    lock.lock()?;
    let before = read(path);
    let mut saved = before.clone();
    change(&mut saved);
    if saved == before {
        return Ok(());
    }
    let new = beside(path, "new");
    let mut file = File::create(&new)?;
    file.write_all(saved.iter().map(to_line).collect::<String>().as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}
