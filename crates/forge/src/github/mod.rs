//! Pull requests on github.com, on GitHub Enterprise Server and on ghe.com.
//!
//! Reading goes through GraphQL: one query says of thirty pull requests at once what REST would take
//! four requests each to say. A write goes through whichever of the two does it whole, so that
//! nothing is left half done when the network ends in the middle.

mod graphql;
mod parse;
mod queries;
mod read;
mod write;

use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use crate::http::{Client, SignIn};
use crate::url::encode;
use crate::{Change, Choices, Details, Forge, NewPull, Problem, Pull, Repository};

pub(crate) struct GitHub {
    repository: Repository,
    client: Client,
    /// What REST's paths start with. GraphQL's is `/graphql` below the same base everywhere.
    rest: &'static str,
    /// The sign-in may read what a team is called, as far as GitHub has said. What git signs in
    /// with often lacks `read:org`, and a query that names a team is then refused whole.
    names_teams: AtomicBool,
}

impl GitHub {
    pub(crate) fn new(repository: &Repository, sign_in: Option<SignIn>) -> Self {
        let (base, rest) = api(&repository.origin);
        Self {
            repository: repository.clone(),
            client: Client::new(base, sign_in)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28"),
            rest,
            names_teams: AtomicBool::new(true),
        }
    }

    /// REST's path to something of this repository, such as `/pulls/7`.
    fn path(&self, below: &str) -> String {
        path_in(
            self.rest,
            &self.repository.owner,
            &self.repository.name,
            below,
        )
    }

    /// The variables every query takes, and `more`.
    fn variables(&self, more: Value) -> Value {
        let mut all = json!({ "owner": self.repository.owner, "name": self.repository.name });
        if let (Value::Object(all), Value::Object(more)) = (&mut all, more) {
            all.extend(more);
        }
        all
    }
}

fn path_in(rest: &str, owner: &str, name: &str, below: &str) -> String {
    format!("{rest}/repos/{}/{}{below}", encode(owner), encode(name))
}

/// Where the API of the GitHub with its pages at `origin` is, and what REST's paths start with.
fn api(origin: &str) -> (String, &'static str) {
    let host = origin.split_once("://").map_or(origin, |(_, host)| host);
    if host == "github.com" || host == "www.github.com" {
        ("https://api.github.com".to_owned(), "")
    } else if host.ends_with(".ghe.com") {
        (format!("https://api.{host}"), "")
    } else {
        (format!("{origin}/api"), "/v3")
    }
}

impl Forge for GitHub {
    fn pulls(&self) -> Result<Vec<Pull>, Problem> {
        self.read_pulls(&|_| {})
    }

    fn pulls_in_parts(&self, part: &(dyn Fn(Vec<Pull>) + Sync)) -> Result<Vec<Pull>, Problem> {
        self.read_pulls(part)
    }

    fn details(&self, number: u64) -> Result<Details, Problem> {
        self.read_details(number)
    }

    fn change(&self, number: u64, change: &Change) -> Result<(), Problem> {
        self.write_change(number, change)
    }

    fn open(&self, new: &NewPull) -> Result<u64, Problem> {
        self.write_new(new)
    }

    fn choices(&self) -> Result<Choices, Problem> {
        self.read_choices()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_github_has_its_api_somewhere_else() {
        for (origin, base, rest) in [
            ("https://github.com", "https://api.github.com", ""),
            ("https://acme.ghe.com", "https://api.acme.ghe.com", ""),
            (
                "https://github.acme.com:8443",
                "https://github.acme.com:8443/api",
                "/v3",
            ),
        ] {
            assert_eq!(api(origin), (base.to_owned(), rest), "{origin}");
        }
    }
}
