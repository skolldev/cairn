//! The runner's rules for every call, observed through git itself.

mod common;

use std::ops::ControlFlow;

use cairn_write::{Invocation, JobClass, RunError, Stop};
use common::{
    Release, Repo, git, is_cairns_askpass, local_write, ok, read, ssh_askpass_in, wait_for,
};

#[test]
fn every_call_turns_on_long_paths() {
    let repo = Repo::new();
    let out = ok(read(&repo.path, &["config", "--get", "core.longpaths"]));
    assert_eq!(out.stdout, b"true\n");
}

#[test]
fn maintenance_stays_at_gits_default() {
    let repo = Repo::new();
    let out = read(&repo.path, &["config", "--get", "maintenance.auto"]);
    assert_eq!(out.status.code(), Some(1), "unset, so git exits 1");
    assert!(out.stdout.is_empty());
}

#[test]
fn git_runs_in_the_c_locale_and_never_prompts() {
    let repo = Repo::new();
    // A shell alias prints the environment git hands to the programs it runs.
    let out = ok(read(&repo.path, &["-c", "alias.env=!env", "env"]));
    let env = String::from_utf8(out.stdout).unwrap();
    assert!(env.lines().any(|l| l == "LC_ALL=C"), "{env}");
    assert!(env.lines().any(|l| l == "GIT_TERMINAL_PROMPT=0"), "{env}");
}

/// Every Job class, not only Network: a Local write can sign a commit through `ssh-keygen`,
/// which can ask for a passphrase (ADR 0008).
#[test]
fn every_job_class_refuses_prompts_through_cairns_askpass() {
    let repo = Repo::new();
    for class in [JobClass::Read, JobClass::LocalWrite, JobClass::Network] {
        let out = ok(git()
            .run(&Invocation::new(class, &repo.path).args(["-c", "alias.env=!env", "env"]))
            .unwrap());
        let env = String::from_utf8(out.stdout).unwrap();
        let askpass = ssh_askpass_in(&env);
        assert!(askpass.is_some_and(is_cairns_askpass), "{class:?}: {env}");
        assert!(
            env.lines().any(|l| l == "SSH_ASKPASS_REQUIRE=force"),
            "{class:?}: {env}"
        );
        // git falls back to SSH_ASKPASS for its own prompts unless this is set.
        assert!(env.lines().any(|l| l == "GIT_ASKPASS="), "{class:?}: {env}");
    }
}

/// A stat-dirty file makes `git status` and `git diff` want to refresh the index, which they do
/// through `index.lock`. A Read Job must leave the index alone; the Local write control shows the
/// setup really does provoke a refresh.
#[test]
fn reads_never_take_the_index_lock() {
    use std::time::{Duration, SystemTime};
    let repo = Repo::new();
    let file = repo.file("a.txt", "a\n");
    ok(local_write(&repo.path, &["add", "a.txt"], None));
    ok(local_write(&repo.path, &["commit", "-q", "-m", "a"], None));
    let index = repo.path.join(".git").join("index");
    let make_stat_dirty = |secs| {
        let when = SystemTime::now() - Duration::from_secs(secs);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(when)
            .unwrap();
    };
    let snapshot = || {
        (
            std::fs::read(&index).unwrap(),
            std::fs::metadata(&index).unwrap().modified().unwrap(),
        )
    };

    let commands: [(u64, &[&str]); 2] = [
        (3600, &["status", "--porcelain=v2", "-z"]),
        (7200, &["diff", "--patch"]),
    ];
    for (age, command) in commands {
        make_stat_dirty(age);
        let before = snapshot();
        ok(read(&repo.path, command));
        assert_eq!(
            snapshot(),
            before,
            "a Read Job rewrote the index: {command:?}"
        );

        ok(local_write(&repo.path, command, None));
        assert_ne!(
            snapshot(),
            before,
            "control: a Local write Job refreshes the index: {command:?}"
        );
    }
}

#[test]
fn a_failure_carries_gits_stderr_unchanged() {
    let repo = Repo::new();
    let out = read(&repo.path, &["rev-parse", "--verify", "no-such-ref"]);
    assert!(!out.status.success());
    assert_eq!(out.stderr, b"fatal: Needed a single revision\n");

    let err = out.success().unwrap_err();
    assert_eq!(err.to_string(), "fatal: Needed a single revision\n");
}

