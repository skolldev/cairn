//! The arguments that make git ask Cairn for a token.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use crate::account::Url;
use crate::helper::MODE;
use crate::{Account, AccountError, SavedToken};

/// Cairn as git's credential helper: the program git runs, and the index of the store it answers
/// from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Helper {
    program: PathBuf,
    index: PathBuf,
}

impl Helper {
    /// This program, whose `main` calls [`helper_mode`](crate::helper_mode).
    pub fn this_program(index: impl AsRef<Path>) -> io::Result<Self> {
        Self::new(std::env::current_exe()?, index)
    }

    /// `program` is any that calls `helper_mode` first. git runs it in a directory of its own
    /// choosing, so both paths are made absolute.
    pub fn new(program: impl AsRef<Path>, index: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            program: std::path::absolute(program)?,
            index: std::path::absolute(index)?,
        })
    }

    /// Arguments to put before git's subcommand, so that it asks Cairn, and only Cairn, about
    /// `saved`'s accounts. Empty if there are none.
    ///
    /// git gathers every `credential.helper` that applies to a URL in the order it reads them,
    /// scoped or not, and an empty one drops those before it. The command line is read last. So an
    /// empty helper scoped to an account takes away the user's own for its remotes alone, and in
    /// one `fetch --all` the other remotes still ask Git Credential Manager.
    ///
    /// `remotes` are the repository's remote URLs, if the caller has them. They matter only where
    /// one spells an Azure DevOps organisation in another case than the account does: without it,
    /// that remote keeps the user's helpers.
    pub fn config_args(&self, saved: &[SavedToken], remotes: &[&str]) -> Vec<OsString> {
        let mut args = Vec::new();
        for SavedToken { account, .. } in saved {
            self.scope_to(account, remotes, &mut args);
        }
        args
    }

    /// Arguments for a git run that tries `account`'s token on the remote at `url`: an `ls-remote`
    /// that no other credential can help. A username or password in `url` is left out.
    ///
    /// A public repository can be read without a token, and then git never sends it. From git 2.46,
    /// `http.proactiveAuth` sends it anyway. Older versions ignore that setting, so after a run
    /// that succeeds, look at [`TokenStore::saved_for`](crate::TokenStore::saved_for): the token is
    /// good only if its status is [`Accepted`](crate::TokenStatus::Accepted), and still unknown if
    /// that is [`Unused`](crate::TokenStatus::Unused).
    pub fn check_args(&self, account: &Account, url: &str) -> Result<Vec<OsString>, AccountError> {
        let parsed = Url::parse(url).ok_or(AccountError::NotHttps)?;
        let mut args = Vec::new();
        push_config(&mut args, "credential.helper", OsStr::new(""));
        self.scope_to(account, &[url], &mut args);
        push_config(&mut args, "http.proactiveAuth", OsStr::new("basic"));
        args.extend(["ls-remote", "--heads", "--"].map(OsString::from));
        args.push(parsed.without_user().into());
        Ok(args)
    }

    fn scope_to(&self, account: &Account, remotes: &[&str], args: &mut Vec<OsString>) {
        for scope in account.scopes(remotes) {
            let key = format!("credential.{scope}.helper");
            push_config(args, &key, OsStr::new(""));
            push_config(args, &key, &self.command());
            if account.organisation().is_some() {
                // Without it git leaves the path, and so the organisation, out of the request.
                let key = format!("credential.{scope}.useHttpPath");
                push_config(args, &key, OsStr::new("true"));
            }
        }
    }

    /// The helper as git's shell runs it, before git adds the action.
    fn command(&self) -> OsString {
        let mut command = OsString::from("!");
        command.push(quoted(&self.program));
        command.push(format!(" {MODE} "));
        command.push(quoted(&self.index));
        command
    }
}

fn push_config(args: &mut Vec<OsString>, key: &str, value: &OsStr) {
    let mut setting = OsString::from(key);
    setting.push("=");
    setting.push(value);
    args.extend(["-c".into(), setting]);
}

/// `path` as one word of git's shell, which on Windows is the `sh` that comes with git.
#[cfg(windows)]
fn quoted(path: &Path) -> OsString {
    let path = path.to_string_lossy();
    // `\\?\C:\` means nothing with forward slashes.
    let path = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned(),
    };
    format!("'{}'", path.replace('\\', "/").replace('\'', r"'\''")).into()
}

#[cfg(unix)]
fn quoted(path: &Path) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut word = vec![b'\''];
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'\'' => word.extend(br"'\''"),
            _ => word.push(byte),
        }
    }
    word.push(b'\'');
    OsString::from_vec(word)
}
