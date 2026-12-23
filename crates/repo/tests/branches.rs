//! Branches, tags and remotes as Local writes, and a detached HEAD.

mod common;

use cairn_repo::{Head, Intent, JobState, LocalWrite, Oid, RefName, Remote, SwitchTarget};
use common::sandbox::{Sandbox, Session, local, on_branch};
use common::{git, git_output};

fn create(name: &str, at: Option<&str>, switch: bool) -> LocalWrite {
    LocalWrite::CreateBranch {
        name: name.to_owned(),
        at: at.map(str::to_owned),
        switch,
    }
}

fn delete(name: &str, force: bool) -> LocalWrite {
    LocalWrite::DeleteBranch {
        name: name.to_owned(),
        force,
    }
}

fn rename(from: &str, to: &str) -> LocalWrite {
    LocalWrite::RenameBranch {
        from: from.to_owned(),
        to: to.to_owned(),
    }
}

/// A clone of a [`Sandbox`], whose `main` tracks `origin/main`.
fn cloned() -> (Sandbox, std::path::PathBuf) {
    let sandbox = Sandbox::new();
    let clone = sandbox.dir.path().join("clone");
    let from = sandbox.repo.to_str().unwrap();
    git(
        sandbox.dir.path(),
        &["clone", "--quiet", from, clone.to_str().unwrap()],
    );
    common::sandbox::identify(&clone);
    (sandbox, clone)
}

#[test]
fn a_branch_created_at_a_remote_one_tracks_nothing_until_an_upstream_is_set() {
    let (_sandbox, clone) = cloned();
    // The control: git's own default would track `origin/main` here.
    git(&clone, &["branch", "tracking", "origin/main"]);
    let mut session = Session::open(&clone);

    session.succeeds(create("topic", Some("origin/main"), false));
    let refs = session.refs_where("topic", |refs| local(refs, "topic").is_some());
    assert!(on_branch(&refs, "main"));
    assert!(local(&refs, "tracking").unwrap().upstream.is_some());
    assert_eq!(local(&refs, "topic").unwrap().upstream, None);
    // On disk too, because git writes the upstream after the branch. Seen red: without
    // `--no-track`, a Snapshot from in between still shows none.
    let tracked = git_output(&clone, &["config", "--get-regexp", "^branch\\.topic\\."]);
    assert!(tracked.stdout.is_empty(), "{tracked:?}");

    session.succeeds(create("switched", Some("refs/remotes/origin/main"), true));
    let refs = session.refs_where("HEAD on switched", |refs| on_branch(refs, "switched"));
    assert_eq!(local(&refs, "switched").unwrap().upstream, None);

    let origin_main = RefName::new("refs/remotes/origin/main");
    session.succeeds(LocalWrite::SetUpstream {
        branch: "topic".to_owned(),
        upstream: Some(origin_main.clone()),
    });
    let upstream = |refs: &cairn_repo::Refs| {
        let topic = local(refs, "topic").unwrap();
        topic
            .upstream
            .as_ref()
            .map(|upstream| upstream.name.clone())
    };
    session.refs_where("the upstream", |refs| {
        upstream(refs) == Some(origin_main.clone())
    });
    session.succeeds(LocalWrite::SetUpstream {
        branch: "topic".to_owned(),
        upstream: None,
    });
    session.refs_where("no upstream", |refs| upstream(refs).is_none());
}

#[test]
fn a_branch_can_start_at_any_commit_and_before_the_first() {
    let unborn = Sandbox::empty();
    let mut session = Session::open(&unborn.repo);
    session.succeeds(create("first", None, true));
    assert_eq!(unborn.git(&["symbolic-ref", "HEAD"]), "refs/heads/first");

    let sandbox = Sandbox::new();
    let one = sandbox.id("HEAD");
    sandbox.commit("file.txt", "two\n", "two");
    let mut session = Session::open(&sandbox.repo);
    session.succeeds(create("feature/old", Some(one.as_str()), false));
    assert_eq!(sandbox.id("refs/heads/feature/old"), one);
    session.succeeds(create("here", None, false));
    assert_eq!(sandbox.id("refs/heads/here"), sandbox.id("main"));
}

