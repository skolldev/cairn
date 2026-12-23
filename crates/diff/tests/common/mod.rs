//! Shared helpers for the diff tests: real git in scratch repositories, run as the Repo service
//! runs it, and a source of repeatable random choices.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cairn_diff::{DIFF_ARGS, Direction, FileDiff, parse};
use cairn_write::{Git, Invocation, JobClass, Output};

/// Points git's user and system config at an empty home, once per test binary, and returns the
/// real home. Every git spawn goes through this first.
fn hermetic() -> &'static Path {
    static HOMES: OnceLock<(PathBuf, tempfile::TempDir)> = OnceLock::new();
    let (real, _) = HOMES.get_or_init(|| {
        let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let real = PathBuf::from(std::env::var_os(var).expect("HOME or USERPROFILE is set"));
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

/// A fixture `scripts/fixtures.sh` creates. Tests only read it.
pub fn fixture(name: &str) -> PathBuf {
    let home = hermetic();
    let root = std::env::var_os("CAIRN_FIXTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("cairn-fixtures"));
    let path = root.join(name);
    assert!(
        path.join(".git").exists(),
        "the fixture is missing at {}. Create it with `scripts/fixtures.sh`, or point \
         CAIRN_FIXTURES at a directory that holds it.",
        path.display()
    );
    path
}

fn run(class: JobClass, repo: &Path, args: &[&str], stdin: Option<&[u8]>) -> Output {
    hermetic();
    let mut invocation = Invocation::new(class, repo).args(args);
    if let Some(bytes) = stdin {
        invocation = invocation.stdin(bytes);
    }
    let git = Git::shared().expect("a usable git is installed");
    git.run(&invocation).expect("git runs")
}

/// What a Read Job's git prints. Panics with git's error, except that `git diff --no-index`
/// exits 1 when there is a difference.
pub fn read(repo: &Path, args: &[&str]) -> Vec<u8> {
    let out = run(JobClass::Read, repo, args, None);
    let differs = args.contains(&"--no-index") && out.status.code() == Some(1);
    assert!(
        out.status.success() || differs,
        "git {args:?}: {}",
        out.stderr_text()
    );
    out.stdout
}

/// Changes the repository, and returns git's error if it failed.
pub fn write(repo: &Path, args: &[&str], stdin: &[u8]) -> Result<Vec<u8>, String> {
    let out = run(JobClass::LocalWrite, repo, args, Some(stdin));
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(out.stderr_text().into_owned())
    }
}

/// `git <args>` with the flags the parser needs after the subcommand.
pub fn diff_with(repo: &Path, before: &[&str], after: &[&str]) -> Vec<u8> {
    let args = [before, DIFF_ARGS, after].concat();
    read(repo, &args)
}

pub fn parsed(patch: &[u8]) -> Vec<FileDiff> {
    match parse(patch) {
        Ok(files) => files,
        Err(error) => panic!("{error}\n{}", String::from_utf8_lossy(patch)),
    }
}

/// A scratch repository, which lives as long as this value.
pub struct Repo {
    _dir: tempfile::TempDir,
    pub path: PathBuf,
}

impl Repo {
    pub fn new(config: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("repo");
        std::fs::create_dir(&path).unwrap();
        let repo = Self { _dir: dir, path };
        repo.git(&["init", "-q"]);
        let mut settings = String::from(
            "[user]\n\tname = Cairn Test\n\temail = test@cairn.invalid\n[core]\n\tfsync = none\n",
        );
        for (key, value) in config {
            let (section, name) = key.split_once('.').unwrap();
            settings += &format!("[{section}]\n\t{name} = {value}\n");
        }
        let file = repo.path.join(".git/config");
        let config = std::fs::read_to_string(&file).unwrap() + &settings;
        std::fs::write(file, config).unwrap();
        repo
    }

    pub fn git(&self, args: &[&str]) -> Vec<u8> {
        write(&self.path, args, b"").unwrap_or_else(|error| panic!("git {args:?}: {error}"))
    }

    pub fn file(&self, name: &str, content: &[u8]) {
        let path = self.path.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn remove(&self, name: &str) {
        std::fs::remove_file(self.path.join(name)).unwrap();
    }

    /// The file in the working tree, or `None` if there is none.
    pub fn on_disk(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.path.join(name)).ok()
    }

    pub fn commit(&self) {
        // Over the threshold, new content goes into one pack. As a file for each object, hundreds
        // take Windows most of a minute.
        self.git(&["-c", "core.bigFileThreshold=1", "add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    }

    /// The Unstaged files' diffs.
    pub fn unstaged(&self) -> Vec<FileDiff> {
        parsed(&diff_with(&self.path, &["diff"], &[]))
    }

    /// The Staged files' diffs.
    pub fn staged(&self) -> Vec<FileDiff> {
        parsed(&diff_with(&self.path, &["diff", "--cached"], &[]))
    }

    pub fn apply(&self, direction: Direction, patch: &[u8]) -> Result<(), String> {
        write(&self.path, direction.apply_args(), patch).map(|_| ())
    }

    /// Every file in the index with its mode and content.
    pub fn index(&self) -> BTreeMap<String, (String, Vec<u8>)> {
        let list = read(&self.path, &["ls-files", "-s", "-z"]);
        let mut entries = Vec::new();
        for entry in list.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
            let entry = String::from_utf8(entry.to_vec()).unwrap();
            let (info, name) = entry.split_once('\t').unwrap();
            let info: Vec<&str> = info.split(' ').collect();
            entries.push((name.to_owned(), info[0].to_owned(), info[1].to_owned()));
        }
        let ids: String = entries.iter().map(|(_, _, id)| format!("{id}\n")).collect();
        let out = run(
            JobClass::Read,
            &self.path,
            &["cat-file", "--batch"],
            Some(ids.as_bytes()),
        );
        let mut rest = out.stdout.as_slice();
        let mut index = BTreeMap::new();
        for (name, mode, id) in entries {
            let end = rest.iter().position(|&b| b == b'\n').unwrap();
            let header = std::str::from_utf8(&rest[..end]).unwrap();
            rest = &rest[end + 1..];
            // A submodule's commit isn't in this repository.
            if header.ends_with(" missing") {
                index.insert(name, (mode, id.into_bytes()));
                continue;
            }
            let size: usize = header.rsplit(' ').next().unwrap().parse().unwrap();
            index.insert(name, (mode, rest[..size].to_vec()));
            rest = &rest[size + 1..];
        }
        index
    }
}

/// xorshift64*: the same choices on every run and every machine.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// From 0 up to but not including `end`.
    pub fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % end
    }

    /// True once in `n` times.
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}
