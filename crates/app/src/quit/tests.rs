//! The real window, Repo service and git in a temp repository: opening a repo, closing the
//! window, and answering its prompts.
//! The test platform's `quit` does nothing, so each test watches the exit hook instead.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cairn_repo::{Intent, PushRequest};
use gpui::{Modifiers, TestAppContext, px, size};

use crate::testing::{
    App, Release, block_until, git, hermetic, open, post_checkout_hook, repo_with_commit, slash,
    slow_remote,
};

/// How long a test waits when nothing marks what must not happen. A close that exits
/// does so well within this: `closing_with_nothing_running_exits_without_asking` is the
/// control.
const SETTLE: Duration = Duration::from_millis(300);

/// A repository with a branch `other` and a commit to push. A `post-checkout` hook and a
/// wrapper around git on the remote each block until the release file exists or the temp dir
/// is gone: a Force quit leaves its hook running after the test has ended.
struct Fixture {
    repo: PathBuf,
    remote: PathBuf,
    release: Release,
    /// Created by the hook and the wrapper once they are blocked.
    blocked: PathBuf,
    // Last, so that it drops after `release`.
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("copy");
    let remote = dir.path().join("remote.git");
    let release = dir.path().join("release");
    let blocked = dir.path().join("blocked");
    let path = |p: &Path| p.to_str().unwrap().to_owned();
    git(dir.path(), &["init", "--quiet", &path(&repo)]);
    git(dir.path(), &["init", "--quiet", "--bare", &path(&remote)]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "base"]);
    git(&repo, &["branch", "other"]);
    git(&repo, &["remote", "add", "origin", &path(&remote)]);
    git(&repo, &["config", "push.default", "current"]);

    let block = format!(
        "touch '{}'\n{}",
        slash(&blocked),
        block_until(&release, dir.path())
    );
    post_checkout_hook(&repo, &block);
    slow_remote(&repo, dir.path(), &block);
    Fixture {
        repo,
        remote,
        release: Release(release),
        blocked,
        _dir: dir,
    }
}

impl Fixture {
    fn release(&self) {
        self.release.release();
    }

    /// Whether the push reached the remote: the bare remote started with no commits.
    fn remote_has_the_push(&self) -> bool {
        !git(&self.remote, &["for-each-ref"]).is_empty()
    }
}

impl App<'_> {
    /// Runs the app while two reads of the repository finish, and for at least [`SETTLE`].
    /// A wrong Quit still needs the Network queue and Bridge to publish and show its exit.
    fn settle(&mut self, repo: &Path) {
        let end = Instant::now() + SETTLE;
        for _ in 0..2 {
            git(repo, &["diff-files", "-z"]);
            git(repo, &["hash-object", ".git/HEAD"]);
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
        }
        self.until("the wait ends", |_| Instant::now() >= end);
    }

    /// A user's click on the window's close button. It never closes the window itself: the
    /// app exits once the Repo service has quit.
    fn close(&mut self) {
        assert!(!self.cx.simulate_close(), "the window closed by itself");
        self.cx.run_until_parked();
    }

    fn prompt(&self) -> Option<String> {
        self.cx.pending_prompt().map(|(message, _)| message)
    }

    fn answer(&mut self, button: &str) {
        self.cx.simulate_prompt_answer(button);
        self.cx.run_until_parked();
    }

    /// Whether the banner is up, saying a Quit waits on a Local write Job.
    fn banner_shown(&mut self) -> bool {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.quit.read(cx).flow.waiting_on().is_some()
        })
    }

    /// Sends `intent` and waits until git is blocked and the Job's Snapshot reached the view.
    fn start_blocked(&mut self, intent: Intent, f: &Fixture) {
        self.send(intent);
        self.wait_until_blocked(f);
    }

    /// Waits until git is blocked and the Job's Snapshot reached the view.
    fn wait_until_blocked(&mut self, f: &Fixture) {
        self.until("the Job is blocked and shown", |app| {
            f.blocked.exists()
                && app.workspace.read_with(app.cx, |workspace, cx| {
                    !workspace.quit.read(cx).flow.jobs.is_empty()
                })
        });
    }

    fn start_a_blocked_switch(&mut self, f: &Fixture) {
        self.start_blocked(Intent::Switch("other".to_owned()), f);
    }

    /// A close under a blocked hook, leaving the Quit waiting on it.
    fn quit_under_a_blocked_hook(&mut self, f: &Fixture) {
        self.start_a_blocked_switch(f);
        self.close();
        self.until("the banner is up", |app| app.banner_shown());
    }

    /// Fails if the app exits during the work-sized window.
    fn assert_stays_open(&mut self, repo: &Path, why: &str) {
        self.settle(repo);
        assert!(!self.exited.get(), "{why}");
    }
}

