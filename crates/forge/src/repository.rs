//! Which forge a remote is on, and which repository there.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use crate::Pull;
use crate::url::{Url, encode};

/// The kinds of forge Cairn speaks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Site {
    /// github.com, and GitHub Enterprise.
    GitHub,
    /// Azure DevOps Services.
    AzureDevOps,
    /// Forgejo, and Gitea, whose API it shares.
    Forgejo,
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Site::GitHub => "GitHub",
            Site::AzureDevOps => "Azure DevOps",
            Site::Forgejo => "Forgejo",
        }
    }
}

/// One repository on a forge. Two are the same however their names are capitalised, as they are for
/// every one of the forges: two clones can have it from two URLs.
#[derive(Clone, Debug)]
pub struct Repository {
    pub site: Site,
    /// The scheme, host and port of its pages, such as `https://github.com`.
    pub origin: String,
    /// Who it belongs to. On Azure DevOps `organisation/project`.
    pub owner: String,
    pub name: String,
}

impl Repository {
    fn key(&self) -> (Site, &str, String, String) {
        let (owner, name) = (self.owner.to_lowercase(), self.name.to_lowercase());
        (self.site, &self.origin, owner, name)
    }
}

impl PartialEq for Repository {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Repository {}

impl PartialOrd for Repository {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Repository {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl Hash for Repository {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// What a remote's URL says of where it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Located {
    On(Repository),
    /// The host doesn't say what it runs. As it would be on Forgejo, if that answers there.
    Perhaps(Repository),
}

impl Repository {
    /// The repository a remote's URL names, in any form git takes. `None` for a path, and for a
    /// forge Cairn doesn't speak to.
    pub fn locate(remote_url: &str) -> Option<Located> {
        let url = Url::parse(remote_url.trim())?;
        let parts: Vec<&str> = (url.path.split('/'))
            .filter(|part| !part.is_empty())
            .collect();
        if url.host == "dev.azure.com"
            || url.host == "ssh.dev.azure.com"
            || url.host.ends_with(".visualstudio.com")
        {
            return azure(&url, &parts).map(Located::On);
        }
        let [owner, name] = parts[..] else {
            return None;
        };
        let on = |site| Repository {
            site,
            origin: url.origin(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        };
        let named = |name: &str| url.host.split(['.', '-']).any(|label| label == name);
        if named("github") || url.host.ends_with(".ghe.com") {
            Some(Located::On(on(Site::GitHub)))
        } else if named("codeberg") || named("forgejo") || named("gitea") {
            Some(Located::On(on(Site::Forgejo)))
        } else if named("gitlab") || named("bitbucket") {
            None
        } else {
            Some(Located::Perhaps(on(Site::Forgejo)))
        }
    }

    /// `owner/name`, as people write it.
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// Its page.
    pub fn web(&self) -> String {
        let owner: Vec<String> = self.owner.split('/').map(encode).collect();
        let (origin, owner, name) = (&self.origin, owner.join("/"), encode(&self.name));
        match self.site {
            Site::GitHub | Site::Forgejo => format!("{origin}/{owner}/{name}"),
            Site::AzureDevOps => format!("{origin}/{owner}/_git/{name}"),
        }
    }

    /// A pull request's page.
    pub fn web_pull(&self, number: u64) -> String {
        match self.site {
            Site::GitHub => format!("{}/pull/{number}", self.web()),
            Site::Forgejo => format!("{}/pulls/{number}", self.web()),
            Site::AzureDevOps => format!("{}/pullrequest/{number}", self.web()),
        }
    }

    /// The https URL git would clone it by, which says whose credentials to use.
    pub fn clone_url(&self) -> String {
        match self.site {
            Site::AzureDevOps => self.web(),
            Site::GitHub | Site::Forgejo => format!("{}.git", self.web()),
        }
    }

    /// The refs on the remote that have a pull request's head in their history, the best first.
    /// Azure DevOps keeps none for the head itself, only for a merge with the target.
    pub fn refs_of(&self, pull: &Pull) -> Vec<String> {
        let number = pull.id.number;
        match self.site {
            Site::GitHub | Site::Forgejo => vec![format!("refs/pull/{number}/head")],
            Site::AzureDevOps => {
                let own = pull.source.fork.is_none();
                let branch = own.then(|| format!("refs/heads/{}", pull.source.name));
                (branch.into_iter())
                    .chain([format!("refs/pull/{number}/merge")])
                    .collect()
            }
        }
    }
}

/// `dev.azure.com/org/project/_git/repo`, the same under `org.visualstudio.com`, and for ssh
/// `v3/org/project/repo` on either.
fn azure(url: &Url, parts: &[&str]) -> Option<Repository> {
    let (org, project, repo) = match parts {
        ["v3", org, project, repo] => ((*org).to_owned(), *project, *repo),
        _ => {
            let (org, rest) = match url.host.strip_suffix(".visualstudio.com") {
                Some(org) => {
                    let rest = match parts {
                        ["DefaultCollection", rest @ ..] => rest,
                        rest => rest,
                    };
                    (org.to_owned(), rest)
                }
                None => {
                    let (org, rest) = parts.split_first()?;
                    ((*org).to_owned(), rest)
                }
            };
            match rest {
                [project, "_git", repo] => (org, *project, *repo),
                // A project's first repository has the project's name, and may leave it out.
                ["_git", repo] => (org, *repo, *repo),
                _ => return None,
            }
        }
    };
    Some(Repository {
        site: Site::AzureDevOps,
        origin: "https://dev.azure.com".to_owned(),
        owner: format!("{org}/{project}"),
        name: repo.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(url: &str) -> Option<(Site, String, bool)> {
        Some(match Repository::locate(url)? {
            Located::On(at) => (at.site, at.web(), true),
            Located::Perhaps(at) => (at.site, at.web(), false),
        })
    }

    #[test]
    fn a_remotes_url_says_which_forge_and_which_repository() {
        let azure = "https://dev.azure.com/contoso/Web%20Shop/_git/site";
        for (url, site, web) in [
            (
                "https://github.com/acme/tool.git",
                Site::GitHub,
                "https://github.com/acme/tool",
            ),
            (
                "git@github.com:acme/tool.git",
                Site::GitHub,
                "https://github.com/acme/tool",
            ),
            (
                "https://github.acme.com/a/b",
                Site::GitHub,
                "https://github.acme.com/a/b",
            ),
            (
                "git@codeberg.org:a/b.git",
                Site::Forgejo,
                "https://codeberg.org/a/b",
            ),
            (
                "https://contoso@dev.azure.com/contoso/Web%20Shop/_git/site",
                Site::AzureDevOps,
                azure,
            ),
            (
                "git@ssh.dev.azure.com:v3/contoso/Web%20Shop/site",
                Site::AzureDevOps,
                azure,
            ),
            // What an ssh config calls it for somebody with two accounts there.
            (
                "git@github.com-work:acme/tool.git",
                Site::GitHub,
                "https://github.com/acme/tool",
            ),
            (
                "https://contoso.visualstudio.com/Web%20Shop/_git/site",
                Site::AzureDevOps,
                azure,
            ),
        ] {
            assert_eq!(on(url), Some((site, web.to_owned(), true)), "{url}");
        }
    }

    #[test]
    fn two_clones_of_one_repository_are_of_the_same() {
        let at = |url: &str| match Repository::locate(url) {
            Some(Located::On(at)) => at,
            other => panic!("{url}: {other:?}"),
        };
        let one = at("https://github.com/Acme/Tool.git");
        assert_eq!(one, at("git@github.com:acme/tool.git"));
        assert_ne!(one, at("git@github.com:acme/tools.git"));
        let both: std::collections::HashSet<_> = [one, at("ssh://git@github.com/acme/tool")]
            .into_iter()
            .collect();
        assert_eq!(both.len(), 1);
    }

    #[test]
    fn a_host_that_doesnt_say_what_it_runs_may_be_a_forgejo() {
        let own = "https://git.example.org:3000/a/b";
        assert_eq!(on(own), Some((Site::Forgejo, own.to_owned(), false)));
        // The port of an ssh server says nothing of the pages'.
        let ssh = on("ssh://git@git.example.org:2222/a/b.git");
        assert_eq!(
            ssh,
            Some((
                Site::Forgejo,
                "https://git.example.org/a/b".to_owned(),
                false
            ))
        );
        for url in [
            "https://gitlab.com/a/b",
            "https://bitbucket.org/a/b",
            "/srv/a/b",
            "C:/a/b",
        ] {
            assert_eq!(on(url), None, "{url}");
        }
    }
}
