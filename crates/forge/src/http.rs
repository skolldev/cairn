//! HTTP to one forge's API: signed in, in JSON, and with every failure as a [`Problem`].
//!
//! A sign-in goes to the origin it is for and nowhere else: a URL on another origin, as a next page
//! or a redirect could name one, is not asked at all. It is in no error and no log.

use std::io;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use ureq::Agent;
use ureq::http::{Request, header};
use ureq::tls::{RootCerts, TlsConfig};

use crate::{Problem, plain};

/// How long one answer may take, from the first byte sent to the last one read.
const PATIENCE: Duration = Duration::from_secs(30);
const CONNECTING: Duration = Duration::from_secs(10);
/// How often one request may be sent on.
const REDIRECTS: usize = 4;
/// More than any answer has, and what a broken server may cost.
const LONGEST: u64 = 64 * 1024 * 1024;
/// More pages than any list has that is read by them.
const PAGES: usize = 50;
const DAY: i64 = 24 * 60 * 60;
/// The most characters of what a forge says that a person is shown.
const WORDS: usize = 600;
/// What is said of a change whose answer never came. It is never sent again by itself: the forge
/// may have made the comment, and would make another.
const PERHAPS: &str = "It may have gone through all the same: look before you do it again";

/// How a request says who it is from.
#[derive(Clone, PartialEq, Eq)]
pub enum SignIn {
    Basic {
        username: String,
        secret: String,
    },
    Bearer(String),
    /// Forgejo's `Authorization: token …`.
    Token(String),
}

/// Never the secret.
impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SignIn::Basic { .. } => "Basic(…)",
            SignIn::Bearer(_) => "Bearer(…)",
            SignIn::Token(_) => "Token(…)",
        })
    }
}

impl SignIn {
    fn header(&self) -> String {
        match self {
            SignIn::Basic { username, secret } => {
                format!(
                    "Basic {}",
                    base64(format!("{username}:{secret}").as_bytes())
                )
            }
            SignIn::Bearer(token) => format!("Bearer {token}"),
            SignIn::Token(token) => format!("token {token}"),
        }
    }
}

/// Speaks to one API. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Client {
    agent: Agent,
    /// What paths are added to, without a slash at the end, such as `https://api.github.com`.
    base: String,
    sign_in: Option<SignIn>,
    /// Sent with every request, such as `Accept`.
    headers: Vec<(&'static str, &'static str)>,
}

/// An answer that went well.
#[derive(Clone, Debug)]
pub struct Reply {
    /// `Value::Null` for an empty one.
    pub json: Value,
    /// The page after this one, from its `Link` header.
    pub next: Option<String>,
    headers: ureq::http::HeaderMap,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// When it answers again, for a refusal that came as a good answer.
    pub fn again_at(&self) -> Option<i64> {
        again_at(&self.headers)
    }
}

/// What one request came to.
enum Said {
    Reply(Reply),
    /// Ask there instead.
    Moved(String),
}

/// The one agent, whose connections every client shares.
fn agent() -> Agent {
    static AGENT: OnceLock<Agent> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            // The other provider is C that every platform's build would need CMake for. This one is
            // in Cairn already.
            #[expect(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let tls = TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .unversioned_rustls_crypto_provider(provider)
                .build();
            Agent::config_builder()
                .tls_config(tls)
                .http_status_as_error(false)
                // `send` follows them itself, no further than the origin the sign-in is for.
                .max_redirects(0)
                .max_redirects_will_error(false)
                .timeout_global(Some(PATIENCE))
                .timeout_connect(Some(CONNECTING))
                .user_agent("Cairn")
                .build()
                .new_agent()
        })
        .clone()
}

impl Client {
    pub fn new(base: impl Into<String>, sign_in: Option<SignIn>) -> Self {
        Self {
            agent: agent(),
            base: base.into().trim_end_matches('/').to_owned(),
            sign_in,
            headers: Vec::new(),
        }
    }

    pub fn header(mut self, name: &'static str, value: &'static str) -> Self {
        self.headers.push((name, value));
        self
    }

    pub fn is_signed_in(&self) -> bool {
        self.sign_in.is_some()
    }

    /// `at` is a path below the base with its query, or a whole URL, such as a next page's.
    pub fn get(&self, at: &str) -> Result<Reply, Problem> {
        self.send("GET", at, None)
    }

    /// A question that is too long for a URL. It changes nothing.
    pub fn query(&self, at: &str, body: &Value) -> Result<Reply, Problem> {
        self.follow("POST", at, Some(body), false)
    }

    pub fn post(&self, at: &str, body: &Value) -> Result<Reply, Problem> {
        self.send("POST", at, Some(body))
    }

    /// Any method, with a JSON body if there is one. A repository that was renamed is found at its
    /// new name.
    pub fn send(&self, method: &str, at: &str, body: Option<&Value>) -> Result<Reply, Problem> {
        self.follow(method, at, body, method != "GET")
    }

