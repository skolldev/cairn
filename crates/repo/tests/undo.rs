//! What a Job did, taken back through the Undo its Snapshot offers, and what moved HEAD before,
//! in the terminal too.

mod common;

use cairn_repo::{
    CommitRequest, HeadAction, HeadMove, Intent, JobSnapshot, JobState, LocalWrite, MergeMode,
    PullMode, RefName, Refs, ResetMode, Snapshot, StashRef,
};
use common::sandbox::{Sandbox, Session, local, on_branch, paths};
use common::{current_branch, git};

fn commit(message: &str) -> LocalWrite {
    LocalWrite::Commit(CommitRequest {
        message: message.to_owned(),
        ..Default::default()
    })
}

/// Runs `intent`, which must succeed, and returns its Job.
#[track_caller]
fn done(session: &mut Session, intent: Intent) -> std::sync::Arc<JobSnapshot> {
    let job = session.send(intent);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    job
}

/// Takes back what `job` did, by an offer that says `what`.
#[track_caller]
fn undo(session: &mut Session, job: &JobSnapshot, what: &str) -> std::sync::Arc<JobSnapshot> {
    let undo = job.undo().expect("an Undo");
    assert_eq!(undo.what, what);
    done(session, undo.intent)
}

/// Tries to take back what `job` did, which must fail, and returns why.
#[track_caller]
fn refused(session: &mut Session, job: &JobSnapshot) -> String {
    let undone = session.send(job.undo().expect("an Undo").intent);
    match &undone.state {
        JobState::Done(Err(error)) => error.clone(),
        other => panic!("it must fail: {other:?}"),
    }
}

/// Everything a user could lose: HEAD, its branch, the index and the files.
fn everything(sandbox: &Sandbox) -> [String; 4] {
    [
        sandbox.git(&["rev-parse", "--symbolic-full-name", "HEAD"]),
        sandbox.git(&["rev-parse", "HEAD"]),
        sandbox.git(&["ls-files", "--stage"]),
        sandbox.git(&["status", "--porcelain=v1", "--untracked-files=all"])
            + &sandbox.read("file.txt"),
    ]
}

#[test]
fn an_undone_commit_is_staged_again_with_its_message() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("file.txt", "two\n");
    sandbox.write("new.txt", "new\n");
    session.succeeds(LocalWrite::Stage(paths(&["file.txt", "new.txt"])));
    sandbox.write("file.txt", "three\n");
    let before = everything(&sandbox);
    let job = done(
        &mut session,
        Intent::Write(commit("Zwei Änderungen\n\nund mehr")),
    );
    let after = everything(&sandbox);

    let undone = undo(&mut session, &job, "Undo commit");
    assert_eq!(everything(&sandbox), before);
    session.state_where("the message", |state| {
        state.prepared_message.as_deref() == Some("Zwei Änderungen\n\nund mehr")
    });

    // And forward again, where the message is the commit's.
    let redone = undo(&mut session, &undone, "Redo commit");
    assert_eq!(everything(&sandbox), after);
    session.state_where("no message", |state| state.prepared_message.is_none());
    undo(&mut session, &redone, "Undo commit");
    assert_eq!(everything(&sandbox), before);
}

#[test]
fn the_first_commit_can_be_undone_and_redone() {
    let sandbox = Sandbox::empty();
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("file.txt", "one\n");
    session.succeeds(LocalWrite::StageAll);
    let staged = sandbox.git(&["ls-files", "--stage"]);
    let job = done(&mut session, Intent::Write(commit("one")));
    let first = sandbox.id("HEAD");

    let undone = undo(&mut session, &job, "Undo commit");
    assert_eq!(current_branch(&sandbox.repo), "refs/heads/main");
    assert_eq!(sandbox.git(&["for-each-ref"]), "");
    assert_eq!(sandbox.git(&["ls-files", "--stage"]), staged);
    session.state_where("the message", |s| {
        s.prepared_message.as_deref() == Some("one")
    });
    undo(&mut session, &undone, "Redo commit");
    assert_eq!(sandbox.id("HEAD"), first);
    assert!(sandbox.is_clean());
}

#[test]
fn an_undone_amend_brings_the_old_commit_back() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("file.txt", "two\n");
    session.succeeds(LocalWrite::StageAll);
    let before = everything(&sandbox);
    let amend = LocalWrite::Commit(CommitRequest {
        message: "one and two".to_owned(),
        amend: true,
        ..Default::default()
    });
    let job = done(&mut session, Intent::Write(amend));
    undo(&mut session, &job, "Undo amend");
    assert_eq!(everything(&sandbox), before);
    assert_eq!(sandbox.subjects(), ["one"]);
}