#[test]
fn a_name_git_refuses_makes_nothing_and_is_never_an_option() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    for name in ["-d", "--force", "has space", "HEAD", "a..b", ""] {
        for switch in [false, true] {
            let error = session.fails(create(name, None, switch));
            assert!(error.contains("not a valid branch name"), "{name}: {error}");
        }
        // git before 2.48 lets a tag be called HEAD.
        if name != "HEAD" {
            let error = session.fails(LocalWrite::CreateTag {
                name: name.to_owned(),
                at: None,
                message: None,
            });
            assert!(error.contains("not a valid tag name"), "{name}: {error}");
        }
    }
    let error = session.fails(rename("main", "-m"));
    assert!(error.contains("not a valid branch name"), "{error}");
    let error = session.fails(create("main", None, false));
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        sandbox.git(&["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
}

#[test]
fn renaming_a_branch_keeps_head_and_its_upstream() {
    let (_sandbox, clone) = cloned();
    git(&clone, &["branch", "other"]);
    let mut session = Session::open(&clone);

    session.succeeds(rename("main", "trunk"));
    // git moves the upstream after the branch, so a read in between sees none.
    let refs = session.refs_where("HEAD on trunk, with main's upstream", |refs| {
        let trunk = local(refs, "trunk").and_then(|trunk| trunk.upstream.as_ref());
        on_branch(refs, "trunk")
            && trunk.is_some_and(|u| u.name.as_str() == "refs/remotes/origin/main")
    });
    assert!(local(&refs, "main").is_none());

    session.succeeds(rename("other", "feature/other"));
    session.refs_where("feature/other", |refs| {
        local(refs, "feature/other").is_some() && local(refs, "other").is_none()
    });

    // Never over another branch.
    let error = session.fails(rename("feature/other", "trunk"));
    assert!(error.contains("already exists"), "{error}");
}

// Seen red on Windows: with `-m` alone, git says a branch named `Topic` already exists.
#[test]
fn a_branch_can_change_only_its_case() {
    let sandbox = Sandbox::new();
    sandbox.git(&["branch", "topic"]);
    let mut session = Session::open(&sandbox.repo);
    session.succeeds(rename("topic", "Topic"));
    let refs = session.refs_where("Topic", |refs| local(refs, "Topic").is_some());
    assert!(local(&refs, "topic").is_none());

    // Where the filesystem holds both, neither is lost.
    if sandbox.git(&["config", "--default=false", "core.ignorecase"]) == "false" {
        sandbox.git(&["branch", "topic"]);
        let error = session.fails(rename("topic", "Topic"));
        assert!(error.contains("already exists"), "{error}");
    }
}

#[test]
fn an_unmerged_branch_is_refused_and_recognised_until_the_delete_is_forced() {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["branch", "merged"]);
    let mut session = Session::open(&sandbox.repo);

    session.succeeds(delete("merged", false));

    let refused = session.write(delete("topic", false));
    // This pins git's words: reworded, nothing is offered.
    assert_eq!(refused.unmerged_branch(), Some("topic"), "{refused:?}");
    assert!(refused.stash_and_switch().is_none());

    for other in ["main", "missing"] {
        let failed = session.write(delete(other, false));
        assert!(matches!(failed.state, JobState::Done(Err(_))));
        assert_eq!(failed.unmerged_branch(), None, "{failed:?}");
    }

    session.succeeds(delete("topic", true));
    session.refs_where("only main", |refs| refs.local.len() == 1);
}

#[test]
fn a_detached_switch_moves_head_and_a_refusal_offers_a_stash_first() {
    let sandbox = Sandbox::new();
    let one = sandbox.id("HEAD");
    sandbox.commit("file.txt", "two\n", "two");
    let mut session = Session::open(&sandbox.repo);
    let detached = |refs: &cairn_repo::Refs, id: &Oid| matches!(&refs.head, Head::Detached { target } if target == id);

    sandbox.write("file.txt", "local\n");
    let refused = session.write(LocalWrite::SwitchDetached(one.clone()));
    let offer = refused.stash_and_switch().expect("a stash is offered");
    assert!(
        matches!(&offer, Intent::StashAndSwitch { to: SwitchTarget::Detached(id), untracked: false } if *id == one),
        "{offer:?}"
    );
    assert_eq!(sandbox.git(&["symbolic-ref", "HEAD"]), "refs/heads/main");

    let job = session.send(offer);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert!(job.follows.is_some());
    session.refs_where("a detached HEAD", |refs| {
        detached(refs, &one) && refs.stashes.len() == 1
    });
    assert_eq!(sandbox.read("file.txt"), "one\n");

    let missing = Oid::from_hex("1234567890123456789012345678901234567890");
    let failed = session.write(LocalWrite::SwitchDetached(missing));
    assert!(matches!(failed.state, JobState::Done(Err(_))));
    assert!(failed.stash_and_switch().is_none());
}

