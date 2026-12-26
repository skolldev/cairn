#!/usr/bin/env python3
"""Makes three small repositories with pull requests, to try Cairn's pull request pages on without a
forge and without the network.

    scripts/pulls-demo.py DIR
    cargo build -p cairn-app -p cairn-write --bins --features cairn-app/pictures
    CAIRN_DEMO_FORGE=DIR target/debug/cairn DIR/harbor

Each clone's remote has the URL of a real forge, and git is told to find it in DIR instead. What
the forges say of the pull requests is in crates/forge/src/fake.rs, which reads their commits from
DIR/<name>.git.
"""

import os
import pathlib
import subprocess
import sys
import time

WHO = {
    "mira": ("Mira Okafor", "mira@acme.example"),
    "jonas": ("Jonas Lindqvist", "jonas@acme.example"),
    "you": ("Sam Rivera", "sam@acme.example"),
    "priya": ("Priya Raman", "priya@acme.example"),
}
# A few days ago, so that what the forges say of the commits fits them.
CLOCK = [int(time.time()) - 3 * 86400]


def git(folder, *args, who="you"):
    name, email = WHO[who]
    CLOCK[0] += 1700
    env = {
        **os.environ,
        "GIT_AUTHOR_NAME": name, "GIT_AUTHOR_EMAIL": email,
        "GIT_COMMITTER_NAME": name, "GIT_COMMITTER_EMAIL": email,
        "GIT_AUTHOR_DATE": f"{CLOCK[0]} +0100", "GIT_COMMITTER_DATE": f"{CLOCK[0]} +0100",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
    }
    out = subprocess.run(["git", "-C", str(folder), *args], env=env, check=True, capture_output=True, text=True)
    return out.stdout.strip()


def commit(folder, message, files, who="you"):
    for path, text in files.items():
        file = folder / path
        if text is None:
            git(folder, "rm", "-q", path)
            continue
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)
    git(folder, "add", "-A")
    git(folder, "commit", "-q", "-m", message, who=who)


UPLOAD = '''//! Sends a file to the harbor, one chunk at a time.

use std::io::Read;
use std::time::Duration;

use crate::client::Client;
use crate::error::Error;

/// How much goes over the wire in one request.
pub const CHUNK: usize = 8 * 1024 * 1024;

pub struct Upload<'a> {
    client: &'a Client,
    berth: String,
    sent: u64,
}

impl<'a> Upload<'a> {
    pub fn new(client: &'a Client, berth: impl Into<String>) -> Self {
        Self {
            client,
            berth: berth.into(),
            sent: 0,
        }
    }

    /// Sends all of `file`, and returns how many bytes that were.
    pub fn send(&mut self, mut file: impl Read) -> Result<u64, Error> {
        let mut chunk = vec![0; CHUNK];
        loop {
            let read = file.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            self.client.put(&self.berth, self.sent, &chunk[..read])?;
            self.sent += read as u64;
        }
        self.client.finish(&self.berth, self.sent)?;
        Ok(self.sent)
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }
}
'''

UPLOAD_NEW = UPLOAD.replace('''use crate::error::Error;
''', '''use crate::error::Error;
use crate::retry::{Backoff, retry};
''').replace('''    sent: u64,
}

impl''', '''    sent: u64,
    backoff: Backoff,
}

impl''').replace('''            sent: 0,
        }
    }
''', '''            sent: 0,
            backoff: Backoff::default(),
        }
    }

    /// Waits this long between two tries of the same chunk.
    pub fn backoff(mut self, backoff: Backoff) -> Self {
        self.backoff = backoff;
        self
    }
''').replace('''            self.client.put(&self.berth, self.sent, &chunk[..read])?;
''', '''            // The harbor knows a chunk by its offset, so sending one twice does no harm.
            retry(&self.backoff, || {
                self.client.put(&self.berth, self.sent, &chunk[..read])
            })?;
''')

RETRY_1 = '''//! Tries again what the network dropped.

use std::thread::sleep;
use std::time::Duration;

use crate::error::Error;

/// How long to wait before each new try.
#[derive(Clone, Debug)]
pub struct Backoff {
    pub first: Duration,
    pub tries: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            first: Duration::from_millis(200),
            tries: 5,
        }
    }
}

/// Runs `work` until it succeeds, or fails in a way that trying again won't change.
pub fn retry<T>(backoff: &Backoff, mut work: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
    let mut wait = backoff.first;
    for _ in 1..backoff.tries {
        match work() {
            Err(error) if error.is_passing() => sleep(wait),
            done => return done,
        }
        wait *= 2;
    }
    work()
}
'''