#[test]
fn an_undo_is_refused_once_the_repository_has_moved_on() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("file.txt", "two\n");
    session.succeeds(LocalWrite::StageAll);
    let job = done(&mut session, Intent::Write(commit("two")));

    sandbox.commit("file.txt", "three\n", "three");
    let before = everything(&sandbox);
    let error = refused(&mut session, &job);
    assert!(error.contains("main has moved on"), "{error}");
    assert_eq!(everything(&sandbox), before);

    // On another branch at the very same commit.
    sandbox.git(&["reset", "--quiet", "--hard", "HEAD~1"]);
    sandbox.git(&["switch", "--quiet", "-c", "other"]);
    let error = refused(&mut session, &job);
    assert!(error.contains("on other now, and not on main"), "{error}");
    sandbox.git(&["switch", "--quiet", "main"]);

    // In the middle of a merge, whose resolution a reset would forget.
    sandbox.git(&["switch", "--quiet", "-c", "topic", "HEAD~1"]);
    sandbox.commit("file.txt", "topic\n", "on topic");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.git_stops(&["merge", "topic"]);
    let error = refused(&mut session, &job);
    assert!(error.contains("in the middle of a merge"), "{error}");
    assert!(sandbox.repo.join(".git/MERGE_HEAD").exists());
}

/// `main` and `topic` each with a commit in a file of its own, and changes nobody has committed.
fn beside() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.commit("wip.txt", "one\n", "wip");
    sandbox.git(&["switch", "--quiet", "-c", "topic"]);
    sandbox.commit("topic.txt", "topic\n", "on topic");
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.commit("main.txt", "main\n", "on main");
    sandbox.write("wip.txt", "uncommitted\n");
    sandbox.write("untracked.txt", "uncommitted\n");
    sandbox
}

#[test]
fn whatever_moved_the_branch_is_undone_around_uncommitted_changes() {
    let sandbox = beside();
    let mut session = Session::open(&sandbox.repo);
    let topic = sandbox.id("topic");
    let one = sandbox.id("main~2");
    let merge = LocalWrite::Merge {
        what: "topic".to_owned(),
        mode: MergeMode::Default,
    };
    let reset = |mode| LocalWrite::Reset {
        to: one.clone(),
        mode,
    };
    for (write, what) in [
        (merge, "Undo merge"),
        (
            LocalWrite::CherryPick(vec![topic.clone()]),
            "Undo cherry-pick",
        ),
        (LocalWrite::Revert(vec![sandbox.id("main")]), "Undo revert"),
        (reset(ResetMode::Soft), "Undo reset"),
        (reset(ResetMode::Mixed), "Undo reset"),
    ] {
        let before = everything(&sandbox);
        let job = done(&mut session, Intent::Write(write.clone()));
        let after = everything(&sandbox);
        assert_ne!(before, after, "{write:?}");
        let undone = undo(&mut session, &job, what);
        assert_eq!(everything(&sandbox), before, "{write:?}");
        undo(&mut session, &undone, &what.replace("Undo", "Redo"));
        assert_eq!(everything(&sandbox), after, "{write:?}");
        sandbox.git(&["reset", "--quiet", "--soft", &before[1]]);
        sandbox.git(&["reset", "--quiet"]);
        for file in ["topic.txt", "main.txt"] {
            let _ = std::fs::remove_file(sandbox.repo.join(file));
        }
        sandbox.git(&["checkout", "--quiet", "HEAD", "--", "main.txt"]);
        assert_eq!(everything(&sandbox), before, "set back for the next");
    }

    // A hard reset takes uncommitted changes, as its confirmation says, and an Undo can bring
    // back only the commits.
    let job = done(&mut session, Intent::Write(reset(ResetMode::Hard)));
    undo(&mut session, &job, "Undo reset");
    assert_eq!(sandbox.subjects(), ["on main", "wip", "one"]);
    assert_eq!(sandbox.read("main.txt"), "main\n");
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "?? untracked.txt");
}

