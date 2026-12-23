//! A repository's pages on GitHub, GitLab, Bitbucket and Azure DevOps, worked out from its
//! remote's URL alone: nothing is asked of the site.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
    GitHub,
    GitLab,
    Bitbucket,
    AzureDevOps,
}

/// One repository on one of those sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Web {
    site: Site,
    /// The repository's own page, without a slash at the end.
    base: String,
}

impl Web {
    /// The site behind a remote's URL, in any form git takes. `None` for a path, and for a
    /// host that doesn't say in its name which of the sites it runs.
    pub fn of(remote_url: &str) -> Option<Self> {
        let url = Url::parse(remote_url.trim())?;
        let parts: Vec<&str> = url
            .path
            .split('/')
            .filter(|part| !part.is_empty())
            .collect();
        if url.host == "dev.azure.com"
            || url.host == "ssh.dev.azure.com"
            || url.host.ends_with(".visualstudio.com")
        {
            return azure(&url, &parts);
        }
        let named = |name: &str| url.host.split(['.', '-']).any(|label| label == name);
        let site = if named("github") {
            Site::GitHub
        } else if named("gitlab") {
            Site::GitLab
        } else if url.host == "bitbucket.org" {
            Site::Bitbucket
        } else {
            return None;
        };
        // GitLab nests groups, and the others have an owner and a repository.
        let long_enough = parts.len() == 2 || (site == Site::GitLab && parts.len() > 2);
        if !long_enough {
            return None;
        }
        let path: Vec<String> = parts.iter().map(|part| encode(part)).collect();
        Some(Self {
            site,
            base: format!("{}/{}", url.origin(), path.join("/")),
        })
    }

    /// The site's name, for "Open on GitHub".
    pub fn site(&self) -> &'static str {
        match self.site {
            Site::GitHub => "GitHub",
            Site::GitLab => "GitLab",
            Site::Bitbucket => "Bitbucket",
            Site::AzureDevOps => "Azure DevOps",
        }
    }

    pub fn repository(&self) -> String {
        self.base.clone()
    }

    pub fn commit(&self, id: &str) -> String {
        let base = &self.base;
        match self.site {
            Site::GitHub | Site::AzureDevOps => format!("{base}/commit/{id}"),
            Site::GitLab => format!("{base}/-/commit/{id}"),
            Site::Bitbucket => format!("{base}/commits/{id}"),
        }
    }

    pub fn branch(&self, name: &str) -> String {
        let base = &self.base;
        match self.site {
            Site::GitHub => format!("{base}/tree/{}", encode_path(name)),
            Site::GitLab => format!("{base}/-/tree/{}", encode_path(name)),
            Site::Bitbucket => format!("{base}/branch/{}", encode_path(name)),
            Site::AzureDevOps => format!("{base}?version=GB{}", encode(name)),
        }
    }

    pub fn tag(&self, name: &str) -> String {
        let base = &self.base;
        match self.site {
            Site::GitHub => format!("{base}/tree/{}", encode_path(name)),
            Site::GitLab => format!("{base}/-/tags/{}", encode_path(name)),
            Site::Bitbucket => format!("{base}/src/{}", encode_path(name)),
            Site::AzureDevOps => format!("{base}?version=GT{}", encode(name)),
        }
    }

    /// The page that starts a pull request from `branch`, into the site's own default. GitLab
    /// calls it a merge request.
    pub fn new_pull_request(&self, branch: &str) -> String {
        let base = &self.base;
        match self.site {
            Site::GitHub => format!("{base}/pull/new/{}", encode_path(branch)),
            Site::GitLab => format!(
                "{base}/-/merge_requests/new?merge_request%5Bsource_branch%5D={}",
                encode(branch)
            ),
            Site::Bitbucket => format!("{base}/pull-requests/new?source={}", encode(branch)),
            Site::AzureDevOps => {
                format!("{base}/pullrequestcreate?sourceRef={}", encode(branch))
            }
        }
    }

    /// What the site calls a pull request.
    pub fn pull_request(&self) -> &'static str {
        match self.site {
            Site::GitLab => "merge request",
            _ => "pull request",
        }
    }
}

