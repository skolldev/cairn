//! Ignoring files through Cairn, held against what git then ignores.

mod common;

use cairn_repo::{IgnoreFile, IgnoreRule, JobState, LocalWrite, RepoPath};
use common::git_output;
use common::writing::Sandbox;

fn paths(names: &[&str], into: IgnoreFile) -> LocalWrite {
    let rules = names.iter().map(|n| IgnoreRule::Path(RepoPath::new(*n)));
    LocalWrite::Ignore {
        rules: rules.collect(),
        into,
    }
}

// git as the oracle: each path is ignored, and its neighbour, which a pattern read as a pattern
// would match too, isn't.
#[test]
fn each_path_is_ignored_and_nothing_else() {
    let mut pairs = vec![
        ("#hash", "hash"),
        ("!not", "not"),
        ("a[bc].txt", "ab.txt"),
        ("plain.txt", "sub/plain.txt"),
        ("sub/x y", "sub/x"),
        ("grüße", "grüßen"),
        ("dir/", "other/dir2/file"),
    ];
    if cfg!(unix) {
        pairs.extend([
            ("star*.txt", "start.txt"),
            ("what?", "whats"),
            (r"back\slash", "backslash"),
            ("two spaces  ", "two spaces"),
            ("a tab\t", "a tab"),
        ]);
    }
    for into in [IgnoreFile::Root, IgnoreFile::Nearest, IgnoreFile::Exclude] {
        let mut sandbox = Sandbox::new(&[("sub/.gitignore", "")]);
        let mut names = Vec::new();
        for (ignored, neighbour) in &pairs {
            if ignored.ends_with('/') {
                sandbox.put(&format!("{ignored}file"), "x\n");
            } else {
                sandbox.put(ignored, "x\n");
            }
            sandbox.put(neighbour, "x\n");
            names.push(*ignored);
        }
        sandbox.done(paths(&names, into));
        let status = sandbox.status();
        for (ignored, neighbour) in &pairs {
            let is_ignored = |path: &str| {
                let out = git_output(&sandbox.repo, &["check-ignore", "-q", "--", path]);
                out.status.success()
            };
            assert!(is_ignored(ignored), "{ignored:?} {into:?}");
            assert!(!is_ignored(neighbour), "{neighbour:?} {into:?}");
            assert!(!status.untracked.iter().any(|p| p == ignored), "{status:?}");
        }
        let nearest = sandbox.read("sub/.gitignore");
        assert_eq!(nearest.is_empty(), into != IgnoreFile::Nearest, "{nearest}");
        assert_eq!(sandbox.exists(".gitignore"), into != IgnoreFile::Exclude);
    }
}

#[test]
fn a_file_keeps_its_line_endings_and_its_last_line() {
    for (old, new) in [
        ("", "/a\n*.log\n"),
        ("x\n", "x\n/a\n*.log\n"),
        ("x", "x\n/a\n*.log"),
        ("x\r\ny\r\n", "x\r\ny\r\n/a\r\n*.log\r\n"),
        ("x\r\ny", "x\r\ny\r\n/a\r\n*.log"),
        ("/a\nx\n", "/a\nx\n*.log\n"),
        ("*.log\r\n/a", "*.log\r\n/a"),
    ] {
        let mut sandbox = Sandbox::new(&[(".gitignore", old)]);
        let rules = vec![
            IgnoreRule::Path(RepoPath::new("a")),
            IgnoreRule::Pattern("*.log".to_owned()),
            IgnoreRule::Path(RepoPath::new("a")),
        ];
        sandbox.put("a", "x\n");
        sandbox.put("b/c.log", "x\n");
        sandbox.done(LocalWrite::Ignore {
            rules,
            into: IgnoreFile::Root,
        });
        assert_eq!(sandbox.read(".gitignore"), new, "{old:?}");
        assert_eq!(sandbox.status().untracked, [""; 0]);
    }
}

#[test]
fn what_cannot_be_ignored_changes_nothing_and_a_tracked_file_is_told_of() {
    let mut sandbox = Sandbox::new(&[("tracked", "x\n"), ("dir/tracked", "x\n")]);
    let error = sandbox.fails(paths(&["a", "b\nc"], IgnoreFile::Root));
    assert!(error.contains("no way to write"), "{error}");
    assert!(!sandbox.exists(".gitignore"));

    let job = sandbox.write(paths(&["tracked", "dir/", "new"], IgnoreFile::Root));
    assert_eq!(job.state, JobState::Done(Ok(())));
    assert!(
        job.output.ends_with("index:\n  dir/tracked\n  tracked\n"),
        "{}",
        job.output
    );
    assert_eq!(sandbox.read(".gitignore"), "/tracked\n/dir/\n/new\n");
}

#[test]
fn a_linked_worktree_shares_the_clones_own_ignore_file() {
    let main = Sandbox::new(&[("file", "x\n")]);
    let linked = main.dir.path().join("linked");
    main.git(&["worktree", "add", "--quiet", linked.to_str().unwrap()]);
    // Some gits make a repository without one.
    let _ = std::fs::remove_dir_all(main.repo.join(".git/info"));
    let harness = common::Harness::start();
    common::open(&harness, &linked);
    harness.service.send(cairn_repo::Intent::Write(paths(
        &["mine"],
        IgnoreFile::Exclude,
    )));
    let job = common::wait_for_done(&harness);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_eq!(main.read(".git/info/exclude"), "/mine\n");
}
