//! The sidebar in the real window, with the real Repo service and git behind it: its
//! sections, folders and remote groups, the filter box, and how HEAD shows.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext, point, px,
};

use super::rows::matched;
use crate::motion::SETTLE;
use crate::selection::Selected;
use crate::settings::Settings;
use crate::testing::{
    App, Release, block_until, git, hermetic, open, repo_with_commit, slash, slow_remote,
};

/// A repository on `main` with `feature/a` and `feature/b`, remotes `origin` (with its
/// symbolic `HEAD`) and `upstream`, tags `v1.0` and `v2.0`, and one stash.
struct Fixture {
    repo: PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let path = |p: &Path| p.to_str().unwrap().to_owned();
    git(&repo, &["branch", "feature/a"]);
    git(&repo, &["branch", "feature/b"]);
    git(&repo, &["tag", "v1.0"]);
    git(&repo, &["tag", "-a", "-m", "two", "v2.0"]);
    for remote in ["origin", "upstream"] {
        let bare = dir.path().join(format!("{remote}.git"));
        git(dir.path(), &["init", "--quiet", "--bare", &path(&bare)]);
        git(&repo, &["remote", "add", remote, &path(&bare)]);
        git(&repo, &["push", "--quiet", remote, "main"]);
        git(&repo, &["fetch", "--quiet", remote]);
    }
    git(&repo, &["remote", "set-head", "origin", "main"]);
    std::fs::write(repo.join("file.txt"), "two\n").unwrap();
    git(
        &repo,
        &["stash", "push", "--quiet", "-m", "work in progress"],
    );
    Fixture { repo, _dir: dir }
}

/// Opens `repo` and waits until the sidebar shows its refs.
fn open_sidebar<'a>(cx: &'a mut TestAppContext, repo: &Path) -> App<'a> {
    let mut app = open(cx, Some(repo));
    app.until("the sidebar shows the refs", |app| {
        app.draw();
        app.shown("sidebar:stash@{0}")
    });
    app
}

fn top(app: &mut App, selector: &str) -> f32 {
    let bounds = app
        .bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn't drawn"));
    f32::from(bounds.origin.y)
}

/// Types `text` into the filter box.
fn filter(app: &mut App, text: &str) {
    app.click("sidebar:filter");
    app.cx.simulate_input(text);
    app.draw();
}

#[gpui::test]
fn the_sidebar_shows_four_sections_in_order(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);

    let sections = ["Local", "Remotes", "Tags", "Stashes"].map(|section| {
        let selector = format!("sidebar:section:{section}");
        top(&mut app, &selector)
    });
    // Seen red: Tags built before Remotes in `Tree::new`.
    assert!(sections.is_sorted(), "sections out of order: {sections:?}");
    for shown in [
        "sidebar:refs/heads/main",
        "sidebar:refs/tags/v1.0",
        "sidebar:refs/tags/v2.0",
        "sidebar:stash@{0}",
    ] {
        assert!(app.shown(shown), "{shown} isn't shown");
    }
}

#[gpui::test]
fn a_slash_in_a_branch_name_shows_as_a_folder_holding_its_branches(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);

    // Seen red: `insert` making every segment a leaf leaves no folder to draw.
    let folder = top(&mut app, "sidebar:refs/heads/feature/");
    assert!(folder < top(&mut app, "sidebar:refs/heads/feature/a"));
    assert!(
        top(&mut app, "sidebar:refs/heads/feature/a")
            < top(&mut app, "sidebar:refs/heads/feature/b")
    );

    app.click("sidebar:refs/heads/feature/");
    assert!(!app.shown("sidebar:refs/heads/feature/a"));
    assert!(!app.shown("sidebar:refs/heads/feature/b"));
    assert!(
        app.shown("sidebar:refs/heads/main"),
        "collapsing the folder hid main"
    );

    app.click("sidebar:refs/heads/feature/");
    assert!(app.shown("sidebar:refs/heads/feature/a"));
}

#[gpui::test]
fn remote_branches_are_grouped_by_remote(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);

    let origin = top(&mut app, "sidebar:refs/remotes/origin/");
    let upstream = top(&mut app, "sidebar:refs/remotes/upstream/");
    let origin_main = top(&mut app, "sidebar:refs/remotes/origin/main");
    assert!(origin < origin_main && origin_main < upstream);
    assert!(upstream < top(&mut app, "sidebar:refs/remotes/upstream/main"));

    app.click("sidebar:refs/remotes/origin/");
    // Seen red: inserting remote branches beside their group instead of in it.
    assert!(!app.shown("sidebar:refs/remotes/origin/main"));
    assert!(app.shown("sidebar:refs/remotes/upstream/main"));
}

