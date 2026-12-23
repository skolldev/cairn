//! What must never happen to a user's work, whatever they press and whatever the repository holds.

mod common;

use std::time::{Duration, Instant};

use cairn_repo::{
    CommitRequest, DiffRequest, DiffSource, Head, Intent, JobKind, JobState, LocalWrite, MergeMode,
    Oid, PullMode, RefName, RepoPath, ResetMode, Seen, Side, Snapshot, SwitchTarget,
};
use cairn_write::{Git, Invocation, JobClass};
use common::writing::Sandbox;
use common::{Harness, git, open};

/// `tracked` is a directory now, with a file git has never seen in it, and a change to `edited`
/// keeps git from switching to `other`.
fn directory_in_a_files_place() -> Sandbox {
    let s = Sandbox::new(&[("tracked", "1\n"), ("edited", "1\n")]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    s.put("edited", "other\n");
    s.git(&["commit", "--quiet", "-am", "other"]);
    s.git(&["switch", "--quiet", "main"]);
    s.put("edited", "mine\n");
    std::fs::remove_file(s.repo.join("tracked")).unwrap();
    s.put("tracked/precious", "never added\n");
    s
}

/// `git stash push` removes the directory without a word, and stashes no copy.
#[test]
fn a_stash_and_switch_never_deletes_untracked_files_it_was_not_told_to_stash() {
    let mut s = directory_in_a_files_place();
    let to = SwitchTarget::Branch("other".to_owned());
    let job = s.send(Intent::StashAndSwitch {
        to: to.clone(),
        untracked: false,
    });
    // Seen red: without the check, the stash went ahead and `precious` was gone for good.
    assert_eq!(s.read("tracked/precious"), "never added\n");
    let JobState::Done(Err(error)) = &job.state else {
        panic!("it should have failed: {job:?}");
    };
    assert!(error.contains("tracked/"), "{error}");
    assert_eq!(s.git(&["stash", "list"]), "");

    // Told to, it stashes them.
    s.send(Intent::StashAndSwitch {
        to,
        untracked: true,
    });
    let kept = s.git(&["show", "stash@{0}^3:tracked/precious"]);
    assert_eq!(kept, "never added\n");
}

/// git replaces both without a word, and `git status` never called them changes.
#[test]
fn a_hard_reset_gives_back_the_untracked_files_it_replaces() {
    let mut s = Sandbox::new(&[("a", "1\n"), ("dir", "1\n")]);
    let first = s.git(&["rev-parse", "HEAD"]).trim().to_owned();
    s.put("notes", "committed\n");
    s.put(".gitignore", "secrets\n");
    s.put("secrets", "committed\n");
    s.git(&["add", "-A", "-f"]);
    s.git(&["commit", "--quiet", "-m", "notes"]);
    let notes = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    s.git(&["reset", "--quiet", "--hard", &first]);
    s.put(".git/info/exclude", "secrets\n");
    s.put("notes", "never committed\n");
    s.put("secrets", "ignored\n");
    std::fs::remove_file(s.repo.join("dir")).unwrap();
    s.put("dir/precious", "in a file's place\n");

    let job = s.done(LocalWrite::Reset {
        to: notes,
        mode: ResetMode::Hard,
    });
    assert_eq!(s.read("notes"), "committed\n");
    assert_eq!(s.read("dir"), "1\n");
    // Seen red: without the copy, git replaced all three and nothing named them again.
    let Some(Intent::Write(LocalWrite::RestoreDiscarded(copy))) = job.restore_discarded() else {
        panic!("nothing was offered back: {}", job.output);
    };
    let kept = |name: &str| s.git(&["show", &format!("{copy}:{name}")]);
    assert_eq!(kept("notes"), "never committed\n");
    assert_eq!(kept("secrets"), "ignored\n");
    assert_eq!(kept("dir/precious"), "in a file's place\n");

    // The directory is in the way of nothing that can come back in place.
    std::fs::remove_file(s.repo.join("dir")).unwrap();
    s.done(LocalWrite::RestoreDiscarded(copy.clone()));
    assert_eq!(s.read("notes"), "never committed\n");
    assert_eq!(s.read("dir/precious"), "in a file's place\n");
}

#[test]
fn a_hard_reset_with_nothing_untracked_in_its_way_offers_nothing_back() {
    let mut s = Sandbox::new(&[("a", "1\n"), ("gone", "1\n")]);
    s.put("a", "2\n");
    s.put("new", "stays\n");
    std::fs::remove_file(s.repo.join("gone")).unwrap();
    let to = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    let job = s.done(LocalWrite::Reset {
        to,
        mode: ResetMode::Hard,
    });
    assert!(job.restore_discarded().is_none(), "{}", job.output);
    assert_eq!((s.read("a"), s.read("gone")), ("1\n".into(), "1\n".into()));
    assert_eq!(s.read("new"), "stays\n");
}

/// Two repositories often have files of the same names. A list of the first one's, taken for the
/// second one's, would have the user stage and discard there what they saw here.
#[test]
fn nothing_read_from_the_repository_before_an_open_comes_after_it() {
    let one = Sandbox::new(&[("a", "1\n")]);
    let two = Sandbox::new(&[("a", "1\n")]);
    one.put("a", "2\n");
    let harness = Harness::start();
    // Long enough for every read of `one` to have been published, and nothing drains them.
    harness.service.send(Intent::Open(one.repo.clone()));
    std::thread::sleep(Duration::from_secs(1));
    harness.service.send(Intent::Open(two.repo.clone()));
    let seen = harness.drain_until(|s| matches!(s, Snapshot::Graph(g) if g.workdir == two.repo));
    let mut seen = [seen, harness.service.drain()].concat();
    seen.retain(|s| match s {
        Snapshot::Refs(s) => s.workdir != two.repo,
        Snapshot::Staged(s) | Snapshot::Unstaged(s) => s.workdir != two.repo,
        Snapshot::Untracked(s) => s.workdir != two.repo,
        Snapshot::State(s) => s.workdir != two.repo,
        Snapshot::Graph(s) => s.workdir != two.repo,
        Snapshot::Counts(s) => s.workdir != two.repo,
        _ => true,
    });
    // Seen red: without `Outbox::opened`, all six Slots answered for `one`.
    assert!(seen.is_empty(), "{seen:?}");
}

/// The UI thread sends it, and an index can be large, and a disk slow or gone.
#[test]
fn an_open_never_makes_its_sender_wait_for_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("large");
    git(dir.path(), &["init", "--quiet", repo.to_str().unwrap()]);
    let empty = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
    let entries: String = (0..40_000)
        .map(|n| format!("100644 {empty}\tdirectory{}/file{n}\n", n / 100))
        .collect();
    let index = Invocation::new(JobClass::LocalWrite, &repo)
        .args(["update-index", "--index-info"])
        .stdin(entries);
    let made = Git::shared().unwrap().run(&index).unwrap();
    assert!(made.status.success(), "{}", made.stderr_text());

    let harness = Harness::start();
    let asked = Instant::now();
    harness.service.send(Intent::Open(repo));
    let sent = asked.elapsed();
    // Seen red: reading the index in `send` took 600 ms here.
    assert!(sent < Duration::from_millis(100), "{sent:?}");
    harness.drain_until(|s| matches!(s, Snapshot::Refs(_)));
}

