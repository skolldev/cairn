//! One question to GitHub's GraphQL API, and what it means when that says no.
//!
//! It answers 200 to nearly everything. What went wrong is in `errors`, and what could be read all
//! the same is in `data` beside it.

use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use super::GitHub;
use crate::Problem;
use crate::http::Reply;

/// What GitHub says when it stopped in the middle, whichever way it does. It has no kind for all of
/// them.
fn is_too_much(said: &str) -> bool {
    let said = said.to_lowercase();
    ["resource limits", "timeout", "in time", "answered 50"]
        .iter()
        .any(|sign| said.contains(sign))
}

/// One of the `errors`.
struct Refusal {
    kind: String,
    said: String,
    /// The query itself is wrong for this GitHub.
    of_query: bool,
}

impl Refusal {
    fn all(json: &Value) -> Vec<Self> {
        let errors = json.get("errors").and_then(Value::as_array);
        (errors.into_iter().flatten())
            .map(|error| Self {
                kind: error["type"].as_str().unwrap_or_default().to_owned(),
                said: (error["message"].as_str())
                    .unwrap_or("it doesn't say why")
                    .to_owned(),
                of_query: error["extensions"]["code"].is_string(),
            })
            .collect()
    }

    /// The sign-in is good, but not for one of the fields asked for.
    fn is_of_scope(&self) -> bool {
        self.kind == "INSUFFICIENT_SCOPES" || self.said.contains("required scopes")
    }

    /// GitHub stopped in the middle, and what it left out is missing without a word.
    fn is_of_size(&self) -> bool {
        self.kind.contains("LIMITS_EXCEEDED") || is_too_much(&self.said)
    }

    fn problem(self, limited: impl FnOnce() -> Problem) -> Problem {
        let said = self.said;
        match self.kind.as_str() {
            _ if said.contains("rate limit") => limited(),
            "RATE_LIMITED" | "RATE_LIMIT" => limited(),
            "NOT_FOUND" => Problem::NotFound,
            "FORBIDDEN" | "INSUFFICIENT_SCOPES" => Problem::Forbidden(Some(said)),
            _ if said.contains("required scopes") => Problem::Forbidden(Some(said)),
            _ if said.contains("Head branch was modified") => Problem::Conflict(Some(said)),
            "" if self.of_query => Problem::Broken(said),
            // It couldn't, and says so without naming a kind.
            "" => Problem::Offline(said),
            _ => Problem::Refused(said),
        }
    }
}

/// Whether to ask again for less at once.
pub(super) fn was_too_much(problem: &Problem) -> bool {
    matches!(problem, Problem::Offline(said) if is_too_much(said))
}

/// What is at `pointer`, or null. Indexing would panic where a list is in place of an object.
pub(super) fn taken(json: &mut Value, pointer: &str) -> Value {
    json.pointer_mut(pointer)
        .map(Value::take)
        .unwrap_or_default()
}

fn limited(reply: &Reply) -> Problem {
    Problem::Limited {
        until: reply.again_at(),
    }
}

impl GitHub {
    /// Asks, and gives `data`, although parts of it may be missing. `query` is made for a sign-in
    /// that may read teams' names or one that may not.
    pub(super) fn ask(
        &self,
        query: impl Fn(bool) -> String,
        variables: &Value,
    ) -> Result<Value, Problem> {
        // Without a sign-in GraphQL answers nothing at all.
        if !self.client.is_signed_in() {
            return Err(Problem::SignIn(None));
        }
        let names_teams = self.names_teams.load(Ordering::Relaxed);
        let body = json!({ "query": query(names_teams), "variables": variables });
        let mut reply = self.client.query("/graphql", &body)?;
        let data = taken(&mut reply.json, "/data");
        let mut refusals = Refusal::all(&reply.json);
        let answered = !data["repository"].is_null();
        if !answered && names_teams && refusals.iter().any(Refusal::is_of_scope) {
            self.names_teams.store(false, Ordering::Relaxed);
            return self.ask(query, variables);
        }
        if let Some(at) = refusals.iter().position(Refusal::is_of_size) {
            return Err(Problem::Offline(refusals.swap_remove(at).said));
        }
        if answered {
            if !refusals.is_empty() {
                tracing::debug!(count = refusals.len(), "GitHub left parts out");
            }
            return Ok(data);
        }
        Err(match refusals.into_iter().next() {
            Some(refusal) => refusal.problem(|| limited(&reply)),
            None if data.is_null() => Problem::Broken("there is nothing in it".to_owned()),
            None => Problem::NotFound,
        })
    }

    /// Changes something. Unlike a question, it has to go well as a whole.
    pub(super) fn mutate(&self, mutation: &str, variables: &Value) -> Result<Value, Problem> {
        if !self.client.is_signed_in() {
            return Err(Problem::SignIn(None));
        }
        let body = json!({ "query": mutation, "variables": variables });
        let mut reply = self.client.post("/graphql", &body)?;
        match Refusal::all(&reply.json).into_iter().next() {
            Some(refusal) => Err(refusal.problem(|| limited(&reply))),
            None => match taken(&mut reply.json, "/data") {
                Value::Null => Err(Problem::Broken("it doesn't say whether it did".to_owned())),
                data => Ok(data),
            },
        }
    }
}
