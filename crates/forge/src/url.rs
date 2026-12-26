//! Remotes' URLs in every form git takes, and percent-encoding.

/// A remote's URL, taken apart.
pub struct Url {
    pub http: bool,
    /// Lowercase, without a user.
    pub host: String,
    /// Only a web URL's: the port of an ssh server says nothing of the site's.
    pub port: Option<String>,
    /// Percent-decoded, without the `.git` at its end.
    pub path: String,
}

/// The sites on which people have two accounts.
const TWICE: [&str; 5] = [
    "github.com",
    "ssh.dev.azure.com",
    "codeberg.org",
    "gitlab.com",
    "bitbucket.org",
];

impl Url {
    /// `https://user@host:port/path.git`, `ssh://git@host:port/path` or `git@host:path`.
    pub fn parse(url: &str) -> Option<Self> {
        let (scheme, rest) = match url.split_once("://") {
            Some((scheme, rest)) => (scheme.to_lowercase(), rest),
            None => ("scp".to_owned(), url),
        };
        let (authority, path) = match scheme.as_str() {
            "https" | "http" | "ssh" | "git" | "git+ssh" => rest.split_once('/')?,
            "scp" => rest.split_once(':')?,
            _ => return None,
        };
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port) = match host.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host, None),
        };
        let host = host.to_lowercase();
        let host_chars = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        // A dot also tells a host from a Windows drive or an ssh alias.
        let local = host == "localhost" && scheme.starts_with("http");
        if !(host.contains('.') || local) || !host.chars().all(host_chars) {
            return None;
        }
        if port.is_some_and(|port| !port.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
        // Who has two accounts there gives the second a name of its own in their ssh config, most
        // often one such as `github.com-work`. No domain ends like that.
        let alias_of = |known: &&&str| {
            (host.strip_prefix(**known))
                .is_some_and(|rest| rest.starts_with('-') && !rest.contains('.'))
        };
        let host = (TWICE.iter().find(alias_of)).map_or(host.clone(), |known| (*known).to_owned());
        let path = path.trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        Some(Self {
            http: scheme == "http",
            host: match host.as_str() {
                // Both take ssh on the port a firewall leaves open.
                "ssh.github.com" => "github.com".to_owned(),
                "altssh.gitlab.com" => "gitlab.com".to_owned(),
                "altssh.bitbucket.org" => "bitbucket.org".to_owned(),
                _ => host,
            },
            port: port
                .filter(|_| scheme.starts_with("http"))
                .map(str::to_owned),
            path: decode(path),
        })
    }

    pub fn origin(&self) -> String {
        let scheme = if self.http { "http" } else { "https" };
        let port = self.port.as_ref().map(|port| format!(":{port}"));
        format!("{scheme}://{}{}", self.host, port.unwrap_or_default())
    }
}

/// Percent-encodes everything but letters, digits and `-._~`.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The same, keeping the slashes between a branch's folders.
pub fn encode_path(text: &str) -> String {
    text.split('/').map(encode).collect::<Vec<_>>().join("/")
}

/// Undoes percent-encoding. What isn't a valid escape stays as it is.
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| bytes.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}
