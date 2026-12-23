//! Other worktrees and submodules in the real window: a click in, git's own word for what is
//! there out.

use std::path::{Path, PathBuf};

use gpui::TestAppContext;

use crate::testing::{App, git, hermetic, open, repo_with_commit};

struct Fixture {
    repo: PathBuf,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    // git names a worktree by its real path.
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "repo");
    git(&repo, &["branch", "topic"]);
    Fixture { repo, dir }
}

impl Fixture {
    fn worktree(&self, name: &str, branch: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        git(
            &self.repo,
            &["worktree", "add", "--quiet", path.to_str().unwrap(), branch],
        );
        path
    }
}

/// The file names of the worktrees git lists, the main one first.
fn worktrees(repo: &Path) -> Vec<String> {
    let out = git(repo, &["worktree", "list", "--porcelain"]);
    out.lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter_map(|path| Some(Path::new(path).file_name()?.to_str()?.to_owned()))
        .collect()
}

impl App<'_> {
    fn tab_names(&mut self) -> Vec<String> {
        self.tabs.read_with(self.cx, |tabs, cx| tabs.names(cx))
    }

    /// The id that the sidebar gives this worktree, by the name of its folder.
    fn worktree_row(&mut self, name: &str) -> String {
        let paths: Vec<PathBuf> = self.workspace.read_with(self.cx, |workspace, cx| {
            let worktrees = workspace.repo.read(cx).worktrees().iter();
            worktrees.map(|worktree| worktree.path.clone()).collect()
        });
        let path = paths.iter().find(|path| path.ends_with(name));
        format!("sidebar:worktree:{}", path.unwrap().display())
    }

    fn remove(&mut self, name: &'static str) {
        self.operate(move |operations, window, cx| {
            let worktrees = operations.repo().read(cx).worktrees();
            let worktree = worktrees.iter().find(|w| w.path.ends_with(name));
            let worktree = worktree.unwrap().clone();
            operations.remove_worktree(&worktree, window, cx);
        });
    }
}

#[gpui::test]
fn a_branch_of_another_worktree_is_marked_and_opens_that_worktree(cx: &mut TestAppContext) {
    let f = fixture();
    f.worktree("other", "topic");
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:section:Worktrees");
    app.wait_for("sidebar:elsewhere:refs/heads/topic");
    assert!(!app.shown("sidebar:elsewhere:refs/heads/main"));

    app.double_click("sidebar:refs/heads/topic");
    app.wait_for("dialog:submit");
    // Seen red: the switch was sent, and git refused it.
    assert!(app.jobs_seen().is_empty());
    app.press("enter");
    app.until("it is open in a tab", |app| {
        app.draw();
        app.tab_names() == ["repo", "other"]
    });
    app.wait_for("sidebar:current:refs/heads/topic");
}

#[gpui::test]
fn without_another_worktree_there_is_no_section(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:refs/heads/topic");
    app.until("the state is read", |app| {
        app.workspace
            .read_with(app.cx, |w, cx| w.repo.read(cx).state().is_some())
    });
    app.draw();
    assert!(!app.shown("sidebar:section:Worktrees"));
    // The control: it comes with the second one.
    f.worktree("other", "topic");
    app.wait_for("sidebar:section:Worktrees");
}

