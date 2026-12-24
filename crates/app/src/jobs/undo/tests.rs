//! Undo, Redo and Recent actions in the real window: what they say they will do, and what the
//! repository is like after.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_repo::{Intent, JobKind, Refs, SlotSnapshot};
use gpui::{AppContext as _, TestAppContext};

use crate::jobs::JobsView;
use crate::repo_model::RepoModel;
use crate::testing::{App, git, hermetic, open, repo_with_commit};

const UNDO: &str = if cfg!(target_os = "macos") {
    "cmd-z"
} else {
    "ctrl-z"
};
const REDO: &str = if cfg!(target_os = "macos") {
    "cmd-shift-z"
} else {
    "ctrl-shift-z"
};

struct Fixture {
    repo: PathBuf,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "repo");
    git(&repo, &["config", "user.name", "Cairn Test"]);
    git(&repo, &["config", "user.email", "test@cairn.invalid"]);
    Fixture { repo, dir }
}

fn rev(repo: &Path, name: &str) -> String {
    git(repo, &["rev-parse", name]).trim().to_owned()
}

fn commit_in_terminal(repo: &Path, text: &str, subject: &str) {
    std::fs::write(repo.join("file.txt"), text).unwrap();
    git(repo, &["commit", "--quiet", "-am", subject]);
}

impl App<'_> {
    fn next_undo(&mut self) -> Option<String> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let next = workspace.jobs.read(cx).next_undo(cx);
            next.map(|next| next.title)
        })
    }

    fn until_undo_is(&mut self, title: Option<&str>) {
        self.until(&format!("Undo is {title:?}"), |app| {
            app.next_undo().as_deref() == title
        });
        self.draw();
    }

    /// Makes a commit of `file.txt` in the window, and gives the keyboard back to the graph.
    fn commit_in_window(&mut self, repo: &Path, text: &str, subject: &str) {
        std::fs::write(repo.join("file.txt"), text).unwrap();
        self.wait_for("count:Unstaged:1");
        self.click("stage-all");
        self.wait_for("count:Staged:1");
        self.click("commit:message");
        self.write_text(subject);
        self.press(if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        });
        self.until("the commit is made", |_| {
            git(repo, &["log", "-1", "--format=%s"]).trim() == subject
        });
        self.focus_graph();
    }

    fn focus_graph(&mut self) {
        let graph = self.workspace.read_with(self.cx, |w, _| w.graph.clone());
        self.cx.update(|window, cx| {
            let focus = gpui::Focusable::focus_handle(&graph, cx);
            window.focus(&focus, cx);
        });
        self.draw();
    }
}

#[gpui::test]
fn undo_takes_back_the_last_commits_one_by_one_and_redo_makes_them_again(cx: &mut TestAppContext) {
    let f = fixture();
    let base = rev(&f.repo, "HEAD");
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:refs/heads/main");
    app.commit_in_window(&f.repo, "two\n", "Say two");
    let two = rev(&f.repo, "HEAD");
    app.commit_in_window(&f.repo, "three\n", "Say three");
    let three = rev(&f.repo, "HEAD");
    app.until_undo_is(Some("Undo commit “Say three”"));

    app.press(UNDO);
    app.wait_for("dialog:submit");
    assert_eq!(rev(&f.repo, "HEAD"), three, "it asks first");
    app.press("enter");
    app.until("the commit is undone", |_| rev(&f.repo, "HEAD") == two);
    // Its change is staged again, and its message is back in the box.
    assert_eq!(
        git(&f.repo, &["diff", "--cached", "--name-only"]).trim(),
        "file.txt"
    );
    app.until("the message is back", |app| {
        app.draw();
        app.message_in_box() == "Say three"
    });

    // Seen red: with the undo itself counted as the last action, this was the way forward again.
    app.until_undo_is(Some("Undo commit “Say two”"));
    app.press(REDO);
    app.wait_for("dialog:submit");
    app.press("enter");
    app.until("the commit is there again", |_| {
        rev(&f.repo, "HEAD") == three
    });

    app.until_undo_is(Some("Undo commit “Say three”"));
    for (subject, before) in [("Say three", &two), ("Say two", &base)] {
        app.until_undo_is(Some(&format!("Undo commit “{subject}”")));
        app.press(UNDO);
        app.wait_for("dialog:submit");
        app.press("enter");
        app.until("one more is undone", |_| rev(&f.repo, "HEAD") == **before);
    }
}

