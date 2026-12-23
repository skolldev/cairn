//! Which remotes a token is for.

use std::fmt;

/// Azure DevOps' one host for every organisation. The older `<org>.visualstudio.com` is the
/// same service, and takes the same tokens.
const AZURE: &str = "dev.azure.com";
const AZURE_LEGACY: &str = ".visualstudio.com";

/// Used when neither the user nor the URL names one. GitHub and Azure DevOps take any.
const ANY_USERNAME: &str = "git";

/// What one token is for: a host, or one organisation on Azure DevOps.
///
/// Built only from a URL, so a `host` or `organisation` is always safe to put in a config key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    host: String,
    organisation: Option<String>,
    username: String,
}

/// Why a URL has no token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountError {
    /// Not `https`, such as an ssh remote or a local path. Plain `http` would send the token
    /// unencrypted, so it is refused everywhere but on this machine.
    NotHttps,
    /// `https`, but with no host in it that Cairn can read.
    BadHost,
    /// An Azure DevOps URL that doesn't name its organisation.
    NoOrganisation,
    /// The username is empty or holds a control character.
    BadUsername,
}

impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AccountError::NotHttps => "a token needs an https:// URL",
            AccountError::BadHost => "the URL has no valid host",
            AccountError::NoOrganisation => {
                "the URL doesn't name an organisation, as in https://dev.azure.com/organisation"
            }
            AccountError::BadUsername => "the username is empty or contains a control character",
        })
    }
}

impl std::error::Error for AccountError {}

impl Account {
    /// The account that the remote at `url` belongs to. Without a `username`, it is the URL's own,
    /// or one that stands for any.
    pub fn for_url(url: &str, username: Option<&str>) -> Result<Self, AccountError> {
        let url = Url::parse(url).ok_or(AccountError::NotHttps)?;
        let (host, organisation) = place(url.scheme, url.host, url.path)?;
        let username = username
            .or(url.username.filter(|name| !name.contains('%')))
            .unwrap_or(ANY_USERNAME);
        Self::from_parts(host, organisation, username).ok_or(AccountError::BadUsername)
    }

    /// `host` and `organisation` as [`place`] gave them, or as read back from the index.
    pub(crate) fn from_parts(
        host: String,
        organisation: Option<String>,
        username: &str,
    ) -> Option<Self> {
        let username = username.trim();
        let valid = is_host(&host)
            && organisation.as_deref().is_none_or(is_organisation)
            && (host == AZURE) == organisation.is_some()
            && !username.is_empty()
            && !username.chars().any(char::is_control);
        valid.then(|| Self {
            host,
            organisation,
            username: username.to_owned(),
        })
    }

    /// The host in lower case, with its port unless that is the default one. `dev.azure.com` for
    /// `<org>.visualstudio.com` too.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The Azure DevOps organisation, as the URL spelled it. `None` on every other host.
    pub fn organisation(&self) -> Option<&str> {
        self.organisation.as_deref()
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    /// The account's name in the keyring. Two accounts with one key share a token, whatever their
    /// usernames.
    pub(crate) fn key(&self) -> String {
        key(&self.host, self.organisation.as_deref())
    }

    /// The URLs that scope git config to this account's remotes and no others. `remotes` are
    /// remote URLs whose spelling counts: git compares a path's case, and Azure DevOps doesn't.
    pub(crate) fn scopes(&self, remotes: &[&str]) -> Vec<String> {
        let Some(organisation) = &self.organisation else {
            let mut scopes = vec![format!("https://{}", self.host)];
            if is_loopback(&self.host) {
                scopes.push(format!("http://{}", self.host));
            }
            return scopes;
        };
        let mut spellings = vec![organisation.clone()];
        for remote in remotes {
            if let Ok(other) = Account::for_url(remote, None)
                && other.key() == self.key()
                && let Some(spelling) = other.organisation
                && !spellings.contains(&spelling)
            {
                spellings.push(spelling);
            }
        }
        let mut scopes: Vec<String> = spellings
            .iter()
            .map(|organisation| format!("https://{AZURE}/{organisation}"))
            .collect();
        scopes.push(format!(
            "https://{}{AZURE_LEGACY}",
            organisation.to_ascii_lowercase()
        ));
        scopes
    }
}

impl fmt::Display for Account {
    /// `github.com`, or `dev.azure.com/organisation`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.host)?;
        match &self.organisation {
            Some(organisation) => write!(f, "/{organisation}"),
            None => Ok(()),
        }
    }
}

fn key(host: &str, organisation: Option<&str>) -> String {
    match organisation {
        Some(organisation) => format!("{host}/{}", organisation.to_ascii_lowercase()),
        None => host.to_owned(),
    }
}

/// The keyring name for a request, from the parts git sends its helpers.
pub(crate) fn key_for(protocol: &str, host: &str, path: &str) -> Option<String> {
    let (host, organisation) = place(protocol, host, path).ok()?;
    Some(key(&host, organisation.as_deref()))
}

/// The host and organisation that `path` on `host` belongs to.
fn place(scheme: &str, host: &str, path: &str) -> Result<(String, Option<String>), AccountError> {
    let host = host.to_ascii_lowercase();
    if !(scheme == "https" || (scheme == "http" && is_loopback(&host))) {
        return Err(AccountError::NotHttps);
    }
    let default_port = if scheme == "https" { ":443" } else { ":80" };
    let host = host.strip_suffix(default_port).unwrap_or(&host);
    if !is_host(host) {
        return Err(AccountError::BadHost);
    }
    let organisation = if host == AZURE {
        path.split('/').find(|part| !part.is_empty()).unwrap_or("")
    } else if let Some(organisation) = host.strip_suffix(AZURE_LEGACY) {
        organisation
    } else {
        return Ok((host.to_owned(), None));
    };
    if !is_organisation(organisation) {
        return Err(AccountError::NoOrganisation);
    }
    Ok((AZURE.to_owned(), Some(organisation.to_owned())))
}

/// A host name or IPv6 address with an optional port, and nothing that could end a config key, a
/// line or a URL's host early.
fn is_host(host: &str) -> bool {
    let name = host.split(':').next().unwrap_or("");
    (host.starts_with('[') || !name.is_empty())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:[]".contains(&b))
}

/// What Azure DevOps allows in an organisation's name.
fn is_organisation(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Whether `host`, port or not, is this machine.
fn is_loopback(host: &str) -> bool {
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|local| {
        host.strip_prefix(local)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    })
}

/// An http(s) URL, split where git's `credential_from_url` splits it.
pub(crate) struct Url<'a> {
    pub(crate) scheme: &'a str,
    pub(crate) username: Option<&'a str>,
    pub(crate) host: &'a str,
    /// Everything after the host, from its `/`.
    pub(crate) path: &'a str,
}

impl<'a> Url<'a> {
    pub(crate) fn parse(url: &'a str) -> Option<Self> {
        let (scheme, rest) = url.trim().split_once("://")?;
        let scheme = ["https", "http"]
            .into_iter()
            .find(|known| scheme.eq_ignore_ascii_case(known))?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        let (username, host) = match authority.split_once('@') {
            Some((user, host)) => (user.split(':').next(), host),
            None => (None, authority),
        };
        Some(Self {
            scheme,
            username: username.filter(|name| !name.is_empty()),
            host,
            path,
        })
    }

    /// The URL with no username or password in it.
    pub(crate) fn without_user(&self) -> String {
        format!("{}://{}{}", self.scheme, self.host, self.path)
    }
}
