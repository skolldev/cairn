//! What git is in the middle of, the message it prepared, the remotes and the user, read at an
//! Open and again whenever the terminal changes one of them.

mod common;

use std::path::{Path, PathBuf};

use cairn_repo::{InProgress, LocalWrite, Oid, RepoState, Snapshot};
use common::sandbox::{Sandbox, Session, local, on_branch};
use common::{assert_filesystem_events_available, git, git_output, git_read};

/// Runs a git that stops partway in `repo`.
fn stops(repo: &Path, args: &[&str]) {
    let out = git_output(repo, args);
    assert!(!out.status.success(), "git {args:?} was meant to stop");
}

/// The state an Open of `repo` reads.
fn state_of(repo: &Path) -> RepoState {
    Session::open(repo).state_where("a state", |_| true)
}

/// Starts and ends each operation from a terminal in `repo`, on a branch that clashes with
/// `topic`, and waits for each start and end to show.
fn assert_the_terminals_operations_show(repo: &Path, session: &mut Session, branch: &str) {
    let topic = Oid::from_hex(git(repo, &["rev-parse", "topic"]).trim());
    let head = Oid::from_hex(git(repo, &["rev-parse", "HEAD"]).trim());
    let before = Oid::from_hex(git(repo, &["rev-parse", "HEAD~1"]).trim());
    let operations: [(&[&str], &[&str], InProgress); 5] = [
        (
            &["merge", "topic"],
            &["merge", "--abort"],
            InProgress::Merge,
        ),
        (
            &["cherry-pick", "topic"],
            &["cherry-pick", "--abort"],
            InProgress::CherryPick {
                commit: topic.clone(),
            },
        ),
        (
            &["revert", "--no-edit", "HEAD~1"],
            &["revert", "--abort"],
            InProgress::Revert { commit: before },
        ),
        (
            &["rebase", "topic"],
            &["rebase", "--abort"],
            InProgress::Rebase {
                branch: Some(branch.to_owned()),
                onto: Some(topic.clone()),
                step: 1,
                total: 1,
            },
        ),
        (
            &["-c", "rebase.backend=apply", "rebase", "topic"],
            &["rebase", "--abort"],
            InProgress::Rebase {
                branch: Some(branch.to_owned()),
                onto: Some(topic),
                step: 1,
                total: 1,
            },
        ),
    ];
    for (start, end, expected) in operations {
        stops(repo, start);
        session.state_where(&format!("{start:?}"), |s| {
            s.in_progress.as_ref() == Some(&expected)
        });
        git(repo, end);
        session.state_where(&format!("{end:?}"), |s| s.in_progress.is_none());
    }
    git(repo, &["bisect", "start"]);
    session.state_where("a bisect", |s| s.in_progress == Some(InProgress::Bisect));
    git(repo, &["bisect", "reset"]);
    session.state_where("the bisect's end", |s| s.in_progress.is_none());
    assert_eq!(git(repo, &["rev-parse", "HEAD"]).trim(), head.as_str());
}

/// [`Sandbox::diverged`] with one more commit below, so that reverting HEAD~1 clashes too.
fn clashing() -> Sandbox {
    let sandbox = Sandbox::empty();
    sandbox.commit("file.txt", "zero\n", "zero");
    sandbox.commit("file.txt", "one\n", "one");
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    sandbox.commit("file.txt", "topic\n", "on topic");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("file.txt", "main\n", "on main");
    sandbox
}

/// A linked worktree of `sandbox` on `linked`, a branch at `main`.
fn link(sandbox: &Sandbox) -> PathBuf {
    let linked = sandbox.dir.path().join("linked");
    let path = linked.to_str().unwrap();
    sandbox.git(&["worktree", "add", "--quiet", "-b", "linked", path, "main"]);
    linked
}

#[test]
fn what_the_terminal_starts_and_ends_shows() {
    let sandbox = clashing();
    assert_filesystem_events_available(&sandbox.repo);
    let mut session = Session::open(&sandbox.repo);
    assert_the_terminals_operations_show(&sandbox.repo, &mut session, "main");
}