#[gpui::test]
fn closing_with_nothing_running_exits_without_asking(cx: &mut TestAppContext) {
    let mut app = open(cx, None);
    // Seen red: a window that closes by itself fails `close`.
    app.close();
    assert_eq!(app.prompt(), None);
    app.until("the app exits", |app| app.exited.get());
}

#[gpui::test]
fn opening_a_repo_shows_its_refs_and_status_in_the_window(cx: &mut TestAppContext) {
    let f = fixture();
    std::fs::write(f.repo.join("untracked-marker.txt"), "new\n").unwrap();
    let mut app = open(cx, Some(&f.repo));

    app.until("the branch and untracked file are rendered", |app| {
        // The test window draws only on resize. These selectors belong to rendered rows,
        // so seeing both proves that the Bridge delivered both kinds of Snapshot. Seen
        // red: dropping either Refs or Untracked in Bridge::apply times out here.
        app.cx.simulate_resize(size(px(901.), px(701.)));
        app.cx.run_until_parked();
        app.shown("sidebar:refs/heads/other")
            && app
                .cx
                .debug_bounds("status:?:untracked-marker.txt")
                .is_some()
    });
}

#[gpui::test]
fn closing_under_a_blocked_hook_waits_with_the_banner_and_asks_nothing(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));

    app.quit_under_a_blocked_hook(&f);
    assert_eq!(app.prompt(), None);
    // Seen red: a window that closes without the Quit waiting sets the flag in this window.
    app.assert_stays_open(&f.repo, "exited under a blocked hook");

    f.release();
    app.until("the app exits", |app| app.exited.get());
}

#[gpui::test]
fn a_second_close_under_a_blocked_hook_asks_before_force_quit(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.quit_under_a_blocked_hook(&f);

    app.close();
    assert_eq!(
        app.prompt().as_deref(),
        Some("Force quit while git is running?")
    );
    // Seen red: a Force quit sent before the answer exits within this window.
    app.assert_stays_open(&f.repo, "force quit without an answer");

    app.answer("Force quit");
    app.until("the app exits", |app| app.exited.get());
    assert!(!f.release.0.exists(), "the hook is still blocked");
}

#[gpui::test]
fn the_banners_force_quit_button_asks_first(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.quit_under_a_blocked_hook(&f);

    // The test window draws only when resized. This one also proves the banner renders.
    app.cx.simulate_resize(size(px(901.), px(701.)));
    // Seen red: without the button's click handler, no question comes up.
    let button = app
        .cx
        .debug_bounds("force-quit")
        .expect("the banner shows its button");
    app.cx.simulate_click(button.center(), Modifiers::default());
    app.cx.run_until_parked();
    assert_eq!(
        app.prompt().as_deref(),
        Some("Force quit while git is running?")
    );

    app.answer("Force quit");
    app.until("the app exits", |app| app.exited.get());
}