#[gpui::test]
fn a_remotes_symbolic_head_isnt_shown_as_a_branch(cx: &mut TestAppContext) {
    let f = fixture();
    // Control: the fixture has it.
    assert_eq!(
        git(&f.repo, &["symbolic-ref", "refs/remotes/origin/HEAD"]).trim(),
        "refs/remotes/origin/main"
    );
    let mut app = open_sidebar(cx, &f.repo);

    // The marker: the refs around it are drawn.
    assert!(app.shown("sidebar:refs/remotes/origin/main"));
    // Seen red: without the symref filter in `Tree::new`, it shows under `origin`.
    assert!(!app.shown("sidebar:refs/remotes/origin/HEAD"));
}

#[gpui::test]
fn each_section_collapses(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);

    for (section, row) in [
        ("Local", "sidebar:refs/heads/main"),
        ("Remotes", "sidebar:refs/remotes/upstream/"),
        ("Tags", "sidebar:refs/tags/v1.0"),
        ("Stashes", "sidebar:stash@{0}"),
    ] {
        app.click(&format!("sidebar:section:{section}"));
        // Seen red: a section that is always open.
        assert!(!app.shown(row), "{row} is shown with {section} collapsed");
    }
    assert!(app.shown("sidebar:section:Stashes"));
}

#[gpui::test]
fn the_filter_keeps_matches_in_open_folders_and_clearing_it_restores_the_collapse_state(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);
    app.click("sidebar:refs/heads/feature/");
    assert!(!app.shown("sidebar:refs/heads/feature/b"));

    filter(&mut app, "b");
    assert!(app.shown("sidebar:refs/heads/feature/"));
    // Seen red: rows built as if the filter were empty keep the folder closed.
    assert!(app.shown("sidebar:refs/heads/feature/b"));
    // Seen red: every ref matching.
    assert!(!app.shown("sidebar:refs/heads/feature/a"));
    assert!(!app.shown("sidebar:refs/heads/main"));
    assert!(!app.shown("sidebar:refs/tags/v1.0"));

    app.cx.simulate_keystrokes("backspace");
    app.draw();
    assert!(app.shown("sidebar:refs/heads/main"));
    assert!(app.shown("sidebar:refs/heads/feature/"));
    // Seen red: clearing the collapse state while a filter is set.
    assert!(
        !app.shown("sidebar:refs/heads/feature/b"),
        "the folder was opened by the filter and left open"
    );
}

#[gpui::test]
fn the_filter_ignores_case(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);

    filter(&mut app, "FEATURE/A");
    // Seen red: a filter that keeps its case.
    assert!(app.shown("sidebar:refs/heads/feature/a"));
    assert!(!app.shown("sidebar:refs/heads/feature/b"));
}

#[gpui::test]
fn the_current_branch_is_marked(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "feature/a"]);
    let mut app = open(cx, Some(&f.repo));
    // Seen red: no row marked current times out here.
    app.until("the current branch is marked", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/feature/a")
    });

    assert!(!app.shown("sidebar:current:refs/heads/main"));
    assert!(!app.shown("sidebar:detached"), "a branch shows as detached");
}

#[gpui::test]
fn a_detached_head_shows_its_short_oid_above_the_sections(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["switch", "--quiet", "--detach", "v2.0"]);
    let oid = git(&f.repo, &["rev-parse", "--short=10", "HEAD"]);
    let mut app = open_sidebar(cx, &f.repo);

    // Seen red: a 7-character oid isn't drawn under this selector.
    let detached = format!("sidebar:detached:{}", oid.trim());
    assert!(top(&mut app, &detached) < top(&mut app, "sidebar:section:Local"));
    assert!(!app.shown("sidebar:current:refs/heads/main"));
}

