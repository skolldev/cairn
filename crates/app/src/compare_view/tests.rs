//! Comparing two commits in the real window, with the real Repo service and git behind it.

use std::path::{Path, PathBuf};

use cairn_repo::{DiffSource, Oid, RefName};
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};

use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit};

fn commit(repo: &Path, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "--quiet", "-m", &format!("write {file}")]);
}

/// `feature` left `main` at its first commit, and each has a commit with a file of its own since.
fn diverged(parent: &Path) -> PathBuf {
    let repo = repo_with_commit(parent, "diverged");
    git(&repo, &["switch", "--quiet", "-c", "feature"]);
    commit(&repo, "feature.txt", "feature\n");
    git(&repo, &["switch", "--quiet", "main"]);
    commit(&repo, "main.txt", "main\n");
    repo
}

fn id(repo: &Path, rev: &str) -> Oid {
    Oid::from_hex(git(repo, &["rev-parse", rev]).trim())
}

impl App<'_> {
    fn finds(&mut self, selector: &str) {
        self.until(&format!("{selector} is drawn"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    fn click_as(&mut self, selector: &str, modifiers: Modifiers, button: MouseButton) {
        let position = self.bounds(selector).expect(selector).center();
        self.cx.simulate_event(MouseDownEvent {
            position,
            modifiers,
            button,
            click_count: 1,
            first_mouse: false,
        });
        self.cx.simulate_event(MouseUpEvent {
            position,
            modifiers,
            button,
            click_count: 1,
        });
        self.cx.run_until_parked();
        self.draw();
    }

    fn add_click(&mut self, selector: &str) {
        let secondary = self.cx.update(|_, cx| Modifiers::secondary_key(cx));
        self.click_as(selector, secondary, MouseButton::Left);
    }

    fn showing(&mut self) -> Selected {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.selection.read(cx).selected().clone()
        })
    }

    fn source(&mut self) -> Option<DiffSource> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let file = workspace.selection.read(cx).file()?;
            Some(file.source.clone())
        })
    }
}

#[gpui::test]
fn a_second_commit_is_compared_with_the_first_the_older_one_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = diverged(dir.path());
    let (main, base) = (id(&repo, "main"), id(&repo, "main~1"));
    let mut app = open(cx, Some(&repo));
    app.finds("graph-subject:write main.txt");
    app.click("graph-subject:write main.txt");
    app.add_click("graph-subject:base");
    app.finds("compare:totals:1:+1:-0");
    app.finds(&format!("compare:from:{}", base.short(7)));

    app.click("compared-files:main.txt");
    let between = |from: &Oid, to: &Oid| DiffSource::Between {
        from: from.clone(),
        to: to.clone(),
    };
    assert_eq!(app.source(), Some(between(&base, &main)));
    app.finds("diff-counts:+1-0");

    // The open file turns round with the two sides.
    app.click("compare:swap");
    app.finds("compare:totals:1:+0:-1");
    app.finds("diff-counts:+0-1");
    assert_eq!(app.source(), Some(between(&main, &base)));

    // A click on one of the two leaves the other.
    app.cx.simulate_keystrokes("escape");
    app.draw();
    app.add_click("graph-subject:base");
    assert_eq!(app.showing(), Selected::Commit(main));
}

#[gpui::test]
fn a_branch_is_compared_as_a_pull_request_shows_it_and_followed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let repo = diverged(dir.path());
    let mut app = open(cx, Some(&repo));
    app.finds("sidebar:refs/heads/feature");
    app.workspace.update(app.cx, |workspace, cx| {
        let feature = RefName::new("refs/heads/feature");
        let compare = workspace.operations.of_branch(&feature, cx);
        workspace.operations.compare(compare.unwrap(), cx);
    });
    app.finds("compare:from:main");
    app.finds("compare:to:feature");
    // Only its own file, and not that main's is missing from it.
    app.finds("compare:totals:1:+1:-0");
    app.click("compare:since-diverged");
    app.finds("compare:totals:2:+1:-1");
    app.click("compare:since-diverged");
    app.finds("compare:totals:1:+1:-0");

    git(&repo, &["switch", "--quiet", "feature"]);
    commit(&repo, "later.txt", "later\n");
    // Seen red: without `follow_refs`, it goes on showing the commit the branch was at.
    app.finds("compare:totals:2:+2:-0");
}
