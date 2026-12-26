//! Remotes to fetch from, push to and clone, on this machine only.

#[path = "../../../auth/tests/common/file_keyring.rs"]
mod file_keyring;
#[path = "../../../auth/tests/common/server.rs"]
mod server;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cairn_auth::Helper;
use cairn_repo::{Intent, JobKind, JobSnapshot, PushRequest, Tokens};
use cairn_write::{Git, Invocation, JobClass};

use super::{Harness, Seen, git, is_ended};
/// A server that only lists one branch, and counts who asks.
#[allow(unused_imports)] // not every test binary has a server
pub use server::Server;
use server::basic;

/// Sends `intent` and waits for the Job of this kind that it starts to end. Give each test one
/// Job of a kind at a time.
pub fn run(harness: &Harness, intent: Intent, kind: &JobKind) -> Arc<JobSnapshot> {
    // The last Job's final Snapshot has been drained by whoever waited for it.
    harness.service.send(intent);
    let mut seen = Seen::default();
    seen.until(harness, |s| s.job(kind).is_some_and(|j| is_ended(j)));
    seen.job(kind).unwrap().clone()
}

pub fn push(harness: &Harness, request: PushRequest) -> Arc<JobSnapshot> {
    run(
        harness,
        Intent::Push(request.clone()),
        &JobKind::Push(request),
    )
}

/// A bare remote, the user's clone of it, and a coworker's, all with one commit on `main`.
pub struct Team {
    pub dir: tempfile::TempDir,
    pub remote: PathBuf,
    pub repo: PathBuf,
    pub coworker: PathBuf,
}

impl Team {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote.git");
        let repo = dir.path().join("repo");
        let coworker = dir.path().join("coworker");
        git(
            dir.path(),
            &["init", "-q", "--bare", "-b", "main", "remote.git"],
        );
        git(dir.path(), &["clone", "-q", "remote.git", "coworker"]);
        // The remote is empty, so the clone's first branch is the user's own default on old git.
        git(&coworker, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        commit(&coworker, "one");
        git(&coworker, &["push", "-q", "-u", "origin", "main"]);
        git(dir.path(), &["clone", "-q", "remote.git", "repo"]);
        for clone in [&repo, &coworker] {
            git(clone, &["config", "user.name", "Cairn Test"]);
            git(clone, &["config", "user.email", "test@cairn.invalid"]);
        }
        Self {
            dir,
            remote,
            repo,
            coworker,
        }
    }

    /// Commits to `branch` as the coworker, making it if need be, and pushes it. Returns the
    /// commit.
    pub fn coworker_pushes(&self, branch: &str) -> String {
        git(&self.coworker, &["fetch", "-q"]);
        let start = format!("origin/{branch}");
        let known = git(&self.coworker, &["branch", "-r", "--list", &start]);
        let start = if known.trim().is_empty() {
            "HEAD"
        } else {
            &start
        };
        git(&self.coworker, &["switch", "-q", "-C", branch, start]);
        let id = commit(&self.coworker, "a coworker's");
        git(&self.coworker, &["push", "-q", "origin", branch]);
        id
    }

    /// Where the remote's `name`, a full ref, points, or an empty string.
    pub fn on_remote(&self, name: &str) -> String {
        tip(&self.remote, name)
    }
}

/// Makes an empty commit on HEAD, and returns its id.
pub fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["commit", "-q", "--allow-empty", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Where `name` points in `repo`, or an empty string.
pub fn tip(repo: &Path, name: &str) -> String {
    git(repo, &["for-each-ref", "--format=%(objectname)", name])
        .trim()
        .to_owned()
}

/// The store [`tokens`] keeps them in.
pub fn store(dir: &Path) -> cairn_auth::TokenStore {
    file_keyring::store(dir.join("accounts"))
}

/// Tokens in files under `dir`, which git reaches through the test helper. Never the keyring.
pub fn tokens(dir: &Path) -> Tokens {
    let index = dir.join("accounts");
    let program = env!("CARGO_BIN_EXE_cairn-repo-test-helper");
    Tokens::new(store(dir), Helper::new(program, index).unwrap())
}

/// What a [`GitServer`] does with a pack once it has sent half of it.
#[derive(Clone)]
pub enum Midway {
    GoOn,
    /// Waits until this file exists.
    Wait(PathBuf),
    HangUp,
}

/// The repositories under a directory over smart http on 127.0.0.1, through git's own
/// `http-backend`, for one user with one password.
pub struct GitServer {
    address: SocketAddr,
    password: Arc<Mutex<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl GitServer {
    pub const USER: &str = "octo";

    pub fn start(root: &Path, password: &str) -> Self {
        Self::start_but(root, password, Midway::GoOn)
    }

    pub fn start_but(root: &Path, password: &str, midway: Midway) -> Self {
        super::hermetic();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let password = Arc::new(Mutex::new(password.to_owned()));
        let thread = std::thread::spawn({
            let (root, password) = (root.to_owned(), password.clone());
            move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    // `drop` connects and says nothing.
                    let Some(request) = Request::read(&stream) else {
                        return;
                    };
                    let password = password.lock().unwrap().clone();
                    // One at a time, as one git asks, except that a client can be gone while the
                    // server waits midway.
                    let (root, midway) = (root.clone(), midway.clone());
                    std::thread::spawn(move || request.answer(&stream, &root, &password, &midway));
                }
            }
        });
        Self {
            address,
            password,
            thread: Some(thread),
        }
    }

    /// The URL of the repository in the directory `name`.
    pub fn url(&self, name: &str) -> String {
        format!("http://{}/{name}", self.address)
    }

    /// As when a token expires.
    pub fn change_password(&self, password: &str) {
        *self.password.lock().unwrap() = password.to_owned();
    }
}

