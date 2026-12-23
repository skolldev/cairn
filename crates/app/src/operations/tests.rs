//! What the user can do to branches, tags, stashes and remotes, in the real window with real
//! git behind it: a key or a click in, the repository on disk out.

use std::path::{Path, PathBuf};

use cairn_repo::{Intent, JobKind, JobState, LocalWrite, Oid, RepoPath, ResetMode};
use gpui::TestAppContext;

use crate::jobs::Banner;
use crate::selection::Selected;
use crate::testing::{App, git, hermetic, open, repo_with_commit};

/// A repository on `main`, which `origin` has too, and a second clone to move `origin` with.
struct Fixture {
    repo: PathBuf,
    origin: PathBuf,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let origin = dir.path().join("origin.git");
    let url = origin.to_str().unwrap().to_owned();
    git(
        dir.path(),
        &["init", "--quiet", "--bare", "-b", "main", &url],
    );
    git(&repo, &["remote", "add", "origin", &url]);
    git(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    git(&repo, &["remote", "set-head", "origin", "main"]);
    for (key, value) in [
        ("user.name", "Cairn Test"),
        ("user.email", "test@cairn.invalid"),
    ] {
        git(&repo, &["config", key, value]);
    }
    Fixture { repo, origin, dir }
}

impl Fixture {
    /// Adds a branch with a commit nothing else has.
    fn branch_with_work(&self, name: &str) {
        git(&self.repo, &["switch", "--quiet", "-c", name]);
        self.commit(&format!("work on {name}"));
        git(&self.repo, &["switch", "--quiet", "main"]);
    }

    fn commit(&self, message: &str) {
        git(
            &self.repo,
            &["commit", "--quiet", "--allow-empty", "-m", message],
        );
    }

    /// Somebody else pushes a commit to `origin`'s `branch`.
    fn others_push(&self, branch: &str) -> String {
        let clone = self.dir.path().join("other");
        let (origin, clone_path) = (self.origin.to_str().unwrap(), clone.to_str().unwrap());
        git(
            self.dir.path(),
            &["clone", "--quiet", "-b", branch, origin, clone_path],
        );
        git(
            &clone,
            &["commit", "--quiet", "--allow-empty", "-m", "theirs"],
        );
        git(&clone, &["push", "--quiet"]);
        rev(&self.origin, branch)
    }

    /// The window with refs, changes and the whole graph read.
    fn open<'a>(&self, cx: &'a mut TestAppContext) -> App<'a> {
        let mut app = open(cx, Some(&self.repo));
        app.until("the repository is read", |app| {
            app.draw();
            let repo = app.workspace.read_with(app.cx, |w, _| w.repo.clone());
            app.shown("sidebar:refs/heads/main")
                && repo.read_with(app.cx, |repo, _| {
                    repo.uncommitted().is_some()
                        && repo.history().is_some_and(|history| history.complete)
                })
        });
        app
    }
}

fn rev(repo: &Path, name: &str) -> String {
    git(repo, &["rev-parse", name]).trim().to_owned()
}

fn has(repo: &Path, full_name: &str) -> bool {
    !git(repo, &["for-each-ref", full_name]).is_empty()
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_owned()
}

impl App<'_> {
    /// Waits for a marker: a Local write that runs after any the test has sent so far, so that
    /// what isn't on disk by then was never asked for.
    fn until_writes_ran(&mut self, repo: &Path) {
        self.operate(|operations, _, _| {
            operations.write(LocalWrite::CreateTag {
                name: "marker".to_owned(),
                at: None,
                message: None,
            });
        });
        self.until("the marker is written", |_| has(repo, "refs/tags/marker"));
    }

    fn until_jobs_end(&mut self) {
        self.until("every Job has ended", |app| {
            app.draw();
            let jobs = app.jobs_seen();
            !jobs.is_empty()
                && jobs
                    .iter()
                    .all(|(_, state)| !matches!(state, JobState::Queued | JobState::Running))
        });
    }
}

#[gpui::test]
fn a_new_branch_starts_at_head_and_is_switched_to(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.create_branch(None, window, cx));

    app.write_text("feature/login");
    app.press("enter");
    app.until("the branch is there", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/feature/login")
    });
    assert_eq!(head(&f.repo), "feature/login");
    assert_eq!(rev(&f.repo, "feature/login"), rev(&f.repo, "main"));
    assert!(!app.shown("dialog:submit"), "the dialog stayed open");
}

