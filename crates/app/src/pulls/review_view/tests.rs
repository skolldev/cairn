//! Reviewing a pull request in the real window, with git behind it and a forge in memory.

mod flow;

use std::path::{Path, PathBuf};

use cairn_forge::fake::{self, FakeForge, FakeWeb};
use cairn_forge::{
    Anchor, Change, Draft, ForgeService, LineSide, Lines, Located, Problem, Pull, PullCommit,
    PullId, Repository, Verdict,
};
use cairn_repo::{DiffSource, Intent, JobKind, JobState, Oid};
use gpui::TestAppContext;

use crate::pulls::{self, Clones, kept};
use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit, slash};

const URL: &str = "https://github.com/acme/harbor.git";

const SEND: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};

/// A clone whose `main` is on the forge, and pull request 7 of `feature` there, which changes a
/// source, its test, a document and a lock file.
struct Harbor {
    dir: tempfile::TempDir,
    clone: PathBuf,
    id: PullId,
    forge: FakeForge,
}

fn head(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

const RETRY: &str = "one\ntwo\nthree\nfour\nfive\n";

impl Harbor {
    fn new() -> Self {
        Self::on(URL)
    }

    /// The same on another forge.
    fn on(url: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clone = repo_with_commit(dir.path(), "harbor");
        let bare = dir.path().join("harbor.git");
        git(dir.path(), &["init", "--quiet", "--bare", "harbor.git"]);
        git(&clone, &["remote", "add", "origin", url]);
        let instead = format!("url.{}.insteadOf", slash(&bare));
        git(&clone, &["config", &instead, url]);
        git(&clone, &["push", "--quiet", "origin", "main"]);
        let Some(Located::On(repository)) = Repository::locate(url) else {
            panic!("{url} is on a forge");
        };
        let mut pull = fake::pull(&repository, 7, "Try again", "mira");
        pull.source.name = "feature".to_owned();
        pull.target.oid = head(&clone, "main");
        pull.asked = true;
        let harbor = Self {
            clone,
            id: pull.id.clone(),
            forge: FakeForge::new(&repository, vec![fake::details(pull)]),
            dir,
        };
        harbor.push(&[
            ("src/retry.rs", RETRY),
            ("tests/retry.rs", "test\n"),
            ("README.md", "# Harbor\n"),
            ("Cargo.lock", "lock\n"),
        ]);
        harbor
    }

    /// A push to the pull request's branch by its author, whose commit isn't in the clone.
    fn push(&self, files: &[(&str, &str)]) -> Oid {
        let theirs = self.dir.path().join("theirs");
        if !theirs.exists() {
            let bare = self.dir.path().join("harbor.git");
            let into = ["clone", "--quiet", bare.to_str().unwrap(), "theirs"];
            git(self.dir.path(), &into);
            git(
                &theirs,
                &["switch", "--quiet", "-c", "feature", "origin/main"],
            );
        }
        for (path, text) in files {
            let file = theirs.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        git(&theirs, &["add", "-A"]);
        git(&theirs, &["commit", "--quiet", "-m", "push"]);
        git(
            &theirs,
            &[
                "push",
                "--quiet",
                "origin",
                "feature",
                "feature:refs/pull/7/head",
            ],
        );
        let new = head(&theirs, "HEAD");
        self.forge.meanwhile(7, |details| {
            details.pull.source.oid = new.clone();
            details.commits.push(PullCommit {
                oid: new.clone(),
                subject: "push".to_owned(),
                author: "mira".to_owned(),
                when: 0,
            });
        });
        new
    }

    fn change(&self, change: impl FnOnce(&mut Pull)) {
        self.forge.meanwhile(7, |details| change(&mut details.pull));
    }

    /// The window on the clone, with this forge in place of those on the web.
    fn open<'a>(&self, cx: &'a mut TestAppContext) -> App<'a> {
        let web = FakeWeb::default();
        web.add(&self.id.repository, self.forge.clone());
        cx.update(|cx| {
            pulls::start_with(
                move |wake| ForgeService::start(wake, Clones(None), web.clone()),
                cx,
            );
        });
        let mut app = open(cx, Some(&self.clone));
        app.wait_for("graph-subject:base");
        app
    }

    /// The same, on the pull request's page with its files.
    fn review<'a>(&self, cx: &'a mut TestAppContext) -> App<'a> {
        let mut app = self.open(cx);
        self.show(&mut app);
        app
    }

    fn show(&self, app: &mut App) {
        let id = self.id.clone();
        app.operate(|operations, _, cx| operations.show_pull(id, cx));
        app.until("the files are listed", |app| {
            app.draw();
            app.progress().1 > 0
        });
    }
}