#[gpui::test]
fn a_local_branch_shows_its_counts_and_a_gone_upstream_says_so(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let bare = dir.path().join("origin.git");
    let bare = bare.to_str().unwrap();
    git(dir.path(), &["init", "--quiet", "--bare", bare]);
    git(&repo, &["remote", "add", "origin", bare]);
    git(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    let base = git(&repo, &["rev-parse", "main"]).trim().to_owned();
    for message in ["local 1", "local 2"] {
        git(
            &repo,
            &["commit", "--quiet", "--allow-empty", "-m", message],
        );
    }
    let mut upstream = base.clone();
    for message in ["upstream 1", "upstream 2", "upstream 3"] {
        let tree = format!("{base}^{{tree}}");
        upstream = git(
            &repo,
            &["commit-tree", &tree, "-p", &upstream, "-m", message],
        )
        .trim()
        .to_owned();
    }
    git(
        &repo,
        &["update-ref", "refs/remotes/origin/main", &upstream],
    );
    git(
        &repo,
        &["branch", "--quiet", "--track", "level", "origin/main"],
    );
    git(&repo, &["branch", "--quiet", "--no-track", "orphan"]);
    git(&repo, &["config", "branch.orphan.remote", "origin"]);
    git(&repo, &["config", "branch.orphan.merge", "refs/heads/gone"]);

    let mut app = open(cx, Some(&repo));
    // Seen red: no `report_visible` call in the list's processor, so nothing is counted.
    app.until("main shows its counts", |app| {
        app.draw();
        app.shown("sidebar:counts:refs/heads/main:↑2 ↓3")
    });
    // Seen red: `divergence` returning nothing for a gone upstream.
    assert!(app.shown("sidebar:gone:refs/heads/orphan"));
    // The marker that `level` was counted: its (0, 0) count has reached the sidebar.
    app.until("level is counted", |app| {
        let workspace = app.workspace.clone();
        app.cx.read(|cx| {
            workspace
                .read(cx)
                .refs
                .read(cx)
                .counts()
                .is_some_and(|counts| {
                    counts.result.as_ref().is_ok_and(|c| {
                        c.branches
                            .get(&cairn_repo::RefName::new("refs/heads/level"))
                            .is_some_and(|c| (c.ahead, c.behind) == (0, 0))
                    })
                })
        })
    });
    app.draw();
    // Seen red: `divergence` keeping zero counts.
    assert!(!app.shown("sidebar:counts:refs/heads/level:↑0 ↓0"));
    assert!(!app.shown("sidebar:gone:refs/heads/level"));
}

#[gpui::test]
fn frames_drawn_while_a_branch_on_screen_is_counted_never_start_its_count_over(
    cx: &mut TestAppContext,
) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let bare = dir.path().join("origin.git");
    let bare = bare.to_str().unwrap();
    git(dir.path(), &["init", "--quiet", "--bare", bare]);
    git(&repo, &["remote", "add", "origin", bare]);
    git(&repo, &["push", "--quiet", "origin", "main"]);
    // `main`'s upstream is a tag of a commit only the remote has, in a partial clone, so the
    // count's `git rev-list` fetches it, and waits in the remote's wrapper until released.
    // The tag sits outside the refs a Refs read lists, so that read never peels it.
    let base = git(&repo, &["rev-parse", "main"]).trim().to_owned();
    let remote_only = git(
        Path::new(bare),
        &[
            "commit-tree",
            &format!("{base}^{{tree}}"),
            "-p",
            &base,
            "-m",
            "on the remote",
        ],
    )
    .trim()
    .to_owned();
    git(
        Path::new(bare),
        &["update-ref", "refs/heads/remote-only", &remote_only],
    );
    git(
        Path::new(bare),
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let tag = dir.path().join("tag-object");
    std::fs::write(
        &tag,
        format!(
            "object {remote_only}\ntype commit\ntag held\ntagger Cairn Test <test@cairn.invalid> 1700000000 +0000\n\nneeds the remote\n"
        ),
    )
    .unwrap();
    let tag = git(
        &repo,
        &["hash-object", "-t", "tag", "-w", tag.to_str().unwrap()],
    );
    git(&repo, &["update-ref", "refs/held/up", tag.trim()]);
    git(&repo, &["config", "core.repositoryFormatVersion", "1"]);
    git(&repo, &["config", "extensions.partialClone", "origin"]);
    git(&repo, &["config", "remote.origin.promisor", "true"]);
    git(&repo, &["config", "branch.main.remote", "."]);
    git(&repo, &["config", "branch.main.merge", "refs/held/up"]);
    let log = dir.path().join("remote.log");
    let release = Release(dir.path().join("release"));
    slow_remote(
        &repo,
        dir.path(),
        &format!(
            "echo run >> '{}'\n{}",
            slash(&log),
            block_until(&release.0, dir.path())
        ),
    );
    let runs = || std::fs::read_to_string(&log).map_or(0, |log| log.lines().count());

    let mut app = open(cx, Some(&repo));
    // Seen red: `report_visible` reporting each range the list asks for as it asks. The row
    // it measures alone is no local branch, so every frame Superseded the count, and its git
    // was stopped before it reached the remote.
    app.until("main's count waits in the remote", |app| {
        app.draw();
        runs() >= 1
    });
    // Frames while it waits. The list asks for its first row alone on each one, to measure
    // it, before the rows it draws.
    for _ in 0..20 {
        app.draw();
        app.cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(100));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    release.release();
    app.until("main shows its count", |app| {
        app.draw();
        app.shown("sidebar:counts:refs/heads/main:↓1")
    });
    // A count started over would reach the remote again.
    assert_eq!(runs(), 1, "the count of main started over");
}

/// A repository whose config includes `extra.config`, a file outside it that the watcher
/// doesn't watch, so breaking or fixing it reports no External change. Refs read through git,
/// as `core.safecrlf` asks, so that a broken config fails them.
fn with_unwatched_config() -> (PathBuf, PathBuf, tempfile::TempDir) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "copy");
    let extra = dir.path().join("extra.config");
    std::fs::write(&extra, "").unwrap();
    git(&repo, &["config", "core.safecrlf", "true"]);
    git(&repo, &["config", "include.path", &slash(&extra)]);
    (repo, extra, dir)
}

