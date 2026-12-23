//! Keeping what signs in to a remote out of sight: a URL can hold a password, and over http(s) the
//! user name alone can be a token.

use std::borrow::Cow;

/// `url` as it may be shown.
pub(crate) fn without_credentials(url: &str) -> String {
    let Some(at) = url.find("://") else {
        // `git@host:path` holds no password, and a path holds nothing.
        return url.to_owned();
    };
    match authority(&url[..at], &url[at + 3..]) {
        Some((shown, end)) => format!("{}://{shown}{}", &url[..at], &url[at + 3 + end..]),
        None => url.to_owned(),
    }
}

/// `text` with every URL in it as [`without_credentials`] shows it. For whatever git, a hook or a
/// remote wrote: git leaves the credentials out of most of its errors, but not out of all.
pub(crate) fn hide(text: &str) -> Cow<'_, str> {
    let mut shown = String::new();
    let mut copied = 0;
    for (at, _) in text.match_indices("://") {
        let rest = at + 3;
        if rest < copied {
            continue;
        }
        let scheme = text[..at]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c)))
            .map_or(&text[..at], |i| {
                text[i..at].trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
            });
        if let Some((authority, end)) = authority(scheme, &text[rest..]) {
            shown += &text[copied..rest];
            shown += &authority;
            copied = rest + end;
        }
    }
    if copied == 0 {
        return text.into();
    }
    shown += &text[copied..];
    shown.into()
}

/// [`hide`] for text that is still being written: a URL cut off before the end of its host is left
/// out, since what is there of it can be part of a password.
pub(crate) fn hide_live(text: &str) -> Cow<'_, str> {
    let cut = text
        .rfind("://")
        .map(|at| at + 3)
        .filter(|&at| !text[at..].contains(ends_authority));
    hide(&text[..cut.unwrap_or(text.len())])
}

fn ends_authority(c: char) -> bool {
    matches!(c, '/' | '?' | '#') || c.is_whitespace() || c.is_control()
}

/// What to show for the user and host at the start of `rest`, which follows a URL's `://`, and
/// where they end. `None` where they can be shown as they are.
fn authority(scheme: &str, rest: &str) -> Option<(String, usize)> {
    let mut end = rest.find(ends_authority).unwrap_or(rest.len());
    if !rest[..end].contains('@') {
        // A password with a `/` in it that nobody encoded: `https://me:pa/ss@host`. git takes `me`
        // for the host, and says so with the whole URL.
        let (_, port) = rest[..end].rsplit_once(':')?;
        if port.bytes().all(|b| b.is_ascii_digit() || b == b']') {
            return None;
        }
        let word = rest
            .find(|c: char| c.is_whitespace() || c.is_control())
            .unwrap_or(rest.len());
        let at = rest[..word].rfind('@')?;
        end = at + rest[at..word].find(ends_authority).unwrap_or(word - at);
    }
    let (who, host) = rest[..end].rsplit_once('@')?;
    let (user, password) = match who.split_once(':') {
        Some((user, _)) => (user, true),
        None => (who, false),
    };
    let shown = match scheme.to_ascii_lowercase().starts_with("http") {
        true => names_organisation(user, host, &rest[end..]),
        false => !user.is_empty(),
    };
    match (shown, password) {
        (true, false) => None,
        (true, true) => Some((format!("{user}@{host}"), end)),
        (false, _) => Some((host.to_owned(), end)),
    }
}

/// Whether this is the URL Azure DevOps gives out to clone, which names the organisation twice:
/// `https://contoso@dev.azure.com/contoso/site/_git/site`.
fn names_organisation(user: &str, host: &str, path: &str) -> bool {
    let organisation = path.strip_prefix('/').and_then(|p| p.split('/').next());
    host.eq_ignore_ascii_case("dev.azure.com")
        && !user.is_empty()
        && organisation.is_some_and(|name| name.eq_ignore_ascii_case(user))
}

#[cfg(test)]
mod tests {
    use super::*;

    const URLS: &[(&str, &str)] = &[
        ("https://github.com/o/r", "https://github.com/o/r"),
        ("https://ghp_token@github.com/o/r", "https://github.com/o/r"),
        ("HTTPS://me:p@ss@host:8443/r", "HTTPS://host:8443/r"),
        ("https://:token@host", "https://host"),
        ("https://@host/", "https://host/"),
        ("https://me:pa/ss@host/r", "https://host/r"),
        ("https://[::1]:8080/a@b", "https://[::1]:8080/a@b"),
        ("https://host:8080/a@b", "https://host:8080/a@b"),
        ("https://host/a@b", "https://host/a@b"),
        (
            "https://contoso@dev.azure.com/contoso/site/_git/site",
            "https://contoso@dev.azure.com/contoso/site/_git/site",
        ),
        (
            "https://Contoso:pat@dev.azure.com/contoso/site/_git/site",
            "https://Contoso@dev.azure.com/contoso/site/_git/site",
        ),
        (
            "https://pat@dev.azure.com/contoso/site/_git/site",
            "https://dev.azure.com/contoso/site/_git/site",
        ),
        ("ssh://git:secret@host/r", "ssh://git@host/r"),
        ("ssh://git@host/r", "ssh://git@host/r"),
        ("git@github.com:o/r.git", "git@github.com:o/r.git"),
        (r"C:\repos\r", r"C:\repos\r"),
    ];

    #[test]
    fn a_url_shown_never_holds_a_password_or_a_token() {
        for (url, shown) in URLS {
            assert_eq!(without_credentials(url), *shown);
            for (before, after) in [
                ("fatal: unable to access '", "': no such host"),
                ("", ""),
                ("<", ">, twice"),
                ("ü", "\n\t"),
            ] {
                let text = format!("{before}{url}{after} {url} x@y");
                assert_eq!(hide(&text), format!("{before}{shown}{after} {shown} x@y"));
            }
        }
    }

    #[test]
    fn a_url_that_is_still_being_written_shows_no_secret() {
        let text = "clone of 'https://me:s@cret@host/r' into 'x', then https://token@host/\n";
        for (end, _) in text.char_indices() {
            let shown = hide_live(&text[..end]);
            assert!(!shown.contains("cre") && !shown.contains("tok"), "{shown}");
        }
        assert_eq!(hide_live(text), hide(text));
    }
}
