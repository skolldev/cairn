//! A server on this machine that answers as Forgejo does, and remembers what it was asked.

mod wire;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use wire::{Answer, serve};

/// A request, as it came over the wire.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// Below `/api/v1`, with its query and still encoded.
    pub at: String,
    pub authorization: Option<String>,
    pub body: Value,
}

type Answers = HashMap<String, Answer>;

pub struct Server {
    pub origin: String,
    answers: Arc<Mutex<Answers>>,
    asked: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    pub fn start() -> Self {
        let answers = Arc::new(Mutex::new(Answers::new()));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (known, seen) = (answers.clone(), asked.clone());
        let origin = serve(move |request| {
            let at = &request.url;
            let request = Request {
                at: at.strip_prefix("/api/v1").unwrap_or(at).to_owned(),
                method: request.method,
                authorization: request.authorization,
                body: request.body,
            };
            let answer = answer(&request, &known.lock().unwrap());
            seen.lock().unwrap().push(request);
            answer
        });
        Self {
            origin,
            answers,
            asked,
        }
    }

    /// Answers `method` at `path`, below `/api/v1`. A path with a query is for that query only, and
    /// goes before the one without. Anything else is answered 404.
    pub fn on(&self, method: &str, path: &str, status: u16, body: Value) {
        self.on_with(method, path, status, &[], body);
    }

    pub fn on_with(
        &self,
        method: &str,
        path: &str,
        status: u16,
        headers: &[(&'static str, &str)],
        body: Value,
    ) {
        let answer = Answer {
            status,
            headers: headers
                .iter()
                .map(|(name, value)| (*name, (*value).to_owned()))
                .collect(),
            body: match body {
                // Go answers nothing at all, as after a merge.
                Value::Null => String::new(),
                body => body.to_string(),
            },
        };
        let mut answers = self.answers.lock().unwrap();
        answers.insert(format!("{method} {path}"), answer);
    }

    pub fn asked(&self) -> Vec<Request> {
        self.asked.lock().unwrap().clone()
    }

    pub fn forget(&self) {
        self.asked.lock().unwrap().clear();
    }

    /// The bodies sent with `method` to `path`.
    pub fn sent(&self, method: &str, path: &str) -> Vec<Value> {
        let asked = self.asked();
        let to = asked.iter().filter(|r| r.method == method && r.at == path);
        to.map(|request| request.body.clone()).collect()
    }
}

fn answer(request: &Request, answers: &Answers) -> Answer {
    let Request { method, at, .. } = request;
    let path = at.split('?').next().unwrap_or_default();
    let known = (answers.get(&format!("{method} {at}")))
        .or_else(|| answers.get(&format!("{method} {path}")));
    let mut answer = known.cloned().unwrap_or_else(|| Answer {
        status: 404,
        headers: Vec::new(),
        body: json!({ "message": "The target couldn't be found.", "errors": [] }).to_string(),
    });
    let kind = ("Content-Type", "application/json".to_owned());
    answer.headers.push(kind);
    answer
}