#[gpui::test]
fn a_worktree_is_added_beside_the_repository_with_a_new_branch(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:refs/heads/topic");
    app.operate(|operations, window, cx| operations.add_worktree(None, window, cx));
    app.write_text("fix/lamp");
    assert!(app.shown("dialog:note:Makes the branch fix/lamp, starting at main."));
    app.press("enter");
    app.until("it opens in a tab", |app| {
        app.draw();
        app.tab_names() == ["repo", "repo-fix-lamp"]
    });
    assert_eq!(worktrees(&f.repo), ["repo", "repo-fix-lamp"]);
    let there = f.dir.path().join("repo-fix-lamp");
    let on = git(&there, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(on.trim(), "fix/lamp");
}

#[gpui::test]
fn a_worktree_with_changes_is_removed_only_after_saying_what_is_lost(cx: &mut TestAppContext) {
    let f = fixture();
    let other = f.worktree("other", "topic");
    std::fs::write(other.join("file.txt"), "precious\n").unwrap();
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:section:Worktrees");

    app.remove("other");
    app.click("dialog:submit");
    app.wait_for(
        "dialog:note:Every changed file in it, and every file git doesn't track, will be lost for \
         good.",
    );
    assert!(other.join("file.txt").exists());
    // Enter is Cancel where something is lost.
    app.press("enter");
    assert!(!app.shown("dialog:submit"));
    assert!(other.join("file.txt").exists());

    app.remove("other");
    app.click("dialog:submit");
    app.wait_for("dialog:toggle:look");
    app.click("dialog:submit");
    app.until("it is gone", |_| worktrees(&f.repo) == ["repo"]);
    assert!(!other.exists());
}

#[gpui::test]
fn a_branch_kept_by_a_worktree_whose_folder_is_gone_can_be_switched_to(cx: &mut TestAppContext) {
    let f = fixture();
    let other = f.worktree("other", "topic");
    std::fs::remove_dir_all(&other).unwrap();
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:elsewhere:refs/heads/topic");
    app.double_click("sidebar:refs/heads/topic");
    app.wait_for("dialog:submit");
    app.press("enter");
    app.wait_for("sidebar:current:refs/heads/topic");
    assert_eq!(worktrees(&f.repo), ["repo"]);
}

#[gpui::test]
fn a_locked_worktree_shows_so_and_isnt_removed(cx: &mut TestAppContext) {
    let f = fixture();
    f.worktree("other", "topic");
    git(&f.repo, &["worktree", "lock", "../other"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:section:Worktrees");
    let row = app.worktree_row("other");
    let locked = row.replace("sidebar:worktree:", "sidebar:locked:");
    app.wait_for(&locked);
    app.click(&row);
    app.press("delete");
    assert!(!app.shown("dialog:submit"));
}

/// A repository with the submodule `lib`, whose own newest commit isn't the one recorded.
fn with_submodule() -> Fixture {
    let f = fixture();
    let lib = repo_with_commit(f.dir.path(), "lib");
    git(
        &f.repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            lib.to_str().unwrap(),
            "lib",
        ],
    );
    git(&f.repo, &["commit", "--quiet", "-m", "add lib"]);
    f
}

#[gpui::test]
fn a_moved_submodule_shows_so_and_goes_back_only_when_asked(cx: &mut TestAppContext) {
    let f = with_submodule();
    let inside = f.repo.join("lib");
    let recorded = git(&inside, &["rev-parse", "HEAD"]);
    git(
        &inside,
        &["commit", "--quiet", "--allow-empty", "-m", "ahead"],
    );
    let ahead = git(&inside, &["rev-parse", "HEAD"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:submodule:lib:moved");

    app.operate(|operations, window, cx| operations.update_submodules(Vec::new(), window, cx));
    app.wait_for("dialog:list");
    assert_eq!(git(&inside, &["rev-parse", "HEAD"]), ahead);
    app.press("enter");
    app.wait_for("sidebar:submodule:lib:level");
    assert_eq!(git(&inside, &["rev-parse", "HEAD"]), recorded);
}

#[gpui::test]
fn a_submodule_opens_in_a_tab(cx: &mut TestAppContext) {
    let f = with_submodule();
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:submodule:lib:level");
    app.double_click("sidebar:submodule:lib");
    app.until("it is open in a tab", |app| {
        app.draw();
        app.tab_names() == ["repo", "lib"]
    });
}

#[gpui::test]
fn a_url_that_hides_a_sign_in_says_a_new_one_replaces_it(cx: &mut TestAppContext) {
    let f = fixture();
    let warning = "dialog:note:What signs in to it, a user name, a password or a token, isn't \
                   shown here. A new URL replaces that too.";
    for (name, url) in [
        ("signed", "https://token@example.com/a.git"),
        ("plain", "https://example.com/a.git"),
    ] {
        git(&f.repo, &["remote", "add", name, url]);
    }
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:refs/remotes/signed/");
    app.operate(|operations, window, cx| operations.edit_remote_url("signed", window, cx));
    // Seen red: the URL no longer holds the user name, so looking for one there found nothing.
    assert!(app.shown(warning));
    app.click("dialog:cancel");
    app.operate(|operations, window, cx| operations.edit_remote_url("plain", window, cx));
    assert!(app.shown("dialog:submit") && !app.shown(warning));
}

#[gpui::test]
fn commits_that_only_a_detached_worktree_leads_to_are_said_to_go(cx: &mut TestAppContext) {
    let f = fixture();
    let at = f.dir.path().join("detached");
    let there = at.to_str().unwrap();
    git(&f.repo, &["worktree", "add", "--quiet", "--detach", there]);
    let args = ["commit", "--quiet", "--allow-empty", "-m", "on no branch"];
    git(&at, &args);
    let head = git(&at, &["rev-parse", "HEAD"]);
    let mut app = open(cx, Some(&f.repo));
    app.wait_for("sidebar:section:Worktrees");
    app.remove("detached");
    // Seen red: "Its commits stay, though no branch may have them."
    assert!(app.shown(&format!(
        "dialog:note:HEAD there is at {}, on no branch. If no branch or tag has its commits, \
             they will be lost.",
        &head[..10]
    )));
}