/// As on a drive that is plugged in after Cairn opened what is on it.
#[test]
fn a_repository_that_could_not_be_watched_is_watched_once_it_is_there() {
    let dir = tempfile::tempdir().unwrap();
    common::assert_filesystem_events_available(dir.path());
    let repo = dir.path().join("later");
    let harness = Harness::start();
    let untracked = |s: &Snapshot| match s {
        Snapshot::Untracked(u) => Some(u.result.clone()),
        _ => None,
    };
    harness.service.send(Intent::Open(repo.clone()));
    harness.drain_until(|s| untracked(s).is_some_and(|u| u.is_err()));

    git(dir.path(), &["init", "--quiet", repo.to_str().unwrap()]);
    harness.service.send(Intent::Recheck);
    harness.drain_until(|s| untracked(s).is_some_and(|u| u.is_ok()));
    std::fs::write(repo.join("new"), "").unwrap();
    // Seen red: without the second try at watching, nothing said so.
    harness.drain_until(|s| untracked(s) == Some(Ok(vec![RepoPath::new("new")])));
}

/// Snapshots are kept for the git log, printed when a test or a trace shows one, and hold what the
/// window draws.
#[test]
fn no_snapshot_holds_the_login_of_a_remotes_url() {
    let mut s = Sandbox::new(&[("a", "1\n")]);
    for (write, name) in [
        (
            LocalWrite::AddRemote {
                name: "one".to_owned(),
                url: "https://ghp_secret@example.invalid/r".to_owned(),
            },
            "one",
        ),
        (
            LocalWrite::SetRemoteUrl {
                name: "one".to_owned(),
                url: "https://me:ghp_secret@example.invalid/r".to_owned(),
            },
            "one",
        ),
    ] {
        let before = s.seen.len();
        s.done(write);
        let url = s.git(&["config", &format!("remote.{name}.url")]);
        assert!(url.contains("ghp_secret"), "git has it whole: {url}");
        let shows_it = |s: &Snapshot| matches!(s, Snapshot::State(s) if !s.result.as_ref().unwrap().remotes.is_empty());
        // It can have come before the Job's own end.
        if !s.seen[before..].iter().any(shows_it) {
            let shown = s.harness.drain_until(shows_it);
            s.seen.extend(shown);
        }
    }
    let seen = format!("{:?}", s.seen);
    assert!(seen.contains("example.invalid"), "the remote was shown");
    // Seen red: the Job named the URL as it was given, and the state its username.
    assert!(!seen.contains("ghp_secret"), "{seen}");
}