fn draft(path: &str, line: u32, body: &str) -> Draft {
    Draft {
        anchor: Anchor {
            path: path.to_owned(),
            lines: Some(Lines {
                side: LineSide::New,
                first: line,
                last: line,
            }),
        },
        body: body.to_owned(),
    }
}

impl App<'_> {
    fn progress(&mut self) -> (usize, usize) {
        self.workspace
            .read_with(self.cx, |w, cx| w.review.read(cx).progress_in_scope())
    }

    fn file(&mut self) -> Option<String> {
        self.workspace.read_with(self.cx, |w, cx| {
            w.review.read(cx).open_file(cx).map(|path| path.to_string())
        })
    }

    fn head_shown(&mut self) -> Option<Oid> {
        self.workspace.read_with(self.cx, |w, cx| {
            match &w.selection.read(cx).file()?.source {
                DiffSource::Between { to, .. } => Some(to.clone()),
                _ => None,
            }
        })
    }

    fn comment(&mut self, draft: Draft) {
        self.workspace.update(self.cx, |w, cx| {
            w.review
                .update(cx, |review, cx| review.add_draft(draft, cx));
        });
        self.draw();
    }

    /// The forge is asked how the pull request is now, as it is every so often.
    fn ask_again(&mut self, id: &PullId) {
        self.workspace.update(self.cx, |w, cx| {
            let pulls = w.host.pulls.clone();
            pulls.update(cx, |pulls, cx| pulls.ask_details(id, cx));
        });
    }

    fn reviews(&mut self, harbor: &Harbor) -> Vec<Change> {
        let changes = harbor.forge.changes();
        changes.into_iter().map(|(_, change)| change).collect()
    }
}

/// Two clones of one repository: its pull requests are the first one's, and a second one's tab that
/// shows one asks its own remote, by whatever name.
#[gpui::test]
fn a_second_clone_fetches_from_its_own_remote(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let dir = harbor.dir.path();
    let bare = slash(&dir.join("harbor.git"));
    git(dir, &["clone", "--quiet", "-o", "hub", &bare, "second"]);
    let second = Harbor {
        clone: dir.join("second"),
        ..harbor
    };
    let config = |key: &str, value: &str| git(&second.clone, &["config", key, value]);
    config("remote.hub.url", "https://github.com/Acme/Harbor.git");
    let instead = format!("url.{bare}.insteadOf");
    config(&instead, "https://github.com/Acme/Harbor.git");
    // What the clone has of it already needs no remote.
    second.push(&[("src/later.rs", "later\n")]);
    let mut app = second.open(cx);
    let first = second.dir.path().join("harbor");
    app.workspace.update(app.cx, |w, cx| {
        let folders = vec![first.clone(), second.clone.clone()];
        let pulls = w.host.pulls.clone();
        pulls.update(cx, |pulls, cx| {
            pulls.set_folders(folders, cx);
            pulls.look(cx);
        });
    });
    app.until("the places are known", |app| {
        app.workspace.read_with(app.cx, |w, cx| {
            let place = w.host.pulls.read(cx).place_of(&second.id.repository);
            place.is_some_and(|place| place.folder == first && place.remote == "origin")
        })
    });
    // Seen red: fetched from "origin", which this clone doesn't have.
    second.show(&mut app);
    app.wait_for("review:progress:0/5");
}

