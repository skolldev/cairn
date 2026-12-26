//! What the window tests share: hermetic git, and the real window with the real Repo service
//! behind it. The test platform's `quit` does nothing, so the exit hook sets a flag instead.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use cairn_repo::{Intent, JobKind, JobState};
use cairn_write::{Git, Invocation, JobClass};
use gpui::{
    AppContext as _, Bounds, Entity, KeyUpEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, TestAppContext, VisualTestContext, Window,
};

use crate::jobs::Banner;
use crate::recent::RecentRepos;
use crate::session::SessionFile;
use crate::tabs::{Launch, Tabs};
use crate::workspace::Workspace;

/// Points git at an empty home, once per test binary, so a developer's config can't change
/// the result. Runs before anything spawns git.
pub fn hermetic() {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let home = tempfile::tempdir().expect("temp home");
        // SAFETY: this runs inside `OnceLock::get_or_init`, which blocks every other test
        // thread at the same call until it returns, and nothing spawns git before it.
        unsafe {
            std::env::set_var("HOME", home.path());
            std::env::set_var("XDG_CONFIG_HOME", home.path().join(".config"));
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        }
        home
    });
}

pub fn git(repo: &Path, args: &[&str]) -> String {
    hermetic();
    let invocation = Invocation::new(JobClass::LocalWrite, repo)
        .args([
            "-c",
            "user.name=Cairn Test",
            "-c",
            "user.email=test@cairn.invalid",
        ])
        .args(args.iter().copied());
    let out = Git::shared()
        .expect("a usable git is installed")
        .run(&invocation)
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        out.stderr_text()
    );
    String::from_utf8(out.stdout).expect("git output is UTF-8")
}

/// A repository at `parent/name` on `main`, whose one commit "base" adds `file.txt`.
pub fn repo_with_commit(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    git(
        parent,
        &[
            "init",
            "--quiet",
            "--initial-branch=main",
            repo.to_str().unwrap(),
        ],
    );
    std::fs::write(repo.join("file.txt"), "one\n").unwrap();
    git(&repo, &["add", "file.txt"]);
    git(&repo, &["commit", "--quiet", "-m", "base"]);
    repo
}

/// `path` as git's own sh reads it: forward slashes, on Windows too.
pub fn slash(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// Creates the release file when dropped, so a failing test leaves nothing blocked on it.
pub struct Release(pub PathBuf);

impl Release {
    pub fn release(&self) {
        std::fs::write(&self.0, "").unwrap();
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.0, "");
    }
}

/// A line of sh that blocks until `release` exists or `dir` is gone. A Force quit can leave
/// a hook running after its test has ended, and the temp dir going away ends it.
pub fn block_until(release: &Path, dir: &Path) -> String {
    format!(
        "while [ ! -f '{release}' ] && [ -d '{dir}' ]; do sleep 0.05; done\n",
        release = slash(release),
        dir = slash(dir),
    )
}

/// Installs `body` as the repository's `post-checkout` hook, a real one that git runs.
pub fn post_checkout_hook(repo: &Path, body: &str) {
    hook(repo, "post-checkout", body);
}

/// Installs `body` as the repository's hook of this name.
pub fn hook(repo: &Path, name: &str, body: &str) {
    let hook = repo.join(".git/hooks").join(name);
    std::fs::write(&hook, format!("#!/bin/sh\n{body}")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Points `repo`'s `origin` at its URL through a wrapper around git that first runs
/// `block`, a few lines of sh, for both fetch and push. `dir` holds the wrapper.
pub fn slow_remote(repo: &Path, dir: &Path, block: &str) {
    let wrapper = dir.join("slow-remote.sh");
    std::fs::write(&wrapper, format!("{block}exec git \"$@\"\n")).unwrap();
    for (key, command) in [
        ("remote.origin.uploadpack", "upload-pack"),
        ("remote.origin.receivepack", "receive-pack"),
    ] {
        git(
            repo,
            &[
                "config",
                key,
                &format!("sh '{}' {command}", slash(&wrapper)),
            ],
        );
    }
}

/// The real window, whose exit hook sets a flag instead of ending the test process.
pub struct App<'a> {
    pub cx: &'a mut VisualTestContext,
    pub tabs: Entity<Tabs>,
    /// The tab on screen, as of the last wait, click or frame.
    pub workspace: Entity<Workspace>,
    pub exited: Rc<Cell<bool>>,
    _end: EndOfTest,
}

/// The window, opening `repo` if given, with a recent list that is never saved.
pub fn open<'a>(cx: &'a mut TestAppContext, repo: Option<&Path>) -> App<'a> {
    open_with_recent(cx, repo, None)
}

