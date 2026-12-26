//! A server on this machine that answers as it is told to, and keeps what it was asked.

mod wire;

use std::sync::{Arc, Mutex};

use serde_json::Value;

pub use wire::Answer;
use wire::{Request, serve};

struct Route {
    method: &'static str,
    /// In the url. The last route that fits answers, so a test can put its own over a usual one.
    part: String,
    /// The last one is given again and again.
    answers: Vec<Answer>,
}

impl Answer {
    pub fn json(body: &Value) -> Self {
        Self::status(200, body)
    }

    pub fn status(status: u16, body: &Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type", "application/json; charset=utf-8".to_owned())],
            body: body.to_string(),
        }
    }

    pub fn page(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type", "text/html".to_owned())],
            body: body.to_owned(),
        }
    }

    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

#[derive(Default)]
struct State {
    routes: Vec<Route>,
    asked: Vec<Request>,
}

pub struct Server {
    pub origin: String,
    state: Arc<Mutex<State>>,
}

impl Server {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let origin = serve(move |request| shared.lock().unwrap().answer(request));
        Self { origin, state }
    }

    pub fn on(&self, method: &'static str, part: &str, answers: Vec<Answer>) {
        let part = part.to_owned();
        self.state.lock().unwrap().routes.push(Route {
            method,
            part,
            answers,
        });
    }

    /// Everything it was asked, or only by this method and with this in the url.
    pub fn asked(&self, method: &str, part: &str) -> Vec<Request> {
        let state = self.state.lock().unwrap();
        let fits = |asked: &&Request| asked.method == method && asked.url.contains(part);
        state.asked.iter().filter(fits).cloned().collect()
    }

    /// Everything that could have changed something, in order.
    pub fn changes(&self) -> Vec<(String, String, Value)> {
        let state = self.state.lock().unwrap();
        (state.asked.iter())
            .filter(|asked| asked.method != "GET")
            .map(|asked| {
                let path = asked.url.split('?').next().unwrap_or_default().to_owned();
                (asked.method.clone(), path, asked.body.clone())
            })
            .collect()
    }

    pub fn count(&self) -> usize {
        self.state.lock().unwrap().asked.len()
    }
}

impl State {
    fn answer(&mut self, request: Request) -> Answer {
        let route = (self.routes.iter_mut().rev())
            .find(|route| route.method == request.method && request.url.contains(&route.part));
        let answer = match route {
            Some(route) if route.answers.len() > 1 => route.answers.remove(0),
            Some(route) => route.answers[0].clone(),
            None => Answer::page(404, "nothing here"),
        };
        self.asked.push(request);
        answer
    }
}