#[test]
fn a_linked_worktree_shows_its_own_operations_and_not_the_main_ones() {
    let sandbox = clashing();
    let linked = link(&sandbox);
    assert_filesystem_events_available(&linked);
    let mut session = Session::open(&linked);

    // The main worktree's merge is under way during every one of them.
    stops(&sandbox.repo, &["merge", "topic"]);
    assert_eq!(state_of(&sandbox.repo).in_progress, Some(InProgress::Merge));
    assert_the_terminals_operations_show(&linked, &mut session, "linked");
}

// Seen red: with `rebase-merge` taken out of `classify_path`, the new step never shows.
#[test]
fn a_step_that_changes_only_msgnum_shows() {
    let sandbox = clashing();
    assert_filesystem_events_available(&sandbox.repo);
    // From a detached HEAD, which no branch follows.
    sandbox.git(&["switch", "--quiet", "--detach"]);
    stops(&sandbox.repo, &["rebase", "topic"]);
    let mut session = Session::open(&sandbox.repo);
    let onto = sandbox.id("topic");
    let at = |step| InProgress::Rebase {
        branch: None,
        onto: Some(onto.clone()),
        step,
        total: 1,
    };
    session.state_where("the first step", |s| s.in_progress == Some(at(1)));
    std::fs::write(sandbox.repo.join(".git/rebase-merge/msgnum"), "7\n").unwrap();
    session.state_where("the seventh", |s| s.in_progress == Some(at(7)));
}

#[test]
fn picks_whose_stopped_step_was_committed_in_the_terminal_are_still_in_progress() {
    let sandbox = clashing();
    sandbox.git(&["switch", "--quiet", "topic"]);
    let last = sandbox.commit("last.txt", "last\n", "last");
    sandbox.git(&["switch", "--quiet", "main"]);
    let topic = sandbox.id("topic~1");
    stops(
        &sandbox.repo,
        &["cherry-pick", topic.as_str(), last.as_str()],
    );
    sandbox.write("file.txt", "both\n");
    sandbox.git(&["commit", "--quiet", "-am", "by hand"]);

    let mut session = Session::open(&sandbox.repo);
    let state = session.state_where("the picks", |s| s.in_progress.is_some());
    assert_eq!(
        state.in_progress,
        Some(InProgress::CherryPick { commit: topic })
    );
    session.succeeds(LocalWrite::Continue { message: None });
    session.state_where("their end", |s| s.in_progress.is_none());
    assert_eq!(sandbox.subjects()[..2], ["last", "by hand"]);
}

// git as the oracle: what `git commit` makes of the same files, with an editor that changes
// nothing and no help text for the user of one.
#[test]
fn the_prepared_message_is_what_git_would_commit() {
    let scissors = "# ------------------------ >8 ------------------------";
    let prepared = format!(
        "\n\nMerge branch 'topic'  \n\n\n; a semicolon\n# Conflicts:\n#\tfile.txt\n\nlast\t\n{scissors}\ncut\n\n"
    );
    for config in [
        &[][..],
        &[("commit.cleanup", "strip")],
        &[("commit.cleanup", "whitespace")],
        &[("commit.cleanup", "verbatim")],
        &[("commit.cleanup", "scissors")],
        &[("core.commentChar", ";")],
    ] {
        let sandbox = Sandbox::new();
        for (key, value) in config {
            sandbox.git(&["config", key, value]);
        }
        std::fs::write(sandbox.repo.join(".git/MERGE_MSG"), &prepared).unwrap();
        let state = state_of(&sandbox.repo);
        let out = git_output(
            &sandbox.repo,
            &[
                "-c",
                "commit.status=false",
                "commit",
                "--quiet",
                "--allow-empty",
            ],
        );
        assert!(out.status.success(), "{}", out.stderr_text());
        let committed =
            String::from_utf8(git_read(&sandbox.repo, &["log", "-1", "--format=%B"])).unwrap();
        assert_eq!(
            state.prepared_message.as_deref().map(str::trim_end),
            Some(committed.trim_end()),
            "{config:?}"
        );
    }
}

#[test]
fn a_message_of_only_comments_is_no_message() {
    let sandbox = Sandbox::new();
    std::fs::write(
        sandbox.repo.join(".git/MERGE_MSG"),
        "\n# Conflicts:\n#\tx\n",
    )
    .unwrap();
    assert_eq!(state_of(&sandbox.repo).prepared_message, None);
}

