//! The Fetch control in the real window, with the real Repo service and git behind it: a
//! fetch from a real local remote, its progress and Stop, and git's own error.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cairn_repo::{Intent, JobKind, JobState, PushRequest};
use gpui::{Modifiers, MouseButton, TestAppContext, point, px};

use crate::jobs::Banner;
use crate::testing::{
    App, Release, block_until, git, hermetic, open, repo_with_commit, slash, slow_remote,
};

/// A clone `copy` of the repository `origin`, which has `main` and `gone`.
struct Fixture {
    repo: PathBuf,
    origin: PathBuf,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let origin = repo_with_commit(dir.path(), "origin");
    git(&origin, &["branch", "gone"]);
    let repo = dir.path().join("copy");
    git(
        dir.path(),
        &[
            "clone",
            "--quiet",
            origin.to_str().unwrap(),
            repo.to_str().unwrap(),
        ],
    );
    Fixture { repo, origin, dir }
}

/// Opens `repo` and waits until the sidebar shows `origin/main`.
fn open_with_remote<'a>(cx: &'a mut TestAppContext, repo: &Path) -> App<'a> {
    let mut app = open(cx, Some(repo));
    app.until("the sidebar shows origin/main", |app| {
        app.draw();
        app.shown("sidebar:refs/remotes/origin/main")
    });
    app
}

#[gpui::test]
fn pressing_fetch_shows_a_new_remote_branch_and_drops_a_deleted_one_once_the_job_is_done(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    git(&f.origin, &["branch", "new"]);
    git(&f.origin, &["branch", "--quiet", "-D", "gone"]);
    let mut app = open_with_remote(cx, &f.repo);
    assert!(!app.shown("sidebar:refs/remotes/origin/new"));
    assert!(app.shown("sidebar:refs/remotes/origin/gone"));

    app.click("toolbar:fetch");
    // The refs refresh comes before the Job's outcome, and the watcher can show refs read
    // mid-fetch, so wait for both.
    app.until("the fetch is done and origin/new is shown", |app| {
        app.draw();
        app.shown("job:done") && app.shown("sidebar:refs/remotes/origin/new")
    });
    assert_eq!(app.jobs_seen(), [(JobKind::Fetch, JobState::Done(Ok(())))]);
    // Seen red: the service's fetch without `--prune` leaves it shown.
    assert!(!app.shown("sidebar:refs/remotes/origin/gone"));
}

#[gpui::test]
fn the_keyboard_shortcut_fetches(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.origin, &["branch", "new"]);
    let mut app = open_with_remote(cx, &f.repo);

    press_shortcut(&mut app);
    // Seen red: without `track_focus` on the window's root, nothing handles the key.
    app.until("the fetch is done and origin/new is shown", |app| {
        app.draw();
        app.shown("job:done") && app.shown("sidebar:refs/remotes/origin/new")
    });

    // With focus in the filter box, the shortcut still fetches.
    app.click("sidebar:filter");
    press_shortcut(&mut app);
    // Seen red: the root's focus and action moved onto the header, which holds focus only
    // while nothing inside the window does.
    app.until("a second fetch is done", |app| {
        app.jobs_seen()
            .iter()
            .filter(|(_, state)| *state == JobState::Done(Ok(())))
            .count()
            == 2
    });
}

fn press_shortcut(app: &mut App) {
    app.cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-shift-f"
    } else {
        "ctrl-shift-f"
    });
}

#[gpui::test]
fn fetch_is_disabled_while_no_repository_is_open(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open(cx, None);
    app.draw();

    app.click("toolbar:fetch");
    press_shortcut(&mut app);
    // The marker: a fetch asked for before the Open would have published its Snapshot
    // before this fetch's.
    app.open_repo(&f.repo);
    app.until("the sidebar shows origin/main", |app| {
        app.draw();
        app.shown("sidebar:refs/remotes/origin/main")
    });
    app.click("toolbar:fetch");
    app.until("the fetch is done", |app| {
        app.jobs_seen()
            .iter()
            .any(|(_, state)| *state == JobState::Done(Ok(())))
    });

    // Seen red: a Workspace::fetch without its `opened` check.
    assert_eq!(app.jobs_seen(), [(JobKind::Fetch, JobState::Done(Ok(())))]);
}