#[test]
fn uncommitted_work_an_undo_would_lose_stops_it() {
    let sandbox = beside();
    let mut session = Session::open(&sandbox.repo);
    let merge = LocalWrite::Merge {
        what: "topic".to_owned(),
        mode: MergeMode::Default,
    };
    let job = done(&mut session, Intent::Write(merge));

    // A file the merge brought, changed since.
    sandbox.write("topic.txt", "changed since\n");
    let before = everything(&sandbox);
    let error = refused(&mut session, &job);
    assert!(error.contains("topic.txt"), "{error}");
    assert_eq!(everything(&sandbox), before);
    sandbox.git(&["restore", "topic.txt"]);

    // Two versions of one file, of which `git reset --keep` keeps the one in the worktree. Seen
    // red without the check.
    sandbox.git(&["add", "wip.txt"]);
    sandbox.write("wip.txt", "changed again\n");
    let before = everything(&sandbox);
    let error = refused(&mut session, &job);
    assert!(error.contains("wip.txt"), "{error}");
    assert_eq!(everything(&sandbox), before);

    // Staged and the same in the worktree is safe there, though it isn't staged any more.
    sandbox.git(&["add", "wip.txt"]);
    undo(&mut session, &job, "Undo merge");
    assert_eq!(sandbox.read("wip.txt"), "changed again\n");

    // After a mixed reset, what was staged since is only in the index.
    let mixed = LocalWrite::Reset {
        to: sandbox.id("HEAD~1"),
        mode: ResetMode::Mixed,
    };
    let job = done(&mut session, Intent::Write(mixed));
    sandbox.git(&["add", "wip.txt"]);
    sandbox.write("wip.txt", "and again\n");
    let before = everything(&sandbox);
    let error = refused(&mut session, &job);
    assert!(error.contains("wip.txt"), "{error}");
    assert_eq!(everything(&sandbox), before);
}

#[test]
fn a_rebase_that_stopped_is_undone_from_its_beginning() {
    for backend in ["merge", "apply"] {
        let sandbox = Sandbox::diverged();
        sandbox.git(&["config", "rebase.backend", backend]);
        sandbox.git(&["switch", "--quiet", "topic"]);
        sandbox.commit("last.txt", "last\n", "last");
        let before = everything(&sandbox);
        let mut session = Session::open(&sandbox.repo);
        let job = session.write(LocalWrite::Rebase {
            onto: "main".to_owned(),
        });
        assert!(matches!(job.state, JobState::Done(Err(_))), "{job:?}");
        assert!(job.undo().is_none(), "an Abort does that");
        sandbox.write("file.txt", "both\n");
        session.succeeds(LocalWrite::StageAll);
        let job = done(
            &mut session,
            Intent::Write(LocalWrite::Continue { message: None }),
        );
        assert_eq!(sandbox.subjects(), ["last", "on topic", "on main", "one"]);
        undo(&mut session, &job, "Undo rebase");
        assert_eq!(everything(&sandbox), before, "{backend}");
    }
}

#[test]
fn a_conflicted_merge_that_was_committed_is_undone_as_a_merge() {
    // By Continue, and by the commit box.
    for write in [LocalWrite::Continue { message: None }, commit("merged")] {
        let sandbox = Sandbox::diverged();
        let before = everything(&sandbox);
        let mut session = Session::open(&sandbox.repo);
        let merge = LocalWrite::Merge {
            what: "topic".to_owned(),
            mode: MergeMode::Default,
        };
        assert!(matches!(session.write(merge).state, JobState::Done(Err(_))));
        sandbox.write("file.txt", "both\n");
        session.succeeds(LocalWrite::StageAll);
        let job = done(&mut session, Intent::Write(write));
        assert_eq!(
            sandbox.git(&["rev-parse", "HEAD^2"]),
            sandbox.id("topic").as_str()
        );
        undo(&mut session, &job, "Undo merge");
        assert_eq!(everything(&sandbox), before);
    }
}

#[test]
fn a_pull_that_moved_the_branch_is_undone_and_one_that_did_not_offers_nothing() {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["branch", "--quiet", "--set-upstream-to=topic"]);
    let before = everything(&sandbox);
    let mut session = Session::open(&sandbox.repo);
    session.send(Intent::Pull(PullMode::FastForwardOnly));
    sandbox.git(&["reset", "--quiet", "--hard", "topic~1"]);
    let job = session.send(Intent::Pull(PullMode::FastForwardOnly));
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    undo(&mut session, &job, "Undo pull");
    assert_eq!(sandbox.id("HEAD"), sandbox.id("topic~1"));

    sandbox.git(&["reset", "--quiet", "--hard", "topic"]);
    let job = session.send(Intent::Pull(PullMode::FastForwardOnly));
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert!(job.undo().is_none());
    assert_ne!(everything(&sandbox), before);
}