#[test]
fn a_squash_that_conflicted_keeps_both_messages_git_wrote() {
    let sandbox = Sandbox::diverged();
    stops(&sandbox.repo, &["merge", "--squash", "topic"]);
    let state = state_of(&sandbox.repo);
    assert_eq!(state.in_progress, None);
    let message = state.prepared_message.unwrap();
    assert!(message.starts_with("Squashed commit"), "{message}");
    assert!(!message.contains("Conflicts"), "{message}");
}

/// Remotes in an order git doesn't sort, one with two URLs, one with none.
const REMOTES: &str = r#"
[remote "zoo"]
	url = https://ada:s3cret@example.invalid/zoo.git
[remote "none"]
	prune = true
[remote "Alps"]
	url = https://ada@example.invalid/alps.git
	url = https://second.invalid/alps.git
[remote "a/b.c"]
	url = ssh://git:p%40ss@example.invalid:2222/a@b.git
[remote "scp"]
	url = git@example.invalid:ada/x.git
[remote "token"]
	url = https://:token@example.invalid
[remote "at"]
	url = https://example.invalid/a:b@c
"#;

/// Over https no username shows, since `https://<token>@github.com` is a usual way to use one.
fn assert_the_remotes(state: &RepoState) {
    let remotes: Vec<_> = state
        .remotes
        .iter()
        .map(|r| (r.name.as_str(), r.url.as_str()))
        .collect();
    assert_eq!(
        remotes,
        [
            ("Alps", "https://example.invalid/alps.git"),
            ("a/b.c", "ssh://git@example.invalid:2222/a@b.git"),
            ("at", "https://example.invalid/a:b@c"),
            ("scp", "git@example.invalid:ada/x.git"),
            ("token", "https://example.invalid"),
            ("zoo", "https://example.invalid/zoo.git"),
        ]
    );
}

fn append_config(repo: &Path, text: &str) {
    let config = repo.join(".git/config");
    let old = std::fs::read_to_string(&config).unwrap();
    std::fs::write(config, old + text).unwrap();
}

#[test]
fn remotes_show_sorted_without_logins_and_follow_the_terminal() {
    let sandbox = Sandbox::new();
    assert_filesystem_events_available(&sandbox.repo);
    let mut session = Session::open(&sandbox.repo);
    append_config(&sandbox.repo, REMOTES);
    let state = session.state_where("the remotes", |s| s.remotes.len() == 6);
    assert_the_remotes(&state);
    assert_eq!(state.user_name.as_deref(), Some("Local User"));
    assert_eq!(state.user_email.as_deref(), Some("local@cairn.invalid"));

    sandbox.git(&["config", "--unset", "user.name"]);
    sandbox.git(&["config", "user.email", "new@cairn.invalid"]);
    session.state_where("the new user", |s| {
        s.user_name.is_none() && s.user_email.as_deref() == Some("new@cairn.invalid")
    });
}

// The pinned gix is built without SHA-256, so git itself answers for such a repository. Seen
// red: this fails with gix's error when a failed open is returned.
#[test]
fn where_gix_cant_open_the_repository_git_answers_the_same() {
    let sandbox = Sandbox::init(&["--object-format=sha256"]);
    sandbox.commit("file.txt", "one\n", "one");
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    let topic = sandbox.commit("file.txt", "topic\n", "on topic");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("file.txt", "main\n", "on main");
    append_config(&sandbox.repo, REMOTES);
    append_config(&sandbox.repo, "[core]\n\tcommentChar = \";\"\n");
    stops(&sandbox.repo, &["cherry-pick", topic.as_str()]);

    let state = state_of(&sandbox.repo);
    assert_eq!(
        state.in_progress,
        Some(InProgress::CherryPick { commit: topic })
    );
    assert_eq!(state.prepared_message.as_deref(), Some("on topic"));
    assert_the_remotes(&state);
    assert_eq!(state.user_name.as_deref(), Some("Local User"));
}