#[gpui::test]
fn a_name_git_refuses_or_has_is_refused_in_the_dialog(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.create_branch(None, window, cx));
    assert!(!app.shown("dialog:problem"), "an empty name is no mistake");

    app.write_text("main");
    assert!(app.shown("dialog:problem"));
    app.press("enter");
    // Seen red: `FormView::submit` sending whatever the verdict says.
    assert!(app.shown("dialog:submit"), "Enter took a name that exists");
    app.write_text("line");
    assert!(!app.shown("dialog:problem"), "mainline is free");
    app.write_text(" two");
    assert!(app.shown("dialog:problem"), "a space is refused by git");

    app.press("escape");
    assert!(!app.shown("dialog:submit"), "Escape left the dialog open");
    assert!(app.jobs_seen().is_empty(), "something was sent to git");
}

#[gpui::test]
fn a_reset_agreed_to_before_another_commit_was_made_does_not_lose_it(cx: &mut TestAppContext) {
    let f = fixture();
    let first = Oid::from_hex(rev(&f.repo, "main"));
    f.commit("two");
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.reset(first, ResetMode::Hard, window, cx));
    assert!(app.shown("dialog:note:1 commit on no other branch or tag will be lost."));

    f.commit("three");
    let three = rev(&f.repo, "main");
    app.click("dialog:submit");
    app.until_jobs_end();
    // Seen red: a plain write went back past both.
    assert_eq!(rev(&f.repo, "main"), three);
    assert!(app.shown("job:failed"));
}

#[gpui::test]
fn two_clicks_on_a_dialogs_button_do_it_once(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    let at = Oid::from_hex(rev(&f.repo, "main"));
    app.operate(|operations, window, cx| operations.revert(vec![at], window, cx));
    let button = app.bounds("dialog:submit").unwrap().center();
    app.click_before_a_frame(&[button, button], |_, _| {});
    app.until_writes_ran(&f.repo);
    let reverts = app
        .jobs_seen()
        .into_iter()
        .filter(|(kind, _)| matches!(kind, JobKind::Write(LocalWrite::Revert(_))));
    // Seen red: without `submitted`, two Jobs were queued.
    assert_eq!(reverts.count(), 1);
}

#[gpui::test]
fn enter_never_deletes_a_branch_with_commits_of_its_own(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("spike");
    let at = rev(&f.repo, "spike");
    let mut app = f.open(cx);

    app.operate(|operations, window, cx| operations.delete_branch("spike", window, cx));
    let lost = "dialog:note:1 commit on it, and on no other branch or tag, will be lost.";
    assert!(app.shown(lost));
    app.press("enter");
    assert!(!app.shown("dialog:submit"), "Enter is Cancel here");
    app.until_writes_ran(&f.repo);
    // Seen red: with the button focused whatever it does, Enter deleted the branch.
    assert!(has(&f.repo, "refs/heads/spike"));

    app.operate(|operations, window, cx| operations.delete_branch("spike", window, cx));
    app.click("dialog:submit");
    app.until("it is gone and offered back", |app| {
        app.draw();
        app.shown("undo:undo")
    });
    assert!(!has(&f.repo, "refs/heads/spike"));

    app.click("undo:undo");
    app.until("it is back", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/spike")
    });
    assert_eq!(rev(&f.repo, "spike"), at);
}

#[gpui::test]
fn a_branch_git_finds_unmerged_is_asked_about_again(cx: &mut TestAppContext) {
    let f = fixture();
    // Its commit is on another branch, so nothing is lost, but HEAD doesn't have it.
    f.branch_with_work("spike");
    git(&f.repo, &["branch", "copy", "spike"]);
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.delete_branch("spike", window, cx));
    app.press("enter");
    app.until("the window asks again", |app| {
        app.draw();
        app.shown("dialog:note:It has commits that main doesn't.")
    });
    assert!(has(&f.repo, "refs/heads/spike"));
    app.click("dialog:submit");
    app.until("it is gone", |_| !has(&f.repo, "refs/heads/spike"));
}