#[gpui::test]
fn coming_back_to_the_window_reads_again_refs_that_failed_and_says_couldnt_read(
    cx: &mut TestAppContext,
) {
    let (repo, extra, _dir) = with_unwatched_config();
    let mut app = open(cx, Some(&repo));
    app.until("the sidebar shows main", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/main")
    });
    app.cx.update(|window, _| window.activate_window());

    std::fs::write(&extra, "[broken\n").unwrap();
    // HEAD written again as it was: an External change that reads Refs.
    let head = std::fs::read(repo.join(".git/HEAD")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), &head).unwrap();
    // Seen red: with `opened` never set, a failed refresh says "Couldn't open".
    app.until("the sidebar shows git's error", |app| {
        app.draw();
        app.shown("sidebar:error:Couldn't read refs")
    });
    assert!(!app.shown("sidebar:error:Couldn't open"));
    // One write can report several events, and a read a late one starts after the fix would
    // clear the error without a Recheck. Nothing marks the last one, so this waits; the
    // control is this test going red without the Recheck on focus.
    std::thread::sleep(std::time::Duration::from_secs(1));
    app.until("late events are read", |app| {
        app.draw();
        app.shown("sidebar:error:Couldn't read refs")
    });

    std::fs::write(&extra, "").unwrap();
    app.cx.deactivate_window();
    app.cx.update(|window, _| window.activate_window());
    // Seen red: without the Recheck on window activation, the error stays.
    app.until("the sidebar shows main again", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/main")
    });
}

#[gpui::test]
fn a_repository_that_never_opened_says_couldnt_open(cx: &mut TestAppContext) {
    hermetic();
    let dir = tempfile::tempdir().unwrap();
    let mut app = open(cx, Some(dir.path()));
    app.until("the sidebar shows git's error", |app| {
        app.draw();
        app.shown("open-failed")
    });
}

#[gpui::test]
fn opening_again_a_repository_that_read_before_says_couldnt_open_when_it_fails(
    cx: &mut TestAppContext,
) {
    let (repo, extra, _dir) = with_unwatched_config();
    let mut app = open(cx, Some(&repo));
    app.until("the sidebar shows main", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/main")
    });

    std::fs::write(&extra, "[broken\n").unwrap();
    app.open_repo(&repo);
    app.until("the sidebar shows git's error", |app| {
        app.draw();
        app.shown("open-failed")
    });
}

fn selected(app: &mut App) -> Option<String> {
    let workspace = app.workspace.clone();
    app.cx.read(
        |cx| match workspace.read(cx).selection.read(cx).selected() {
            Selected::Commit(id) => Some(id.to_string()),
            Selected::WorkingTree | Selected::Comparison(_) => None,
        },
    )
}

fn keys(app: &mut App, keys: &str) {
    app.cx.simulate_keystrokes(keys);
    app.cx.run_until_parked();
    app.draw();
}