#[test]
fn a_new_branch_elsewhere_refused_for_local_changes_offers_a_stash_first_too() {
    let sandbox = Sandbox::new();
    sandbox.commit("file.txt", "two\n", "two");
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("file.txt", "local\n");

    let refused = session.write(create("fix", Some("main~1"), true));
    assert!(matches!(refused.state, JobState::Done(Err(_))));
    let offer = refused.stash_and_switch().expect("a stash is offered");
    let job = session.send(offer);

    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    session.refs_where("HEAD on fix", |refs| {
        on_branch(refs, "fix") && refs.stashes.len() == 1
    });
}

#[test]
fn a_tag_is_annotated_when_it_has_a_message_and_keeps_all_of_it() {
    let sandbox = Sandbox::new();
    let one = sandbox.id("HEAD");
    sandbox.commit("file.txt", "two\n", "two");
    let mut session = Session::open(&sandbox.repo);
    let create = |name: &str, at: Option<Oid>, message: Option<&str>| LocalWrite::CreateTag {
        name: name.to_owned(),
        at,
        message: message.map(str::to_owned),
    };

    // Seen red: with git's own cleanup the line about the issue goes.
    let message = "Größe 1.0\n\n#72 is in\n--not an option";
    session.succeeds(create("v1", Some(one.clone()), Some(message)));
    assert_eq!(
        sandbox.git(&["for-each-ref", "--format=%(contents)", "refs/tags/v1"]),
        message
    );
    assert_eq!(
        sandbox.git(&["for-each-ref", "--format=%(taggername)", "refs/tags/v1"]),
        "Local User"
    );
    // Seen red: without `--no-sign` git wants a message for this one, and then a key.
    sandbox.git(&["config", "tag.gpgSign", "true"]);
    session.succeeds(create("light", None, None));
    let refs = session.refs_where("both tags", |refs| refs.tags.len() == 2);
    assert_eq!(refs.tags[0].name.short(), "light");
    assert_eq!(refs.tags[0].peeled, None);
    assert_eq!(refs.tags[0].target, sandbox.id("HEAD"));
    assert_eq!(refs.tags[1].peeled, Some(one));

    let error = session.fails(create("light", None, None));
    assert!(error.contains("already exists"), "{error}");
    session.succeeds(LocalWrite::DeleteTag("v1".to_owned()));
    session.refs_where("one tag", |refs| refs.tags.len() == 1);
    let error = session.fails(LocalWrite::DeleteTag("v1".to_owned()));
    assert!(error.contains("not found"), "{error}");
}

#[test]
fn remotes_come_and_go_with_their_branches() {
    let (_sandbox, clone) = cloned();
    let mut session = Session::open(&clone);
    let names = |state: &cairn_repo::RepoState| -> Vec<String> {
        state.remotes.iter().map(|r| r.name.clone()).collect()
    };

    let job = session.send(Intent::Write(LocalWrite::AddRemote {
        name: "fork".to_owned(),
        url: "https://ada:secret@example.invalid/fork.git".to_owned(),
    }));
    assert_eq!(job.state, JobState::Done(Ok(())));
    let state = session.state_where("the fork", |state| names(state) == ["fork", "origin"]);
    assert_eq!(
        state.remotes[0],
        Remote {
            name: "fork".to_owned(),
            url: "https://***@example.invalid/fork.git".to_owned(),
        }
    );
    session.succeeds(LocalWrite::SetRemoteUrl {
        name: "fork".to_owned(),
        url: "git@example.invalid:ada/fork.git".to_owned(),
    });
    session.state_where("the new URL", |state| {
        state.remotes[0].url == "git@example.invalid:ada/fork.git"
    });

    session.succeeds(LocalWrite::RenameRemote {
        from: "origin".to_owned(),
        to: "upstream".to_owned(),
    });
    session.refs_where("the renamed remote's branches", |refs| {
        let main = local(refs, "main").and_then(|main| main.upstream.as_ref());
        !refs.remote.is_empty()
            && refs
                .remote
                .iter()
                .all(|r| r.name.short().starts_with("upstream/"))
            && main.is_some_and(|u| u.name.short() == "upstream/main")
    });
    session.succeeds(LocalWrite::RemoveRemote("upstream".to_owned()));
    session.refs_where("no remote branches", |refs| {
        refs.remote.is_empty() && local(refs, "main").unwrap().upstream.is_none()
    });
    session.state_where("only the fork", |state| names(state) == ["fork"]);

    let error = session.fails(LocalWrite::RemoveRemote("upstream".to_owned()));
    assert!(error.contains("No such remote"), "{error}");
}