#[gpui::test]
fn a_slow_fetch_shows_the_remotes_latest_line_and_stop_ends_it_as_stopped(cx: &mut TestAppContext) {
    let f = fixture();
    let release = Release(f.dir.path().join("release"));
    slow_remote(
        &f.repo,
        f.dir.path(),
        &format!(
            "echo 'slow remote waiting' >&2\n{}",
            block_until(&release.0, f.dir.path())
        ),
    );
    let mut app = open_with_remote(cx, &f.repo);

    app.click("toolbar:fetch");
    app.until("the fetch shows running with the remote's line", |app| {
        app.draw();
        app.banner()
            == Some(Banner::Running {
                title: "git fetch".to_owned(),
                output: Some("slow remote waiting".to_owned()),
            })
    });
    assert!(app.shown("job:output"));

    app.click("job:stop");
    app.until("the fetch shows stopped", |app| {
        app.draw();
        app.shown("job:stopped")
    });
    assert!(!app.shown("job:failed"));
    assert_eq!(app.jobs_seen(), [(JobKind::Fetch, JobState::Stopped)]);
    assert!(!release.0.exists(), "the remote was released, not stopped");
}

#[gpui::test]
fn stop_ends_a_queued_fetch_before_it_starts(cx: &mut TestAppContext) {
    let f = fixture();
    let release = Release(f.dir.path().join("release"));
    let log = f.dir.path().join("remote.log");
    slow_remote(
        &f.repo,
        f.dir.path(),
        &format!(
            "echo run >> '{}'\necho 'slow remote waiting' >&2\n{}",
            slash(&log),
            block_until(&release.0, f.dir.path())
        ),
    );
    let mut app = open_with_remote(cx, &f.repo);
    // Network Jobs run one at a time, so a fetch queues behind a push the remote holds.
    app.send(Intent::Push(PushRequest::Configured));
    app.until("the push is running", |app| {
        app.jobs_seen().iter().any(|(kind, state)| {
            *kind == JobKind::Push(PushRequest::Configured) && *state == JobState::Running
        })
    });

    app.click("toolbar:fetch");
    app.until("the fetch shows queued", |app| {
        app.draw();
        app.shown("job:queued")
    });
    // Seen red: a Stop offered only while a fetch runs isn't drawn here.
    app.click("job:stop");
    app.until("the fetch shows stopped", |app| {
        app.draw();
        app.shown("job:stopped")
    });
    release.release();
    // The marker: the push ends after the queue has dealt with the stopped fetch.
    app.until("the push is done", |app| {
        app.jobs_seen().iter().any(|(kind, state)| {
            *kind == JobKind::Push(PushRequest::Configured) && *state == JobState::Done(Ok(()))
        })
    });

    assert_eq!(
        app.jobs_seen(),
        [
            (
                JobKind::Push(PushRequest::Configured),
                JobState::Done(Ok(()))
            ),
            (JobKind::Fetch, JobState::Stopped)
        ]
    );
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "run\n",
        "the fetch reached the remote"
    );
}

#[gpui::test]
fn a_remote_that_refuses_shows_gits_own_stderr(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_with_remote(cx, &f.repo);
    let missing = f.dir.path().join("missing");
    git(
        &f.repo,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );

    app.click("toolbar:fetch");
    app.until("the fetch fails", |app| {
        app.draw();
        matches!(app.banner(), Some(Banner::Failed { .. }))
    });
    let Some(Banner::Failed { title, error, .. }) = app.banner() else {
        unreachable!()
    };
    assert_eq!(title, "git fetch");
    let reported = app
        .jobs_seen()
        .into_iter()
        .find_map(|(kind, state)| match state {
            JobState::Done(Err(error)) if kind == JobKind::Fetch => Some(error),
            _ => None,
        });
    // Seen red: a banner that shows only git's first line.
    assert_eq!(
        Some(&error),
        reported.as_ref(),
        "not as the Job reported it"
    );
    assert!(
        error.contains("does not appear to be a git repository"),
        "{error}"
    );
    assert!(app.shown("job:failed"));
    assert!(!app.shown("job:stop"), "an ended fetch offers Stop");
}

