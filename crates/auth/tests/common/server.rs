//! Just enough of git's smart http protocol to list one branch, behind Basic authentication.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A git server on 127.0.0.1, until dropped.
pub struct Server {
    address: SocketAddr,
    seen: Arc<Mutex<Vec<Option<String>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The `Authorization` header a browser or git sends for `username` and `password`.
pub fn basic(username: &str, password: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut header = String::from("Basic ");
    for chunk in format!("{username}:{password}").as_bytes().chunks(3) {
        let bits = chunk
            .iter()
            .enumerate()
            .fold(0u32, |bits, (i, &b)| bits | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            header.push(if i <= chunk.len() {
                ALPHABET[(bits >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    header
}

impl Server {
    /// Lets `username` in with `password`, and shows them `main` at `commit`.
    pub fn private(username: &str, password: &str, commit: &str) -> Self {
        Self::start(Some(basic(username, password)), "200 OK", commit)
    }

    /// Lets `username` in with `password`, then answers every request with `status`.
    pub fn private_but(username: &str, password: &str, status: &'static str) -> Self {
        Self::start(Some(basic(username, password)), status, "")
    }

    /// Needs no password, but refuses a wrong one, as GitHub does for a public repository.
    pub fn public(username: &str, password: &str, commit: &str) -> Self {
        let mut accepted = basic(username, password);
        accepted.insert(0, '?');
        Self::start(Some(accepted), "200 OK", commit)
    }

    fn start(accepted: Option<String>, status: &'static str, commit: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let commit = commit.to_owned();
        let thread = std::thread::spawn({
            let seen = seen.clone();
            move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let Some(sent) = read_authorization(&stream) else {
                        // `drop` connects and says nothing.
                        return;
                    };
                    seen.lock().unwrap().push(sent.clone());
                    let accepted = accepted.as_deref().unwrap_or("");
                    let let_in = match accepted.strip_prefix('?') {
                        Some(accepted) => sent.as_deref().is_none_or(|sent| sent == accepted),
                        None => sent.as_deref() == Some(accepted),
                    };
                    respond(
                        &stream,
                        if let_in { status } else { "401 Unauthorized" },
                        &commit,
                    );
                }
            }
        });
        Self {
            address,
            seen,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}/team/repo.git", self.address)
    }

    /// `host:port`, as git names the server to its helpers.
    pub fn host(&self) -> String {
        self.address.to_string()
    }

    /// The `Authorization` header of every request so far, in order.
    pub fn seen(&self) -> Vec<Option<String>> {
        self.seen.lock().unwrap().clone()
    }

    /// The different credentials sent so far.
    pub fn credentials_seen(&self) -> Vec<String> {
        let mut sent: Vec<String> = self.seen().into_iter().flatten().collect();
        sent.sort();
        sent.dedup();
        sent
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(TcpStream::connect(self.address));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The request's `Authorization` header, or `None` if there was no request.
fn read_authorization(stream: &TcpStream) -> Option<Option<String>> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut lines = BufReader::new(stream).lines();
    lines.next()?.ok()?;
    let mut sent = None;
    for line in lines.map_while(Result::ok).take_while(|l| !l.is_empty()) {
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
        {
            sent = Some(value.trim().to_owned());
        }
    }
    Some(sent)
}

fn respond(mut stream: &TcpStream, status: &str, commit: &str) {
    let packet = |text: String| format!("{:04x}{text}", text.len() + 4);
    let body = if status == "200 OK" {
        [
            packet("# service=git-upload-pack\n".into()),
            "0000".into(),
            packet(format!(
                "{commit} HEAD\0symref=HEAD:refs/heads/main agent=test\n"
            )),
            packet(format!("{commit} refs/heads/main\n")),
            "0000".into(),
        ]
        .concat()
    } else {
        String::new()
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"test\"\r\n\
         Content-Type: application/x-git-upload-pack-advertisement\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}