#[gpui::test]
fn one_key_reads_the_change_from_its_sources_on_and_finishes_it(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.wait_for("review:progress:0/4");
    let mut top = |selector: &str| app.bounds(selector).expect(selector).top();
    let order = [
        "review:file:src/retry.rs",
        "review:heading:Tests",
        "review:file:tests/retry.rs",
        "review:heading:Docs",
        "review:file:README.md",
        "review:heading:Generated",
        "review:file:Cargo.lock",
    ];
    assert!(order.map(&mut top).is_sorted());

    // Seen red: a frame asked for with each one drawn.
    assert!(app.comes_to_rest(), "an idle overview draws nothing");
    app.press("space");
    assert_eq!(app.file().as_deref(), Some("src/retry.rs"));
    assert_eq!(
        app.progress().0,
        0,
        "to look at one isn't to have viewed it"
    );
    app.wait_for("diff-counts:+5-0");
    // The rest of the page's keys, with the diff in between, which has some of its own.
    app.press("]");
    assert_eq!(app.file().as_deref(), Some("tests/retry.rs"));
    app.press("[");
    // Down a line in the diff, and not down the list.
    app.press("j");
    assert_eq!(app.file().as_deref(), Some("src/retry.rs"));
    app.press("space");
    // Past the document, which is viewed out of turn.
    app.click("review:tick:README.md:not-viewed");
    assert!(app.comes_to_rest(), "nor does a file");
    assert_eq!(app.file().as_deref(), Some("tests/retry.rs"));
    app.press("space");
    assert_eq!(app.file().as_deref(), Some("Cargo.lock"));
    app.press("space");
    // Nothing to say, and all of it read.
    app.wait_for("finish:send:Approve");
    assert!(app.shown("review:all-viewed"));
    // Words and none again don't approve: the same key would do so unasked. Seen red: `approves`
    // decided anew with each change.
    app.write_text("x");
    app.press("backspace");
    app.wait_for("finish:send:Comment");
    app.press(SEND);
    assert!(app.reviews(&harbor).is_empty());
    app.press("escape space");
    app.wait_for("finish:send:Approve");
    app.press(SEND);
    app.until("the panel is closed", |app| {
        app.draw();
        !app.shown("finish")
    });
    let reviews = app.reviews(&harbor);
    let [
        Change::Review {
            verdict, head: at, ..
        },
    ] = &reviews[..]
    else {
        panic!("one review, and not {reviews:?}");
    };
    assert_eq!(*verdict, Verdict::Approved);
    let feature = head(&harbor.dir.path().join("theirs"), "HEAD");
    assert_eq!(*at, feature);

    // Out of the file to the overview, and then to the graph.
    app.press("escape");
    assert_eq!(app.file(), None);
    assert!(app.shown("review"));
    app.press("j");
    assert_eq!(
        app.file().as_deref(),
        Some("src/retry.rs"),
        "the list has the keys"
    );
    app.press("escape escape");
    assert!(!app.shown("review"));
}

#[gpui::test]
fn a_key_that_is_held_views_one_file_and_ones_own_ends_in_the_overview(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    harbor.change(|pull| {
        pull.author = fake::me();
        pull.mine = true;
    });
    let mut app = harbor.review(cx);
    app.press("space");
    // Down again and again, and never let go. Seen red: without `held`.
    app.cx.simulate_keystrokes("space space space");
    assert_eq!(app.progress(), (1, 4));
    app.press("shift");
    app.press("space space space");
    assert_eq!(app.progress(), (4, 4));
    assert_eq!(app.file(), None);
    assert!(!app.shown("finish"), "nobody judges their own");
}

#[gpui::test]
fn what_came_since_the_last_look_is_all_there_is_left_to_read(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.press("space space space space space");
    assert_eq!(app.progress(), (4, 4));
    // Out of the panel, the file and the page.
    app.press("escape escape escape");
    let retry = RETRY.replace("two", "2");
    harbor.push(&[("src/retry.rs", &retry), ("src/wait.rs", "wait\n")]);

    harbor.show(&mut app);
    // The one that changed isn't viewed any more, and the others still are.
    // Seen red: `is_viewed` without looking at the blob.
    app.wait_for("review:progress:3/5");
    assert!(app.shown("review:tick:tests/retry.rs:viewed"));
    assert!(app.shown("review:tick:src/retry.rs:not-viewed"));
    app.wait_for("review:scope:since");
    app.click("review:scope:since");
    app.wait_for("review:progress:0/2");
    assert!(!app.shown("review:file:tests/retry.rs"));
    app.press("space");
    // Only what came, and not the whole file.
    app.wait_for("diff-counts:+1-1");
    // The whole change of the same file.
    app.click("review:scope:everything");
    app.wait_for("diff-counts:+5-0");

    // One of the two isn't all that is new, so the next visit begins where this one did.
    // Seen red: `note_look` content with one of the files.
    app.press("escape escape");
    harbor.show(&mut app);
    app.wait_for("review:scope:since");
}