#[test]
fn a_hook_that_never_stops_talking_keeps_its_first_and_last_words() {
    let mut s = Sandbox::new(&[("a", "1\n")]);
    s.put("a", "2\n");
    s.git(&["add", "-A"]);
    let script = "echo the first words\n\
                  yes 'one of a great many lines a test suite prints' | head -n 200000\n\
                  echo the last words\nexit 1";
    s.hook("pre-commit", script);
    let job = s.write(LocalWrite::Commit(CommitRequest {
        message: "two".to_owned(),
        ..CommitRequest::default()
    }));
    let JobState::Done(Err(error)) = &job.state else {
        panic!("the hook refused it: {:?}", job.state);
    };
    for said in [error, &job.output] {
        assert!(said.starts_with("the first words\n"));
        assert!(
            said.trim_end().ends_with("the last words"),
            "{}",
            said.len()
        );
        // Seen red: 10 MB, published again with every piece of it.
        assert!(said.len() < 300_000, "{}", said.len());
    }
}

/// The dialog said what goes, and then a commit was made, or another branch switched to, in a
/// terminal or by a Job queued before this one.
#[test]
fn a_write_agreed_to_for_one_place_never_happens_in_another() {
    let mut s = Sandbox::new(&[("a", "1\n")]);
    let first = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    s.git(&["branch", "other"]);
    let on = |name: &str, target: &Oid| Head::Branch {
        name: RefName::new(format!("refs/heads/{name}")),
        target: Some(target.clone()),
    };
    let reset = LocalWrite::Reset {
        to: first.clone(),
        mode: ResetMode::Hard,
    };
    let delete = LocalWrite::DeleteBranch {
        name: "other".to_owned(),
        force: true,
    };
    let was = vec![Seen::Head(on("main", &first))];
    let other = vec![Seen::Ref(RefName::new("refs/heads/other"), first.clone())];
    s.git(&["commit", "--quiet", "--allow-empty", "-m", "since"]);
    let since = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    s.git(&["branch", "--force", "other", "main"]);

    let mut write = |seen: &[Seen], write: &LocalWrite| {
        let job = s.send(Intent::WriteIfStill {
            seen: seen.to_vec(),
            write: write.clone(),
        });
        assert_eq!(job.kind, JobKind::Write(write.clone()));
        let at = |name| s.git(&["for-each-ref", "--format=%(objectname)", name]);
        let ends = |name| at(name).trim() == since.as_str();
        let untouched = ends("refs/heads/main") && ends("refs/heads/other");
        (job.state == JobState::Done(Ok(())), untouched)
    };
    // Seen red: without the check, each of these lost the commit.
    assert_eq!(write(&was, &reset), (false, true));
    assert_eq!(write(&other, &delete), (false, true));
    let main = Some(RefName::new("refs/heads/main"));
    for elsewhere in [
        Seen::Head(on("other", &since)),
        Seen::Head(Head::Detached {
            target: since.clone(),
        }),
        Seen::OnBranch(None),
    ] {
        assert_eq!(write(&[elsewhere], &reset), (false, true));
    }

    let still = [
        Seen::Head(on("main", &since)),
        Seen::OnBranch(main),
        Seen::Ref(RefName::new("refs/heads/other"), since.clone()),
    ];
    assert_eq!(write(&still, &reset), (true, false));
}

