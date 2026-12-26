//! Pull requests on GitHub, Azure DevOps and Forgejo, in one set of words.
//!
//! A [`Forge`] is one repository's forge, spoken to with blocking calls. [`ForgeService`] runs those
//! on threads of its own and is the seam `cairn-app` uses, as it uses the Repo service: an [`Ask`]
//! in, an [`Answer`] out. The files of a pull request are git's to compare, not the forge's
//! (ADR 0010), so nothing here reads a diff.
//!
//! This crate never runs git and never reads the keyring: a [`Local`] tells it which remotes a
//! folder has and what signs in to them.

mod azure;
#[cfg(feature = "fake")]
pub mod fake;
mod forgejo;
mod github;
mod http;
mod model;
mod plain;
mod repository;
mod service;
mod standing;
pub mod url;

use std::fmt;

pub use http::SignIn;
pub use model::*;
pub use repository::{Located, Repository, Site};
pub use service::{
    Answer, Ask, Connect, ForgeService, Local, LocalRemote, Place, SignInWith, Ticket, Web,
};
pub use standing::{Set, Stone, Turn, Wait, Why};

/// Why a forge didn't do what it was asked. Never holds any part of a sign-in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Nobody is signed in, or the sign-in isn't good any more. With the forge's words, if any.
    SignIn(Option<String>),
    /// Signed in, but this isn't allowed: a token without the scope, or an organisation's rule.
    Forbidden(Option<String>),
    /// There is no such thing, or the user may not know that there is.
    NotFound,
    /// Too many requests. Until when, if the forge says.
    Limited { until: Option<i64> },
    /// The pull request isn't as the user saw it any more: somebody pushed, or merged it.
    Conflict(Option<String>),
    /// The forge refused it, and says why.
    Refused(String),
    /// No answer: no network, no such host, or the forge is down.
    Offline(String),
    /// An answer Cairn can't read.
    Broken(String),
    /// This forge has no such thing.
    Unsupported(&'static str),
}

impl Problem {
    /// Whether a merge went in all the same, and only what comes after it didn't work.
    pub fn is_merged(&self) -> bool {
        matches!(self, Problem::Refused(said) if said.starts_with("It is merged"))
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let words = |f: &mut fmt::Formatter<'_>, plain: &str, said: &Option<String>| match said {
            Some(said) => write!(f, "{plain}: {said}"),
            None => f.write_str(plain),
        };
        match self {
            Problem::SignIn(said) => words(f, "Not signed in", said),
            Problem::Forbidden(said) => words(f, "Not allowed", said),
            Problem::NotFound => {
                f.write_str("Not found. It may be private, and your sign-in may not reach it")
            }
            Problem::Limited { .. } => f.write_str("Asked too often. Try again in a while"),
            Problem::Conflict(said) => words(f, "It has changed since you looked at it", said),
            Problem::Refused(said) => f.write_str(said),
            Problem::Offline(said) => write!(f, "Couldn't reach it: {said}"),
            Problem::Broken(said) => write!(f, "Couldn't read its answer: {said}"),
            Problem::Unsupported(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Problem {}

/// One repository's forge, as the user signed in to it. Every call blocks on the network.
pub trait Forge: Send + Sync {
    /// The open pull requests, the last updated first.
    fn pulls(&self) -> Result<Vec<Pull>, Problem>;

    /// The same list, and before it `part` gets some of it at a time as it comes in, for a forge
    /// that needs a minute for all of it. Each pull request in a part is as it will be in the whole,
    /// and stands even if the rest can't be read.
    fn pulls_in_parts(&self, part: &(dyn Fn(Vec<Pull>) + Sync)) -> Result<Vec<Pull>, Problem> {
        let _ = part;
        self.pulls()
    }

    fn details(&self, number: u64) -> Result<Details, Problem>;

    fn change(&self, number: u64, change: &Change) -> Result<(), Problem>;

    /// Opens a pull request, and returns its number.
    fn open(&self, new: &NewPull) -> Result<u64, Problem>;

    fn choices(&self) -> Result<Choices, Problem>;
}