    fn follow(
        &self,
        method: &str,
        at: &str,
        body: Option<&Value>,
        changes: bool,
    ) -> Result<Reply, Problem> {
        let mut url = if at.starts_with('/') {
            format!("{}{at}", self.base)
        } else if self.is_own(at) {
            at.to_owned()
        } else {
            // What it says there would be read as if this forge had said it.
            return Err(Problem::Broken("it sends Cairn to another host".to_owned()));
        };
        for _ in 0..REDIRECTS {
            match self.ask(method, &url, body, changes)? {
                Said::Reply(reply) => return Ok(reply),
                Said::Moved(to) => url = to,
            }
        }
        Err(Problem::Broken("it sends every request on".to_owned()))
    }

    fn ask(
        &self,
        method: &str,
        url: &str,
        body: Option<&Value>,
        changes: bool,
    ) -> Result<Said, Problem> {
        let lost = |e: &ureq::Error| {
            let problem = unreachable(e);
            if changes && may_have_arrived(e) {
                perhaps(problem)
            } else {
                problem
            }
        };
        let mut request = Request::builder().method(method).uri(url);
        for (name, value) in &self.headers {
            request = request.header(*name, *value);
        }
        if let Some(sign_in) = self.sign_in.as_ref().filter(|_| self.is_own(url)) {
            request = request.header(header::AUTHORIZATION, sign_in.header());
        }
        let broken = |e: ureq::http::Error| Problem::Broken(e.to_string());
        let answer = match body {
            Some(body) => {
                let request = request.header(header::CONTENT_TYPE, "application/json");
                (self.agent).run(request.body(body.to_string()).map_err(broken)?)
            }
            None => self.agent.run(request.body(()).map_err(broken)?),
        };
        let mut answer = answer.map_err(|e| lost(&e))?;
        let status = answer.status().as_u16();
        let headers = answer.headers().clone();
        // Sent on. Only reading may be repeated at will: 307 and 308 say that writing may be too.
        let moved = match status {
            301 | 302 => method == "GET",
            307 | 308 => true,
            _ => false,
        };
        if let Some(to) = (headers.get(header::LOCATION).filter(|_| moved))
            .and_then(|to| to.to_str().ok())
            .and_then(|to| self.own_place(to))
        {
            return Ok(Said::Moved(to));
        }
        let text = (answer.body_mut().with_config())
            .limit(LONGEST)
            .lossy_utf8(true)
            .read_to_string()
            .map_err(|e| lost(&e))?;
        tracing::debug!(method, status, "forge answered");
        if !(200..300).contains(&status) {
            let problem = refused(status, &headers, &text);
            // Whoever stands before the forge gave up on it, and the forge may not have.
            return Err(match changes && matches!(status, 502 | 504) {
                true => perhaps(problem),
                false => problem,
            });
        }
        let json = if text.trim().is_empty() {
            Value::Null
        } else {
            // Azure DevOps answers a request it doesn't let in with its sign-in page, and 203.
            serde_json::from_str(&text).map_err(|e| match status {
                203 => Problem::SignIn(None),
                _ => Problem::Broken(e.to_string()),
            })?
        };
        let next = (headers.get(header::LINK))
            .and_then(|links| links.to_str().ok())
            .and_then(next_page);
        Ok(Said::Reply(Reply {
            json,
            next,
            headers,
        }))
    }

    /// Where a redirect goes, if that is on the origin the sign-in is for.
    fn own_place(&self, to: &str) -> Option<String> {
        if to.starts_with('/') && !to.starts_with("//") {
            return Some(format!("{}{to}", origin(&self.base)?));
        }
        self.is_own(to).then(|| to.to_owned())
    }

    /// Every item of a list of pages, up to `most` of them.
    pub fn pages(&self, at: &str, most: usize) -> Result<Vec<Value>, Problem> {
        let mut items = Vec::new();
        let mut at = Some(at.to_owned());
        for _ in 0..PAGES {
            let Some(page) = at.take() else { break };
            let reply = self.get(&page)?;
            let Value::Array(page) = reply.json else {
                return Err(Problem::Broken("expected a list".to_owned()));
            };
            // One that is empty and names another could go on for ever.
            let more = !page.is_empty();
            items.extend(page);
            at = reply.next.filter(|_| more && items.len() < most);
        }
        items.truncate(most);
        Ok(items)
    }

    /// Whether `url` is on the origin the sign-in is for.
    fn is_own(&self, url: &str) -> bool {
        origin(url).is_some_and(|theirs| Some(theirs) == origin(&self.base))
    }
}

fn origin(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |end| start + end);
    Some(&url[..end])
}

/// The URL marked `rel="next"` in a `Link` header.
fn next_page(links: &str) -> Option<String> {
    links.split(',').find_map(|link| {
        let (url, about) = link.trim().split_once(';')?;
        about.contains("rel=\"next\"").then_some(())?;
        Some(url.trim().strip_prefix('<')?.strip_suffix('>')?.to_owned())
    })
}

fn unreachable(e: &ureq::Error) -> Problem {
    Problem::Offline(match e {
        ureq::Error::Timeout(_) => "it took too long to answer".to_owned(),
        ureq::Error::HostNotFound => "there is no such host, or no network".to_owned(),
        e => e.to_string(),
    })
}