#[gpui::test]
fn merged_branches_are_those_head_has_all_of(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["branch", "done"]);
    f.commit("more");
    f.branch_with_work("doing");
    git(&f.repo, &["switch", "--quiet", "-c", "here"]);
    let app = f.open(cx);
    let operations = app
        .workspace
        .read_with(app.cx, |workspace, _| workspace.operations.clone());
    // Not `main`, which HEAD has all of too, nor the branch it is on.
    assert_eq!(
        app.cx.read(|cx| operations.merged(cx)),
        Some(vec!["done".to_owned()])
    );
}

#[gpui::test]
fn the_current_branch_is_never_deleted(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.delete_branch("main", window, cx));
    assert!(!app.shown("dialog:submit"));
    assert!(app.jobs_seen().is_empty());
}

#[gpui::test]
fn a_branch_is_renamed_from_its_row_with_f2(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["branch", "old-name"]);
    let mut app = f.open(cx);
    app.click("sidebar:refs/heads/old-name");
    app.press("f2");
    app.draw();
    // The old name is selected, so typing replaces it.
    app.write_text("new-name");
    app.press("enter");
    app.until("the new name shows", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/new-name")
    });
    assert!(!has(&f.repo, "refs/heads/old-name"));
}

#[gpui::test]
fn several_branches_are_selected_and_deleted_together(cx: &mut TestAppContext) {
    let f = fixture();
    for name in ["a", "b", "c", "d"] {
        git(&f.repo, &["branch", name]);
    }
    let mut app = f.open(cx);
    app.click("sidebar:refs/heads/a");
    app.press("shift-down shift-down delete");
    app.draw();
    assert!(app.shown("dialog:list"));
    app.click("dialog:submit");
    app.until("they are gone", |app| {
        app.draw();
        !app.shown("sidebar:refs/heads/c")
    });
    app.until_jobs_end();
    let left = git(&f.repo, &["branch", "--format=%(refname:short)"]);
    assert_eq!(left.split_whitespace().collect::<Vec<_>>(), ["d", "main"]);

    app.until("all of them are offered back", |app| {
        app.draw();
        app.shown("undo:undo")
    });
    app.click("undo:undo");
    app.until("they are back", |app| {
        app.draw();
        ["a", "b", "c"]
            .iter()
            .all(|name| app.shown(&format!("sidebar:refs/heads/{name}")))
    });
}

#[gpui::test]
fn a_tag_with_a_message_is_annotated_and_pushed_once_it_exists(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.create_tag(None, window, cx));
    app.write_text("v1.0");
    app.click("dialog:field:message");
    app.write_text("First release");
    app.press("enter enter");
    app.write_text("Totals, and dates.");
    app.click("dialog:toggle:push");
    app.click("dialog:field:message");
    // Enter only starts a line here.
    app.press(if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    });
    // Seen red: the push sent beside the tag, before there was one, was refused by git.
    app.until("origin has it", |_| has(&f.origin, "refs/tags/v1.0"));
    assert_eq!(git(&f.origin, &["cat-file", "-t", "v1.0"]).trim(), "tag");
    assert_eq!(
        git(&f.origin, &["tag", "-l", "--format=%(contents)", "v1.0"]).trim(),
        "First release\n\nTotals, and dates."
    );
}

#[gpui::test]
fn a_branch_without_an_upstream_asks_where_to_go_and_then_has_one(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("feature/x");
    git(&f.repo, &["switch", "--quiet", "feature/x"]);
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.push(window, cx));
    assert!(app.shown("dialog:field:name"));
    app.press("enter");
    app.until("origin has it", |_| has(&f.origin, "refs/heads/feature/x"));
    app.until_jobs_end();
    assert_eq!(
        git(&f.repo, &["rev-parse", "--abbrev-ref", "@{upstream}"]).trim(),
        "origin/feature/x"
    );
}