#[gpui::test]
fn keep_waiting_leaves_the_quit_waiting_for_the_hook(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.quit_under_a_blocked_hook(&f);

    app.close();
    app.answer("Keep waiting");
    assert_eq!(app.prompt(), None);
    // Seen red: taking any answer as a yes exits within this window.
    app.assert_stays_open(&f.repo, "force quit after Keep waiting");

    // The question can be asked again, and the Quit still finishes on its own.
    app.close();
    assert!(app.prompt().is_some(), "the second question wasn't asked");
    app.answer("Keep waiting");
    f.release();
    app.until("the app exits", |app| app.exited.get());
}

#[gpui::test]
fn another_close_while_a_question_is_up_asks_nothing_more(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.quit_under_a_blocked_hook(&f);

    app.close();
    app.close();
    app.answer("Keep waiting");
    // Seen red: without the `asking` check, a second question is left pending here.
    assert_eq!(app.prompt(), None);
    f.release();
}

#[gpui::test]
fn closing_during_a_push_asks_first_and_keep_pushing_leaves_it_running(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_blocked(Intent::Push(PushRequest::Configured), &f);

    app.close();
    assert_eq!(app.prompt().as_deref(), Some("A push is running"));
    app.answer("Keep pushing");
    // Seen red: a Quit sent regardless stops the push and exits within this window.
    app.assert_stays_open(&f.repo, "exited after Keep pushing");

    f.release();
    app.until("the push reaches the remote", |_| f.remote_has_the_push());
}

#[gpui::test]
fn stopping_the_push_when_asked_exits_and_nothing_reaches_the_remote(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_blocked(Intent::Push(PushRequest::Configured), &f);

    // Seen red: a Quit sent without asking leaves no prompt to answer.
    app.close();
    app.answer("Stop push and quit");
    app.until("the app exits", |app| app.exited.get());
    // Control: `closing_during_a_push_asks_first_and_keep_pushing_leaves_it_running`
    // reaches the remote.
    assert!(!f.remote_has_the_push());
}

#[gpui::test]
fn closing_during_a_fetch_doesnt_ask(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.draw();
    app.click("toolbar:fetch");
    app.wait_until_blocked(&f);

    app.close();
    // Seen red: treating every Network Job as a push asks here.
    assert_eq!(app.prompt(), None);
    app.until("the app exits", |app| app.exited.get());
}

#[gpui::test]
fn closing_after_a_push_ended_doesnt_ask(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_blocked(Intent::Push(PushRequest::Configured), &f);
    f.release();
    app.until("the view knows the push ended", |app| {
        app.workspace.read_with(app.cx, |workspace, cx| {
            workspace.quit.read(cx).flow.jobs.is_empty()
        })
    });

    // Seen red: a view that keeps ended Jobs never gets here.
    app.close();
    assert_eq!(app.prompt(), None);
    app.until("the app exits", |app| app.exited.get());
}

/// Opens a second, idle repository in a tab of its own, which is then the one on screen.
fn open_another_tab(app: &mut App, f: &Fixture) -> PathBuf {
    let idle = repo_with_commit(f.repo.parent().unwrap(), "idle");
    let first = app.workspace.clone();
    app.open_in_window(&idle);
    assert_ne!(app.workspace, first, "opened in the same tab");
    app.until("the second repository is shown", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/main")
    });
    idle
}

#[gpui::test]
fn closing_the_window_waits_for_a_local_write_in_a_tab_off_screen(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_a_blocked_switch(&f);
    let idle = open_another_tab(&mut app, &f);

    app.close();
    app.until("the banner is up", |app| app.banner_shown());
    // Seen red: `service_quit` exiting at the first service's Quit, which the idle tab's sends
    // at once.
    app.assert_stays_open(&idle, "exited while git ran in the other tab");

    f.release();
    app.until("the app exits", |app| app.exited.get());
    // The hook was let run to its end, not killed.
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/other"
    );
}