#[gpui::test]
fn pressing_fetch_again_while_one_is_running_starts_no_other(cx: &mut TestAppContext) {
    let f = fixture();
    let release = Release(f.dir.path().join("release"));
    let log = f.dir.path().join("remote.log");
    slow_remote(
        &f.repo,
        f.dir.path(),
        &format!(
            "echo run >> '{}'\necho 'slow remote waiting' >&2\n{}",
            slash(&log),
            block_until(&release.0, f.dir.path())
        ),
    );
    let mut app = open_with_remote(cx, &f.repo);

    // The second press comes before the first fetch's Snapshot has reached the window.
    app.click("toolbar:fetch");
    app.click("toolbar:fetch");
    app.until("a fetch is running", |app| {
        app.jobs_seen()
            .iter()
            .any(|(_, state)| *state == JobState::Running)
    });
    app.click("toolbar:fetch");
    release.release();
    // The marker: a second fetch's Queued Snapshot is published as it is asked for, so it
    // would reach the window before the first fetch's outcome.
    app.until("the fetch is done", |app| {
        app.jobs_seen()
            .iter()
            .any(|(_, state)| *state == JobState::Done(Ok(())))
    });

    // Seen red: without `fetch_asked`, the second press queues a fetch, and without the
    // check for a queued or running one, the third does.
    assert_eq!(app.jobs_seen(), [(JobKind::Fetch, JobState::Done(Ok(())))]);
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "run\n");
}

#[gpui::test]
fn a_push_without_an_upstream_offers_to_set_one(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "-c", "topic"]);
    let mut app = open_with_remote(cx, &f.repo);
    app.send(Intent::Push(PushRequest::Configured));
    app.until("an upstream is offered", |app| {
        app.draw();
        app.shown("job:set-upstream")
    });
    app.click("job:set-upstream");
    app.until("the branch is on the remote", |_| {
        !git(&f.origin, &["branch", "--list", "topic"]).is_empty()
    });
    // git writes the upstream after the branch has landed, so only the Job's end says it is there.
    app.until("the push has ended", |app| {
        app.draw();
        let pushed = |(kind, state): &(JobKind, JobState)| {
            matches!(kind, JobKind::Push(PushRequest::Branch { .. }))
                && *state == JobState::Done(Ok(()))
        };
        app.jobs_seen().iter().any(pushed) && !app.shown("job:set-upstream")
    });
    assert_eq!(
        git(&f.repo, &["config", "branch.topic.remote"]).trim(),
        "origin"
    );
}

#[gpui::test]
fn an_automatic_fetch_stays_out_of_sight_until_the_users_push_waits_for_it(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let release = Release(f.dir.path().join("release"));
    slow_remote(
        &f.repo,
        f.dir.path(),
        &block_until(&release.0, f.dir.path()),
    );
    let mut app = open_with_remote(cx, &f.repo);
    app.send(Intent::AutoFetch(Some(Duration::from_millis(200))));
    app.until("the automatic fetch runs", |app| {
        app.jobs_seen()
            .iter()
            .any(|(_, state)| *state == JobState::Running)
    });
    app.send(Intent::AutoFetch(None));
    app.draw();
    // Seen red: `newest` counting automatic Jobs.
    assert!(!app.shown("job"));

    app.send(Intent::Push(PushRequest::Configured));
    app.until("the push waits, and says so", |app| {
        app.draw();
        app.shown("job:queued")
    });
    app.click("job:stop");
    // It is the fetch that was in the way that ends.
    app.until("the fetch is stopped", |app| {
        app.jobs_seen()
            .iter()
            .any(|(kind, state)| *kind == JobKind::Fetch && *state == JobState::Stopped)
    });
    release.release();
    app.until("the push is done", |app| {
        app.jobs_seen().iter().any(|(kind, state)| {
            *kind == JobKind::Push(PushRequest::Configured) && *state == JobState::Done(Ok(()))
        })
    });
}