/// Azure DevOps has four forms, and only one of them looks like its pages:
/// `dev.azure.com/org/project/_git/repo`, the same under `org.visualstudio.com`, and for ssh
/// `v3/org/project/repo` on either.
fn azure(url: &Url, parts: &[&str]) -> Option<Web> {
    let (org, project, repo) = if parts.first() == Some(&"v3") {
        let [_, org, project, repo] = parts else {
            return None;
        };
        ((*org).to_owned(), *project, *repo)
    } else {
        let (org, rest) = if url.host == "dev.azure.com" {
            let (org, rest) = parts.split_first()?;
            ((*org).to_owned(), rest)
        } else {
            let org = url.host.strip_suffix(".visualstudio.com")?;
            let rest = match parts {
                ["DefaultCollection", rest @ ..] => rest,
                rest => rest,
            };
            (org.to_owned(), rest)
        };
        match rest {
            [project, "_git", repo] => (org, *project, *repo),
            // A project's first repository has the project's name, and may leave it out.
            ["_git", repo] => (org, *repo, *repo),
            _ => return None,
        }
    };
    Some(Web {
        site: Site::AzureDevOps,
        base: format!(
            "https://dev.azure.com/{}/{}/_git/{}",
            encode(&org),
            encode(project),
            encode(repo)
        ),
    })
}

/// A remote's URL without who signs in to it: over https the user name alone can be a token.
/// An ssh one keeps its user, which is `git` for everybody, but no password.
pub fn public_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let Some((who, host)) = authority.rsplit_once('@') else {
        return url.to_owned();
    };
    let user = who.split(':').next().unwrap_or_default();
    if scheme.to_lowercase().ends_with("ssh") && !user.is_empty() {
        format!("{scheme}://{user}@{host}{path}")
    } else {
        format!("{scheme}://{host}{path}")
    }
}

struct Url {
    http: bool,
    /// Lowercase, without a user.
    host: String,
    /// Only a web URL's: the port of an ssh server says nothing of the site's.
    port: Option<String>,
    /// Percent-decoded, without the `.git` at its end.
    path: String,
}