#[test]
fn switches_go_back_to_where_they_came_from() {
    let sandbox = beside();
    let main = everything(&sandbox);
    let mut session = Session::open(&sandbox.repo);
    let job = done(&mut session, Intent::Switch("topic".to_owned()));
    let back = undo(&mut session, &job, "Switch back to main");
    assert_eq!(everything(&sandbox), main);
    undo(&mut session, &back, "Switch back to topic");

    let first = sandbox.id("main~1");
    let job = done(
        &mut session,
        Intent::Write(LocalWrite::SwitchDetached(first.clone())),
    );
    undo(&mut session, &job, "Switch back to topic");
    sandbox.git(&["switch", "--quiet", "--detach", first.as_str()]);
    let job = done(&mut session, Intent::Switch("topic".to_owned()));
    let back = undo(
        &mut session,
        &job,
        &format!("Switch back to {}", first.short(7)),
    );
    assert_eq!(sandbox.id("HEAD"), first);

    // A commit made there meanwhile has no other name.
    sandbox.write("on nothing.txt", "x\n");
    sandbox.git(&["add", "on nothing.txt"]);
    sandbox.git(&["commit", "--quiet", "-m", "on nothing"]);
    let error = refused(&mut session, &back);
    assert!(error.contains("HEAD has moved on"), "{error}");
}

#[test]
fn a_branch_made_by_mistake_goes_again_unless_it_has_commits() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    for switch in [true, false] {
        let create = LocalWrite::CreateBranch {
            name: "new".to_owned(),
            at: None,
            switch,
        };
        let what = if switch {
            "Switch back to main"
        } else {
            "Delete the new branch new"
        };
        let job = done(&mut session, Intent::Write(create.clone()));
        undo(&mut session, &job, what);
        assert_eq!(current_branch(&sandbox.repo), "refs/heads/main");
        assert_eq!(
            sandbox.git(&["branch", "--format=%(refname:short)"]),
            "main"
        );

        let job = done(&mut session, Intent::Write(create));
        sandbox.git(&["switch", "--quiet", "new"]);
        sandbox.commit("file.txt", "two\n", "two");
        let error = refused(&mut session, &job);
        assert!(error.contains("new has"), "{error}");
        sandbox.git(&["switch", "--quiet", "main"]);
        sandbox.git(&["branch", "--quiet", "-D", "new"]);
    }
}

#[test]
fn a_deleted_branch_comes_back_with_its_upstream() {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["branch", "--quiet", "--set-upstream-to=main", "topic"]);
    sandbox.git(&["config", "branch.topic.description", "two\nlines"]);
    sandbox.git(&["branch", "topic.2"]);
    sandbox.git(&["config", "branch.topic.2.description", "another's"]);
    let config = sandbox.git(&["config", "--local", "--list"]);
    let tip = sandbox.id("topic");
    let mut session = Session::open(&sandbox.repo);
    let delete = LocalWrite::DeleteBranch {
        name: "topic".to_owned(),
        force: true,
    };
    let job = done(&mut session, Intent::Write(delete));
    session.refs_where("no topic", |refs| local(refs, "topic").is_none());
    undo(&mut session, &job, "Bring back the branch topic");
    session.refs_where("topic", |refs| {
        local(refs, "topic").is_some_and(|topic| {
            topic.target == tip
                && topic.upstream.as_ref().map(|u| &u.name)
                    == Some(&RefName::new("refs/heads/main"))
        })
    });
    let sorted = |config: String| {
        let mut lines: Vec<String> = config.lines().map(str::to_owned).collect();
        lines.sort();
        lines
    };
    assert_eq!(
        sorted(sandbox.git(&["config", "--local", "--list"])),
        sorted(config)
    );

    let error = refused(&mut session, &job);
    assert!(error.contains("There is a branch topic again"), "{error}");
}