#[gpui::test]
fn a_press_on_the_controls_never_reaches_the_bar_that_moves_the_window(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_with_remote(cx, &f.repo);
    let start = app.bounds("toolbar:start").unwrap();
    let end = app.bounds("toolbar:end").unwrap();
    let within = [
        (start, "open-recent"),
        (start, "toolbar:branch-name"),
        (start, "toolbar:fetch"),
        (start, "toolbar:pull"),
        (start, "toolbar:pull-mode"),
        (start, "toolbar:push"),
        (start, "toolbar:branch"),
        (start, "toolbar:stash"),
        (start, "toolbar:pop"),
        (start, "toolbar:undo"),
        (start, "toolbar:undo-more"),
        (end, "toolbar:palette"),
        (end, "toolbar:settings"),
    ];
    for (group, control) in within {
        let at = app.bounds(control).unwrap().center();
        assert!(group.contains(&at), "{control} is outside its group");
    }
    // Between two buttons, where only the group is in the way. A test window can't be moved and
    // panics when asked to, and Windows asks the same thing of the bar: is it under the mouse?
    // Seen red: without `occlude`.
    for (left, right) in [
        ("toolbar:push", "toolbar:branch"),
        ("toolbar:palette", "toolbar:settings"),
    ] {
        let (left, right) = (app.bounds(left).unwrap(), app.bounds(right).unwrap());
        let gap = point((left.right() + right.left()) / 2., left.center().y);
        app.cx
            .simulate_mouse_down(gap, MouseButton::Left, Modifiers::default());
        app.cx.simulate_mouse_move(
            gap + point(px(1.), px(1.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        app.cx
            .simulate_mouse_up(gap, MouseButton::Left, Modifiers::default());
    }
}

#[gpui::test]
fn the_buttons_that_open_something_open_it(cx: &mut TestAppContext) {
    let f = fixture();
    std::fs::write(f.repo.join("new.txt"), "new\n").unwrap();
    let mut app = open_with_remote(cx, &f.repo);
    // Seen red: the branch's name and the button for a new one sharing the id "branch", with
    // which each forgets the other's press.
    for (button, opens) in [
        ("toolbar:branch", "dialog:submit"),
        ("toolbar:stash", "dialog:submit"),
        ("toolbar:branch-name", "command-palette"),
        ("toolbar:palette", "command-palette"),
        ("toolbar:settings", "settings"),
    ] {
        assert!(!app.shown(opens), "{opens} is open before {button}");
        app.click(button);
        app.until(&format!("{button} opens {opens}"), |app| {
            app.draw();
            app.shown(opens)
        });
        if opens != "settings" {
            app.press("escape");
            app.until(&format!("{opens} closes"), |app| {
                app.draw();
                !app.shown(opens)
            });
        }
    }
    // Seen red: the button sending its action to what has the focus.
    app.click_unfocused("settings:close");
    assert!(!app.shown("settings"));
}

#[gpui::test]
fn a_fetch_that_ends_well_shows_a_check_for_a_moment_and_one_that_fails_never_does(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let mut app = open_with_remote(cx, &f.repo);
    app.click("toolbar:fetch");
    app.wait_for("toolbar:fetch:landed");
    assert_eq!(app.jobs_seen(), [(JobKind::Fetch, JobState::Done(Ok(())))]);
    app.cx.executor().advance_clock(Duration::from_secs(1));
    app.cx.run_until_parked();
    app.draw();
    assert!(!app.shown("toolbar:fetch:landed"));

    let missing = f.dir.path().join("missing");
    git(
        &f.repo,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );
    app.click("toolbar:fetch");
    app.until("the fetch fails", |app| {
        app.draw();
        // Seen red: `record_job` that lands every Job that has ended.
        assert!(!app.shown("toolbar:fetch:landed"));
        app.shown("job:failed")
    });
}

#[gpui::test]
fn a_push_moves_no_button_while_it_runs_or_when_it_is_done(cx: &mut TestAppContext) {
    let f = fixture();
    let release = Release(f.dir.path().join("release"));
    slow_remote(
        &f.repo,
        f.dir.path(),
        &block_until(&release.0, f.dir.path()),
    );
    let mut app = open_with_remote(cx, &f.repo);
    let places = |app: &mut App| {
        ["toolbar:push", "toolbar:branch", "toolbar:undo-more"].map(|id| app.bounds(id).unwrap())
    };
    let before = places(&mut app);

    app.click("toolbar:push");
    app.wait_for("job:running");
    // Seen red: a sign of its own beside the icon, not in its place.
    assert_eq!(places(&mut app), before);
    release.release();
    app.wait_for("toolbar:push:landed");
    assert_eq!(places(&mut app), before);
}