#[gpui::test]
fn a_rejected_push_offers_a_force_that_needs_a_yes_of_its_own(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("topic");
    git(&f.repo, &["switch", "--quiet", "topic"]);
    git(&f.repo, &["push", "--quiet", "-u", "origin", "topic"]);
    git(
        &f.repo,
        &[
            "commit",
            "--amend",
            "--allow-empty",
            "--quiet",
            "-m",
            "reworded",
        ],
    );
    let mine = rev(&f.repo, "topic");
    let theirs = rev(&f.origin, "topic");
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.push(window, cx));
    app.until("the force is offered", |app| {
        app.draw();
        app.shown("offer:Force with lease…")
    });
    app.click("offer:Force with lease…");
    app.draw();
    app.press("enter");
    // The marker: a later Job in the queue a forced push would be in.
    app.send(Intent::Fetch);
    app.until("the fetch has ended", |app| {
        app.jobs_seen()
            .iter()
            .any(|(kind, state)| *kind == JobKind::Fetch && *state == JobState::Done(Ok(())))
    });
    assert_eq!(rev(&f.origin, "topic"), theirs, "Enter forced the push");

    app.operate(|operations, window, cx| {
        operations.force_push("topic", "origin", "topic", window, cx);
    });
    app.click("dialog:submit");
    app.until("origin has mine", |_| rev(&f.origin, "topic") == mine);
}

#[gpui::test]
fn forcing_the_default_branch_takes_one_more_yes(cx: &mut TestAppContext) {
    let f = fixture();
    git(
        &f.repo,
        &[
            "commit",
            "--amend",
            "--allow-empty",
            "--quiet",
            "-m",
            "reworded",
        ],
    );
    let (mine, theirs) = (rev(&f.repo, "main"), rev(&f.origin, "main"));
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| {
        operations.force_push("main", "origin", "main", window, cx);
    });
    app.click("dialog:submit");
    assert!(app.shown("dialog:submit"), "it went ahead without the yes");
    assert_eq!(rev(&f.origin, "main"), theirs);
    app.click("dialog:toggle:default");
    app.click("dialog:submit");
    app.until("origin has mine", |_| rev(&f.origin, "main") == mine);
}

#[gpui::test]
fn a_pull_that_cant_fast_forward_offers_to_merge(cx: &mut TestAppContext) {
    let f = fixture();
    let theirs = f.others_push("main");
    f.commit("mine");
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.pull(window, cx));
    app.until("merging is offered", |app| {
        app.draw();
        app.shown("offer:Merge")
    });
    app.click("offer:Merge");
    app.until_jobs_end();
    app.until("their commit is in", |_| {
        git(&f.repo, &["rev-list", "HEAD"]).contains(&theirs)
    });
    assert_eq!(
        git(&f.repo, &["rev-list", "--merges", "--count", "HEAD"]).trim(),
        "1"
    );
}

#[gpui::test]
fn a_push_rejected_for_new_commits_offers_the_pull_that_can_take_them_in(cx: &mut TestAppContext) {
    let f = fixture();
    let theirs = f.others_push("main");
    f.commit("mine");
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.push(window, cx));
    app.until("a pull is offered", |app| {
        app.draw();
        app.shown("offer:Pull and rebase")
    });
    // The offer says what happened, so no panel says it again.
    assert!(!app.shown("job:failed"));
    app.click("offer:Pull and rebase");
    // Seen red: a pull as the settings say, which only fast-forwards, takes nothing in.
    app.until("mine is on top of theirs", |_| {
        rev(&f.repo, "HEAD~1") == theirs
    });
    app.until_jobs_end();
    app.operate(|operations, window, cx| operations.push(window, cx));
    app.until("origin has mine", |_| {
        rev(&f.origin, "main") == rev(&f.repo, "main")
    });
}

#[gpui::test]
fn a_merge_that_stops_in_conflicts_goes_to_them_and_shows_no_failure(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "-c", "topic"]);
    std::fs::write(f.repo.join("file.txt"), "theirs\n").unwrap();
    git(&f.repo, &["commit", "--quiet", "-am", "theirs"]);
    git(&f.repo, &["switch", "--quiet", "main"]);
    std::fs::write(f.repo.join("file.txt"), "mine\n").unwrap();
    git(&f.repo, &["commit", "--quiet", "-am", "mine"]);
    let mut app = f.open(cx);
    let commit = Selected::Commit(Oid::from_hex(rev(&f.repo, "topic")));
    app.workspace.update(app.cx, |workspace, cx| {
        workspace
            .selection
            .update(cx, |selection, cx| selection.select(commit, cx));
    });
    app.operate(|operations, _, _| {
        operations.write(LocalWrite::Merge {
            what: "topic".to_owned(),
            mode: cairn_repo::MergeMode::Default,
        });
    });
    app.until("the conflict is there to resolve", |app| {
        app.draw();
        app.shown("in-progress") && app.shown("status:U:file.txt")
    });
    app.until_jobs_end();
    assert!(matches!(app.banner(), Some(Banner::Conflicts { .. })));
    assert!(!app.shown("job:failed"));
    // git's words are a click away.
    app.click("job:failed-line");
    assert!(app.shown("job:failed"));
}