impl App<'_> {
    fn message_in_box(&mut self) -> String {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.commit_panel.read(cx).message(cx)
        })
    }
}

#[gpui::test]
fn undo_reaches_a_commit_made_in_the_terminal(cx: &mut TestAppContext) {
    let f = fixture();
    let base = rev(&f.repo, "HEAD");
    commit_in_terminal(&f.repo, "two\n", "By hand");
    let mut app = open(cx, Some(&f.repo));
    app.until_undo_is(Some("Undo commit “By hand”"));
    app.click("toolbar:undo");
    app.wait_for("dialog:submit");
    app.press("enter");
    app.until("it is undone", |_| rev(&f.repo, "HEAD") == base);
    // The first commit is next, and not the undo.
    app.until_undo_is(Some("Undo commit “base”"));
}

#[gpui::test]
fn undoing_a_commit_its_upstream_has_warns_first(cx: &mut TestAppContext) {
    let f = fixture();
    let origin = f.dir.path().join("origin.git");
    let url = origin.to_str().unwrap();
    git(f.dir.path(), &["init", "--quiet", "--bare", url]);
    git(&f.repo, &["remote", "add", "origin", url]);
    commit_in_terminal(&f.repo, "two\n", "Pushed");
    git(&f.repo, &["push", "--quiet", "-u", "origin", "main"]);
    let warning = "dialog:note:origin/main has this commit already. To take it back there too, \
                   the next push has to replace it, for everyone.";

    let mut app = open(cx, Some(&f.repo));
    app.until_undo_is(Some("Undo commit “Pushed”"));
    app.press(UNDO);
    app.wait_for("dialog:submit");
    assert!(app.shown(warning));
    app.click("dialog:cancel");

    // The control: one that only this repository has.
    commit_in_terminal(&f.repo, "three\n", "Mine");
    app.until_undo_is(Some("Undo commit “Mine”"));
    app.press(UNDO);
    app.wait_for("dialog:submit");
    assert!(!app.shown(warning));
}

#[gpui::test]
fn the_key_belongs_to_a_text_field_that_has_the_focus(cx: &mut TestAppContext) {
    let f = fixture();
    commit_in_terminal(&f.repo, "two\n", "By hand");
    let mut app = open(cx, Some(&f.repo));
    app.until_undo_is(Some("Undo commit “By hand”"));
    app.click("commit:message");
    app.write_text("x");
    app.press(UNDO);
    assert_eq!(app.message_in_box(), "");
    // Nothing is left for the field to undo. Seen red: with the key bound everywhere, it went on
    // to the commit.
    app.press(UNDO);
    assert!(!app.shown("dialog:submit"));
    app.focus_graph();
    app.press(UNDO);
    app.wait_for("dialog:submit");
}

