//! Making a pull request in the real window: real git and a real bare remote behind the forge's
//! URL, and a forge in memory.

use std::path::{Path, PathBuf};

use cairn_forge::fake::{FakeForge, FakeWeb, details, me, person, pull};
use cairn_forge::{ForgeService, Located, NewPull, Problem, PullId, Repository};
use cairn_repo::{JobKind, JobState, PushRequest};
use gpui::TestAppContext;

use crate::pulls::{Clones, start_with};
use crate::selection::Selected;
use crate::testing::{App, git, hook, open, repo_with_commit};

const URL: &str = "https://github.com/acme/tool.git";
const FORK: &str = "https://github.com/sam/tool.git";

fn repository(url: &str) -> Repository {
    match Repository::locate(url) {
        Some(Located::On(repository)) => repository,
        _ => panic!("{url} is on a forge"),
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    repo: PathBuf,
    web: FakeWeb,
}

/// A clone whose `origin` is on GitHub as far as Cairn can tell, and has `main`.
fn fixture() -> Fixture {
    crate::testing::hermetic();
    let dir = tempfile::tempdir().unwrap();
    let repo = repo_with_commit(dir.path(), "tool");
    for (key, value) in [
        ("user.name", "Cairn Test"),
        ("user.email", "test@cairn.invalid"),
    ] {
        git(&repo, &["config", key, value]);
    }
    let fixture = Fixture {
        dir,
        repo,
        web: FakeWeb::default(),
    };
    fixture.remote("origin", URL);
    fixture
}

impl Fixture {
    /// Adds a remote by its web URL, which git finds on this disk, with `main` pushed to it.
    fn remote(&self, name: &str, url: &str) {
        let bare = self.bare(name);
        let bare = bare.to_str().unwrap();
        git(
            self.dir.path(),
            &["init", "--quiet", "--bare", "-b", "main", bare],
        );
        git(&self.repo, &["remote", "add", name, url]);
        git(
            &self.repo,
            &["config", &format!("url.{bare}.insteadOf"), url],
        );
        git(&self.repo, &["push", "--quiet", name, "main"]);
    }

    fn bare(&self, name: &str) -> PathBuf {
        self.dir.path().join(format!("{name}.git"))
    }

    fn forge(&self, url: &str) -> FakeForge {
        let forge = FakeForge::new(&repository(url), Vec::new());
        self.web.add(&repository(url), forge.clone());
        forge
    }

    /// Switches to a new branch with a commit for each of these messages.
    fn branch(&self, name: &str, messages: &[&str]) {
        git(&self.repo, &["switch", "--quiet", "-c", name]);
        for (n, message) in messages.iter().enumerate() {
            let file = self.repo.join(format!("{n}.txt"));
            std::fs::write(file, format!("{message}\n").replace("\n\n", " ")).unwrap();
            git(&self.repo, &["add", "-A"]);
            git(&self.repo, &["commit", "--quiet", "-m", message]);
        }
    }

    fn open<'a>(&self, cx: &'a mut TestAppContext) -> App<'a> {
        let app = open(cx, Some(&self.repo));
        let web = self.web.clone();
        app.cx.update(|_, cx| {
            start_with(
                move |wake| ForgeService::start(wake, Clones(None), web.clone()),
                cx,
            );
        });
        app
    }

    /// The window on the page of the current branch, with what it would contain read.
    fn page<'a>(&self, cx: &'a mut TestAppContext, contents: &str) -> App<'a> {
        let mut app = self.open(cx);
        app.wait_for("sidebar:refs/heads/main");
        app.press(NEW);
        app.wait_for(contents);
        app
    }
}

const NEW: &str = if cfg!(target_os = "macos") {
    "cmd-shift-e"
} else {
    "ctrl-shift-e"
};
const CREATE: &str = if cfg!(target_os = "macos") {
    "cmd-enter"
} else {
    "ctrl-enter"
};
const ALL: &str = if cfg!(target_os = "macos") {
    "cmd-a"
} else {
    "ctrl-a"
};

fn rev(repo: &Path, name: &str) -> String {
    git(repo, &["rev-parse", name]).trim().to_owned()
}

impl App<'_> {
    fn on_screen(&mut self) -> Selected {
        self.workspace.read_with(self.cx, |workspace, cx| {
            workspace.selection.read(cx).selected().clone()
        })
    }

    fn until_shows(&mut self, url: &str, number: u64) {
        let repository = repository(url);
        let id = PullId { repository, number };
        self.until("the review is open", |app| {
            app.on_screen() == Selected::Pull(id.clone())
        });
    }

    fn typed(&mut self) -> (String, String) {
        self.workspace.read_with(self.cx, |workspace, cx| {
            let view = workspace.new_pull.read(cx);
            let page = view.page().expect("a page");
            let body = page.body.read(cx).value().to_string();
            (page.title.read(cx).value().to_string(), body)
        })
    }
}