fn rev(repo: &Path, name: &str) -> String {
    git(repo, &["rev-parse", name]).trim().to_owned()
}

#[gpui::test]
fn going_to_a_ref_selects_its_commit(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["restore", "."]);
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "more"],
    );
    let mut app = open_sidebar(cx, &f.repo);

    // An annotated tag leads to its commit, not to the tag object.
    app.click("sidebar:refs/tags/v2.0");
    // Seen red: `Row::commit` giving the ref's target.
    assert_eq!(selected(&mut app), Some(rev(&f.repo, "v2.0^{commit}")));
    keys(&mut app, "up");
    assert_eq!(selected(&mut app), Some(rev(&f.repo, "v1.0")));
    app.click("sidebar:refs/heads/main");
    assert_eq!(selected(&mut app), Some(rev(&f.repo, "main")));
    // One click only looks: HEAD is where it was.
    assert!(app.jobs_seen().is_empty());
}

#[gpui::test]
fn the_keyboard_goes_through_the_tree_and_switches(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["restore", "."]);
    let mut app = open_sidebar(cx, &f.repo);

    app.click("sidebar:refs/heads/feature/b");
    keys(&mut app, "left left");
    assert!(
        !app.shown("sidebar:refs/heads/feature/b"),
        "left goes out to the folder and then closes it"
    );
    keys(&mut app, "right");
    assert!(app.shown("sidebar:refs/heads/feature/b"));
    keys(&mut app, "right enter");
    app.until("feature/a is current", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/feature/a")
    });
}

#[gpui::test]
fn a_long_name_leaves_the_counts_in_view(cx: &mut TestAppContext) {
    let f = fixture();
    let name = "a-name-that-goes-on-and-on-and-never-seems-to-stop-until-it-does";
    git(&f.repo, &["switch", "--quiet", "-c", name]);
    git(&f.repo, &["push", "--quiet", "-u", "origin", name]);
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "more"],
    );
    let mut app = open_sidebar(cx, &f.repo);
    let badge = format!("sidebar:counts:refs/heads/{name}:↑1");
    app.until("the count shows", |app| {
        app.draw();
        app.shown(&badge)
    });
    let row = app.bounds(&format!("sidebar:refs/heads/{name}")).unwrap();
    let badge = app.bounds(&badge).unwrap();
    let filter = app.bounds("sidebar:filter").unwrap();
    // Seen red: a label without `min_w_0` pushed the badge past the sidebar's edge.
    assert!(badge.right() <= row.right());
    assert!(row.right() <= filter.right());
}

#[gpui::test]
fn a_repository_opened_again_has_the_folders_that_were_closed(cx: &mut TestAppContext) {
    let f = fixture();
    let other = repo_with_commit(f._dir.path(), "other");
    git(&other, &["branch", "feature/other"]);
    let mut app = open_sidebar(cx, &f.repo);
    app.click("sidebar:refs/heads/feature/");
    assert!(!app.shown("sidebar:refs/heads/feature/a"));

    app.open_repo(&other);
    // Seen red: one `closed` for every repository hides it here too.
    app.until("the other's folder is open", |app| {
        app.draw();
        app.shown("sidebar:refs/heads/feature/other")
    });
    app.open_repo(&f.repo);
    app.until("the first shows again", |app| {
        app.draw();
        app.shown("sidebar:stash@{0}")
    });
    assert!(app.shown("sidebar:refs/heads/feature/"));
    assert!(!app.shown("sidebar:refs/heads/feature/a"));
}

#[gpui::test]
fn escape_clears_the_filter_and_enter_goes_to_the_first_match(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);
    filter(&mut app, "v2");
    assert!(!app.shown("sidebar:section:Local"), "Local has no match");
    keys(&mut app, "enter");
    assert_eq!(selected(&mut app), Some(rev(&f.repo, "v2.0^{commit}")));

    keys(&mut app, "/");
    app.cx.simulate_input("nothing-like-it");
    app.draw();
    assert!(app.shown("sidebar:nothing"));
    keys(&mut app, "escape");
    assert!(app.shown("sidebar:refs/heads/main"));
}

