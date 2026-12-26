//! Where a branch's pull request goes: into which repository, and under which name the branch has
//! to be on a remote for it. All of it is worked out from what is on this computer.

use cairn_forge::{Located, Pull, Repository, Site};
use cairn_repo::{Oid, RefEntry, RefName};

use crate::pulls::Pulls;
use crate::reach;
use crate::repo_model::RepoModel;

/// A remote on a forge that Cairn speaks to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub remote: String,
    pub repository: Repository,
}

/// Where a branch goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// Where the branch itself is pushed to.
    pub from: Side,
    /// Its name there.
    pub name: String,
    /// The repositories it can be a pull request of, the likeliest first. Never empty.
    pub into: Vec<Side>,
}

/// Why a branch can't be a pull request from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Nowhere {
    NoRemote,
    /// Not known yet: the remotes are still being read, or the host doesn't say what it runs and
    /// hasn't answered.
    Asking,
    /// This remote isn't on a forge that Cairn speaks to.
    NotAForge(String),
}

/// Which repository a remote's URL names, if Cairn speaks to its forge. `Err` for a host that would
/// have to be asked.
fn located(url: &str, pulls: Option<&Pulls>) -> Result<Option<Repository>, ()> {
    match Repository::locate(url) {
        None => Ok(None),
        Some(Located::On(repository)) => Ok(Some(repository)),
        Some(Located::Perhaps(repository)) => match pulls.and_then(Pulls::places) {
            Some(places) => {
                let known = places.iter().any(|place| place.repository == repository);
                Ok(known.then_some(repository))
            }
            None => Err(()),
        },
    }
}

impl Route {
    /// Of a branch by its short name: a local one, or one that only the remote has.
    pub fn of(repo: &RepoModel, branch: &str, pulls: Option<&Pulls>) -> Result<Self, Nowhere> {
        if repo.state().is_none() {
            return Err(Nowhere::Asking);
        }
        let remote = repo.default_remote().ok_or(Nowhere::NoRemote)?;
        let side = |remote: &str| {
            let url = repo.remote_url(remote).unwrap_or_default();
            let found = located(url, pulls)?;
            Ok(found.map(|repository| Side {
                remote: remote.to_owned(),
                repository,
            }))
        };
        let from = match side(&remote) {
            Ok(Some(side)) => side,
            Ok(None) => return Err(Nowhere::NotAForge(remote)),
            Err(()) => return Err(Nowhere::Asking),
        };
        let mut into = vec![from.clone()];
        // A fork's branch goes into what it was forked from. Azure DevOps would have to know the
        // fork by an id of its own, which nobody here has.
        if from.remote != "upstream"
            && let Ok(Some(parent)) = side("upstream")
            && parent.repository != from.repository
            && parent.repository.origin == from.repository.origin
            && parent.repository.site != Site::AzureDevOps
        {
            into.insert(0, parent);
        }
        let name = name_on(repo, branch, &from.remote);
        Ok(Self { from, name, into })
    }

    /// The branch as the forge that `into` is on has to be told of it.
    pub fn source(&self, into: &Repository) -> String {
        if *into == self.from.repository {
            self.name.clone()
        } else {
            format!("{}:{}", self.from.repository.owner, self.name)
        }
    }

    pub fn side(&self, remote: &str) -> Option<&Side> {
        self.into.iter().find(|side| side.remote == remote)
    }

    /// The open pull requests of this branch, as far as the lists were read.
    pub fn open<'a>(&'a self, pulls: &'a Pulls) -> impl Iterator<Item = &'a Pull> {
        self.into.iter().flat_map(move |side| {
            let list = pulls.list(&side.repository);
            let list = list.and_then(|list| list.pulls.as_deref());
            let own = side.repository == self.from.repository;
            (list.into_iter().flatten()).filter(move |pull| {
                let from = match &pull.source.fork {
                    None => own,
                    Some(owner) => !own && owner.eq_ignore_ascii_case(&self.from.repository.owner),
                };
                from && pull.source.name == self.name
            })
        })
    }

    /// The ref that says where the branch is on its remote.
    pub fn there(&self) -> RefName {
        RefName::new(format!("refs/remotes/{}/{}", self.from.remote, self.name))
    }

    /// Every branch it could go into: the remote and the name there.
    pub fn targets(&self, repo: &RepoModel) -> Vec<(String, String)> {
        let remotes = repo.refs().map_or(&[][..], |refs| &refs.remote);
        let branches: Vec<(String, String)> = (remotes.iter())
            .filter(|entry| entry.symref.is_none())
            .filter_map(|entry| repo.on_remote(&entry.name))
            .filter(|(remote, name)| !(*remote == self.from.remote && *name == self.name))
            .collect();
        (self.into.iter())
            .flat_map(|side| {
                let own = branches.iter().filter(|(remote, _)| *remote == side.remote);
                own.cloned().collect::<Vec<_>>()
            })
            .collect()
    }
}

/// What a branch is called on the remote it is pushed to. Its upstream says so, unless that is the
/// default branch: then it only started there, and a push to it would go past every review.
fn name_on(repo: &RepoModel, branch: &str, remote: &str) -> String {
    let upstream = repo.local(branch).and_then(|entry| entry.upstream.as_ref());
    upstream
        .and_then(|upstream| repo.on_remote(&upstream.name))
        .filter(|(on, name)| on == remote && !repo.is_default_branch(on, name))
        .map_or_else(|| branch.to_owned(), |(_, name)| name)
}

/// The branch a remote offers by default, as its symbolic HEAD here says, or its usual name.
pub fn default_of(repo: &RepoModel, remote: &str) -> Option<String> {
    let head = repo.find(&RefName::new(format!("refs/remotes/{remote}/HEAD")));
    let named = head.and_then(|head| repo.on_remote(head.symref.as_ref()?));
    named.map(|(_, name)| name).or_else(|| {
        let usual = ["main", "master"].into_iter();
        let mut there = usual.filter(|name| repo.find(&on_remote(remote, name)).is_some());
        there.next().map(str::to_owned)
    })
}

pub fn on_remote(remote: &str, name: &str) -> RefName {
    RefName::new(format!("refs/remotes/{remote}/{name}"))
}

/// What has to be pushed before a pull request can be made of a branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Push {
    /// The remote has it as it is here.
    Nothing,
    /// The remote has it, and commits after it that aren't here.
    Behind,
    /// The remote doesn't have it, or not all of it.
    Needed,
}

/// The commit a pull request of the branch would be at, and what has to be pushed for that. `None`
/// when there is no such branch any more.
pub fn standing(repo: &RepoModel, branch: &str, route: &Route) -> Option<(Oid, Push)> {
    let at = |entry: &RefEntry| entry.target.clone();
    match (
        repo.local(branch).map(at),
        repo.find(&route.there()).map(at),
    ) {
        (Some(here), Some(there)) if here == there => Some((here, Push::Nothing)),
        (Some(here), Some(there)) => {
            let led = (repo.history())
                .and_then(|history| reach::led_to(history, &there, std::slice::from_ref(&here)));
            Some(match led.is_some_and(|led| led[0]) {
                true => (there, Push::Behind),
                false => (here, Push::Needed),
            })
        }
        (Some(here), None) => Some((here, Push::Needed)),
        (None, Some(there)) => Some((there, Push::Nothing)),
        (None, None) => None,
    }
}
