//! The overview in the real window, with git behind it and a forge in memory.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cairn_forge::fake::{self, FakeForge, FakeWeb};
use cairn_forge::{
    Anchor, Change, Comment, Details, Event, ForgeService, Happened, LineSide, Lines, Located,
    MergeMethod, Problem, PullId, Repository, Thread,
};
use cairn_repo::{JobKind, Oid};
use gpui::TestAppContext;

use crate::pulls::{self, Clones};
use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit, slash};

const SEND: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};
const SELECT_ALL: &str = if cfg!(target_os = "macos") {
    "cmd-a"
} else {
    "ctrl-a"
};
const URL: &str = "https://github.com/acme/harbor.git";

fn repository() -> Repository {
    match Repository::locate(URL) {
        Some(Located::On(repository)) => repository,
        other => panic!("{other:?}"),
    }
}

fn id(number: u64) -> PullId {
    PullId {
        repository: repository(),
        number,
    }
}

fn commit_of(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

/// A clone on `feature`, one commit ahead of `main`, whose remote has the pull requests 1 and 2 of
/// it. git finds the remote on disk, though its URL is GitHub's.
fn clone_of(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "harbor");
    let remote = parent.join("harbor.git");
    git(
        parent,
        &[
            "init",
            "--quiet",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap(),
        ],
    );
    let there = format!("url.{}.insteadOf", slash(&remote));
    git(&repo, &["config", &there, URL]);
    git(&repo, &["remote", "add", "origin", URL]);
    git(&repo, &["switch", "--quiet", "-c", "feature"]);
    std::fs::write(repo.join("file.txt"), "one\ntwo\n").unwrap();
    git(&repo, &["commit", "--quiet", "-am", "Add two"]);
    let refs = [
        "main",
        "feature",
        "feature:refs/pull/1/head",
        "feature:refs/pull/2/head",
    ];
    git(&repo, &[&["push", "--quiet", "origin"][..], &refs].concat());
    git(
        &repo,
        &["branch", "--quiet", "--set-upstream-to=origin/main", "main"],
    );
    repo
}

/// The user's own pull request of `feature`, which nothing keeps from going in.
fn ready(repo: &Path, number: u64) -> Details {
    let mut pull = fake::pull(&repository(), number, "Add two", &fake::me().name);
    pull.source.name = "feature".to_owned();
    pull.source.oid = commit_of(repo, "feature");
    pull.target.oid = commit_of(repo, "main");
    pull.approvals_missing = Some(0);
    let mut details = fake::details(pull);
    details.body = "Because one is lonely.".to_owned();
    details
}

fn said(id: &str, body: &str) -> Comment {
    Comment {
        id: id.to_owned(),
        author: fake::me(),
        body: body.to_owned(),
        when: 100,
        edited: false,
        mine: true,
    }
}

/// The window with the first of these pull requests open, and its forge.
fn review<'a>(
    cx: &'a mut TestAppContext,
    repo: &Path,
    pulls: Vec<Details>,
) -> (App<'a>, FakeForge) {
    let first = pulls[0].pull.id.clone();
    let forge = FakeForge::new(&repository(), pulls);
    let web = FakeWeb::default();
    web.add(&repository(), forge.clone());
    cx.update(|cx| {
        pulls::start_with(
            move |wake| ForgeService::start(wake, Clones(None), web.clone()),
            cx,
        );
    });
    let mut app = open(cx, Some(repo));
    show(&mut app, &first);
    (app, forge)
}

fn show(app: &mut App, pull: &PullId) {
    let pull = pull.clone();
    app.until("the repository is open", |app| {
        app.workspace.read_with(app.cx, |w, cx| {
            w.operations.repo().read(cx).refs().is_some()
        })
    });
    app.operate(|operations, _, cx| operations.show_pull(pull, cx));
    app.wait_for("pull:description");
    // So that what a test has the forge refuse is what the test does.
    app.until("every list is read", |app| {
        app.workspace
            .read_with(app.cx, |w, cx| !w.host.pulls.read(cx).is_reading())
    });
    // What stands below the page then moves it up, away from under a click.
    app.until("its files are listed", |app| {
        app.workspace
            .read_with(app.cx, |w, cx| w.review.read(cx).progress_in_scope().1 > 0)
    });
    app.draw();
}

