//! A small HTTP server on this machine in GitHub's place. It keeps what it was asked, so that a test
//! can say what went over the wire.

mod wire;

use std::sync::{Arc, Mutex};

use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// With its query.
    pub path: String,
    /// The value of `Authorization`.
    pub sign_in: Option<String>,
    /// Null without a body.
    pub json: Value,
}

impl Request {
    /// What it asks GraphQL, or nothing if it is REST.
    pub fn query(&self) -> &str {
        self.json["query"].as_str().unwrap_or_default()
    }

    pub fn is(&self, method: &str, path: &str) -> bool {
        self.method == method && self.path == path
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub json: Value,
}

impl Answer {
    pub fn new(status: u16, json: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            json,
        }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

pub struct Server {
    pub origin: String,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    /// Answers with what `answer` makes of each request. Its thread ends with the test binary.
    pub fn start(answer: impl Fn(&Request) -> Answer + Send + Sync + 'static) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let answer = Arc::new(answer);
        let all = seen.clone();
        let origin = wire::serve(move |request| {
            let request = Request {
                method: request.method,
                path: request.url,
                sign_in: request.authorization,
                json: request.body,
            };
            let answer = answer(&request);
            all.lock().expect("the requests").push(request);
            wire::Answer {
                status: answer.status,
                headers: answer.headers,
                body: match answer.json {
                    Value::Null => String::new(),
                    json => json.to_string(),
                },
            }
        });
        Self { origin, seen }
    }

    /// Everything asked so far.
    pub fn seen(&self) -> Vec<Request> {
        self.seen.lock().expect("the requests").clone()
    }
}
