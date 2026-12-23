//! Untracked directories and the files in them, what is ignored, who commits, and the template of
//! a message, in the real window.

use std::path::{Path, PathBuf};

use gpui::TestAppContext;

use crate::testing::{App, git, hermetic, open, repo_with_commit};

const COMMIT: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};

struct Fixture {
    repo: PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture(files: &[&str]) -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "repo");
    for file in files {
        let file = repo.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, "one\n").unwrap();
    }
    Fixture { repo, _dir: dir }
}

fn known(repo: &Path) {
    git(repo, &["config", "user.name", "Cairn Test"]);
    git(repo, &["config", "user.email", "test@cairn.invalid"]);
}

fn status(repo: &Path) -> Vec<String> {
    let out = git(repo, &["status", "--porcelain", "-uall"]);
    out.lines().map(str::to_owned).collect()
}

impl App<'_> {
    fn box_message(&mut self) -> String {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.commit_panel.read(cx).message(cx)
        })
    }

    fn write_message(&mut self, message: &str) {
        self.click("commit:message");
        self.write_text(message);
    }
}

#[gpui::test]
fn the_files_of_an_untracked_directory_are_staged_seen_and_discarded_one_by_one(
    cx: &mut TestAppContext,
) {
    let f = fixture(&["new/a", "new/b", "new/deep/c"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("status:?:new/");
    assert!(app.shown("count:Unstaged:1"));
    app.click("status:?:new/");
    app.wait_for("status:?:new/deep/c");
    assert!(app.shown("count:Unstaged:3"));

    app.click("status:?:new/a");
    let open_file = app.workspace.read_with(app.cx, |workspace, cx| {
        let file = workspace.selection.read(cx).file().unwrap();
        file.path.to_string()
    });
    assert_eq!(open_file, "new/a");
    app.press("space");
    app.wait_for("status:A:new/a");
    assert_eq!(status(&f.repo), ["A  new/a", "?? new/b", "?? new/deep/c"]);
    // git lists what is left by itself now, and the directory in it stays as open as it was.
    app.wait_for("status:?:new/deep/c");

    app.right_click("status:?:new/b");
    // Discard is the last thing before what is done with the file on disk.
    app.press("down down down down enter");
    app.wait_for("dialog:submit");
    app.wait_for("dialog:note:1 file git doesn't track will be deleted.");
    app.click("dialog:submit");
    app.until("it is deleted", |_| !f.repo.join("new/b").exists());
    assert!(f.repo.join("new/deep/c").exists());
}

#[gpui::test]
fn staging_an_open_directory_stages_all_of_it(cx: &mut TestAppContext) {
    let f = fixture(&["new/a", "new/b", "other"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("status:?:new/");
    app.click("status:?:new/");
    app.wait_for("status:?:new/b");
    app.press("space");
    app.wait_for("count:Staged:2");
    assert_eq!(status(&f.repo), ["A  new/a", "A  new/b", "?? other"]);
}

#[gpui::test]
fn a_directory_closes_again_and_a_repository_in_one_says_what_it_is(cx: &mut TestAppContext) {
    let f = fixture(&["new/a", "tool/file"]);
    git(&f.repo.join("tool"), &["init", "--quiet"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("status:?:new/");
    app.click("status:?:new/");
    app.wait_for("status:?:new/a");
    app.press("left");
    assert!(!app.shown("status:?:new/a"));
    app.press("right");
    app.wait_for("status:?:new/a");

    app.click("status:?:tool/");
    app.wait_for("unstaged:note:tool/");
    assert!(!app.shown("status:?:tool/file"));
}

#[gpui::test]
fn a_file_is_ignored_for_everyone_or_only_here(cx: &mut TestAppContext) {
    let f = fixture(&["debug.log", "mine.txt"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("status:?:debug.log");
    // Stage, Stash, Ignore, whose menu opens to the left here, and in there the file and then
    // every *.log.
    app.right_click("status:?:debug.log");
    app.press("down down down left down enter");
    app.wait_for("status:?:.gitignore");
    let ignored = std::fs::read_to_string(f.repo.join(".gitignore")).unwrap();
    assert_eq!(ignored.trim_end(), "*.log");

    app.right_click("status:?:mine.txt");
    app.press("down down down left down down enter");
    app.until("it is out of the list", |app| {
        app.draw();
        !app.shown("status:?:mine.txt")
    });
    let mine = std::fs::read_to_string(f.repo.join(".git/info/exclude")).unwrap();
    assert!(mine.contains("mine.txt"), "{mine}");
    assert_eq!(status(&f.repo), ["?? .gitignore"]);
}

#[gpui::test]
fn without_an_identity_the_box_asks_for_one_and_then_commits(cx: &mut TestAppContext) {
    let f = fixture(&["new"]);
    git(&f.repo, &["add", "-A"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("identity");
    app.wait_for("count:Unstaged:0");
    app.wait_for("count:Staged:1");
    app.write_message("Say new");
    app.press(COMMIT);
    // Seen red: the commit was sent, and git refused it or made a name up.
    app.wait_for("commit:hint");

    app.click("identity:name");
    app.write_text("Ada Lovelace");
    app.click("identity:email");
    app.write_text("ada@example.com");
    // The other tests share the home folder.
    app.click("identity:scope:1");
    app.click("identity:save");
    app.until("the form has gone", |app| {
        app.draw();
        !app.shown("identity")
    });
    assert_eq!(
        git(&f.repo, &["config", "--local", "user.email"]).trim(),
        "ada@example.com"
    );
    app.click("commit:message");
    app.press(COMMIT);
    app.until("the commit is made", |_| {
        git(&f.repo, &["log", "-1", "--format=%an: %s"]).trim() == "Ada Lovelace: Say new"
    });
}

#[gpui::test]
fn a_template_starts_every_message_and_is_none_itself(cx: &mut TestAppContext) {
    let f = fixture(&["new"]);
    known(&f.repo);
    git(&f.repo, &["add", "-A"]);
    git(&f.repo, &["config", "core.commentChar", ";"]);
    std::fs::write(
        f.repo.join(".git/template"),
        "; Say why, not what\nTicket: #\n",
    )
    .unwrap();
    git(&f.repo, &["config", "commit.template", ".git/template"]);
    let mut app = open(cx, Some(&f.repo));
    app.until("the template is in the box", |app| {
        app.draw();
        app.box_message() == "Ticket: #"
    });
    app.wait_for("count:Unstaged:0");
    app.wait_for("count:Staged:1");
    app.click("commit:message");
    app.press(COMMIT);
    app.wait_for("commit:hint");

    app.press(if cfg!(target_os = "macos") {
        "cmd-down"
    } else {
        "ctrl-end"
    });
    app.write_text("7");
    app.press(COMMIT);
    app.until("the commit is made", |_| {
        git(&f.repo, &["log", "-1", "--format=%s"]).trim() == "Ticket: #7"
    });
    app.until("the next message starts from it", |app| {
        app.draw();
        app.box_message() == "Ticket: #"
    });
}

#[gpui::test]
fn a_repository_that_signs_shows_a_key(cx: &mut TestAppContext) {
    let f = fixture(&["new"]);
    known(&f.repo);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("status:?:new");
    app.draw();
    assert!(!app.shown("commit:signed"));
    git(&f.repo, &["config", "commit.gpgSign", "true"]);
    app.wait_for("commit:signed");
}