#[cfg(windows)]
#[test]
fn ignoring_a_file_never_writes_through_a_junction() {
    use cairn_repo::{IgnoreFile, IgnoreRule};
    let mut s = Sandbox::new(&[("a", "1\n")]);
    let outside = s.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join(".gitignore"), "theirs\n").unwrap();
    std::fs::write(outside.join("x.log"), "").unwrap();
    let (link, to) = (s.repo.join("link"), outside.display());
    let alias = format!(
        "alias.junction=!cmd //c mklink //J '{}' '{to}'",
        link.display()
    );
    s.git(&["-c", &alias, "junction"]);
    s.done(LocalWrite::Ignore {
        rules: vec![IgnoreRule::Path(RepoPath::new("link/x.log"))],
        into: IgnoreFile::Nearest,
    });
    // Seen red: the other project's own file got the rule.
    let theirs = std::fs::read_to_string(outside.join(".gitignore")).unwrap();
    assert_eq!(theirs, "theirs\n");
    assert_eq!(s.read(".gitignore"), "/link/x.log\n");
}

/// git for Windows lists what a junction leads to as files of the repository, and `git clean`
/// deletes them there.
#[cfg(windows)]
#[test]
fn a_discard_never_reaches_through_a_junction() {
    let mut s = Sandbox::new(&[("a", "1\n")]);
    let outside = s.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    let precious = outside.join("precious");
    std::fs::write(&precious, "of another project\n").unwrap();
    s.put("folder/plain", "new\n");
    for link in ["link", "folder\\inner"] {
        let link = s.repo.join(link);
        let (link, to) = (link.display(), outside.display());
        let alias = format!("alias.junction=!cmd //c mklink //J '{link}' '{to}'");
        s.git(&["-c", &alias, "junction"]);
    }
    let discard = |name: &str| LocalWrite::Discard(vec![RepoPath::new(name)]);

    // Seen red: git deleted it there.
    let error = s.fails(discard("link/precious"));
    assert!(error.contains("a link leads to it"), "{error}");
    assert!(precious.exists() && s.exists("link"));

    // As the Untracked list names them. Seen red: `link` was left, as a file git ignores.
    s.done(discard("link"));
    s.done(discard("folder/"));
    assert!(!s.exists("link") && !s.exists("folder"));
    let left = std::fs::read_to_string(&precious).unwrap();
    assert_eq!(left, "of another project\n");
}

/// Someone else's repository can name programs in its own config. `git status` in a terminal runs
/// some of them, and looking at the repository in Cairn must run no others.
#[test]
fn looking_at_a_repository_runs_no_program_that_git_status_would_not() {
    let s = Sandbox::new(&[("a.txt", "1\n")]);
    s.git(&["commit", "--quiet", "--allow-empty", "-m", "two"]);
    let marks = s.dir.path().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let mark = |name: &str| format!("touch '{}/{name}'", common::slash(&marks));
    s.put(
        ".git/info/attributes",
        "* diff=evil filter=evil merge=evil\n",
    );
    for key in [
        "alias.diff-files",
        "alias.status",
        "core.askPass",
        "core.editor",
        "core.fsmonitor",
        "core.pager",
        "core.sshCommand",
        "credential.helper",
        "diff.evil.command",
        "diff.evil.textconv",
        "diff.external",
        "filter.evil.clean",
        "filter.evil.smudge",
        "gpg.program",
        "merge.evil.driver",
        "pager.diff",
        "remote.origin.uploadpack",
    ] {
        let program = format!("sh -c \"{}; cat\" --", mark(key));
        s.git(&["config", key, &program]);
    }
    s.git(&["config", "log.showSignature", "true"]);
    s.git(&["config", "remote.origin.url", "ssh://nowhere.invalid/x"]);
    for hook in [
        "post-index-change",
        "post-checkout",
        "reference-transaction",
    ] {
        s.hook(hook, &mark(hook));
    }
    s.put("a.txt", "2\n");
    s.put("new.txt", "n\n");
    let ran = || -> Vec<String> {
        let marks = std::fs::read_dir(&marks).unwrap();
        let mut names: Vec<String> = marks
            .map(|mark| {
                let mark = mark.unwrap();
                std::fs::remove_file(mark.path()).unwrap();
                mark.file_name().into_string().unwrap()
            })
            .collect();
        names.sort();
        names
    };
    let commit = Oid::from_hex(s.git(&["rev-parse", "HEAD~"]).trim());
    ran();
    common::git_read(&s.repo, &["status"]);
    let status = ran();
    // Control: a program named in the config does run, and leaves its mark.
    assert!(status.iter().any(|name| name == "filter.evil.clean"));

    let harness = Harness::start();
    common::open(&harness, &s.repo);
    harness.service.send(Intent::ShowCommit(commit.clone()));
    harness.drain_until(|s| matches!(s, Snapshot::Commit(_)));
    for (source, path) in [
        (DiffSource::Unstaged, "a.txt"),
        (DiffSource::Untracked, "new.txt"),
        (DiffSource::Commit(commit), "a.txt"),
    ] {
        let asked = DiffRequest {
            source,
            path: RepoPath::new(path),
            from: None,
            context: 3,
            ignore_whitespace: false,
            unlimited: false,
        };
        harness.service.send(Intent::ShowDiff(Some(asked.clone())));
        harness.drain_until(|s| match s {
            Snapshot::Diff(diff) => diff.result.as_ref().unwrap().request == asked,
            _ => false,
        });
    }
    // Seen red: without `--no-ext-diff`, `diff.evil.command` ran, and without `--no-textconv`,
    // `diff.evil.textconv`.
    let cairn = ran();
    assert!(cairn.iter().all(|name| status.contains(name)), "{cairn:?}");
}