/// The window, keeping its recent list in `recent`, as a launch reads it from app data.
pub fn open_with_recent<'a>(
    cx: &'a mut TestAppContext,
    repo: Option<&Path>,
    recent: Option<PathBuf>,
) -> App<'a> {
    open_with(cx, repo, recent, None)
}

/// The window as a launch opens it, with its recent list and its session in these files.
pub fn open_with<'a>(
    cx: &'a mut TestAppContext,
    repo: Option<&Path>,
    recent: Option<PathBuf>,
    session: Option<PathBuf>,
) -> App<'a> {
    // An exit waits for the files it has asked for, so a launch after one finds them.
    crate::app_data::flush();
    // Real git runs on the service's threads, so the executor must wait for them.
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::init(cx);
    });
    let exited = Rc::new(Cell::new(false));
    let exit = exited.clone();
    let path = repo.map(Path::to_path_buf);
    let made = Rc::new(std::cell::RefCell::new(None));
    let tabs = made.clone();
    // Under the same root as the real window, which draws dialogs, menus and notifications.
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let launch = Launch {
            path,
            recent: RecentRepos::load(recent),
            session: SessionFile::load(session),
            exit: Rc::new(move |_| exit.set(true)),
        };
        let tabs = cx.new(|cx| Tabs::new(launch, window, cx));
        *made.borrow_mut() = Some(tabs.clone());
        gpui_component::Root::new(tabs, window, cx)
    });
    let tabs = tabs.borrow_mut().take().expect("the window was made");
    let end = EndOfTest(cx.cx.clone(), gpui::VisualContext::window_handle(cx));
    let workspace = tabs.read_with(cx, |tabs, _| tabs.active().clone());
    App {
        cx,
        tabs,
        workspace,
        exited,
        _end: end,
    }
}

/// GPUI's test context leaks its app, and with it every Repo service, 14 threads each, which macOS
/// runs out of. So a test's window goes when the test ends. Declared last in [`App`], because a
/// view is let go only once the test's own handles on it are.
struct EndOfTest(gpui::TestAppContext, gpui::AnyWindowHandle);

impl Drop for EndOfTest {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let _ = self
            .1
            .update(&mut self.0, |_, window, _| window.remove_window());
        self.0.run_until_parked();
    }
}

