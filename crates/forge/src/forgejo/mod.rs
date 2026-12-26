//! Forgejo's API, `ORIGIN/api/v1`, and Gitea's, which began as the same one.
//!
//! Endpoints, fields and values are from Forgejo's own `swagger.v1.json` and its source, and where
//! the two forges differ, from Gitea's. The API grew: what a server can do depends on which of the
//! two it is and on its version ([`Speaks`]), and `GET /version` says both.
//!
//! The sign-in is Basic, since the password git keeps may be the account's own. A token works in
//! its place: Forgejo tries the password as an access token before it looks at it as a password, so
//! an account with two-factor signs in with a token, and only its own password is refused.

mod json;
mod lines;
mod read;
mod threads;
mod write;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

use self::json::text;
use crate::http::{Client, SignIn};
use crate::url::encode;
use crate::{Change, Choices, Details, Forge, NewPull, Problem, Pull, Repository};

/// The most a page has unless the server's owner changed it (`MAX_RESPONSE_ITEMS`).
const PAGE: usize = 50;
/// How many requests of one question run side by side.
const TOGETHER: usize = 6;
/// The same for the pages of a list. Six of codeberg.org's each took six times as long as one, and
/// too long for some.
const PAGES_TOGETHER: usize = 2;

pub(crate) struct Forgejo {
    repository: Repository,
    client: Client,
    /// The name git signs in with, which is the user's unless they typed another beside a token.
    username: Option<String>,
    me: OnceLock<String>,
    speaks: OnceLock<Speaks>,
}

/// Which of the two forges this is, and its version, such as `17.0.5+gitea-1.22.0` or `1.27.3`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Speaks {
    forgejo: bool,
    version: (u32, u32),
}

impl Speaks {
    /// Forgejo names the version of Gitea it is compatible with after its own.
    fn read(version: &str) -> Option<Self> {
        let mut numbers = version.split(|c: char| !c.is_ascii_digit());
        let mut number = || numbers.next()?.parse().ok();
        Some(Self {
            version: (number()?, number().unwrap_or(0)),
            forgejo: version.contains("+gitea-"),
        })
    }

    fn since(self, forgejo: (u32, u32), gitea: (u32, u32)) -> bool {
        self.version >= if self.forgejo { forgejo } else { gitea }
    }

    /// `/pulls/comments/{id}/resolve` and `/unresolve`.
    fn resolves(self) -> bool {
        self.since((18, 0), (1, 26))
    }

    /// `/pulls/{n}/comments/{id}/replies`.
    fn replies(self) -> bool {
        self.since((18, 0), (1, 27))
    }

    /// Forgejo's `extra_lines_count`, and Gitea's `line` with `start_line`.
    fn ranges(self) -> bool {
        self.since((16, 0), (1, 27))
    }

    /// Gitea says itself on which line a comment is now.
    fn says_the_line(self) -> bool {
        !self.forgejo && self.ranges()
    }
}

impl Forgejo {
    pub(crate) fn new(repository: &Repository, sign_in: Option<SignIn>) -> Self {
        let username = match &sign_in {
            Some(SignIn::Basic { username, .. }) if !username.is_empty() => Some(username.clone()),
            _ => None,
        };
        let base = format!("{}/api/v1", repository.origin.trim_end_matches('/'));
        Self {
            repository: repository.clone(),
            client: Client::new(base, sign_in),
            username,
            me: OnceLock::new(),
            speaks: OnceLock::new(),
        }
    }

    /// A path below the repository's own.
    fn at(&self, rest: &str) -> String {
        let (owner, name) = (&self.repository.owner, &self.repository.name);
        format!("/repos/{}/{}{rest}", encode(owner), encode(name))
    }

    fn pull_at(&self, number: u64, rest: &str) -> String {
        self.at(&format!("/pulls/{number}{rest}"))
    }

    /// The user's login, if they are signed in.
    fn me(&self) -> Result<Option<String>, Problem> {
        if !self.client.is_signed_in() {
            return Ok(None);
        }
        if let Some(me) = self.me.get() {
            return Ok(Some(me.clone()));
        }
        match self.client.get("/user") {
            Ok(reply) => {
                let login = text(&reply.json, "/login");
                let login = login.ok_or_else(|| Problem::Broken("no login".to_owned()))?;
                Ok(Some(self.me.get_or_init(|| login.to_owned()).clone()))
            }
            // A token made for repositories only may not ask who its owner is.
            Err(Problem::Forbidden(_) | Problem::NotFound) => Ok(self.username.clone()),
            Err(problem) => Err(problem),
        }
    }

    /// As little as the oldest server, until this one has said what it is.
    fn speaks(&self) -> Speaks {
        if let Some(speaks) = self.speaks.get() {
            return *speaks;
        }
        let version = self.client.get("/version").ok();
        match version.and_then(|reply| Speaks::read(text(&reply.json, "/version")?)) {
            Some(speaks) => *self.speaks.get_or_init(|| speaks),
            None => Speaks {
                forgejo: true,
                version: (0, 0),
            },
        }
    }