impl Drop for GitServer {
    fn drop(&mut self) {
        drop(TcpStream::connect(self.address));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &TcpStream) -> Option<Self> {
        let mut reader = BufReader::new(stream);
        let mut line = || {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            Some(line.trim_end().to_owned())
        };
        let first = line()?;
        let mut parts = first.split(' ');
        let (method, target) = (parts.next()?.to_owned(), parts.next()?.to_owned());
        let mut headers = Vec::new();
        while let Some(header) = line().filter(|header| !header.is_empty()) {
            let (name, value) = header.split_once(':')?;
            headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        let mut request = Self {
            method,
            target,
            headers,
            body: Vec::new(),
        };
        if let Some(length) = request.header("content-length") {
            request.body = vec![0; length.parse().ok()?];
            reader.read_exact(&mut request.body).ok()?;
        } else if request.header("transfer-encoding").is_some() {
            loop {
                let mut size = String::new();
                reader.read_line(&mut size).ok()?;
                let size = usize::from_str_radix(size.trim(), 16).ok()?;
                let start = request.body.len();
                request.body.resize(start + size, 0);
                reader.read_exact(&mut request.body[start..]).ok()?;
                reader.read_line(&mut String::new()).ok()?;
                if size == 0 {
                    break;
                }
            }
        }
        Some(request)
    }

    fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(header, _)| header == name)?;
        Some(&found.1)
    }

    fn answer(&self, mut stream: &TcpStream, root: &Path, password: &str, midway: &Midway) {
        let expected = basic(GitServer::USER, password);
        if self.header("authorization") != Some(&expected) {
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"test\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return;
        }
        let (path, query) = self.target.split_once('?').unwrap_or((&self.target, ""));
        // The runner takes no environment, so a shell alias sets what a web server would.
        let environment = [
            // Keeps the shell on Windows from taking the path for one of its own.
            ("MSYS2_ENV_CONV_EXCL", "*"),
            ("GIT_PROJECT_ROOT", &super::slash(root)),
            ("GIT_HTTP_EXPORT_ALL", "1"),
            ("REMOTE_USER", GitServer::USER),
            ("REQUEST_METHOD", &self.method),
            ("PATH_INFO", path),
            ("QUERY_STRING", query),
            ("CONTENT_TYPE", self.header("content-type").unwrap_or("")),
            (
                "HTTP_CONTENT_ENCODING",
                self.header("content-encoding").unwrap_or(""),
            ),
            ("GIT_PROTOCOL", self.header("git-protocol").unwrap_or("")),
            ("CONTENT_LENGTH", &self.body.len().to_string()),
        ]
        .map(|(name, value)| format!("{name}='{value}'"))
        .join(" ");
        let out = Git::shared()
            .unwrap()
            .run(
                &Invocation::new(JobClass::Network, root)
                    .args([
                        "-c",
                        &format!("alias.serve=!{environment} git http-backend"),
                    ])
                    .arg("serve")
                    .stdin(self.body.clone()),
            )
            .expect("git http-backend runs");
        let split = out.stdout.windows(4).position(|w| w == b"\r\n\r\n");
        let (headers, body) = out
            .stdout
            .split_at(split.unwrap_or_else(|| panic!("{}", out.stderr_text())) + 4);
        let headers = String::from_utf8_lossy(headers);
        let status = headers
            .lines()
            .find_map(|line| line.strip_prefix("Status: "))
            .unwrap_or("200 OK");
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}",
            body.len()
        );
        let (mut now, mut later) = (body, &[][..]);
        if !matches!(midway, Midway::GoOn) && body.windows(4).any(|w| w == b"PACK") {
            (now, later) = body.split_at(body.len() / 2);
        }
        let _ = stream.write_all(now);
        if let (Midway::Wait(release), false) = (midway, later.is_empty()) {
            while !release.exists() && release.parent().unwrap().exists() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        if !matches!(midway, Midway::HangUp) {
            let _ = stream.write_all(later);
        }
    }
}
