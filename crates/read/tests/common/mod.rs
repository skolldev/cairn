//! Shared helpers for the `read` integration tests: scratch repositories, and git to fill
//! them and to compare with.

#![allow(dead_code)]

use std::fmt::Write as _;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

use cairn_read::{ReadError, Repo, WalkOptions};
use cairn_write::{Git, Invocation, JobClass, Output};

/// Points git's user and system config at an empty home, once per test binary, so a
/// developer's config can't change what git or gix see. Returns the real home. Every git spawn
/// and every fixture lookup goes through this first.
fn hermetic() -> &'static Path {
    static HOMES: OnceLock<(PathBuf, tempfile::TempDir)> = OnceLock::new();
    let (real, _) = HOMES.get_or_init(|| {
        let real = std::env::home_dir().expect("a home directory");
        let temp = tempfile::tempdir().expect("temp home");
        // SAFETY: this runs inside `OnceLock::get_or_init`, which blocks every other test
        // thread at the same call until it returns, and nothing spawns git before it.
        unsafe {
            std::env::set_var("HOME", temp.path());
            std::env::set_var("XDG_CONFIG_HOME", temp.path().join(".config"));
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        }
        (real, temp)
    });
    real
}

/// ripgrep's history, which `scripts/fixtures.sh small` makes. `CAIRN_FIXTURES` overrides the
/// fixture root.
pub fn small_fixture() -> PathBuf {
    let root = std::env::var_os("CAIRN_FIXTURES")
        .map_or_else(|| hermetic().join("cairn-fixtures"), PathBuf::from);
    let path = root.join("ripgrep");
    assert!(
        path.join(".git").exists(),
        "no small fixture at {}. Create it with `scripts/fixtures.sh small`.",
        path.display()
    );
    path
}

/// A repository in a temp dir that lives as long as this value.
pub struct Scratch {
    pub dir: tempfile::TempDir,
    pub path: PathBuf,
}

impl Scratch {
    /// An empty repository on the unborn branch `main`.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("repo");
        std::fs::create_dir(&path).unwrap();
        let scratch = Self { dir, path };
        scratch.git(&["init", "--quiet"]);
        scratch.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        scratch
    }

    /// A clone of the small fixture without its files. Its branches are remote ones there.
    pub fn small_fixture() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("repo");
        let fixture = small_fixture();
        run(
            dir.path(),
            &[
                "clone",
                "--quiet",
                "--no-checkout",
                fixture.to_str().unwrap(),
                "repo",
            ],
            None,
        );
        let scratch = Self { dir, path };
        scratch.remove_commit_graph();
        scratch
    }

    pub fn open(&self) -> Repo {
        Repo::open(&self.path).unwrap()
    }

    pub fn git(&self, args: &[&str]) -> String {
        String::from_utf8(run(&self.path, args, None)).expect("git's output is UTF-8")
    }

    pub fn git_bytes(&self, args: &[&str]) -> Vec<u8> {
        run(&self.path, args, None)
    }

    pub fn git_stdin(&self, args: &[&str], stdin: impl Into<Vec<u8>>) -> String {
        String::from_utf8(run(&self.path, args, Some(stdin.into()))).expect("git's output is UTF-8")
    }

    /// Writes a commit object as it is, header and all, with nothing pointing to it.
    pub fn commit_object(&self, object: &[u8]) -> String {
        let id = self.git_stdin(&["hash-object", "-t", "commit", "-w", "--stdin"], object);
        id.trim().to_owned()
    }

    /// Writes an empty commit with this commit date.
    pub fn commit(&self, message: &str, date: u32, parents: &[&str]) -> String {
        let tree = self.git_stdin(&["mktree"], "");
        let mut object = format!("tree {tree}");
        for parent in parents {
            writeln!(object, "parent {parent}").unwrap();
        }
        let who = format!("Cairn Test <test@cairn.invalid> {date} +0000");
        write!(object, "author {who}\ncommitter {who}\n\n{message}\n").unwrap();
        self.commit_object(object.as_bytes())
    }

    pub fn write_commit_graph(&self) {
        self.git(&["commit-graph", "write", "--reachable"]);
        assert!(self.open().has_commit_graph().unwrap());
    }

    pub fn remove_commit_graph(&self) {
        let info = self.path.join(".git/objects/info");
        let _ = std::fs::remove_file(info.join("commit-graph"));
        let _ = std::fs::remove_dir_all(info.join("commit-graphs"));
        assert!(!self.open().has_commit_graph().unwrap());
    }

    /// Everything `Repo::walk_commits` gives for `options`.
    pub fn walk(&self, options: &WalkOptions) -> Vec<Row> {
        let mut rows = Vec::new();
        self.open()
            .walk_commits(
                options,
                &AtomicBool::new(false),
                collect(&mut rows, usize::MAX),
            )
            .unwrap();
        rows
    }

    pub fn first_page(&self, options: &WalkOptions, rows: usize) -> Vec<Row> {
        let mut page = Vec::new();
        self.open()
            .first_page(
                options,
                rows,
                &AtomicBool::new(false),
                collect(&mut page, usize::MAX),
            )
            .unwrap();
        page
    }

    /// The same from git: the order Cairn promises, from the tips these arguments name.
    pub fn rev_list(&self, tips: &[&str]) -> Vec<Row> {
        let order = ["rev-list", "--topo-order", "--date-order", "--parents"];
        self.git(&[&order[..], tips].concat())
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

/// A commit and its parents, as `git rev-list --parents` prints them.
pub type Row = String;

/// Collects a walk, and stops it after `limit` commits.
pub fn collect(
    rows: &mut Vec<Row>,
    limit: usize,
) -> impl FnMut(&[u8], &[&[u8]]) -> ControlFlow<()> {
    move |id, parents| {
        let ids = std::iter::once(&id).chain(parents);
        rows.push(ids.map(|id| hex(id)).collect::<Vec<_>>().join(" "));
        if rows.len() == limit {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }
}

pub fn hex(id: &[u8]) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn assert_interrupted<T: std::fmt::Debug>(result: Result<T, ReadError>) {
    assert_eq!(result.unwrap_err().message(), "interrupted");
}

fn run(dir: &Path, args: &[&str], stdin: Option<Vec<u8>>) -> Vec<u8> {
    hermetic();
    let git = Git::shared().expect("a usable git is installed");
    let mut invocation = Invocation::new(JobClass::LocalWrite, dir)
        .args([
            "-c",
            "user.name=Cairn Test",
            "-c",
            "user.email=test@cairn.invalid",
        ])
        .args(args);
    if let Some(stdin) = stdin {
        invocation = invocation.stdin(stdin);
    }
    let out: Output = git.run(&invocation).expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        out.stderr_text()
    );
    out.stdout
}
