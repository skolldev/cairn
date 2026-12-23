//! Recognising in git's stderr that a remote wouldn't let the user in.
//!
//! The texts are git's own under `LC_ALL=C`, from `remote-curl.c`, `credential.c` and `prompt.c`,
//! the same at 2.37.0 and 2.56.0, and ssh's from `sshconnect2.c`. Azure DevOps' are from its
//! documentation and from logs in public bug reports.

use crate::account::Url;

/// A remote that wouldn't let git in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthFailure {
    /// The https remote, without any username or password. `None` for ssh, and where git's error
    /// doesn't name it.
    pub url: Option<String>,
    /// The host, with its port if the URL has one.
    pub host: Option<String>,
    pub kind: AuthFailureKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailureKind {
    /// The remote wants a username and password, and neither a token nor a credential helper had
    /// any. "Add token" fixes it.
    NoCredentials,
    /// The remote refused the username and password or the token: wrong, expired or revoked.
    Rejected,
    /// The remote knows the user but not for this, such as pushing with a token that can only read.
    Forbidden,
    /// No such repository, or the remote won't say that this user can't see it. GitHub and Azure
    /// DevOps don't tell the two apart.
    NotFound,
    /// ssh: the remote took none of the user's keys. A token doesn't help.
    SshKeyRefused,
    /// ssh: the remote's host key isn't the known one, or isn't known yet. A token doesn't help.
    SshHostKey,
}

/// The first remote in git's `stderr` that wouldn't let git in, or `None` if git failed for
/// another reason. Call it only when git failed: these lines can also be harmless output of a hook.
pub fn auth_failure(stderr: &str) -> Option<AuthFailure> {
    // Progress reports end in a carriage return, and can come right before an error.
    let mut found = stderr.split(['\n', '\r']).filter_map(in_line);
    let first = found.next()?;
    if first.host.is_some() {
        return Some(first);
    }
    // The server's own message comes before git's, which also names the remote.
    Some(
        found
            .find(|other| other.host.is_some() && other.kind == first.kind)
            .unwrap_or(first),
    )
}

fn in_line(line: &str) -> Option<AuthFailure> {
    use AuthFailureKind::*;
    let line = line.trim_end();
    let kind = match line {
        // In place of `could not read Username`, from git 2.47, under `credential.interactive=false`.
        "fatal: unable to get password from user" => NoCredentials,
        _ if line.starts_with("fatal: ") => return in_fatal(&line["fatal: ".len()..]),
        "Host key verification failed." => SshHostKey,
        // Azure DevOps lets any key log in, and refuses the repository afterwards.
        "remote: Public key authentication failed." => SshKeyRefused,
        // GitHub over ssh.
        "ERROR: Repository not found." => NotFound,
        _ if line.starts_with("remote: TF401019:") => NotFound,
        _ if line.starts_with("remote: TF401027:") => Forbidden,
        _ if line.starts_with("error: RPC failed; HTTP 401") => Rejected,
        _ if line.starts_with("error: RPC failed; HTTP 403") => Forbidden,
        // `git@github.com: Permission denied (publickey).`, with every method the server takes.
        _ if line.ends_with(").") => {
            let (who, methods) = line.split_once(": Permission denied (")?;
            if !methods.contains("publickey") {
                return None;
            }
            let host = who.rsplit_once('@').map_or(who, |(_, host)| host);
            return Some(AuthFailure {
                url: None,
                host: Some(host.to_owned()),
                kind: SshKeyRefused,
            });
        }
        _ => return None,
    };
    Some(AuthFailure {
        url: None,
        host: None,
        kind,
    })
}

/// git's own errors about an http(s) remote, which all quote its URL.
fn in_fatal(error: &str) -> Option<AuthFailure> {
    use AuthFailureKind::*;
    let shapes = [
        ("Authentication failed for '", "'", Rejected),
        ("could not read Username for '", "': ", NoCredentials),
        ("could not read Password for '", "': ", NoCredentials),
        ("repository '", "' not found", NotFound),
        (
            "unable to access '",
            "': The requested URL returned error: 403",
            Forbidden,
        ),
        (
            "unable to access '",
            "': The requested URL returned error: 401",
            Rejected,
        ),
    ];
    shapes.into_iter().find_map(|(before, after, kind)| {
        let (url, _) = error.strip_prefix(before)?.rsplit_once(after)?;
        let url = Url::parse(url)?;
        Some(AuthFailure {
            url: Some(url.without_user()),
            host: Some(url.host.to_owned()),
            kind,
        })
    })
}