RETRY_2 = RETRY_1.replace('''    pub tries: u32,
}

impl''', '''    /// Never longer than this, however often it failed.
    pub longest: Duration,
    pub tries: u32,
}

impl''').replace('''            tries: 5,''', '''            longest: Duration::from_secs(10),
            tries: 5,''').replace("        wait *= 2;", "        wait = (wait * 2).min(backoff.longest);")

ERROR = '''use std::fmt;
use std::io;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Status(u16),
    BerthTaken(String),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Error::Io(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::Status(status) => write!(f, "the harbor answered {status}"),
            Error::BerthTaken(berth) => write!(f, "berth {berth} is taken"),
        }
    }
}
'''
ERROR_NEW = ERROR.replace('''impl From<io::Error>''', '''impl Error {
    /// Whether the same request may well succeed in a moment.
    pub fn is_passing(&self) -> bool {
        match self {
            Error::Io(_) => true,
            Error::Status(status) => *status >= 500 || *status == 429,
            Error::BerthTaken(_) => false,
        }
    }
}

impl From<io::Error>''')

TESTS = '''use std::cell::Cell;
use std::time::Duration;

use harbor::error::Error;
use harbor::retry::{Backoff, retry};

fn quick() -> Backoff {
    Backoff {
        first: Duration::ZERO,
        ..Backoff::default()
    }
}

#[test]
fn a_dropped_connection_is_tried_again() {
    let tries = Cell::new(0);
    let done = retry(&quick(), || {
        tries.set(tries.get() + 1);
        if tries.get() < 3 { Err(Error::Status(503)) } else { Ok("in") }
    });
    assert_eq!(done.unwrap(), "in");
    assert_eq!(tries.get(), 3);
}

#[test]
fn a_taken_berth_is_not() {
    let tries = Cell::new(0);
    let done: Result<(), _> = retry(&quick(), || {
        tries.set(tries.get() + 1);
        Err(Error::BerthTaken("7".into()))
    });
    assert!(done.is_err());
    assert_eq!(tries.get(), 1);
}
'''

README = "# Harbor\n\nMoves large files between machines, and never loses one on the way.\n\n## Use\n\n```sh\nharbor send holiday.tar --berth 7\n```\n\n## Limits\n\nA file of up to 5 TB, in chunks of 8 MB.\n"
LOCK = "".join(f'[[package]]\nname = "dep-{n}"\nversion = "1.{n}.0"\n\n' for n in range(40))


def make(root, name, url):
    bare, clone = root / f"{name}.git", root / name
    subprocess.run(["git", "init", "-q", "--bare", "--initial-branch=main", str(bare)], check=True)
    subprocess.run(["git", "init", "-q", "--initial-branch=main", str(clone)], check=True)
    git(clone, "remote", "add", "origin", url)
    git(clone, "config", f"url.{bare}.insteadOf", url)
    git(clone, "config", "user.name", WHO["you"][0])
    git(clone, "config", "user.email", WHO["you"][1])
    # As a forge lets a client fetch what no branch has any more.
    git(bare, "config", "uploadpack.allowAnySHA1InWant", "true")
    return bare, clone


def pull(bare, clone, number, branch, commits, base="main", keep=False):
    """A branch with these commits, and the ref a forge keeps for its pull request."""
    git(clone, "switch", "-q", "-c", branch, base)
    for who, message, files in commits:
        commit(clone, message, files, who)
    git(clone, "push", "-q", "origin", branch)
    git(bare, "update-ref", f"refs/pull/{number}/head", git(clone, "rev-parse", "HEAD"))
    git(clone, "switch", "-q", "main")
    if not keep:
        git(clone, "branch", "-q", "-D", branch)