    /// Up to `most` items of a list, `limit` on a page, and why there are fewer than there could
    /// be. The first page says how many there are, and the others are read side by side.
    ///
    /// Pages are counted here rather than followed by their `Link`: some lists have none, and one
    /// from a server that is wrong about its own address leads elsewhere.
    fn pages(
        &self,
        at: &str,
        limit: usize,
        most: usize,
    ) -> Result<(Vec<Value>, Option<Problem>), Problem> {
        self.pages_as(at, limit, most, |_, items, _| items)
    }

    /// The same, where `read` makes something else of a page as soon as it is there. It gets the
    /// page's number and whether there are others.
    fn pages_as<T: Send>(
        &self,
        at: &str,
        limit: usize,
        most: usize,
        read: impl Fn(usize, Vec<Value>, bool) -> Vec<T> + Sync,
    ) -> Result<(Vec<T>, Option<Problem>), Problem> {
        let and = if at.contains('?') { '&' } else { '?' };
        let page = |number: usize| {
            let reply = (self.client).get(&format!("{at}{and}page={number}&limit={limit}"))?;
            let total = reply.header("x-total-count").and_then(|n| n.parse().ok());
            let total = total.unwrap_or(if reply.next.is_some() { most } else { 0 });
            match reply.json {
                Value::Array(items) => Ok((items, total)),
                // Go's empty list.
                Value::Null => Ok((Vec::new(), 0)),
                _ => Err(Problem::Broken("expected a list".to_owned())),
            }
        };
        let (first, total) = page(1)?;
        let last = match first.len() {
            0 => 1,
            // One page at least, whatever the server says of a total.
            some => total.min(most).div_ceil(some).max(1),
        };
        // Before the others are asked for: those keep a slow server busy, and somebody waits to see
        // the first.
        let mut items = read(1, first, last > 1);
        let numbers: Vec<usize> = (2..=last).collect();
        let ask = |number: &usize| {
            let (items, _) = page(*number)?;
            Ok(read(*number, items, true))
        };
        let pages = at_most(PAGES_TOGETHER, &numbers, ask);
        let mut problem = None;
        for (number, page) in numbers.iter().zip(pages) {
            // One that took too long beside another may come alone.
            let page = match page {
                Err(Problem::Offline(_)) if problem.is_none() => ask(number),
                page => page,
            };
            match page {
                Ok(more) => items.extend(more),
                Err(why) => {
                    problem = Some(why);
                    break;
                }
            }
        }
        items.truncate(most);
        Ok((items, problem))
    }

    /// The same, where a part of the list is no answer.
    fn all(&self, at: &str, most: usize) -> Result<Vec<Value>, Problem> {
        let (items, problem) = self.pages(at, PAGE, most)?;
        problem.map_or(Ok(items), Err)
    }
}

impl Forge for Forgejo {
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

/// `ask` of every item, a few at a time, and the answers in the items' order.
fn side_by_side<T: Sync, R: Send>(items: &[T], ask: impl Fn(&T) -> R + Sync) -> Vec<R> {
    at_most(TOGETHER, items, ask)
}

fn at_most<T: Sync, R: Send>(together: usize, items: &[T], ask: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some((ix, item)) = Some(next.fetch_add(1, Ordering::Relaxed))
            .and_then(|ix| items.get(ix).map(|item| (ix, item)))
        {
            done.push((ix, ask(item)));
        }
        done
    };
    let mut answers: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (1..items.len().min(together))
            .map(|_| scope.spawn(work))
            .collect();
        let mut answers = work();
        for thread in threads {
            match thread.join() {
                Ok(done) => answers.extend(done),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        answers
    });
    answers.sort_by_key(|(ix, _)| *ix);
    answers.into_iter().map(|(_, answer)| answer).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_says_which_forge_it_is_and_what_it_can_do() {
        let can = |version| {
            let speaks = Speaks::read(version).unwrap();
            let can = (speaks.ranges(), speaks.replies(), speaks.resolves());
            (speaks.forgejo, can)
        };
        assert_eq!(can("15.0.15+gitea-1.22.0"), (true, (false, false, false)));
        let codeberg = "17.0.0-179-813be22+gitea-1.22.0";
        assert_eq!(can(codeberg), (true, (true, false, false)));
        assert_eq!(can("18.0.0+gitea-1.22.0"), (true, (true, true, true)));
        assert_eq!(can("1.25.5"), (false, (false, false, false)));
        assert_eq!(can("1.26.4"), (false, (false, false, true)));
        // Gitea left the 1 out after 1.27.
        assert_eq!(can("28.5.0"), (false, (true, true, true)));
        assert_eq!(Speaks::read("unknown"), None);
    }
}