#[test]
fn a_renamed_branch_a_deleted_tag_and_a_dropped_stash_come_back() {
    let sandbox = Sandbox::new();
    sandbox.git(&["tag", "-a", "-m", "First", "v1"]);
    sandbox.git(&["tag", "light"]);
    let tags = sandbox.git(&["for-each-ref", "refs/tags/"]);
    let mut session = Session::open(&sandbox.repo);
    for tag in ["v1", "light"] {
        let job = done(
            &mut session,
            Intent::Write(LocalWrite::DeleteTag(tag.to_owned())),
        );
        undo(&mut session, &job, &format!("Bring back the tag {tag}"));
        let error = refused(&mut session, &job);
        assert!(error.contains("There is a tag"), "{error}");
    }
    assert_eq!(sandbox.git(&["for-each-ref", "refs/tags/"]), tags);

    let rename = LocalWrite::RenameBranch {
        from: "main".to_owned(),
        to: "trunk".to_owned(),
    };
    let job = done(&mut session, Intent::Write(rename));
    undo(&mut session, &job, "Rename trunk back to main");
    assert_eq!(current_branch(&sandbox.repo), "refs/heads/main");

    for message in ["older", "a message: with 'quotes'"] {
        sandbox.write("file.txt", message);
        sandbox.git(&["stash", "push", "--quiet", "-m", message]);
    }
    let refs = session.refs_where("the stashes", |refs| refs.stashes.len() == 2);
    let drop = LocalWrite::StashDrop(StashRef {
        index: 0,
        target: refs.stashes[0].target.clone(),
    });
    let job = done(&mut session, Intent::Write(drop));
    session.refs_where("one stash", |refs| refs.stashes.len() == 1);
    undo(&mut session, &job, "Bring back the stash");
    session.refs_where("the same stashes", |now| now.stashes == refs.stashes);
    assert!(refused(&mut session, &job).contains("still listed"));
}

#[test]
fn a_discard_is_offered_back_the_same_way() {
    let sandbox = Sandbox::new();
    sandbox.write("file.txt", "changed\n");
    let mut session = Session::open(&sandbox.repo);
    let discard = LocalWrite::Discard(paths(&["file.txt"]));
    let job = done(&mut session, Intent::Write(discard));
    undo(&mut session, &job, "Bring back what was discarded");
    assert_eq!(sandbox.read("file.txt"), "changed\n");
}

/// Waits until the newest list of HEAD's moves is one `done` accepts.
fn moves_where(
    session: &mut Session,
    what: &str,
    done: impl Fn(&[HeadMove]) -> bool,
) -> Vec<HeadMove> {
    session.until(what, |seen| {
        let newest = seen.all.iter().rev().find_map(|s| match s {
            Snapshot::HeadMoves(moves) => moves.result.as_ref().ok(),
            _ => None,
        })?;
        done(newest).then(|| newest.clone())
    })
}

fn refs(session: &mut Session, sandbox: &Sandbox) -> Refs {
    let at = sandbox.id("HEAD");
    let on = current_branch(&sandbox.repo);
    session.refs_where("where HEAD is", |refs| {
        on_branch(refs, on.strip_prefix("refs/heads/").unwrap())
            && refs
                .local
                .iter()
                .any(|b| b.name.as_str() == on && b.target == at)
    })
}

#[test]
fn what_moved_head_is_listed_a_rebase_as_one() {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["switch", "--quiet", "topic"]);
    sandbox.commit("last.txt", "last\n", "last: with a colon");
    let before = sandbox.id("HEAD");
    sandbox.git_stops(&["rebase", "main"]);
    sandbox.write("file.txt", "both\n");
    sandbox.git(&["commit", "--quiet", "-am", "both"]);
    sandbox.git(&["rebase", "--continue"]);
    let rebased = sandbox.id("HEAD");
    sandbox.git(&["commit", "--quiet", "--amend", "-m", "amended"]);
    sandbox.git(&["switch", "--quiet", "--detach", "main"]);
    sandbox.git(&["switch", "--quiet", "main"]);
    sandbox.git(&["merge", "--quiet", "--ff-only", "topic"]);
    sandbox.git(&["reset", "--quiet", "--hard", "HEAD~1"]);
    sandbox.git(&["branch", "-m", "trunk"]);

    let mut session = Session::open(&sandbox.repo);
    session.harness.service.send(Intent::ShowHeadMoves(50));
    let moves = moves_where(&mut session, "the moves", |moves| !moves.is_empty());
    let shown: Vec<(String, Option<&str>)> = moves
        .iter()
        .filter(|m| !matches!(m.action, HeadAction::Other(_)))
        .map(|m| (format!("{:?}: {}", m.action, m.detail), m.branch.as_deref()))
        .collect();
    let main = sandbox.id("trunk");
    let shown: Vec<(&str, Option<&str>)> = shown.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    let id = sandbox.git(&["rev-parse", "topic~2"]);
    let switch = |from: &str, to: &str| {
        format!("Switch {{ from: {from:?}, to: {to:?} }}: moving from {from} to {to}")
    };
    assert_eq!(
        shown,
        [
            ("Reset: moving to HEAD~1", Some("main")),
            ("Merge: topic", Some("main")),
            (&switch(&id, "main"), Some("main")),
            (&switch("topic", "main"), None),
            ("Amend: amended", Some("topic")),
            ("Rebase: returning to refs/heads/topic", Some("topic")),
            ("Commit: last: with a colon", Some("topic")),
            (&switch("main", "topic"), Some("topic")),
            ("Commit: on main", Some("main")),
            (&switch("topic", "main"), Some("main")),
            ("Commit: on topic", Some("topic")),
            (&switch("main", "topic"), Some("topic")),
            ("Commit: one", Some("main")),
        ]
    );
    let rebase = moves
        .iter()
        .find(|m| m.action == HeadAction::Rebase)
        .unwrap();
    assert_eq!(
        (rebase.from.as_ref(), &rebase.to),
        (Some(&before), &rebased)
    );
    assert_eq!(moves.last().unwrap().from, None);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(
        (now - 600..=now + 5).contains(&moves[0].at),
        "{}",
        moves[0].at
    );

    // Fewer when asked for fewer, and new ones as they come.
    session.harness.service.send(Intent::ShowHeadMoves(2));
    moves_where(&mut session, "two", |moves| moves.len() == 2);
    sandbox.commit("file.txt", "more\n", "more");
    moves_where(&mut session, "the new commit", |moves| {
        moves[0].action == HeadAction::Commit
            && moves[0].detail == "more"
            && moves[0].from == Some(main.clone())
    });
}