#[gpui::test]
fn one_press_pushes_the_branch_and_opens_what_was_typed(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("feature/progress-bar", &["Count", "Draw it"]);
    let mut app = f.page(cx, "new-pull:files:2:+2:-0");
    assert!(app.shown("new-pull:commits:2"));
    assert!(app.shown("new-pull:create:Push and create pull request"));
    // The field that is there to be changed has the keyboard.
    app.press("end");
    app.write_text(" for uploads");
    app.press("tab");
    app.press(ALL);
    app.write_text("So that nobody waits in the dark.");
    app.click("new-pull:ask");
    app.wait_for("new-pull:person:jonas");
    app.write_text("jo");
    app.press("enter");
    app.press("escape");
    assert!(app.shown("new-pull:reviewer:jonas"));
    app.click("new-pull:draft");
    app.press(CREATE);

    app.until_shows(URL, 1);
    assert_eq!(
        forge.opened(),
        [NewPull {
            title: "Progress bar for uploads".to_owned(),
            body: "So that nobody waits in the dark.".to_owned(),
            source: "feature/progress-bar".to_owned(),
            target: "main".to_owned(),
            draft: true,
            reviewers: vec![person("jonas")],
        }]
    );
    let branch = "refs/heads/feature/progress-bar";
    assert_eq!(rev(&f.bare("origin"), branch), rev(&f.repo, branch));
    let upstream = git(&f.repo, &["rev-parse", "--abbrev-ref", "@{upstream}"]);
    assert_eq!(upstream.trim(), "origin/feature/progress-bar");
}

#[gpui::test]
fn what_was_typed_survives_a_push_git_refuses_and_leaving_the_page(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("topic", &["Only this\n\nBecause of that."]);
    hook(&f.repo, "pre-push", "echo not on a Friday >&2\nexit 1\n");
    let mut app = f.page(cx, "new-pull:files:1:+1:-0");
    assert_eq!(
        app.typed(),
        ("Only this".to_owned(), "Because of that.".to_owned())
    );
    app.press("end");
    app.write_text(" and that");
    app.click("new-pull:create:Push and create pull request");
    app.wait_for("new-pull:failure");
    // Said beside the button, so no panel says it again.
    assert!(!app.shown("job:failed"));
    assert!(forge.opened().is_empty(), "opened without its commits");

    app.press("escape");
    app.until("the graph is back", |app| {
        app.on_screen() == Selected::WorkingTree
    });
    std::fs::remove_file(f.repo.join(".git/hooks/pre-push")).unwrap();
    app.press(NEW);
    app.wait_for("new-pull:title");
    assert_eq!(app.typed().0, "Only this and that");
    // The forge's refusal keeps it as well, and now the branch is there.
    forge.refuse_next(Problem::Refused("main is frozen".to_owned()));
    app.press(CREATE);
    app.until("the forge has refused", |app| {
        app.draw();
        app.shown("new-pull:failure") && app.shown("new-pull:create:Create pull request")
    });
    assert_eq!(app.typed().0, "Only this and that");
    app.press(CREATE);
    app.until_shows(URL, 1);
    assert_eq!(forge.opened()[0].title, "Only this and that");
    let pushes = app.jobs_seen().into_iter();
    let pushes = pushes.filter(|(kind, state)| {
        matches!(kind, JobKind::Push(PushRequest::Branch { .. }))
            && *state == JobState::Done(Ok(()))
    });
    assert_eq!(pushes.count(), 1);
}

#[gpui::test]
fn what_was_typed_is_there_after_a_restart_and_gone_once_it_is_sent(
    cx: &mut TestAppContext,
    again: &mut TestAppContext,
) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("topic", &["Count"]);
    let folder = f.dir.path().join("reviews");
    let kept_in = |cx: &mut TestAppContext| {
        let folder = folder.clone();
        cx.update(|cx| crate::pulls::kept::keep_in(folder, cx));
    };
    kept_in(cx);
    {
        let mut app = f.page(cx, "new-pull:commits:1");
        app.press("end");
        app.write_text(" them");
        app.press("tab");
        app.write_text("Why not");
    }
    crate::app_data::flush();

    kept_in(again);
    let mut app = f.page(again, "new-pull:commits:1");
    app.until("both are there again", |app| {
        app.typed() == ("Count them".to_owned(), "Why not".to_owned())
    });
    app.press(CREATE);
    app.until_shows(URL, 1);
    assert_eq!(forge.opened()[0].title, "Count them");
    crate::app_data::flush();
    let left = std::fs::read_dir(&folder).unwrap().filter(|file| {
        let text = std::fs::read_to_string(file.as_ref().unwrap().path()).unwrap();
        text.contains("Count them")
    });
    assert_eq!(left.count(), 0);
}