#[gpui::test]
fn a_rebase_refused_for_local_changes_goes_through_with_them_put_back(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("topic");
    std::fs::write(f.repo.join("file.txt"), "changed\n").unwrap();
    let mut app = f.open(cx);
    app.operate(|operations, _, _| {
        operations.write(LocalWrite::Rebase {
            onto: "topic".to_owned(),
        });
    });
    app.until("stashing is offered", |app| {
        app.draw();
        app.shown("job:autostash")
    });
    app.click("job:autostash");
    app.until("main has the work", |_| {
        rev(&f.repo, "main") == rev(&f.repo, "topic")
    });
    app.until_jobs_end();
    let file = std::fs::read_to_string(f.repo.join("file.txt")).unwrap();
    assert_eq!(file, "changed\n");
}

#[gpui::test]
fn enter_gives_the_answers_from_a_checkbox_too(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.create_branch(None, window, cx));
    app.write_text("side");
    // Space switches the box off: the branch is made, and not switched to.
    app.press("tab space enter");
    app.until("the branch is there", |_| has(&f.repo, "refs/heads/side"));
    app.until_jobs_end();
    // Seen red: Enter switched the box back on, and gave nothing.
    assert_eq!(head(&f.repo), "main");
}

#[gpui::test]
fn a_hard_reset_names_the_files_it_loses_and_waits_for_a_click(cx: &mut TestAppContext) {
    let f = fixture();
    f.commit("second");
    let first = rev(&f.repo, "HEAD~1");
    std::fs::write(f.repo.join("file.txt"), "changed\n").unwrap();
    let mut app = f.open(cx);
    let to = Oid::from_hex(first.clone());
    app.operate(|operations, window, cx| {
        operations.reset(to, ResetMode::Hard, window, cx);
    });
    let warning = "dialog:note:Uncommitted changes in 1 file will be lost for good.";
    assert!(app.shown(warning));
    assert!(app.shown("dialog:note:1 commit on no other branch or tag will be lost."));
    app.press("enter");
    app.until_writes_ran(&f.repo);
    assert_ne!(rev(&f.repo, "HEAD"), first, "Enter reset it");
    let to = Oid::from_hex(first.clone());
    app.operate(|operations, window, cx| {
        operations.reset(to, ResetMode::Hard, window, cx);
    });
    app.click("dialog:submit");
    app.until("HEAD is back", |_| rev(&f.repo, "HEAD") == first);
    app.until_jobs_end();
    assert_eq!(
        std::fs::read_to_string(f.repo.join("file.txt")).unwrap(),
        "one\n"
    );
}

#[gpui::test]
fn stashing_takes_untracked_files_only_when_asked(cx: &mut TestAppContext) {
    let f = fixture();
    std::fs::write(f.repo.join("file.txt"), "changed\n").unwrap();
    std::fs::write(f.repo.join("new.txt"), "new\n").unwrap();
    let mut app = f.open(cx);
    app.until("the untracked file is read", |app| {
        app.draw();
        app.shown("status:?:new.txt")
    });
    app.operate(|operations, window, cx| operations.stash(window, cx));
    app.write_text("half done");
    app.press("enter");
    app.until("the stash shows", |app| {
        app.draw();
        app.shown("sidebar:stash@{0}")
    });
    assert!(git(&f.repo, &["stash", "list"]).contains("half done"));
    assert!(f.repo.join("new.txt").exists());

    // Now only the untracked file is left, so the dialog means that one.
    app.until("the tracked change is gone", |app| {
        app.draw();
        !app.shown("status:M:file.txt")
    });
    app.operate(|operations, window, cx| operations.stash(window, cx));
    app.press("enter");
    app.until("it is stashed too", |_| !f.repo.join("new.txt").exists());
}

#[gpui::test]
fn a_branch_that_isnt_checked_out_is_switched_to_before_a_merge(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("feature");
    git(&f.repo, &["branch", "release"]);
    let mut app = f.open(cx);
    app.operate(|operations, _, _| {
        operations.on_branch("release", |operations, _, _| {
            operations.fast_forward("feature");
        });
    });
    app.until("release has the work", |_| {
        rev(&f.repo, "release") == rev(&f.repo, "feature")
    });
    assert_eq!(head(&f.repo), "release");
    assert_ne!(rev(&f.repo, "main"), rev(&f.repo, "feature"));
}