fn wait_until_gone(app: &mut App, selector: &str) {
    app.until(&format!("{selector} is gone"), |app| {
        app.draw();
        !app.shown(selector)
    });
}

fn changes(forge: &FakeForge) -> Vec<Change> {
    forge
        .changes()
        .into_iter()
        .map(|(_, change)| change)
        .collect()
}

#[gpui::test]
fn a_comment_that_is_refused_comes_back_and_waits_for_its_page(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = clone_of(dir.path());
    let (mut app, forge) = review(cx, &repo, vec![ready(&repo, 1), ready(&repo, 2)]);
    app.click("pull:composer");
    app.write_text("Shall we");
    forge.refuse_next(Problem::Refused("This conversation is locked".to_owned()));
    app.press(SEND);
    app.wait_for("pull:composer:problem");

    // Another pull request has a field of its own.
    show(&mut app, &id(2));
    assert!(!app.shown("pull:composer:problem"));
    app.click("pull:composer");
    app.write_text("Elsewhere");

    show(&mut app, &id(1));
    assert!(app.shown("pull:composer:problem"));
    app.click("pull:composer");
    app.write_text("?");
    app.click("pull:composer:send");
    app.wait_for("pull:comment:own-1");
    assert!(!app.shown("pull:composer:problem"));
    // The forge records only what it takes. Seen red: without `give_back`, that is only "?".
    assert_eq!(changes(&forge), [Change::Comment("Shall we?".to_owned())]);
}

#[gpui::test]
fn a_merge_says_its_message_first_and_leads_on(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = clone_of(dir.path());
    let head = commit_of(&repo, "feature");
    let (mut app, forge) = review(cx, &repo, vec![ready(&repo, 1)]);
    app.click("pull:merge:ready");
    app.press("escape");
    assert!(app.shown("pull:merge:ready"));
    app.click("pull:merge:ready");
    assert!(app.shown("pull:merge:form"));
    assert_eq!(changes(&forge), [], "the first press only asks");
    app.click("pull:merge:delete-branch");
    // What the forge does.
    git(
        &repo,
        &["push", "--quiet", "origin", "feature:main", ":feature"],
    );
    app.click("pull:merge:now");
    app.wait_for("pull:landed");
    assert_eq!(
        changes(&forge),
        [Change::Merge {
            method: MergeMethod::Squash,
            message: Some("Add two (#1)\n\nBecause one is lonely.".to_owned()),
            delete_branch: true,
            head: head.clone(),
        }]
    );
    app.until("the merge is fetched", |app| {
        app.jobs_seen()
            .iter()
            .any(|(kind, _)| *kind == JobKind::Fetch)
    });

    // HEAD is on the branch, so it goes to the target before the branch may go.
    app.wait_for("pull:tidy");
    app.click("pull:tidy");
    app.wait_for("dialog:submit");
    assert_eq!(git(&repo, &["branch", "--show-current"]).trim(), "main");
    app.until("the target is up to date", |_| {
        commit_of(&repo, "main") == head
    });
    app.click("dialog:submit");
    app.until("the branch is deleted", |_| {
        git(&repo, &["branch", "--list", "feature"])
            .trim()
            .is_empty()
    });
    wait_until_gone(&mut app, "pull:tidy");
    assert!(app.shown("pull:back"));
}