#[gpui::test]
fn a_push_never_replaces_what_somebody_else_put_on_the_branch(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("topic", &["Mine"]);
    git(&f.repo, &["push", "--quiet", "origin", "topic"]);
    let theirs = rev(&f.bare("origin"), "topic");
    git(&f.repo, &["commit", "--quiet", "--amend", "-m", "Reworded"]);
    let mut app = f.page(cx, "new-pull:files:1:+1:-0");
    app.press(CREATE);
    // Seen red: with a lease, git lets the push replace it.
    app.wait_for("new-pull:failure");
    assert_eq!(rev(&f.bare("origin"), "topic"), theirs);
    assert!(forge.opened().is_empty());
}

#[gpui::test]
fn a_branch_that_only_started_at_the_default_one_is_not_pushed_to_it(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    let main = rev(&f.bare("origin"), "main");
    f.branch("topic", &["Count"]);
    // As `git switch -c topic origin/main` leaves it.
    git(
        &f.repo,
        &["branch", "--quiet", "--set-upstream-to=origin/main"],
    );
    // Seen red: with the upstream taken at its word, the page was about main going into itself.
    let mut app = f.page(cx, "new-pull:commits:1");
    app.press(CREATE);
    app.until_shows(URL, 1);
    assert_eq!(forge.opened()[0].source, "topic");
    assert_eq!(rev(&f.bare("origin"), "main"), main);
    assert_eq!(rev(&f.bare("origin"), "topic"), rev(&f.repo, "topic"));
}

#[gpui::test]
fn whoever_left_the_page_meanwhile_is_told_and_not_taken_back(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("topic", &["Count"]);
    let mut app = f.page(cx, "new-pull:commits:1");
    app.until("who can review is known", |app| {
        app.cx.update(|_, cx| {
            let pulls = crate::pulls::shared(cx).read(cx);
            pulls.choices(&repository(URL)).is_some()
        })
    });
    forge.slow(std::time::Duration::from_millis(300));
    app.press(CREATE);
    app.press("escape");
    assert_eq!(app.on_screen(), Selected::WorkingTree);
    app.wait_for("offer:Show pull request #1");
    assert_eq!(app.on_screen(), Selected::WorkingTree);
    app.click("offer:Show pull request #1");
    app.until_shows(URL, 1);
}

#[gpui::test]
fn a_file_opens_in_the_forms_place_and_escape_brings_the_form_back(cx: &mut TestAppContext) {
    let f = fixture();
    f.forge(URL);
    f.branch("topic", &["Count", "Draw it"]);
    let mut app = f.page(cx, "new-pull:files:2:+2:-0");
    app.press("end");
    app.write_text(" of mine");
    app.click("new-pull-files:1.txt");
    app.wait_for("diff-counts:+1-0");
    assert!(!app.shown("new-pull:title"));
    app.press("escape");
    assert!(app.shown("new-pull:title"));
    assert_eq!(app.typed().0, "Topic of mine");
}

#[gpui::test]
fn another_target_is_compared_and_nothing_is_opened_for_no_commits(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("release/2", &["Prepare"]);
    git(&f.repo, &["push", "--quiet", "origin", "release/2"]);
    f.branch("topic", &["Count"]);
    // Everything release/2 has is there too, so against main there are two.
    let mut app = f.page(cx, "new-pull:commits:2");
    app.click("new-pull:into");
    app.wait_for("new-pull:target:release/2");
    app.write_text("rel");
    app.press("enter");
    app.wait_for("new-pull:commits:1");

    git(&f.repo, &["reset", "--quiet", "--hard", "release/2"]);
    app.wait_for("new-pull:nothing");
    app.press(CREATE);
    git(&f.repo, &["reset", "--quiet", "--hard", "topic@{1}"]);
    // The marker: what the press would have asked for came before this.
    app.wait_for("new-pull:commits:1");
    assert!(forge.opened().is_empty());
    assert!(app.jobs_seen().is_empty(), "something was pushed");
    app.press(CREATE);
    app.until_shows(URL, 1);
    assert_eq!(forge.opened()[0].target, "release/2");
}

#[gpui::test]
fn a_forks_branch_goes_into_what_it_was_forked_from(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["remote", "rename", "origin", "upstream"]);
    f.remote("origin", FORK);
    let (forge, fork) = (f.forge(URL), f.forge(FORK));
    f.branch("topic", &["Count"]);
    let mut app = f.page(cx, "new-pull:commits:1");
    assert!(app.shown("new-pull:repository:acme/tool"));
    assert!(app.shown("new-pull:from:sam:topic"));
    app.press(CREATE);
    app.until_shows(URL, 1);
    assert_eq!(forge.opened()[0].source, "sam:topic");
    assert!(fork.opened().is_empty());
    assert_eq!(rev(&f.bare("origin"), "topic"), rev(&f.repo, "topic"));
}