#[gpui::test]
fn what_waits_for_a_switch_never_happens_when_git_refuses_it(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "-c", "release"]);
    std::fs::write(f.repo.join("file.txt"), "theirs\n").unwrap();
    git(&f.repo, &["commit", "--quiet", "-am", "change file"]);
    git(&f.repo, &["switch", "--quiet", "main"]);
    f.branch_with_work("feature");
    std::fs::write(f.repo.join("file.txt"), "mine\n").unwrap();
    let main = rev(&f.repo, "main");
    let mut app = f.open(cx);
    app.operate(|operations, _, _| {
        operations.on_branch("release", |operations, _, _| {
            operations.fast_forward("feature");
        });
    });
    app.until_jobs_end();
    // The marker: a later Job in the same queue, which a merge sent after the switch would
    // come before.
    app.operate(|operations, _, _| operations.fast_forward("main"));
    app.until("the marker has run", |app| app.jobs_seen().len() == 2);
    app.until_jobs_end();
    // Seen red: `job_changed` running what waits whatever the Job's end merged into main.
    assert_eq!(app.jobs_seen().len(), 2);
    assert_eq!(rev(&f.repo, "main"), main);
}

#[gpui::test]
fn a_remote_is_added_and_shows_before_anything_was_fetched_from_it(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = f.open(cx);
    app.click("sidebar:add:Remotes");
    app.draw();
    app.write_text("backup");
    app.click("dialog:field:url");
    app.write_text("https://example.invalid/tool.git");
    app.press("enter");
    app.until("its group shows", |app| {
        app.draw();
        app.shown("sidebar:refs/remotes/backup/")
    });
    assert_eq!(
        git(&f.repo, &["remote", "get-url", "backup"]).trim(),
        "https://example.invalid/tool.git"
    );
}

#[gpui::test]
fn a_discard_asks_first_and_can_be_undone(cx: &mut TestAppContext) {
    let f = fixture();
    let file = f.repo.join("file.txt");
    std::fs::write(&file, "changed\n").unwrap();
    let mut app = f.open(cx);
    let discard = |app: &mut App| {
        app.operate(|operations, window, cx| {
            operations.discard(vec![RepoPath::new("file.txt")], window, cx);
        });
    };
    let text = || std::fs::read_to_string(&file).unwrap();
    discard(&mut app);
    app.press("enter");
    app.until_writes_ran(&f.repo);
    assert_eq!(text(), "changed\n", "Enter discarded it");
    discard(&mut app);
    app.click("dialog:submit");
    app.until("the way back is offered", |app| {
        app.draw();
        app.shown("undo:undo")
    });
    assert_eq!(text(), "one\n");
    app.click("undo:undo");
    app.until("the change is back", |_| text() == "changed\n");
}

#[gpui::test]
fn commits_are_picked_oldest_first_whatever_order_they_were_chosen_in(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "-c", "topic"]);
    for text in ["two\n", "three\n"] {
        std::fs::write(f.repo.join("file.txt"), text).unwrap();
        git(&f.repo, &["commit", "--quiet", "-am", text.trim()]);
    }
    let (newer, older) = (rev(&f.repo, "topic"), rev(&f.repo, "topic~1"));
    git(&f.repo, &["switch", "--quiet", "main"]);
    f.commit("moved on");
    let mut app = f.open(cx);
    let picked = vec![Oid::from_hex(newer), Oid::from_hex(older)];
    app.operate(|operations, window, cx| operations.cherry_pick(picked, window, cx));
    app.click("dialog:submit");
    app.until_jobs_end();
    // Seen red: picked as given, the newer one conflicts with what the older one hadn't written.
    let subjects = git(&f.repo, &["log", "-3", "--format=%s"]);
    assert_eq!(
        subjects.lines().collect::<Vec<_>>(),
        ["three", "two", "moved on"]
    );
}