#[gpui::test]
fn what_stops_a_merge_can_be_seen_and_a_draft_made_ready(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = clone_of(dir.path());
    let mut draft = ready(&repo, 1);
    draft.pull.draft = true;
    draft.pull.approvals_missing = Some(1);
    let (mut app, forge) = review(cx, &repo, vec![draft]);
    assert!(
        app.shown("pull:detail:Merges"),
        "the stone to do something about"
    );
    app.click("pull:ready");
    app.wait_for("pull:merge:stopped");
    assert!(app.shown("pull:merge:says") && app.shown("pull:detail:Review"));
    app.click("pull:merge:stopped");
    assert!(!app.shown("pull:merge:form"));
    // It shows as done before the forge has it.
    app.until("the forge has it", |_| !changes(&forge).is_empty());
    assert_eq!(changes(&forge), [Change::SetDraft(false)]);

    // Somebody else approves, and the next answer has it.
    app.click("pull:ask");
    app.wait_for("pull:ask:jonas");
    app.write_text("jo");
    assert!(!app.shown("pull:ask:mira"));
    forge.meanwhile(1, |details| details.pull.approvals_missing = Some(0));
    app.press("enter");
    app.wait_for("pull:merge:ready");
    assert!(app.shown("pull:reviewer:jonas:None"));
}

#[gpui::test]
fn a_description_that_is_refused_is_still_being_written(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = clone_of(dir.path());
    let (mut app, forge) = review(cx, &repo, vec![ready(&repo, 1)]);
    app.click("pull:edit");
    app.press(SELECT_ALL);
    app.write_text("Two is company.");
    forge.refuse_next(Problem::Forbidden(None));
    app.press(SEND);
    app.wait_for("pull:edit:problem");
    // Out of the field, and not out of the page. Seen red: without `leave_field`.
    app.click("pull:editing");
    app.press("escape");
    assert!(app.shown("pull:edit:problem"), "what is written stays");
    app.click("pull:edit:save");
    app.until("it is saved", |_| !changes(&forge).is_empty());
    app.wait_for("pull:description");
    let edit = Change::Edit {
        title: "Add two".to_owned(),
        body: "Two is company.".to_owned(),
    };
    assert_eq!(changes(&forge), [edit]);
}

#[gpui::test]
fn deleting_a_comment_asks_first_and_a_thread_leads_to_its_line(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = clone_of(dir.path());
    let mut details = ready(&repo, 1);
    details.timeline = vec![Event {
        when: 100,
        who: fake::me(),
        what: Happened::Commented(said("c1", "Never mind.")),
    }];
    details.threads = vec![Thread {
        id: "t1".to_owned(),
        anchor: Anchor {
            path: "file.txt".to_owned(),
            lines: Some(Lines {
                side: LineSide::New,
                first: 2,
                last: 2,
            }),
        },
        commit: None,
        outdated: false,
        resolved: false,
        comments: vec![said("c2", "Why two?")],
    }];
    let (mut app, forge) = review(cx, &repo, vec![details]);
    // What asks takes the place of the button. Seen red: without a look at the count of clicks.
    app.double_click("pull:comment:delete:c1");
    assert!(app.shown("pull:comment:delete-now:c1"));
    forge.slow(Duration::from_millis(500));
    app.click("pull:comment:delete-now:c1");
    // Seen red: `as_if` without the deletion.
    assert!(
        !app.shown("pull:comment:c1"),
        "gone before the forge has said so"
    );
    app.until("it is deleted", |_| !changes(&forge).is_empty());

    app.until("its files are compared", |app| {
        let everything = |w: &crate::workspace::Workspace, cx: &gpui::App| {
            w.review.read(cx).everything().is_some()
        };
        app.workspace.read_with(app.cx, everything)
    });
    app.draw();
    app.click("pull:thread:t1");
    let file = (app.workspace).read_with(app.cx, |w, cx| {
        let selection = w.selection.read(cx);
        assert_eq!(*selection.selected(), Selected::Pull(id(1)));
        Some(selection.file()?.path.to_str_lossy().into_owned())
    });
    assert_eq!(file.as_deref(), Some("file.txt"));
}