#[gpui::test]
fn a_branch_that_has_a_pull_request_leads_to_it(cx: &mut TestAppContext) {
    let f = fixture();
    f.branch("topic", &["Count"]);
    git(&f.repo, &["push", "--quiet", "-u", "origin", "topic"]);
    let mut open = pull(&repository(URL), 12, "Count", &me().name);
    open.source.name = "topic".to_owned();
    let forge = FakeForge::new(&repository(URL), vec![details(open)]);
    f.web.add(&repository(URL), forge);
    let mut app = f.page(cx, "new-pull:existing");
    app.click("new-pull:show");
    assert!(matches!(app.on_screen(), Selected::Pull(id) if id.number == 12));

    // Now that it is known, the command goes there at once.
    app.press("escape");
    app.until("the graph is back", |app| {
        app.on_screen() == Selected::WorkingTree
    });
    app.press(NEW);
    assert!(matches!(app.on_screen(), Selected::Pull(id) if id.number == 12));
}

#[gpui::test]
fn a_branchs_menu_and_its_first_push_lead_to_the_page(cx: &mut TestAppContext) {
    let f = fixture();
    f.forge(URL);
    f.branch("topic", &["Count"]);
    let mut app = f.open(cx);
    app.wait_for("sidebar:current:refs/heads/topic");
    // It isn't on GitHub yet, so there is no "Open on GitHub" between this and "Copy name".
    app.click("sidebar:current:refs/heads/topic");
    app.press("shift-f10");
    app.press("up up enter");
    let page = Selected::NewPull("topic".to_owned());
    assert_eq!(app.on_screen(), page);
    app.press("escape");

    app.operate(|operations, window, cx| operations.push(window, cx));
    app.press("enter");
    app.wait_for("offer:Create pull request");
    app.click("offer:Create pull request");
    assert_eq!(app.on_screen(), page);
    app.wait_for("new-pull:create:Create pull request");
}

#[gpui::test]
fn a_forge_cairn_doesnt_speak_to_has_its_own_page_opened(cx: &mut TestAppContext) {
    let f = fixture();
    git(&f.repo, &["remote", "rename", "origin", "old"]);
    f.remote("origin", "https://gitlab.com/acme/tool.git");
    f.branch("topic", &["Count"]);
    let mut app = f.open(cx);
    app.wait_for("sidebar:current:refs/heads/topic");
    app.operate(|operations, window, cx| operations.push(window, cx));
    app.press("enter");
    app.wait_for("offer:Create merge request");
    // The refs are read again a moment after the push.
    app.until("the branch follows the one on the remote", |app| {
        app.workspace
            .read_with(app.cx, |w, cx| {
                let upstream = w.repo.read(cx).local("topic")?.upstream.clone();
                upstream?.target
            })
            .is_some()
    });
    let url =
        "https://gitlab.com/acme/tool/-/merge_requests/new?merge_request%5Bsource_branch%5D=topic";
    // The offer comes with the push, and the refs that say where the branch is a moment later.
    app.until("the branch is known to be there", |app| {
        app.workspace.read_with(app.cx, |workspace, cx| {
            let branch = workspace.repo.read(cx).local("topic");
            let upstream = branch.and_then(|branch| branch.upstream.as_ref());
            upstream.is_some_and(|upstream| upstream.target.is_some())
        })
    });
    app.press(NEW);
    assert_eq!(app.cx.opened_url().as_deref(), Some(url));
    assert_eq!(app.on_screen(), Selected::WorkingTree);
}

#[gpui::test]
fn nobody_signed_in_is_said_with_the_way_to_a_token(cx: &mut TestAppContext) {
    let f = fixture();
    let forge = f.forge(URL);
    f.branch("topic", &["Count"]);
    let mut app = f.open(cx);
    app.wait_for("sidebar:refs/heads/main");
    // The list is asked for first, and then who can review.
    let pulls = app.cx.update(|_, cx| crate::pulls::shared(cx));
    pulls.update(app.cx, |pulls, cx| pulls.look(cx));
    app.until("the list is read", |app| {
        pulls.read_with(app.cx, |pulls, _| {
            pulls
                .list(&repository(URL))
                .is_some_and(|list| list.at.is_some())
        })
    });
    forge.fail_next(Problem::SignIn(None));
    app.press(NEW);
    app.wait_for("new-pull:sign-in");
    app.press(CREATE);
    app.click("new-pull:add-token");
    app.wait_for("accounts:add");
    assert!(app.jobs_seen().is_empty(), "it pushed for nothing");
}
