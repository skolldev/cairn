//! Cairn as git's credential helper: git runs it, writes `key=value` lines to its stdin and reads
//! the answer from its stdout (`git help credential`).

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use crate::account::key_for;
use crate::{StoreError, TokenStatus, TokenStore};

/// The first argument that turns the app into a credential helper.
pub(crate) const MODE: &str = "credential-helper";

/// Far more than git sends.
const MAX_REQUEST: u64 = 64 * 1024;

/// Answers git and returns the exit code, if this process was started as a credential helper, and
/// `None` if it is the app itself. `args` are the process's own, the program's name first.
///
/// `main` calls this before anything else. Once the first argument says helper, it never returns
/// `None`, whatever the rest says, so git can't end up waiting on a window.
pub fn helper_mode(args: impl IntoIterator<Item = OsString>) -> Option<ExitCode> {
    helper_mode_with(args, TokenStore::open)
}

/// [`helper_mode`] with a store of the caller's making, given the index's path.
pub fn helper_mode_with(
    args: impl IntoIterator<Item = OsString>,
    open: impl FnOnce(PathBuf) -> TokenStore,
) -> Option<ExitCode> {
    let mut args = args.into_iter().skip(1);
    if args.next()? != MODE {
        return None;
    }
    let (Some(index), Some(action)) = (args.next(), args.next()) else {
        eprintln!("cairn: git didn't say what it wants from the credential helper");
        return Some(ExitCode::FAILURE);
    };
    let served = serve(
        &action.to_string_lossy(),
        io::stdin().lock(),
        io::stdout().lock(),
        &open(index.into()),
    );
    Some(match served {
        Ok(()) => ExitCode::SUCCESS,
        // git shows a helper's stderr, so this explains the authentication error that follows.
        Err(e) => {
            eprintln!("cairn: {e}");
            ExitCode::FAILURE
        }
    })
}

/// Does one `action` of git's credential protocol.
///
/// - `get` answers with the username and token of the account the request belongs to. Without one,
///   or if any line of the request looks wrong, it answers nothing.
/// - `store` is git saying the credentials worked, and `erase` that the remote refused them. Neither
///   changes a token: `store` could only save what Cairn gave git, and a remote can refuse a good
///   token while it has an outage, so deleting one is left to the user. Both only set the account's
///   [`TokenStatus`], where the UI finds it.
/// - Any other action is a later git's, and does nothing, as the protocol asks.
pub fn serve(
    action: &str,
    stdin: impl Read,
    mut stdout: impl Write,
    store: &TokenStore,
) -> Result<(), StoreError> {
    let Some(request) = Request::read(stdin) else {
        return Ok(());
    };
    let Some(key) = request.key() else {
        return Ok(());
    };
    let status = match action {
        "get" => {
            if let Some(found) = store.credentials(&key)? {
                let answer = format!(
                    "username={}\npassword={}\n",
                    found.username,
                    found.token.expose()
                );
                // git may have gone meanwhile, and then nobody needs the answer.
                let _ = stdout
                    .write_all(answer.as_bytes())
                    .and_then(|()| stdout.flush());
            }
            return Ok(());
        }
        "store" => TokenStatus::Accepted,
        "erase" => TokenStatus::Rejected,
        _ => return Ok(()),
    };
    match request.password {
        Some(token) => store.mark(&key, &token, status),
        None => Ok(()),
    }
}

/// The lines of a request that Cairn uses. git sends others, and more with each version.
#[derive(Default)]
struct Request {
    protocol: Option<String>,
    host: Option<String>,
    path: Option<String>,
    password: Option<String>,
}

impl Request {
    /// `None` for a request git wouldn't write: a line without `=`, or one of these keys twice. A
    /// URL that smuggles a line break past git would look like that, and could make a token go to
    /// another host than the one git is talking to. Other control characters are no part of a
    /// host, so [`key_for`] refuses them.
    fn read(stdin: impl Read) -> Option<Self> {
        let mut bytes = Vec::new();
        stdin.take(MAX_REQUEST).read_to_end(&mut bytes).ok()?;
        let text = String::from_utf8(bytes).ok()?;
        let mut request = Self::default();
        for line in text.split('\n').take_while(|line| !line.is_empty()) {
            let (key, value) = line.split_once('=')?;
            let field = match key {
                "protocol" => &mut request.protocol,
                "host" => &mut request.host,
                "path" => &mut request.path,
                "password" => &mut request.password,
                _ => continue,
            };
            if field.replace(value.to_owned()).is_some() {
                return None;
            }
        }
        Some(request)
    }

    fn key(&self) -> Option<String> {
        key_for(
            self.protocol.as_deref()?,
            self.host.as_deref()?,
            self.path.as_deref().unwrap_or(""),
        )
    }
}