/// The path needn't exist: the refusal comes before git is spawned.
#[cfg(windows)]
#[test]
fn a_windows_repo_path_over_260_characters_is_refused_before_any_spawn() {
    use cairn_write::MAX_WINDOWS_REPO_PATH;
    let repo = std::env::temp_dir().join("x".repeat(MAX_WINDOWS_REPO_PATH));
    let err = common::git()
        .run(&Invocation::new(JobClass::Read, &repo).args(["status"]))
        .unwrap_err();
    let RunError::RepoPathTooLong { chars, .. } = &err else {
        panic!("expected RepoPathTooLong, got {err:?}");
    };
    assert!(*chars > MAX_WINDOWS_REPO_PATH);
    assert!(
        err.to_string()
            .starts_with("git can't use a repository whose path is over 260")
    );
}

#[test]
fn stdout_is_handed_over_as_git_writes_it_and_all_of_it() {
    let repo = Repo::new();
    // Far more than a pipe holds.
    let expected: String = (0..50_000).map(|n| format!("line {n}\n")).collect();
    repo.file("long.txt", &expected);
    let expected = expected.into_bytes();
    let release = repo.path.join("release");
    let _release = Release(&release);
    // The second half waits for a file that only appears once the first has been read.
    let alias = format!(
        "alias.long=!cat long.txt; {wait}; cat long.txt",
        wait = wait_for(&release)
    );
    let mut read = Vec::new();
    git()
        .run_reading(
            &Invocation::new(JobClass::Read, &repo.path).args(["-c", &alias, "long"]),
            |chunk| {
                read.extend_from_slice(chunk);
                if read.len() == expected.len() {
                    std::fs::write(&release, "").unwrap();
                }
                ControlFlow::Continue(())
            },
        )
        .unwrap();
    assert!(read == [&expected[..], &expected[..]].concat());
}

#[test]
fn breaking_off_ends_git_and_what_it_started_and_is_a_success() {
    let repo = Repo::new();
    let stop = Stop::new();
    let mut read = Vec::new();
    // Seen red: without the kill, this waits for the sleep.
    let started = std::time::Instant::now();
    git()
        .run_reading(
            &Invocation::new(JobClass::Read, &repo.path)
                .args([
                    "-c",
                    "alias.wait=!echo first; sleep 25; echo second",
                    "wait",
                ])
                .stop_on(&stop),
            |chunk| {
                read.extend_from_slice(chunk);
                ControlFlow::Break(())
            },
        )
        .unwrap();
    assert_eq!(read, b"first\n");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    // The Job goes on: its stop was never used.
    git()
        .run(
            &Invocation::new(JobClass::Read, &repo.path)
                .args(["status"])
                .stop_on(&stop),
        )
        .expect("a later run of the same Job starts");
}

#[test]
fn a_failed_read_carries_gits_stderr_and_a_local_write_cant_be_read_this_way() {
    let repo = Repo::new();
    let run = |class| {
        git().run_reading(
            &Invocation::new(class, &repo.path).args(["rev-parse", "--verify", "no-such-ref"]),
            |_| ControlFlow::Continue(()),
        )
    };
    let error = run(JobClass::Read).unwrap_err().to_string();
    assert_eq!(error, "fatal: Needed a single revision\n");
    assert!(matches!(
        run(JobClass::LocalWrite),
        Err(RunError::NotStoppable { .. })
    ));
}

/// A hook can start a server, and `ssh` keeps a connection open under `ControlPersist`. Both hold
/// the pipes git wrote to, and git itself has long exited.
#[test]
fn a_run_ends_with_git_though_what_it_started_goes_on() {
    let repo = Repo::new();
    let release = repo.path.join("release");
    let _release = common::Release(&release);
    let release = common::forward_slashes(&release);
    // It ends by itself after half a minute, or a failing run would wait for it for good.
    let alias = format!(
        "alias.serve=!(n=0; while [ ! -f '{release}' ] && [ $n -lt 600 ]; do \
         sleep 0.05; n=$((n+1)); done) & echo out; echo err >&2; exit 3; :"
    );
    for class in [JobClass::Read, JobClass::LocalWrite, JobClass::Network] {
        let mut invocation = Invocation::new(class, &repo.path).args(["-c", &alias, "serve"]);
        if class != JobClass::LocalWrite {
            invocation = invocation.stop_on(&cairn_write::Stop::new());
        }
        let started = std::time::Instant::now();
        let out = git().run(&invocation).unwrap();
        // Seen red: reading the pipes to their end waits for the server, which never ends.
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(out.status.code(), Some(3), "{class:?}");
        assert_eq!(
            (&out.stdout[..], &out.stderr[..]),
            (&b"out\n"[..], &b"err\n"[..])
        );
    }
}