/// Nothing writes to it, so whoever reads it waits for good: the Unstaged list to see whether it
/// has changed, or a discard to keep a copy.
#[cfg(unix)]
#[test]
fn a_pipe_in_a_files_place_hangs_neither_the_lists_nor_a_discard() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().to_path_buf();
    common::git(&repo, &["init", "--quiet", "-b", "main"]);
    std::fs::write(repo.join("a"), "1\n").unwrap();
    common::git(&repo, &["add", "a"]);
    common::git(&repo, &["commit", "--quiet", "-m", "first"]);
    std::fs::remove_file(repo.join("a")).unwrap();
    // Made before the repository is opened, because macOS reports no event for a new pipe.
    common::git(&repo, &["-c", "alias.pipe=!mkfifo a", "pipe"]);
    let harness = Harness::start();
    harness.service.send(Intent::Open(repo.clone()));
    // Seen red: `git hash-object` waited on the pipe, and no list came.
    harness
        .drain_until(|s| matches!(s, Snapshot::Unstaged(list) if common::changes(list) == ["M a"]));
    let discard = LocalWrite::Discard(vec![RepoPath::new("a")]);
    harness.service.send(Intent::Write(discard));
    harness.drain_until(|s| common::job_of(s).is_some_and(|job| common::is_ended(job)));
    assert_eq!(std::fs::read_to_string(repo.join("a")).unwrap(), "1\n");
}

#[test]
fn letting_go_of_a_repository_never_waits_for_a_read() {
    let (dir, repo) = common::small_fixture_clone();
    let (started, release) = (dir.path().join("started"), dir.path().join("release"));
    common::install_slow_clean_filter(
        &repo,
        dir.path(),
        &common::block_first_run(&started, &release),
    );
    let harness = Harness::start();
    let _release = common::Release(&release);
    harness.service.send(Intent::Open(repo));
    common::wait_for_file(&started);

    let (done, dropped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(harness);
        let _ = done.send(());
    });
    // Seen red: only the reads of the Background lane were stopped, and the filter held this one.
    let dropped = dropped.recv_timeout(Duration::from_secs(20));
    assert_eq!(dropped, Ok(()));
}