impl Url {
    /// `https://user@host:port/path.git`, `ssh://git@host:port/path` or `git@host:path`.
    fn parse(url: &str) -> Option<Self> {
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
        if !host.contains('.') || !host.chars().all(host_chars) {
            return None;
        }
        if port.is_some_and(|port| !port.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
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

    fn origin(&self) -> String {
        let scheme = if self.http { "http" } else { "https" };
        let port = self.port.as_ref().map(|port| format!(":{port}"));
        format!("{scheme}://{}{}", self.host, port.unwrap_or_default())
    }
}

/// Percent-encodes everything but letters, digits and `-._~`.
fn encode(text: &str) -> String {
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
fn encode_path(text: &str) -> String {
    text.split('/').map(encode).collect::<Vec<_>>().join("/")
}

/// Undoes percent-encoding. What isn't a valid escape stays as it is.
fn decode(text: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_form_of_a_remotes_url_finds_the_same_page() {
        for (url, page) in [
            (
                "https://github.com/acme/tool.git",
                "https://github.com/acme/tool",
            ),
            (
                "https://github.com/acme/tool",
                "https://github.com/acme/tool",
            ),
            (
                "https://token@github.com/acme/tool.git/",
                "https://github.com/acme/tool",
            ),
            (
                "git@github.com:acme/tool.git",
                "https://github.com/acme/tool",
            ),
            (
                "ssh://git@ssh.github.com:443/acme/tool.git",
                "https://github.com/acme/tool",
            ),
            (
                "https://GitHub.example.com:8443/acme/tool.git",
                "https://github.example.com:8443/acme/tool",
            ),
            (
                "git@gitlab.com:group/sub/tool.git",
                "https://gitlab.com/group/sub/tool",
            ),
            (
                "ssh://git@gitlab.example.com:2222/group/tool.git",
                "https://gitlab.example.com/group/tool",
            ),
            (
                "http://gitlab.example.com/group/tool.git",
                "http://gitlab.example.com/group/tool",
            ),
            (
                "git@bitbucket.org:acme/tool.git",
                "https://bitbucket.org/acme/tool",
            ),
            (
                "https://org@dev.azure.com/org/My%20Project/_git/tool",
                "https://dev.azure.com/org/My%20Project/_git/tool",
            ),
            (
                "git@ssh.dev.azure.com:v3/org/My%20Project/tool",
                "https://dev.azure.com/org/My%20Project/_git/tool",
            ),
            (
                "org@vs-ssh.visualstudio.com:v3/org/Project/tool",
                "https://dev.azure.com/org/Project/_git/tool",
            ),
            (
                "https://org.visualstudio.com/DefaultCollection/Project/_git/tool",
                "https://dev.azure.com/org/Project/_git/tool",
            ),
            (
                "https://org.visualstudio.com/_git/tool",
                "https://dev.azure.com/org/tool/_git/tool",
            ),
        ] {
            let web = Web::of(url).unwrap_or_else(|| panic!("{url} finds nothing"));
            assert_eq!(web.repository(), page, "from {url}");
        }
    }

    #[test]
    fn a_url_is_shown_without_its_sign_in() {
        for (url, shown) in [
            ("https://github.com/a/b.git", "https://github.com/a/b.git"),
            (
                "https://ghp_secret@github.com/a/b",
                "https://github.com/a/b",
            ),
            (
                "https://me:secret@host.example:8443/a",
                "https://host.example:8443/a",
            ),
            ("HTTPS://a@b:secret@host/a@b", "HTTPS://host/a@b"),
            ("https://secret@host?x", "https://host?x"),
            ("ssh://git:secret@host/a", "ssh://git@host/a"),
            ("git@github.com:a/b.git", "git@github.com:a/b.git"),
            ("C:/repos/a@b", "C:/repos/a@b"),
        ] {
            assert_eq!(public_url(url), shown);
        }
    }

    #[test]
    fn a_path_or_an_unknown_host_has_no_page() {
        for url in [
            "",
            "C:/repos/tool.git",
            "C:\\repos\\tool.git",
            "/srv/git/tool.git",
            "../github.com/tool",
            "file:///srv/github.com/acme/tool.git",
            "git@example.com:acme/tool.git",
            // Its name only looks like GitHub's.
            "https://notgithub.com/acme/tool.git",
            "https://github.com/acme",
            "https://github.com",
            "work:acme/tool.git",
            "https://git hub.github.com/acme/tool",
        ] {
            assert_eq!(Web::of(url), None, "from {url}");
        }
    }

    #[test]
    fn a_branch_name_is_escaped_the_way_each_site_reads_it() {
        let branch = "feature/a#1 50%";
        let web = |url| Web::of(url).unwrap();
        let github = web("git@github.com:acme/tool.git");
        assert_eq!(
            github.branch(branch),
            "https://github.com/acme/tool/tree/feature/a%231%2050%25"
        );
        assert_eq!(
            github.new_pull_request(branch),
            "https://github.com/acme/tool/pull/new/feature/a%231%2050%25"
        );
        let gitlab = web("git@gitlab.com:acme/tool.git");
        assert_eq!(
            gitlab.new_pull_request("feature/x"),
            "https://gitlab.com/acme/tool/-/merge_requests/new?merge_request%5Bsource_branch%5D=feature%2Fx"
        );
        assert_eq!(
            gitlab.commit("abc"),
            "https://gitlab.com/acme/tool/-/commit/abc"
        );
        let azure = web("git@ssh.dev.azure.com:v3/org/P/tool");
        assert_eq!(
            azure.branch("feature/x"),
            "https://dev.azure.com/org/P/_git/tool?version=GBfeature%2Fx"
        );
        assert_eq!(
            azure.new_pull_request("feature/x"),
            "https://dev.azure.com/org/P/_git/tool/pullrequestcreate?sourceRef=feature%2Fx"
        );
        let bitbucket = web("git@bitbucket.org:acme/tool.git");
        assert_eq!(
            bitbucket.commit("abc"),
            "https://bitbucket.org/acme/tool/commits/abc"
        );
    }
}