#[gpui::test]
fn a_force_quit_gives_up_on_every_tab(cx: &mut TestAppContext) {
    // Both are blocked: a service with nothing to wait for quits without being forced.
    let (f, g) = (fixture(), fixture());
    let mut app = open(cx, Some(&f.repo));
    app.start_a_blocked_switch(&f);
    app.open_in_window(&g.repo);
    app.start_a_blocked_switch(&g);

    app.close();
    app.until("the banner is up", |app| app.banner_shown());
    app.close();
    assert_eq!(
        app.prompt().as_deref(),
        Some("Force quit while git is running?")
    );
    // Seen red: a Force quit sent before the answer exits within this window.
    app.assert_stays_open(&g.repo, "force quit without an answer");
    app.answer("Force quit");
    // Seen red: a Force quit sent to one service only times out here.
    app.until("the app exits", |app| app.exited.get());
    assert!(
        !f.release.0.exists() && !g.release.0.exists(),
        "the hooks are still blocked"
    );
}

#[gpui::test]
fn closing_the_window_asks_about_a_push_in_a_tab_off_screen(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_blocked(Intent::Push(PushRequest::Configured), &f);
    let idle = open_another_tab(&mut app, &f);

    app.close();
    // Seen red: `on_close` looking only at the tab on screen.
    assert_eq!(app.prompt().as_deref(), Some("A push is running"));
    app.answer("Keep pushing");
    app.assert_stays_open(&idle, "exited after Keep pushing");
    f.release();
    app.until("the push reaches the remote", |_| f.remote_has_the_push());
}

#[gpui::test]
fn closing_a_tab_waits_for_its_local_write_and_leaves_the_window_open(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_a_blocked_switch(&f);
    let writing = app.workspace.clone();
    open_another_tab(&mut app, &f);

    app.click("tab:close:copy");
    // The tab stays in sight while git runs in it.
    app.settle(&f.repo);
    app.draw();
    assert!(app.shown("tab:copy"), "closed under a blocked hook");
    assert_eq!(app.prompt(), None);

    f.release();
    app.until("the tab is gone", |app| {
        app.draw();
        !app.shown("tab:copy")
    });
    assert!(!app.exited.get(), "closing a tab closed the window");
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/other"
    );
    // Its service goes with it. Seen red: `closing` keeping the tab after its `TabQuit`.
    let gone = writing.downgrade();
    drop(writing);
    app.until("its workspace is dropped", |_| gone.upgrade().is_none());
}

#[gpui::test]
fn closing_the_window_still_waits_for_a_tab_that_is_closing(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_a_blocked_switch(&f);
    let idle = open_another_tab(&mut app, &f);
    app.click("tab:close:copy");

    app.close();
    app.until("the banner is up", |app| app.banner_shown());
    // Seen red: `close_tab` taking the service out of `services` as it sends the Quit.
    app.assert_stays_open(&idle, "exited while the closed tab's git ran");
    f.release();
    app.until("the app exits", |app| app.exited.get());
}

#[gpui::test]
fn closing_a_tab_that_pushes_asks_first(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, Some(&f.repo));
    app.start_blocked(Intent::Push(PushRequest::Configured), &f);
    open_another_tab(&mut app, &f);

    app.click("tab:close:copy");
    // Seen red: `close_tab` sending the Quit whatever runs.
    assert_eq!(
        app.prompt().as_deref(),
        Some("A push is running in this tab")
    );
    app.answer("Keep pushing");
    f.release();
    app.until("the push reaches the remote", |_| f.remote_has_the_push());
    app.draw();
    assert!(app.shown("tab:copy"));
}

#[gpui::test]
fn no_tab_opens_once_a_quit_has_begun(cx: &mut TestAppContext) {
    let f = fixture();
    let idle = repo_with_commit(f.repo.parent().unwrap(), "idle");
    let mut app = open(cx, Some(&f.repo));
    app.quit_under_a_blocked_hook(&f);

    let before = app.workspace.clone();
    app.open_in_window(&idle);
    // Seen red: a tab started now has a service that no Quit reaches, and the exit never comes.
    assert_eq!(app.workspace, before);
    f.release();
    app.until("the app exits", |app| app.exited.get());
}