#[gpui::test]
fn the_graph_shows_one_branch_until_told_otherwise(cx: &mut TestAppContext) {
    let f = fixture();
    let other = repo_with_commit(f._dir.path(), "other");
    let mut app = open_sidebar(cx, &f.repo);
    let show_only_a = |app: &mut App| {
        let operations = app
            .workspace
            .read_with(app.cx, |workspace, _| workspace.operations.clone());
        let a = cairn_repo::RefName::new("refs/heads/feature/a");
        app.cx.update(|_, cx| operations.show_only(vec![a], cx));
        app.draw();
        assert!(app.shown("sidebar:graph-only"));
    };
    let only = |app: &mut App| app.cx.read(|cx| Settings::get(cx).graph.only.len());

    show_only_a(&mut app);
    app.click("sidebar:graph-all");
    assert!(!app.shown("sidebar:graph-only"));
    assert_eq!(only(&mut app), 0);

    // The next repository has no such branch, so its graph would be empty.
    show_only_a(&mut app);
    app.open_repo(&other);
    app.until("the other shows everything", |app| {
        app.draw();
        !app.shown("sidebar:graph-only")
    });
    assert_eq!(only(&mut app), 0);
}

#[gpui::test]
fn a_branch_dropped_on_the_current_one_offers_to_bring_it_up(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["restore", "."]);
    git(&f.repo, &["switch", "--quiet", "feature/a"]);
    git(
        &f.repo,
        &["commit", "--quiet", "--allow-empty", "-m", "more"],
    );
    git(&f.repo, &["switch", "--quiet", "main"]);
    let mut app = open_sidebar(cx, &f.repo);
    let from = app.bounds("sidebar:refs/heads/feature/a").unwrap().center();
    let to = app.bounds("sidebar:refs/heads/main").unwrap().center();
    app.cx.simulate_event(MouseDownEvent {
        position: from,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 1,
        first_mouse: false,
    });
    for position in [from + point(px(0.), px(8.)), to] {
        app.cx.simulate_event(MouseMoveEvent {
            position,
            modifiers: Modifiers::default(),
            pressed_button: Some(MouseButton::Left),
        });
        app.draw();
    }
    app.cx.simulate_event(MouseUpEvent {
        position: to,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 1,
    });
    app.draw();
    // The menu's first item: fast-forward main to feature/a.
    keys(&mut app, "down enter");
    app.until("main is there", |_| {
        rev(&f.repo, "main") == rev(&f.repo, "feature/a")
    });
}

/// Lets time pass for what moves, and draws the frame after it.
fn after(app: &mut App, time: std::time::Duration) {
    app.cx.executor().advance_clock(time);
    app.draw();
}

/// Whether the sidebar has asked, in the last frame, to be drawn again in the next one. A Snapshot
/// that comes in with the next frame has it drawn too, so a no can take a few tries.
fn asks_for_a_frame(app: &mut App) -> bool {
    let refs = app
        .workspace
        .read_with(app.cx, |workspace, _| workspace.refs.clone());
    let asked = Rc::new(Cell::new(false));
    let told = asked.clone();
    app.cx.update(|window, cx| {
        let watching = cx.observe(&refs, move |_, _| told.set(true));
        window.simulate_next_frame(cx);
        // Observers are told when this update ends, so the subscription goes after it.
        cx.defer(move |_| drop(watching));
    });
    asked.get()
}

#[gpui::test]
fn the_rows_under_a_folder_settle_into_place_and_then_no_frame_is_asked_for(
    cx: &mut TestAppContext,
) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);
    let folder = top(&mut app, "sidebar:refs/heads/feature/");
    let place = top(&mut app, "sidebar:refs/heads/feature/a");
    let main = top(&mut app, "sidebar:refs/heads/main");

    // Closed, the rows under it come up the last few pixels.
    app.click("sidebar:refs/heads/feature/");
    let first = top(&mut app, "sidebar:refs/heads/main");
    // Seen red: `Moves::shift` always 0.
    assert!(place < first && first < main, "{place} {first} {main}");
    assert!(asks_for_a_frame(&mut app));
    after(&mut app, SETTLE);
    assert_eq!(top(&mut app, "sidebar:refs/heads/main"), place);

    // Open, they come down, and what was asked for is there in the first frame.
    app.click("sidebar:refs/heads/feature/");
    let first = top(&mut app, "sidebar:refs/heads/feature/a");
    assert!(folder < first && first < place, "{folder} {first} {place}");
    after(&mut app, SETTLE / 3);
    let midway = top(&mut app, "sidebar:refs/heads/feature/a");
    assert!(first < midway && midway < place);
    assert_eq!(top(&mut app, "sidebar:refs/heads/feature/"), folder);
    after(&mut app, SETTLE);
    assert_eq!(top(&mut app, "sidebar:refs/heads/feature/a"), place);
    assert_eq!(top(&mut app, "sidebar:refs/heads/main"), main);
    // Seen red: `moves` keeping a fold that has ended times out here.
    app.until("the sidebar asks for no more frames", |app| {
        app.draw();
        !asks_for_a_frame(app)
    });
}