/// A merge that stopped in `both` and `half`, `half` resolved in part since, in `theirs` deleted
/// by them and `ours` by us, the second put back and changed.
fn in_conflict() -> Sandbox {
    let s = Sandbox::new(&[
        ("both", "1\n"),
        ("half", "1\n"),
        ("ours", "1\n"),
        ("theirs", "1\n"),
    ]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    for name in ["both", "half", "ours"] {
        s.put(name, "other\n");
    }
    std::fs::remove_file(s.repo.join("theirs")).unwrap();
    s.git(&["commit", "--quiet", "-am", "other"]);
    s.git(&["switch", "--quiet", "main"]);
    for name in ["both", "half", "theirs"] {
        s.put(name, "main\n");
    }
    std::fs::remove_file(s.repo.join("ours")).unwrap();
    s.git(&["commit", "--quiet", "-am", "main"]);
    let merge = "alias.stops=!git merge --quiet other || true";
    s.git(&["-c", merge, "stops"]);
    s.put("half", "resolved by hand, and not staged\n");
    std::fs::remove_file(s.repo.join("ours")).unwrap();
    s
}

const CONFLICTED: [&str; 4] = ["both", "half", "ours", "theirs"];

fn take(side: Side) -> LocalWrite {
    LocalWrite::TakeSide {
        paths: CONFLICTED.map(RepoPath::new).to_vec(),
        side,
    }
}

#[test]
fn a_side_taken_over_a_half_resolved_file_can_be_taken_back() {
    for side in [Side::Ours, Side::Theirs] {
        let mut s = in_conflict();
        let on_disk = |s: &Sandbox| CONFLICTED.map(|name| s.exists(name).then(|| s.read(name)));
        let index = |s: &Sandbox| s.git(&["ls-files", "--unmerged"]);
        let before = (on_disk(&s), index(&s));
        let job = s.done(take(side));
        assert_eq!(index(&s), "");
        assert_ne!(s.read("half"), "resolved by hand, and not staged\n");

        // Seen red: nothing was offered, and no git had the text any more.
        let undo = job.undo().expect("the way back");
        assert_eq!(undo.what, "Bring back the conflicts in 4 files");
        let done = s.send(undo.intent.clone());
        assert_eq!(done.state, JobState::Done(Ok(())));
        assert_eq!((on_disk(&s), index(&s)), before);
        // It is in conflict again, so there is nothing to bring back.
        let again = s.send(undo.intent);
        assert!(matches!(again.state, JobState::Done(Err(_))));
        assert_eq!((on_disk(&s), index(&s)), before);
    }
}

#[test]
fn a_side_taken_is_not_taken_back_over_anything_newer() {
    let mut s = in_conflict();
    let undo = s.done(take(Side::Theirs)).undo().unwrap().intent;
    let untouched = |s: &mut Sandbox, why: &str| {
        let before = (s.git(&["status", "--porcelain"]), s.read("both"));
        let job = s.send(undo.clone());
        let JobState::Done(Err(error)) = &job.state else {
            panic!("it should have failed: {job:?}");
        };
        assert!(error.contains(why), "{error}");
        let after = (s.git(&["status", "--porcelain"]), s.read("both"));
        assert_eq!(after, before);
    };
    s.put("both", "edited since\n");
    untouched(&mut s, "have changed since:\n  both\n");
    s.put("both", "other\n");
    s.put("theirs", "written since\n");
    untouched(&mut s, "have changed since:\n  theirs\n");
    std::fs::remove_file(s.repo.join("theirs")).unwrap();
    s.git(&["merge", "--abort"]);
    untouched(&mut s, "the merge has gone on since");
}

/// Files of 33 MB in conflict: git leaves ours there, and the user can have put anything else.
#[test]
fn a_side_is_taken_over_a_large_file_only_when_it_is_a_side() {
    const LARGE: usize = 33 << 20;
    let text = |c: char| format!("\0{}", c.to_string().repeat(LARGE));
    let mut s = Sandbox::new(&[("large", "\0"), ("deleted", "\0")]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    s.put("large", &text('o'));
    std::fs::remove_file(s.repo.join("deleted")).unwrap();
    s.git(&["commit", "--quiet", "-am", "other"]);
    s.git(&["switch", "--quiet", "main"]);
    s.put("large", &text('m'));
    s.put("deleted", &text('m'));
    s.git(&["commit", "--quiet", "-am", "main"]);
    let merge = "alias.stops=!git merge --quiet other || true";
    s.git(&["-c", merge, "stops"]);
    let take = LocalWrite::TakeSide {
        paths: vec![RepoPath::new("large"), RepoPath::new("deleted")],
        side: Side::Theirs,
    };

    let undo = s.done(take.clone()).undo().unwrap().intent;
    assert!(s.read("large") == text('o') && !s.exists("deleted"));
    let unmerged = |s: &Sandbox| s.git(&["ls-files", "--unmerged"]);
    assert_eq!(unmerged(&s), "");
    assert_eq!(s.send(undo).state, JobState::Done(Ok(())));
    assert!(s.read("large") == text('m') && s.read("deleted") == text('m'));
    assert_eq!(unmerged(&s).lines().count(), 5);

    s.put("large", &text('x'));
    let error = s.fails(take);
    assert!(error.contains("neither side's version"), "{error}");
    assert!(s.read("large") == text('x'));
}

#[test]
fn nothing_is_thrown_away_without_a_copy_until_it_was_named_and_agreed_to() {
    let large = |s: &Sandbox, name: &str| {
        let file = std::fs::File::create(s.repo.join(name)).unwrap();
        file.set_len(33 << 20).unwrap();
    };
    let mut s = Sandbox::new(&[("a", "1\n")]);
    let first = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    s.put("large", "committed\n");
    s.git(&["add", "-A"]);
    s.git(&["commit", "--quiet", "-m", "large"]);
    let second = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    s.git(&["reset", "--quiet", "--hard", first.as_str()]);
    large(&s, "large");
    s.put("small", "x\n");
    let writes = [
        LocalWrite::Reset {
            to: second.clone(),
            mode: ResetMode::Hard,
        },
        LocalWrite::RestoreFile {
            path: RepoPath::new("large"),
            from: second,
        },
        LocalWrite::Discard(["large", "small"].map(RepoPath::new).to_vec()),
    ];
    for write in writes {
        // Seen red: each went ahead, and only the git log said that the file was gone for good.
        let job = s.write(write.clone());
        let lost = job.too_large_to_keep().expect("the files that would go");
        assert_eq!((&lost.files[..], lost.more), (&["large".to_owned()][..], 0));
        assert_eq!(s.repo.join("large").metadata().unwrap().len(), 33 << 20);
        assert_eq!(s.read("small"), "x\n");
        assert_eq!(s.git(&["rev-parse", "HEAD"]).trim(), first.as_str());

        let job = s.write(lost.anyway);
        assert_eq!(job.state, JobState::Done(Ok(())), "{write:?}");
        let gone = "Too large to keep a copy of, and gone for good:\n  large\n";
        assert!(job.output.contains(gone), "{}", job.output);
        assert!(job.too_large_to_keep().is_none());
        s.git(&["reset", "--quiet", "--hard", first.as_str()]);
        if s.exists("small") {
            large(&s, "large");
        }
    }
    assert!(!s.exists("small") && !s.exists("large"));

    let names: Vec<String> = (0..23).map(|n| format!("{n:02}")).collect();
    names.iter().for_each(|name| large(&s, name));
    let job = s.write(LocalWrite::Discard(
        names
            .iter()
            .map(|name| RepoPath::new(name.as_str()))
            .collect(),
    ));
    let lost = job.too_large_to_keep().unwrap();
    assert_eq!((lost.files.len(), lost.more), (20, 3));
}

/// Clicking on an old commit of a partial clone fetches its files. That may take the credentials
/// a helper has, but never open its window.
#[test]
fn a_read_that_fetches_what_a_partial_clone_left_out_asks_nobody() {
    let s = Sandbox::with(|source| {
        std::fs::write(source.join("a"), "1\n").unwrap();
        git(source, &["add", "-A"]);
        git(source, &["commit", "--quiet", "-m", "first"]);
        git(source, &["config", "uploadpack.allowFilter", "true"]);
    });
    let head = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim());
    let clone = s.dir.path().join("partial");
    let (from, to) = (common::slash(&s.repo), common::slash(&clone));
    let from = format!("file:///{}", from.trim_start_matches('/'));
    let filter = "--filter=blob:none";
    s.git(&["clone", "--quiet", "--no-checkout", filter, &from, &to]);
    let server = common::network::Server::private("octo", "secret", head.as_str());
    let asked = s.dir.path().join("asked");
    let helper = format!(
        "!f() {{ git config credential.interactive >> '{0}' || echo unset >> '{0}'; }}; f",
        common::slash(&asked)
    );
    git(&clone, &["remote", "set-url", "origin", &server.url()]);
    git(&clone, &["config", "credential.helper", &helper]);

    let harness = Harness::start();
    open(&harness, &clone);
    harness.service.send(Intent::ShowDiff(Some(DiffRequest {
        source: DiffSource::Commit(head),
        path: RepoPath::new("a"),
        from: None,
        context: 3,
        ignore_whitespace: false,
        unlimited: false,
    })));
    let seen = harness.drain_until(|s| matches!(s, Snapshot::Diff(d) if d.result.is_err()));
    drop(seen);
    let asked = std::fs::read_to_string(&asked).expect("the helper was asked");
    // Seen red: `unset`, with which Git Credential Manager opens a window.
    assert!(asked.lines().all(|line| line == "false"), "{asked}");
}

/// Everything that can bring the file `.env`, which git ignores here and another branch has.
#[test]
fn an_ignored_file_that_git_replaces_comes_back() {
    let sandbox = || {
        let s = Sandbox::new(&[("a", "1\n"), (".gitignore", ".env\n/build\n")]);
        s.git(&["switch", "--quiet", "-c", "other"]);
        s.put(".env", "committed\n");
        s.put("build", "a file\n");
        s.git(&["add", "--force", ".env", "build"]);
        s.git(&["commit", "--quiet", "-m", "secrets"]);
        s.git(&["tag", "brings"]);
        s.git(&["rm", "--quiet", ".env", "build"]);
        s.git(&["commit", "--quiet", "-m", "no secrets"]);
        s.git(&["tag", "takes"]);
        s.git(&["reset", "--quiet", "--hard", "brings"]);
        s.git(&["switch", "--quiet", "main"]);
        s.put("b", "1\n");
        s.git(&["add", "b"]);
        s.git(&["commit", "--quiet", "-m", "on main"]);
        s.put(".env", "mine\n");
        s.put("build/output", "of an hour\n");
        s
    };
    let id = |s: &Sandbox, name: &str| Oid::from_hex(s.git(&["rev-parse", name]).trim());
    type Ask = fn(&Sandbox, &dyn Fn(&str) -> Oid) -> Intent;
    let asks: [(&str, Ask); 8] = [
        ("switch", |_, _| Intent::Switch("other".to_owned())),
        ("detach", |_, id| {
            Intent::Write(LocalWrite::SwitchDetached(id("other")))
        }),
        ("new branch", |_, _| {
            Intent::Write(LocalWrite::CreateBranch {
                name: "new".to_owned(),
                at: Some("other".to_owned()),
                switch: true,
            })
        }),
        ("merge", |_, _| {
            Intent::Write(LocalWrite::Merge {
                what: "refs/heads/other".to_owned(),
                mode: MergeMode::Default,
            })
        }),
        ("rebase", |_, _| {
            Intent::Write(LocalWrite::Rebase {
                onto: "refs/heads/other".to_owned(),
            })
        }),
        ("pull", |s, _| {
            s.git(&["branch", "--quiet", "--set-upstream-to=other"]);
            Intent::Write(LocalWrite::IntegrateUpstream(PullMode::Merge))
        }),
        ("cherry-pick", |_, id| {
            Intent::Write(LocalWrite::CherryPick(vec![id("other")]))
        }),
        ("revert", |_, id| {
            Intent::Write(LocalWrite::Revert(vec![id("takes")]))
        }),
    ];
    for (what, ask) in asks {
        let mut s = sandbox();
        let intent = ask(&s, &|name| id(&s, name));
        let job = s.send(intent);
        assert_eq!(job.state, JobState::Done(Ok(())), "{what}: {}", job.output);
        assert_eq!(s.read(".env"), "committed\n", "{what}");
        // Seen red: git had written over it, and nothing said so or had it any more.
        let restore = job.restore_discarded();
        let restore = restore.unwrap_or_else(|| panic!("{what} offers nothing back"));
        if let Some(undo) = job.undo() {
            assert_eq!(s.send(undo.intent).state, JobState::Done(Ok(())), "{what}");
            assert_eq!(s.send(restore).state, JobState::Done(Ok(())), "{what}");
            assert_eq!(s.read(".env"), "mine\n", "{what}");
            assert_eq!(s.read("build/output"), "of an hour\n", "{what}");
        }
    }
}

#[test]
fn a_repository_that_git_ignores_never_goes_with_a_switch() {
    let mut s = Sandbox::new(&[(".gitignore", "/lib\n")]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    s.put("lib", "a file\n");
    s.git(&["add", "--force", "lib"]);
    s.git(&["commit", "--quiet", "-m", "lib"]);
    s.git(&["switch", "--quiet", "main"]);
    let lib = s.repo.join("lib");
    s.git(&["init", "--quiet", "lib"]);
    s.put("lib/work", "of a week\n");
    git(&lib, &["add", "work"]);
    git(&lib, &["commit", "--quiet", "-m", "work"]);
    let job = s.send(Intent::Switch("other".to_owned()));
    // Seen red: git deleted it, with its history.
    let JobState::Done(Err(error)) = &job.state else {
        panic!("it should have failed: {job:?}");
    };
    assert!(error.contains("the repository in lib"), "{error}");
    assert_eq!(s.read("lib/work"), "of a week\n");
}