#[gpui::test]
fn undo_goes_back_through_a_switch_and_a_deleted_branch(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["branch", "topic"]);
    git(&f.repo, &["branch", "spare"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:refs/heads/spare");
    app.double_click("sidebar:refs/heads/topic");
    app.until_undo_is(Some("Switch back to main"));
    app.operate(|operations, window, cx| operations.delete_branch("spare", window, cx));
    app.click("dialog:submit");
    app.until_undo_is(Some("Bring back the branch spare"));

    app.focus_graph();
    app.press(UNDO);
    app.wait_for("dialog:submit");
    app.press("enter");
    app.wait_for("sidebar:refs/heads/spare");
    app.until_undo_is(Some("Switch back to main"));
    app.press(UNDO);
    app.wait_for("dialog:submit");
    app.press("enter");
    app.wait_for("sidebar:current:refs/heads/main");
}

#[gpui::test]
fn a_recent_action_is_gone_back_to_after_saying_what_that_does(cx: &mut TestAppContext) {
    let f = fixture();
    let base = rev(&f.repo, "HEAD");
    commit_in_terminal(&f.repo, "two\n", "By hand");
    let there = rev(&f.repo, "HEAD");
    let mut app = open(cx, Some(&f.repo));
    app.until_undo_is(Some("Undo commit “By hand”"));

    app.press(if cfg!(target_os = "macos") {
        "cmd-shift-y"
    } else {
        "ctrl-shift-y"
    });
    app.wait_for("palette:Commit “base”");
    app.press("down enter");
    app.wait_for("dialog:submit");
    assert!(app.shown("dialog:command"));
    let left = "dialog:note:1 commit will be on no branch or tag any more. Until git cleans up, \
                Recent actions leads back to where main is now.";
    app.wait_for(left);
    app.press("enter");
    app.until("main is back there", |_| rev(&f.repo, "main") == base);
    // Going back is an action like any other.
    let undo = format!("Move main to {}", &there[..7]);
    app.until_undo_is(Some(&undo));
}

#[gpui::test]
fn undoing_a_hard_reset_brings_back_the_untracked_file_it_replaced_too(cx: &mut TestAppContext) {
    let f = fixture();
    let extra = f.repo.join("extra.txt");
    let base = rev(&f.repo, "HEAD");
    std::fs::write(&extra, "theirs\n").unwrap();
    git(&f.repo, &["add", "extra.txt"]);
    git(&f.repo, &["commit", "--quiet", "-m", "extra"]);
    let there = rev(&f.repo, "HEAD");
    git(&f.repo, &["reset", "--quiet", "--hard", &base]);
    std::fs::write(&extra, "mine\n").unwrap();

    let mut app = open(cx, Some(&f.repo));
    app.wait_for("status:?:extra.txt");
    app.send(cairn_repo::Intent::Write(cairn_repo::LocalWrite::Reset {
        to: cairn_repo::Oid::from_hex(there.clone()),
        mode: cairn_repo::ResetMode::Hard,
    }));
    app.wait_for("undo:undo");
    assert_eq!(rev(&f.repo, "HEAD"), there);
    app.click("undo:undo");
    // Seen red: with only the first of the two sent, HEAD went back and the file was gone.
    app.until("the file is back", |_| {
        std::fs::read_to_string(&extra).is_ok_and(|text| text.trim_end() == "mine")
    });
    assert_eq!(rev(&f.repo, "HEAD"), base);
}

/// A Job ends before the refs it changed are read again, and what they say until then is old.
#[gpui::test]
fn nothing_is_offered_until_the_refs_are_those_the_job_left(cx: &mut TestAppContext) {
    let f = fixture();
    let secrets = f.repo.join(".env");
    git(&f.repo, &["switch", "--quiet", "-c", "topic"]);
    std::fs::write(&secrets, "committed\n").unwrap();
    git(&f.repo, &["add", ".env"]);
    git(&f.repo, &["commit", "--quiet", "-m", "secrets"]);
    git(&f.repo, &["switch", "--quiet", "main"]);
    std::fs::write(f.repo.join(".git/info/exclude"), ".env\n").unwrap();
    std::fs::write(&secrets, "mine\n").unwrap();

    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:refs/heads/topic");
    let refs = |app: &mut App| -> Arc<SlotSnapshot<Refs>> {
        app.workspace.read_with(app.cx, |workspace, cx| {
            let repo = workspace.repo.read(cx);
            Arc::new(SlotSnapshot {
                generation: repo.refs_generation().unwrap(),
                workdir: repo.workdir().unwrap().to_owned(),
                result: Ok(repo.refs().unwrap().clone()),
                span: tracing::Span::none(),
            })
        })
    };
    let before = refs(&mut app);
    app.send(Intent::Switch("topic".to_owned()));
    app.wait_for("undo:undo");
    app.until("the window is on topic", |app| {
        app.workspace.read_with(app.cx, |workspace, cx| {
            workspace.repo.read(cx).branch() == Some("topic")
        })
    });
    let after = refs(&mut app);
    let job = app.workspace.read_with(app.cx, |workspace, cx| {
        let jobs = workspace.jobs.read(cx);
        let mut seen = jobs.seen();
        let switch = seen.find(|job| matches!(job.kind, JobKind::Switch { .. }));
        switch.unwrap().clone()
    });

    // The same again, in the order that a slow read of the refs gives.
    let repo = app.cx.new(|_| RepoModel::default());
    let jobs = app.cx.new(|cx| JobsView::new(repo.clone(), cx));
    let id = job.id;
    repo.update(app.cx, |repo, cx| repo.set_refs(before, cx));
    jobs.update(app.cx, |jobs, cx| jobs.record_job(job, cx));
    let offered = |app: &mut App| {
        jobs.read_with(app.cx, |jobs, cx| {
            let undo = jobs.next_undo(cx).is_some();
            (jobs.undos_of(id, cx).len(), jobs.noticed(cx).len(), undo)
        })
    };
    // Seen red: the file alone was offered back, and Undo left the user on topic.
    assert_eq!(offered(&mut app), (0, 0, false));
    repo.update(app.cx, |repo, cx| repo.set_refs(after, cx));
    assert_eq!(offered(&mut app), (2, 1, true));
}