#[gpui::test]
fn a_branch_merges_though_a_tag_has_its_name(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["tag", "same"]);
    f.branch_with_work("same");
    let mut app = f.open(cx);
    app.click("sidebar:refs/heads/same");
    app.press("shift-f10");
    // Switch, Push, Set upstream, Merge.
    app.press("down down down down enter");
    app.draw();
    app.click("dialog:submit");
    app.until_jobs_end();
    // Seen red: by its short name, git merged the tag, which main has already.
    app.until("main has the work", |_| {
        rev(&f.repo, "main") == rev(&f.repo, "refs/heads/same")
    });
}

#[gpui::test]
fn a_force_never_replaces_commits_the_user_hasnt_seen(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("topic");
    git(&f.repo, &["push", "--quiet", "-u", "origin", "topic"]);
    let mut app = f.open(cx);
    let theirs = f.others_push("topic");
    app.operate(|operations, window, cx| {
        operations.force_push("topic", "origin", "topic", window, cx);
    });
    app.click("dialog:submit");
    app.until("a fetch is offered", |app| {
        app.draw();
        app.shown("offer:Fetch")
    });
    assert_eq!(rev(&f.origin, "topic"), theirs);
}

#[gpui::test]
fn a_file_no_copy_can_be_kept_of_is_named_before_it_goes(cx: &mut TestAppContext) {
    let f = fixture();
    let large = f.repo.join("large");
    let file = std::fs::File::create(&large).unwrap();
    file.set_len(33 << 20).unwrap();
    drop(file);
    let mut app = f.open(cx);
    let discard = |app: &mut App| {
        app.operate(|operations, window, cx| {
            operations.discard(vec![RepoPath::new("large")], window, cx);
        });
        app.click("dialog:submit");
        app.until("it asks again", |app| {
            app.draw();
            app.shown("dialog:note:Nothing has been changed yet.")
        });
    };
    discard(&mut app);
    // Seen red: it was gone, and the dialog had only said "all but very large files".
    assert!(large.exists());
    app.press("escape");
    app.until_writes_ran(&f.repo);
    assert!(large.exists());
    discard(&mut app);
    app.click("dialog:submit");
    app.until("it is gone", |_| !large.exists());
}

#[gpui::test]
fn a_branch_deleted_here_and_on_the_remote_names_the_commits_that_go(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch_with_work("topic");
    git(&f.repo, &["push", "--quiet", "-u", "origin", "topic"]);
    let mut app = f.open(cx);
    app.operate(|operations, window, cx| operations.delete_branch("topic", window, cx));
    let kept = "dialog:note:Every commit on it is on another branch or tag too.";
    let lost = "dialog:note:1 commit on it, and on no other branch or tag, will be lost.";
    assert!(app.shown(kept) && !app.shown(lost));
    app.click("dialog:toggle:remote");
    // Seen red: the remote's branch still counted as the other one that has them.
    assert!(app.shown(lost) && !app.shown(kept));

    // A fetch while the dialog is open brings a commit nobody has looked at.
    let theirs = f.others_push("topic");
    git(&f.repo, &["fetch", "--quiet"]);
    app.click("dialog:submit");
    app.until("a fetch is offered", |app| {
        app.draw();
        app.shown("offer:Fetch")
    });
    assert_eq!(rev(&f.origin, "topic"), theirs);
}

#[gpui::test]
fn an_ignored_file_a_switch_replaced_is_offered_back(cx: &mut TestAppContext) {
    let f = fixture();
    let secrets = f.repo.join(".env");
    git(&f.repo, &["switch", "--quiet", "-c", "topic"]);
    std::fs::write(&secrets, "committed\n").unwrap();
    git(&f.repo, &["add", ".env"]);
    git(&f.repo, &["commit", "--quiet", "-m", "secrets"]);
    git(&f.repo, &["switch", "--quiet", "main"]);
    std::fs::write(f.repo.join(".git/info/exclude"), ".env\n").unwrap();
    std::fs::write(&secrets, "mine\n").unwrap();
    let text = || std::fs::read_to_string(&secrets).unwrap();
    let mut app = f.open(cx);
    app.send(Intent::Switch("topic".to_owned()));
    // Seen red: git had replaced it, and nothing said so.
    app.until("the way back is offered", |app| {
        app.draw();
        app.shown("undo:undo")
    });
    assert_eq!(text(), "committed\n");
    app.click("undo:undo");
    app.until("the file is back", |_| {
        head(&f.repo) == "main" && secrets.exists() && text() == "mine\n"
    });
}
