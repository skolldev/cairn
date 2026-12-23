//! What the environment Cairn was started in can't do. Its own binary, with one test, because it
//! changes the environment and the current directory of the whole process.

mod common;

use std::ffi::OsString;

use common::{Repo, local_write, ok, read};

/// git sets `GIT_DIR` and its like for the hooks and aliases it runs, and Cairn can be started
/// from one. An empty entry of `PATH`, or `.`, is the directory Cairn was started in, where a
/// repository can hold a `git` of its own.
#[test]
fn neither_another_repository_nor_another_git_comes_from_the_environment() {
    let here = tempfile::tempdir().unwrap();
    let planted = here
        .path()
        .join(format!("git{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(planted, "not git").unwrap();
    std::env::set_current_dir(here.path()).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let mut entries: Vec<_> = vec!["".into(), ".".into()];
    entries.extend(std::env::split_paths(&path));
    let path: OsString = std::env::join_paths(entries).unwrap();
    // SAFETY: the only test of this binary, before it has started a thread or spawned git.
    unsafe { std::env::set_var("PATH", path) };

    // Seen red: with every entry of PATH taken, the planted one was run.
    let (one, other) = (Repo::new(), Repo::new());
    one.file("one.txt", "1\n");
    let git_dir = other.path.join(".git");
    // SAFETY: as above, and each git so far has ended.
    unsafe {
        std::env::set_var("GIT_DIR", &git_dir);
        std::env::set_var("GIT_WORK_TREE", &other.path);
        std::env::set_var("GIT_INDEX_FILE", git_dir.join("index"));
        std::env::set_var("GIT_LITERAL_PATHSPECS", "1");
    }
    // Seen red: without `NOT_INHERITED`, git looked for `one.txt` in the other repository.
    ok(local_write(&one.path, &["add", ":(glob)*.txt"], None));
    let listed = |repo: &Repo| ok(read(&repo.path, &["ls-files"])).stdout;
    assert_eq!(listed(&one), b"one.txt\n");
    assert_eq!(listed(&other), b"");
}