#[gpui::test]
fn commits_that_come_while_reading_wait_and_a_comment_follows_its_line(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.press("space");
    app.wait_for("diff-counts:+5-0");
    app.comment(draft("src/retry.rs", 2, "Why two?"));
    app.comment(draft("src/retry.rs", 4, "And four?"));
    let before = app.head_shown();
    // A line above the first comment, and the second one's line is gone.
    let new = harbor.push(&[("src/retry.rs", "zero\none\ntwo\nthree\nfive\n")]);

    app.ask_again(&harbor.id);
    app.wait_for("review:new-commits:1");
    // Had they been asked for, that Job would be ahead of this one in the queue.
    app.send(Intent::Fetch);
    app.until("the fetch has ended", |app| {
        let jobs = app.jobs_seen();
        jobs.contains(&(JobKind::Fetch, JobState::Done(Ok(()))))
    });
    let asked = app.jobs_seen().into_iter();
    let asked = asked.filter(|(kind, _)| matches!(kind, JobKind::FetchPull(_)));
    // Seen red: `compare` fetching whatever head the forge names.
    assert_eq!(asked.count(), 1);
    assert_eq!(app.head_shown(), before);

    app.click("review:take-commits");
    app.until("the new commits are shown", |app| {
        app.draw();
        app.head_shown() == Some(new.clone()) && !app.shown("review:new-commits:1")
    });
    app.wait_for("diff-counts:+5-0");
    app.press("r");
    app.wait_for("finish:draft:1:not-placed");
    assert!(app.shown("finish:draft:0"));
    app.write_text("Nearly.");
    app.press(SEND);
    app.until("the review is sent", |app| {
        app.draw();
        !app.shown("finish")
    });
    let reviews = app.reviews(&harbor);
    let [
        Change::Review {
            body, drafts, head, ..
        },
    ] = &reviews[..]
    else {
        panic!("one review, and not {reviews:?}");
    };
    assert_eq!(*head, new);
    // Seen red: `place_drafts` looking for no line again, and `send` taking every draft as placed.
    assert_eq!(*drafts, [draft("src/retry.rs", 3, "Why two?")]);
    assert_eq!(
        body,
        "Nearly.\n\n**src/retry.rs**, line 4 before the last push:\n\n> `four`  \n\nAnd four?"
    );
}

#[gpui::test]
fn a_review_that_isnt_taken_loses_nothing(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.comment(draft("src/retry.rs", 2, "Why two?"));
    app.comment(draft("README.md", 1, "A title"));
    app.press("r");
    // Letters are letters here, and none of the page's keys. Seen red: those bound in fields too.
    app.write_text("or jk ]");
    assert_eq!(app.file(), None);
    app.click("finish:remove:1");
    app.wait_for("finish:removed");
    app.click("finish:put-back");
    app.wait_for("finish:draft:1");
    app.click("finish:remove:1");
    app.click("finish:verdict:ChangesRequested");
    let words = "The review is too long for us";
    harbor.forge.refuse_next(Problem::Refused(words.to_owned()));
    app.click("finish:send:Request changes");
    app.wait_for("finish:failed");
    app.press("escape");
    assert!(!app.shown("finish"));
    app.click("review:finish");
    app.wait_for("finish:failed");
    assert!(app.shown("finish:verdict:ChangesRequested:chosen"));
    app.click("finish:send:Request changes");
    app.until("the panel is closed", |app| {
        app.draw();
        !app.shown("finish")
    });
    let reviews = app.reviews(&harbor);
    let [
        Change::Review {
            verdict,
            body,
            drafts,
            ..
        },
    ] = &reviews[..]
    else {
        panic!("one review, and not {reviews:?}");
    };
    assert_eq!(*verdict, Verdict::ChangesRequested);
    assert_eq!(body, "or jk ]");
    assert_eq!(*drafts, [draft("src/retry.rs", 2, "Why two?")]);
    // What was sent is a draft no more. Seen red: `Drafts::sent` keeping it.
    app.press("r");
    app.wait_for("finish");
    assert!(!app.shown("finish:draft:0"));
}