def harbor(root):
    bare, clone = make(root, "harbor", "https://github.com/acme/harbor.git")
    cargo = '[package]\nname = "harbor"\nversion = "0.8.1"\nedition = "2024"\n\n[dependencies]\nureq = "3"\n'
    lib = "pub mod client;\npub mod error;\npub mod upload;\n"
    client = "use crate::error::Error;\n\npub struct Client {\n    host: String,\n}\n\nimpl Client {\n    pub fn put(&self, berth: &str, at: u64, chunk: &[u8]) -> Result<(), Error> {\n        self.send(\"PUT\", &format!(\"/{berth}?at={at}\"), chunk)\n    }\n\n    pub fn finish(&self, berth: &str, size: u64) -> Result<(), Error> {\n        self.send(\"POST\", &format!(\"/{berth}?size={size}\"), &[])\n    }\n}\n"
    commit(clone, "Start Harbor", {"README.md": README, "Cargo.toml": cargo, "src/lib.rs": lib}, "mira")
    commit(clone, "Talk to a harbor", {"src/client.rs": client, "src/error.rs": ERROR}, "mira")
    commit(clone, "Send a file in chunks", {"src/upload.rs": UPLOAD, "Cargo.lock": LOCK}, "jonas")
    commit(clone, "Remove the old uploader", {"docs/protocol.md": "# Protocol\n\nEvery chunk is a `PUT` with its offset.\n", "src/legacy.rs": "// Kept until 0.9.\npub fn upload() {}\n"}, "priya")
    git(clone, "push", "-q", "-u", "origin", "main")
    git(clone, "remote", "set-head", "origin", "main")
    pull(bare, clone, 412, "retry-dropped-chunks", [
        ("mira", "Try a dropped chunk again", {"src/retry.rs": RETRY_1, "src/error.rs": ERROR_NEW, "src/lib.rs": lib.replace("pub mod upload;", "pub mod retry;\npub mod upload;")}),
        ("mira", "Use it for uploads", {"src/upload.rs": UPLOAD_NEW, "Cargo.lock": LOCK.replace("1.7.0", "1.7.4").replace("1.21.0", "1.22.1")}),
        ("mira", "Never wait longer than ten seconds", {"src/retry.rs": RETRY_2, "tests/retry.rs": TESTS, "docs/protocol.md": "# Protocol\n\nEvery chunk is a `PUT` with its offset. A chunk that arrives twice is written once, so a client\nmay send one again whenever it isn't sure.\n", "src/legacy.rs": None}),
    ])
    # The first two commits, which the user has reviewed already.
    seen = git(bare, "rev-parse", "refs/pull/412/head~1")
    git(bare, "update-ref", "refs/seen/412", seen)
    pull(bare, clone, 409, "berth-names", [("you", "Let a berth have a name", {"src/berth.rs": "pub struct Berth(String);\n\nimpl Berth {\n    pub fn named(name: &str) -> Self {\n        Self(name.to_owned())\n    }\n}\n"})], keep=True)
    pull(bare, clone, 405, "resume-uploads", [("you", "Resume an upload after a restart", {"src/upload.rs": UPLOAD.replace("sent: 0,", "sent: client.known(&berth),")})], keep=True)
    pull(bare, clone, 415, "bandwidth-limit", [("jonas", "Limit the bandwidth", {"src/limit.rs": "pub struct Limit(pub u64);\n"})])
    pull(bare, clone, 398, "drop-legacy", [("priya", "Drop the legacy protocol", {"src/legacy.rs": None})])
    git(clone, "switch", "-q", "-c", "progress-bar", "main")
    commit(clone, "Show how far an upload is", {"src/progress.rs": "/// How much of a file has been sent.\npub struct Progress {\n    pub sent: u64,\n    pub size: u64,\n}\n\nimpl Progress {\n    pub fn part(&self) -> f64 {\n        self.sent as f64 / self.size.max(1) as f64\n    }\n}\n"})
    commit(clone, "Draw it in the terminal\n\nOnly when it is one: a pipe gets nothing.", {"src/main.rs": "fn main() {\n    println!(\"harbor\");\n}\n", ".github/pull_request_template.md": "## What and why\n\n## How it was tested\n"})


def small(root, name, url, pulls):
    bare, clone = make(root, name, url)
    commit(clone, f"Start {name}", {"README.md": f"# {name}\n"}, "priya")
    git(clone, "push", "-q", "-u", "origin", "main")
    for number, branch in pulls:
        pull(bare, clone, number, branch, [("priya", branch.replace("-", " ").capitalize(), {f"src/{branch}.txt": branch + "\n"})])


def main():
    root = pathlib.Path(sys.argv[1]).absolute()
    if root.exists() and any(root.iterdir()):
        sys.exit(f"{root} isn't empty")
    root.mkdir(parents=True, exist_ok=True)
    harbor(root)
    small(root, "lantern", "https://dev.azure.com/acme/Lantern/_git/lantern", [(1187, "dim-at-night"), (1180, "oil-gauge"), (1174, "wick-trimmer")])
    small(root, "quill", "https://codeberg.org/acme/quill.git", [(91, "ink-blots"), (88, "left-handed")])
    print(root)


main()