#[test]
fn a_command_in_the_terminal_is_undone_and_any_earlier_place_gone_back_to() {
    let sandbox = Sandbox::diverged();
    let mut session = Session::open(&sandbox.repo);
    session.harness.service.send(Intent::ShowHeadMoves(50));
    let first = sandbox.id("main~1");
    let main = sandbox.id("main");
    let topic = sandbox.id("topic");

    // The last thing, whatever it was.
    let last = moves_where(&mut session, "the moves", |moves| !moves.is_empty());
    let now = refs(&mut session, &sandbox);
    let undo = last[0].undo(&now).unwrap();
    assert_eq!(undo.what, "Undo commit");
    assert!(last[1].undo(&now).is_none(), "not the last");
    done(&mut session, undo.intent);
    assert_eq!(sandbox.id("HEAD"), first);
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "M  file.txt");
    sandbox.git(&["restore", "--staged", "--worktree", "file.txt"]);

    // To where the same branch was.
    let now = refs(&mut session, &sandbox);
    let back = last[0].go_back(&now).unwrap();
    assert_eq!(back.what, format!("Move main back to {}", main.short(7)));
    done(&mut session, back.intent);
    assert_eq!(sandbox.id("main"), main);
    let now = refs(&mut session, &sandbox);
    assert!(last[0].go_back(&now).is_none(), "it is there");

    // To another branch that is still there, and then to a commit it has left behind.
    let on_topic = last.iter().find(|m| m.to == topic).unwrap();
    let back = on_topic.go_back(&now).unwrap();
    assert_eq!(back.what, "Switch back to topic");
    done(&mut session, back.intent);
    assert_eq!(current_branch(&sandbox.repo), "refs/heads/topic");
    let moved = moves_where(
        &mut session,
        "the switch",
        // The branch too: a read between git's two writes still has the old one.
        |moves| {
            matches!(&moves[0].action, HeadAction::Switch { to, .. } if to == "topic")
                && moves[0].branch.as_deref() == Some("topic")
        },
    );
    let now = refs(&mut session, &sandbox);
    assert_eq!(moved[0].undo(&now).unwrap().what, "Switch back to main");
    git(&sandbox.repo, &["switch", "--quiet", "main"]);
    git(&sandbox.repo, &["branch", "--quiet", "-f", "topic", "main"]);
    session.refs_where("topic moved", |refs| {
        local(refs, "topic").unwrap().target == main
    });
    let now = refs(&mut session, &sandbox);
    let back = on_topic.go_back(&now).unwrap();
    assert_eq!(back.what, format!("Check out {}", topic.short(7)));
    done(&mut session, back.intent);
    assert_eq!(sandbox.id("HEAD"), topic);
    assert_eq!(sandbox.id("topic"), main);
}

#[test]
fn before_the_first_commit_nothing_has_moved_head() {
    let sandbox = Sandbox::empty();
    let mut session = Session::open(&sandbox.repo);
    session.harness.service.send(Intent::ShowHeadMoves(10));
    moves_where(&mut session, "no moves", |moves| moves.is_empty());
}