#[gpui::test]
fn what_nobody_has_sent_is_there_after_a_restart(
    cx: &mut TestAppContext,
    again: &mut TestAppContext,
) {
    let harbor = Harbor::new();
    let folder = harbor.dir.path().join("reviews");
    let in_folder = |cx: &mut TestAppContext| {
        let folder = folder.clone();
        cx.update(|cx| kept::keep_in(folder, cx));
    };
    in_folder(cx);
    {
        let mut app = harbor.review(cx);
        app.press("space space");
        app.comment(draft("src/retry.rs", 2, "Why two?"));
        app.press("r");
        app.write_text("Not yet");
    }
    crate::app_data::flush();

    in_folder(again);
    let mut app = harbor.review(again);
    // Seen red: `was_read` dropping what it read.
    app.wait_for("review:progress:1/4");
    assert!(app.shown("review:tick:src/retry.rs:viewed"));
    app.wait_for("review:said:src/retry.rs:0+1");
    app.press("r");
    app.wait_for("finish:draft:0");
    app.click("finish:send:Comment");
    app.until("the review is sent", |app| {
        app.draw();
        !app.shown("finish")
    });
    let reviews = app.reviews(&harbor);
    assert!(matches!(&reviews[..], [Change::Review { body, .. }] if body == "Not yet"));
    crate::app_data::flush();
    // Only what was viewed and seen is kept of it now.
    let file = std::fs::read_dir(&folder).unwrap().next().unwrap().unwrap();
    let text = std::fs::read_to_string(file.path()).unwrap();
    assert!(text.contains("viewed") && !text.contains("draft"), "{text}");
}

#[gpui::test]
fn commits_that_cant_be_fetched_say_why_and_can_be_tried_again(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let bare = harbor.dir.path().join("harbor.git");
    let away = harbor.dir.path().join("away.git");
    let mut app = harbor.open(cx);
    std::fs::rename(&bare, &away).unwrap();
    let id = harbor.id.clone();
    app.operate(|operations, _, cx| operations.show_pull(id, cx));
    app.wait_for("review:failed");
    assert!(app.shown("review:title"), "what the forge said is there");
    std::fs::rename(&away, &bare).unwrap();
    app.click("review:try-again");
    app.wait_for("review:progress:0/4");
}

#[gpui::test]
fn checking_out_goes_to_the_branch_and_for_a_fork_to_a_new_one(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    // Nothing fetched the branch yet: the review leaves no ref behind.
    assert_eq!(
        git(
            &harbor.clone,
            &["branch", "--remotes", "--list", "*feature"]
        ),
        ""
    );
    app.click("review:check-out");
    app.wait_for("review:checked-out");
    let on = |clone: &Path| git(clone, &["branch", "--show-current"]).trim().to_owned();
    assert_eq!(on(&harbor.clone), "feature");
    let selected = app
        .workspace
        .read_with(app.cx, |w, cx| w.selection.read(cx).selected().clone());
    assert_eq!(
        selected,
        Selected::Pull(harbor.id.clone()),
        "the review stays"
    );

    // The same from a fork, whose branch is called as one that is here already. Seen red: taken for
    // a branch of the remote.
    git(&harbor.clone, &["switch", "--quiet", "main"]);
    harbor.change(|pull| {
        pull.source.fork = Some("mira".to_owned());
        pull.source.name = "main".to_owned();
    });
    app.ask_again(&harbor.id);
    app.until("it is known to be a fork's", |app| {
        app.workspace.read_with(app.cx, |w, cx| {
            let pull = w.review.read(cx).pull(cx);
            pull.is_some_and(|pull| pull.source.fork.is_some())
        })
    });
    app.wait_for("review:check-out");
    app.click("review:check-out");
    app.wait_for("review:checked-out");
    assert_eq!(on(&harbor.clone), "mira/main");

    // A name that git would read as something else is no branch here, whatever the forge says.
    harbor.change(|pull| pull.source.name = "../../heads/main".to_owned());
    app.ask_again(&harbor.id);
    app.wait_for("review:check-out");
    app.click("review:check-out");
    app.wait_for("review:checked-out");
    assert_eq!(on(&harbor.clone), "pull/7");
}