#[gpui::test]
fn a_folder_pressed_again_on_the_way_turns_back_from_where_it_is(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);
    let place = top(&mut app, "sidebar:refs/heads/feature/a");

    // No time passes between the two, so it is still as good as open.
    app.click("sidebar:refs/heads/feature/");
    app.click("sidebar:refs/heads/feature/");
    // Seen red: `Fold::turn` starting every time from closed.
    assert_eq!(top(&mut app, "sidebar:refs/heads/feature/a"), place);
}

#[gpui::test]
fn with_less_motion_the_rows_under_a_folder_are_in_place_at_once(cx: &mut TestAppContext) {
    let f = fixture();
    let mut app = open_sidebar(cx, &f.repo);
    app.cx.update(|_, cx| cx.set_reduce_motion(true));
    let place = top(&mut app, "sidebar:refs/heads/feature/a");

    // The test above is the control: with motion the first frame shows it off its place.
    app.click("sidebar:refs/heads/feature/");
    // Seen red: `toggle` starting a fold with less motion too.
    assert_eq!(top(&mut app, "sidebar:refs/heads/main"), place);
}

#[gpui::test]
fn the_mark_goes_from_the_last_current_branch_to_the_new_one(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["restore", "."]);
    let mut app = open_sidebar(cx, &f.repo);
    let marker = |app: &mut App, branch: &str| {
        let at = app
            .bounds(&format!("sidebar:current:refs/heads/{branch}"))
            .unwrap();
        (f32::from(at.left()), f32::from(at.center().y))
    };
    let main = marker(&mut app, "main");
    let row = app.bounds("sidebar:refs/heads/feature/a").unwrap();

    app.double_click("sidebar:refs/heads/feature/a");
    app.until("feature/a is current", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/feature/a")
    });
    let (x, y) = marker(&mut app, "feature/a");
    let place = f32::from(row.center().y);
    // Seen red: no `move_mark` call in `build_tree`.
    assert!(y > place && y <= main.1, "{place} {y} {}", main.1);
    after(&mut app, SETTLE);
    let there = marker(&mut app, "feature/a");
    assert_eq!(there.1, place);
    // It stands one step further in than main's.
    assert!(main.0 <= x && x < there.0, "{} {x} {}", main.0, there.0);

    // Another repository's current branch is not the next one, even with a branch of that name.
    let other = repo_with_commit(f._dir.path(), "other");
    git(&other, &["branch", "feature/a"]);
    app.open_repo(&other);
    app.until("the other's main is current", |app| {
        app.draw();
        app.shown("sidebar:current:refs/heads/main")
    });
    let row = app.bounds("sidebar:refs/heads/main").unwrap();
    // Seen red: `show_repository` keeping the last repository's tree.
    assert_eq!(marker(&mut app, "main").1, f32::from(row.center().y));
}

#[test]
fn the_filter_marks_the_part_of_a_name_it_found() {
    let found = |label: &str, whole: &str, needle: &str| {
        matched(label, whole, needle).map(|found| label[found].to_owned())
    };
    assert_eq!(found("main", "main", "AI").as_deref(), Some("ai"));
    assert_eq!(found("main", "main", ""), None);
    // A match in a folder is marked there, not in the names under it.
    assert_eq!(found("feature", "feature/", "fe").as_deref(), Some("fe"));
    assert_eq!(found("graph", "feature/graph", "fe"), None);
    // One that goes on into the name is marked in both.
    assert_eq!(found("feature", "feature/", "e/"), Some("e".to_owned()));
    assert_eq!(found("graph", "feature/graph", "e/g"), Some("g".to_owned()));
    // One in the name counts, even after one in the folder.
    // Seen red: `matched` looking at the first match only.
    assert_eq!(found("a-fix", "fix/a-fix", "fix"), Some("fix".to_owned()));
    // Lowercase is longer here, and the places in it are not the name's.
    // Seen red: `matched` without the check of the lengths marks the y.
    assert_eq!(found("İxy", "İxy", "x"), None);
}