/// Waits until the newest Snapshot of every Slot shows the finished rebase, and checks that no
/// State read on the way failed.
fn assert_settles(sandbox: &Sandbox, session: &mut Session, commits: usize) {
    let tip = sandbox.id("HEAD");
    session.state_where("the rebase's end", |s| {
        s.in_progress.is_none() && s.prepared_message.is_none()
    });
    session.refs_where("the rebased branch", |refs| {
        on_branch(refs, "topic") && local(refs, "topic").is_some_and(|t| t.target == tip)
    });
    session.until("a clean status", |seen| {
        let newest = |list: fn(&Snapshot) -> Option<bool>| seen.all.iter().rev().find_map(list);
        let clean = newest(|s| match s {
            Snapshot::Staged(list) => Some(list.result.as_ref().is_ok_and(|l| l.is_empty())),
            _ => None,
        })? && newest(|s| match s {
            Snapshot::Unstaged(list) => Some(list.result.as_ref().is_ok_and(|l| l.is_empty())),
            _ => None,
        })? && newest(|s| match s {
            Snapshot::Untracked(list) => Some(list.result.as_ref().is_ok_and(|l| l.is_empty())),
            _ => None,
        })?;
        clean.then_some(())
    });
    assert_eq!(sandbox.subjects().len(), commits);
    for snapshot in &session.seen.all {
        if let Snapshot::State(state) = snapshot {
            assert!(state.result.is_ok(), "{state:?}");
        }
    }
    assert!(!sandbox.repo.join(".git/rebase-merge").exists());
}

#[test]
fn a_rebase_of_many_commits_ends_with_snapshots_of_its_end() {
    let sandbox = Sandbox::new();
    assert_filesystem_events_available(&sandbox.repo);
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    for n in 0..25 {
        sandbox.commit(&format!("{n}.txt"), "topic\n", &n.to_string());
    }
    let before = sandbox.id("HEAD");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("main.txt", "main\n", "on main");
    sandbox.git(&["switch", "--quiet", "topic"]);
    let mut session = Session::open(&sandbox.repo);

    session.succeeds(LocalWrite::Rebase {
        onto: "main".to_owned(),
    });
    assert_settles(&sandbox, &mut session, 27);

    for _ in 0..3 {
        sandbox.git(&["reset", "--quiet", "--hard", before.as_str()]);
        sandbox.git(&["rebase", "--quiet", "main"]);
        assert_settles(&sandbox, &mut session, 27);
    }
}

/// What a commit box needs to know, by gix, and by git where gix can't open the repository.
#[test]
fn what_a_commit_starts_from_is_read_and_followed() {
    for options in [&[][..], &["--object-format=sha256"]] {
        let sandbox = Sandbox::init(options);
        assert_filesystem_events_available(&sandbox.repo);
        let mut session = Session::open(&sandbox.repo);
        let state = session.state_where("a state", |_| true);
        assert!(state.has_identity && !state.signs_commits);
        assert_eq!(state.commit_template, None);
        assert_eq!(state.comment_prefix, "#");

        let whole = "\nTicket: \n\n; What, and why.\n# kept\n";
        sandbox.write("docs/template", whole);
        sandbox.git(&["config", "core.commentChar", ";"]);
        sandbox.git(&["config", "commit.gpgSign", "yes"]);
        sandbox.git(&["config", "commit.template", "docs/template"]);
        let state = session.state_where("the template", |s| s.commit_template.is_some());
        let template = state.commit_template.unwrap();
        assert_eq!(template.message, "Ticket:\n\n# kept");
        assert_eq!(template.whole, whole);
        assert_eq!((state.signs_commits, &*state.comment_prefix), (true, ";"));

        // In the user's home, and then nowhere.
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let name = format!("template-{}", options.len());
        std::fs::write(home.join(&name), "home\n").unwrap();
        sandbox.git(&["config", "commit.template", &format!("~/{name}")]);
        session.state_where("the one at home", |s| {
            s.commit_template
                .as_ref()
                .is_some_and(|t| t.message == "home")
        });
        sandbox.git(&["config", "commit.template", "gone"]);
        session.state_where("no template", |s| s.commit_template.is_none());

        // A flag with no value is on.
        sandbox.git(&["config", "--unset", "commit.gpgSign"]);
        session.state_where("no signing", |s| !s.signs_commits);
        append_config(&sandbox.repo, "[commit]\n\tgpgSign\n");
        session.state_where("signing", |s| s.signs_commits);
    }
}