/// Whether the forge can have got the request although nothing came back.
fn may_have_arrived(e: &ureq::Error) -> bool {
    use io::ErrorKind::{ConnectionRefused, HostUnreachable, NetworkDown, NetworkUnreachable};
    match e {
        ureq::Error::Timeout(when) => {
            !matches!(when, ureq::Timeout::Resolve | ureq::Timeout::Connect)
        }
        ureq::Error::Io(e) => !matches!(
            e.kind(),
            ConnectionRefused | HostUnreachable | NetworkUnreachable | NetworkDown
        ),
        ureq::Error::Protocol(_) | ureq::Error::BodyExceedsLimit(_) => true,
        _ => false,
    }
}

fn perhaps(problem: Problem) -> Problem {
    match problem {
        Problem::Offline(said) => Problem::Offline(format!("{said}. {PERHAPS}")),
        problem => problem,
    }
}

/// When a forge that was asked too often answers again, if it says.
fn again_at(headers: &ureq::http::HeaderMap) -> Option<i64> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<i64>().ok();
    let now = plain::now();
    let wait = number("retry-after").filter(|seconds| (0..=DAY).contains(seconds));
    let spent = number("x-ratelimit-remaining").is_none_or(|left| left == 0);
    // One that is far off is nothing a clock can show, and would keep Cairn from ever asking.
    let reset = number("x-ratelimit-reset").filter(|at| spent && *at <= now + DAY);
    wait.map(|seconds| now + seconds).or(reset)
}

/// What an error status means, with the forge's own words.
fn refused(status: u16, headers: &ureq::http::HeaderMap, text: &str) -> Problem {
    let said = said(text);
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<i64>().ok();
    let spent = number("x-ratelimit-remaining") == Some(0);
    match status {
        429 => Problem::Limited {
            until: again_at(headers),
        },
        403 if spent || headers.contains_key("retry-after") => Problem::Limited {
            until: again_at(headers),
        },
        // GitHub's second limit, on how much is asked at once, may say so in words only.
        403 if (said.as_ref()).is_some_and(|said| said.contains("rate limit")) => {
            Problem::Limited { until: None }
        }
        // Azure DevOps sends whoever isn't signed in on to a page of another host.
        302 | 401 => Problem::SignIn(said),
        403 => Problem::Forbidden(said),
        404 => Problem::NotFound,
        409 | 412 => Problem::Conflict(said),
        500.. => Problem::Offline(said.unwrap_or_else(|| format!("it answered {status}"))),
        _ => Problem::Refused(said.unwrap_or_else(|| format!("it answered {status}"))),
    }
}

/// The message in an error's body, in any of the shapes the three forges use.
fn said(text: &str) -> Option<String> {
    let json: Value = serde_json::from_str(text).ok()?;
    let mut said = json.get("message")?.as_str()?.trim().to_owned();
    // GitHub says what is wrong with each field below a bare "Validation Failed".
    let details = json.get("errors").and_then(Value::as_array);
    for detail in details.into_iter().flatten() {
        let detail = detail.as_str().or_else(|| detail.get("message")?.as_str());
        if let Some(detail) = detail {
            said = format!("{said}: {detail}");
        }
    }
    if let Some((end, _)) = said.char_indices().nth(WORDS) {
        said.truncate(end);
        said.push('…');
    }
    (!said.is_empty()).then_some(said)
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let all = chunk
            .iter()
            .fold(0u32, |all, byte| all << 8 | u32::from(*byte));
        let all = all << (8 * (3 - chunk.len()));
        for ix in 0..4 {
            if ix <= chunk.len() {
                out.push(LETTERS[(all >> (18 - 6 * ix) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_the_one_everybody_uses() {
        for (text, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            (":pat", "OnBhdA=="),
        ] {
            assert_eq!(base64(text.as_bytes()), coded);
        }
    }

    #[test]
    fn a_sign_in_is_for_its_own_origin_only() {
        let client = Client::new("https://api.github.com", None);
        assert!(client.is_own("https://api.github.com/user?page=2"));
        for other in [
            "https://api.github.com.evil.example/user",
            "http://api.github.com/user",
            "https://api.github.com:444/user",
            "https://evil.example/https://api.github.com/",
        ] {
            assert!(!client.is_own(other), "{other}");
        }
    }

    #[test]
    fn a_redirect_is_followed_on_the_same_origin_only() {
        let client = Client::new("https://api.github.com", None);
        let own = Some("https://api.github.com/repositories/7".to_owned());
        assert_eq!(client.own_place("/repositories/7"), own);
        assert_eq!(
            client.own_place("https://api.github.com/repositories/7"),
            own
        );
        for other in [
            "//evil.example/x",
            "https://api.github.com:444/x",
            "http://api.github.com/x",
            "https://login.example/signin",
        ] {
            assert_eq!(client.own_place(other), None, "{other}");
        }
    }

    #[test]
    fn the_next_page_is_the_one_marked_so() {
        let links = r#"<https://a/1>; rel="prev", <https://a/3?x=1>; rel="next""#;
        assert_eq!(next_page(links).as_deref(), Some("https://a/3?x=1"));
        assert_eq!(next_page(r#"<https://a/1>; rel="last""#), None);
    }
}