impl App<'_> {
    /// Runs the app until `done` holds. Snapshots arrive from the service's threads.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            // The test window draws no frames, so the Bridge drains on its timer, and that
            // runs on the executor's clock.
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
            self.look();
            if done(self) {
                return;
            }
            // What the window made of it, for a failure nobody can repeat.
            assert!(
                Instant::now() < deadline,
                "timed out waiting until {what}\nJobs: {:?}\nopen: {:?}\nshown: {}",
                self.jobs_seen(),
                self.workspace
                    .read_with(self.cx, |w, cx| w.selection.read(cx).file().cloned()),
                self.workspace
                    .read_with(self.cx, |w, cx| w.diff.read(cx).summary()),
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Looks which tab is on screen now.
    fn look(&mut self) {
        self.workspace = self
            .tabs
            .read_with(self.cx, |tabs, _| tabs.active().clone());
    }

    /// Opens `repo` as the window does: the Open button, a dropped folder or a recent entry.
    pub fn open_in_window(&mut self, repo: &Path) {
        let repo = repo.to_path_buf();
        self.tabs.update_in(self.cx, |tabs, window, cx| {
            tabs.open(repo, window, cx);
        });
        self.look();
    }

    /// Opens `repo` in the tab on screen, whatever is open there.
    pub fn open_repo(&mut self, repo: &Path) {
        let repo = repo.to_path_buf();
        self.workspace
            .update(self.cx, |workspace, cx| workspace.open(repo, cx));
    }

    pub fn send(&mut self, intent: Intent) {
        self.workspace
            .read_with(self.cx, |workspace, _| workspace.service.send(intent));
    }

    /// What the Job banner shows, if anything.
    pub fn banner(&mut self) -> Option<Banner> {
        self.workspace
            .read_with(self.cx, |workspace, cx| workspace.jobs.read(cx).banner())
    }

    /// The kind and state of every Job the window has seen, oldest first.
    pub fn jobs_seen(&mut self) -> Vec<(JobKind, JobState)> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace
                .jobs
                .read(cx)
                .seen()
                .map(|job| (job.kind.clone(), job.state.clone()))
                .collect()
        })
    }

    /// The recent repositories, as the window lists them.
    pub fn recent(&mut self) -> Vec<PathBuf> {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let recent = workspace.recent.read(cx);
            recent.entries().iter().map(|r| r.path.clone()).collect()
        })
    }

    /// Draws a frame. The test window draws only when asked, and only a drawn element has
    /// bounds or takes input.
    pub fn draw(&mut self) {
        self.cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        self.cx.run_until_parked();
        self.look();
    }

    /// Whether the window asks for no more frames once everything that moves has had a second for it.
    pub fn comes_to_rest(&mut self) -> bool {
        self.draw();
        self.cx.executor().advance_clock(Duration::from_secs(1));
        let mut asked = || {
            (self.cx).update(|window, cx| {
                let asked = window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
                asked
            })
        };
        // The first one draws where everything has come to.
        asked();
        asked();
        asked() == 0
    }

    /// The bounds of the element drawn with `selector` in the last frame.
    pub fn bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        // `debug_bounds` takes only a `&'static str`. A test leaks a few short strings.
        self.cx
            .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
    }

    pub fn shown(&mut self, selector: &str) -> bool {
        self.bounds(selector).is_some()
    }

    pub fn click(&mut self, selector: &str) {
        let bounds = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("{selector} isn't drawn"));
        self.cx
            .simulate_click(bounds.center(), Modifiers::default());
        self.cx.run_until_parked();
        self.draw();
    }

    /// Clicks while nothing has the focus, as for a moment after what had it is gone.
    pub fn click_unfocused(&mut self, selector: &str) {
        self.cx.update(|window, cx| window.blur(cx));
        self.click(selector);
    }

    /// Presses each key and lets it go, which is when a focused button acts.
    pub fn press(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_keystrokes(key);
            self.cx.simulate_event(KeyUpEvent { keystroke });
        }
        self.cx.run_until_parked();
        self.draw();
    }

    /// Types into whatever has the keyboard.
    pub fn write_text(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.cx.run_until_parked();
        self.draw();
    }

    /// Runs one of the window's operations, as a menu or the command palette does.
    pub fn operate(
        &mut self,
        operation: impl FnOnce(&crate::operations::Operations, &mut Window, &mut gpui::App),
    ) {
        let operations = self
            .workspace
            .read_with(self.cx, |workspace, _| workspace.operations.clone());
        self.cx
            .update(|window, cx| operation(&operations, window, cx));
        self.cx.run_until_parked();
        self.draw();
        // A dialog focuses its field as it is first drawn.
        self.draw();
    }

    /// Waits until `selector` is drawn.
    pub fn wait_for(&mut self, selector: &str) {
        self.until(&format!("{selector} is shown"), |app| {
            app.draw();
            app.shown(selector)
        });
    }

    /// Opens the context menu of what is drawn as `selector`.
    pub fn right_click(&mut self, selector: &str) {
        let position = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("{selector} isn't drawn"))
            .center();
        let (button, modifiers) = (MouseButton::Right, Modifiers::default());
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
        self.draw();
    }

    /// Runs `before`, and clicks at each of `points` before the next frame is drawn. Elsewhere a
    /// test window draws whenever something has changed, but on a screen a click can come first,
    /// and what the last frame drew takes it.
    pub fn click_before_a_frame(
        &mut self,
        points: &[Point<Pixels>],
        before: impl FnOnce(&mut Window, &mut gpui::App),
    ) {
        self.cx.update(|window, cx| {
            before(window, cx);
            for &position in points {
                let (modifiers, button) = (Modifiers::default(), MouseButton::Left);
                let down = MouseDownEvent {
                    position,
                    modifiers,
                    button,
                    click_count: 1,
                    first_mouse: false,
                };
                let up = MouseUpEvent {
                    position,
                    modifiers,
                    button,
                    click_count: 1,
                };
                window.dispatch_event(PlatformInput::MouseDown(down), cx);
                window.dispatch_event(PlatformInput::MouseUp(up), cx);
            }
        });
        self.cx.run_until_parked();
    }

    /// Two clicks, as the platform reports a double-click: the second carries a count of 2.
    pub fn double_click(&mut self, selector: &str) {
        let position = self
            .bounds(selector)
            .unwrap_or_else(|| panic!("{selector} isn't drawn"))
            .center();
        for click_count in [1, 2] {
            self.cx.simulate_event(MouseDownEvent {
                position,
                modifiers: Modifiers::default(),
                button: MouseButton::Left,
                click_count,
                first_mouse: false,
            });
            self.cx.simulate_event(MouseUpEvent {
                position,
                modifiers: Modifiers::default(),
                button: MouseButton::Left,
                click_count,
            });
        }
        self.cx.run_until_parked();
        self.draw();
    }
}
