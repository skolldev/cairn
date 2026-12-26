//! Azure DevOps Services, over its REST API 7.1.
//!
//! What it says is read leniently, straight from the JSON: hardly any field is certain to be there,
//! and a pull request from years ago lacks what a new one has. The shapes are those of Microsoft's
//! own API specification (MicrosoftDocs/vsts-rest-api-specs) and its examples.
//!
//! Three things have no request of their own here. A review is comments and then a vote
//! ([`write`]). Checks are the results people post *and* the target branch's policies
//! ([`policy`]). What happened is told by threads that the service writes itself ([`words`]).

mod policy;
mod read;
mod words;
mod write;

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::ScopedJoinHandle;

use serde_json::{Value, json};

use crate::http::{Client, SignIn};
use crate::url::encode;
use crate::{Change, Choices, Details, Forge, NewPull, Person, Problem, Pull, Repository};

pub(crate) struct Azure {
    repository: Repository,
    /// Below the organisation, which knows the user and the teams.
    client: Client,
    /// The project and the repository, percent-encoded.
    project: String,
    name: String,
    /// Asked for once each. They don't change while the sign-in is the same.
    me: Mutex<Option<Person>>,
    teams: Mutex<Option<Vec<Person>>>,
}

impl Azure {
    pub(crate) fn new(repository: &Repository, sign_in: Option<SignIn>) -> Self {
        let owner = &repository.owner;
        let (organisation, project) = owner.split_once('/').unwrap_or((owner, owner));
        let base = format!("{}/{}", repository.origin, encode(organisation));
        let client = Client::new(base, sign_in)
            .header("Accept", "application/json")
            // Without this, a request it doesn't let in is sent on to a page to sign in on. It is
            // what Microsoft's own clients send.
            .header("X-TFS-FedAuthRedirect", "Suppress");
        Self {
            client,
            project: encode(project),
            name: encode(&repository.name),
            repository: repository.clone(),
            me: Mutex::default(),
            teams: Mutex::default(),
        }
    }

    /// A path of the project's API, with its query and the version Cairn speaks.
    fn in_project(&self, path: &str) -> String {
        versioned(&format!("/{}/_apis{path}", self.project), "7.1")
    }

    fn in_repository(&self, path: &str) -> String {
        self.in_project(&format!("/git/repositories/{}{path}", self.name))
    }

    /// A path below a pull request, such as `/threads`.
    fn in_pull(&self, number: u64, path: &str) -> String {
        self.in_repository(&format!("/pullRequests/{number}{path}"))
    }

    fn list(&self, at: &str) -> Result<Vec<Value>, Problem> {
        items(self.client.get(at)?.json)
    }

    /// Every item of a list that names its next page in a header.
    fn all(&self, at: &str, most: usize) -> Result<Vec<Value>, Problem> {
        let mut all = Vec::new();
        let mut page = at.to_owned();
        loop {
            let reply = self.client.get(&page)?;
            let next = (reply.header("x-ms-continuationtoken"))
                .filter(|token| !token.is_empty())
                .map(|token| format!("{at}&continuationToken={}", encode(token)));
            let read = items(reply.json)?;
            // An empty page can't be followed by another that has something.
            let more = !read.is_empty();
            all.extend(read);
            match next.filter(|_| more && all.len() < most) {
                Some(next) => page = next,
                None => break,
            }
        }
        all.truncate(most);
        Ok(all)
    }

    /// The user, or `None` for a public project that is read without a sign-in.
    fn me(&self) -> Result<Option<Person>, Problem> {
        if !self.client.is_signed_in() {
            return Ok(None);
        }
        if let Some(me) = &*lock(&self.me) {
            return Ok(Some(me.clone()));
        }
        // It has never left preview, and neither have the clients that use it.
        let at = versioned("/_apis/connectionData", "7.1-preview.1");
        let json = self.client.get(&at)?.json;
        let me = words::user(&json["authenticatedUser"]).ok_or(Problem::SignIn(None))?;
        *lock(&self.me) = Some(me.clone());
        Ok(Some(me))
    }

    fn signed_in(&self) -> Result<Person, Problem> {
        self.me()?.ok_or(Problem::SignIn(None))
    }

    /// The project's teams the user is in. A token that is only good for code may not ask for
    /// them, and then a team's reviews aren't known to be the user's.
    fn teams(&self) -> Vec<Person> {
        if !self.client.is_signed_in() {
            return Vec::new();
        }
        if let Some(teams) = &*lock(&self.teams) {
            return teams.clone();
        }
        let at = versioned(
            &format!("/_apis/projects/{}/teams?$mine=true", self.project),
            "7.1",
        );
        let teams = match self.list(&at) {
            Ok(teams) => (teams.iter()).filter_map(words::team).collect(),
            Err(Problem::Offline(_) | Problem::Limited { .. }) => return Vec::new(),
            Err(_) => Vec::new(),
        };
        lock(&self.teams).get_or_insert(teams).clone()
    }
}

impl Forge for Azure {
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
        self.write_pull(new)
    }

    fn choices(&self) -> Result<Choices, Problem> {
        self.read_choices()
    }
}

fn versioned(path: &str, version: &str) -> String {
    let and = if path.contains('?') { '&' } else { '?' };
    format!("{path}{and}api-version={version}")
}

/// A list comes as `{"value": […], "count": 2}`.
fn items(mut json: Value) -> Result<Vec<Value>, Problem> {
    match json.get_mut("value").map(Value::take) {
        Some(Value::Array(items)) => Ok(items),
        Some(Value::Null) => Ok(Vec::new()),
        _ => Err(Problem::Broken("expected a list".to_owned())),
    }
}

/// `result`, or nothing where the user may not ask or there is nothing to ask for. A question that
/// got no answer at all is still a problem: what is missing would look as if all were well.
fn if_there(result: Result<Vec<Value>, Problem>) -> Result<Vec<Value>, Problem> {
    match result {
        Err(Problem::Forbidden(_) | Problem::NotFound | Problem::Refused(_)) => Ok(Vec::new()),
        other => other,
    }
}

fn joined<T>(handle: ScopedJoinHandle<'_, Result<T, Problem>>) -> Result<T, Problem> {
    (handle.join()).unwrap_or_else(|_| Err(Problem::Broken("a request came to nothing".to_owned())))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Somebody, as a request names them.
fn named(person: &Person) -> Value {
    json!({ "id": person.id })
}
