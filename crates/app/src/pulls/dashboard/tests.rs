//! The dashboard in the real window, over clones on disk and forges in memory.

use std::path::{Path, PathBuf};

use cairn_forge::fake::{FakeForge, FakeWeb, details, pull};
use cairn_forge::{Details, ForgeService, Located, Problem, Pull, PullId, Repository, Verdict};
use gpui::TestAppContext;

use crate::pulls;
use crate::selection::Selected;
use crate::testing::{App, git, open, repo_with_commit};

/// A clone of `acme/harbor` on GitHub, on the branch `feature`, and what that forge has.
struct Harbor {
    clone: PathBuf,
    repository: Repository,
    forge: FakeForge,
    web: FakeWeb,
    _dir: tempfile::TempDir,
}

fn harbor(pulls: impl FnOnce(&Repository) -> Vec<Pull>) -> Harbor {
    let url = "https://github.com/acme/harbor.git";
    let Some(Located::On(repository)) = Repository::locate(url) else {
        unreachable!()
    };
    let dir = tempfile::tempdir().unwrap();
    let clone = repo_with_commit(dir.path(), "harbor");
    git(&clone, &["remote", "add", "origin", url]);
    git(&clone, &["switch", "--quiet", "-c", "feature"]);
    let pulls: Vec<Details> = pulls(&repository).into_iter().map(details).collect();
    let forge = FakeForge::new(&repository, pulls);
    let web = FakeWeb::default();
    web.add(&repository, forge.clone());
    Harbor {
        clone,
        repository,
        forge,
        web,
        _dir: dir,
    }
}

impl Harbor {
    /// The window with this clone open, on the dashboard.
    fn look<'a>(&self, cx: &'a mut TestAppContext) -> App<'a> {
        look(cx, &self.clone, self.web.clone())
    }

    fn id(&self, number: u64) -> PullId {
        PullId {
            repository: self.repository.clone(),
            number,
        }
    }
}

fn look<'a>(cx: &'a mut TestAppContext, clone: &Path, web: FakeWeb) -> App<'a> {
    cx.update(|cx| {
        pulls::start_with(
            move |wake| ForgeService::start(wake, pulls::Clones(None), web.clone()),
            cx,
        );
    });
    let mut app = open(cx, Some(clone));
    app.wait_for("sidebar:refs/heads/main");
    app.wait_for("toolbar:pull-requests");
    app.click("toolbar:pull-requests");
    app
}

/// Two that wait for the user, 1 for longer than 2, and one nobody asked them about.
fn three(repository: &Repository) -> Vec<Pull> {
    let mut asked = [
        pull(repository, 1, "Moor by night", "mira"),
        pull(repository, 2, "Paint the crane", "jonas"),
        pull(repository, 3, "Count the gulls", "jonas"),
    ];
    for (ix, pull) in asked.iter_mut().enumerate() {
        pull.updated = 1000 * ix as i64;
        pull.asked = ix < 2;
    }
    asked.into()
}

fn on_dashboard(app: &mut App) -> bool {
    app.tabs.read_with(app.cx, |tabs, _| tabs.dashboard_open())
}

fn selected(app: &mut App) -> Selected {
    app.workspace.read_with(app.cx, |workspace, cx| {
        workspace.selection.read(cx).selected().clone()
    })
}

#[gpui::test]
fn the_keyboard_goes_through_the_list_and_opens_a_review(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:says:2 pull requests wait for you");
    assert!(app.shown("dashboard:group:Your turn:2"));
    assert!(app.shown("dashboard:group:Everything else:1"));
    // On the first, which has waited longest: one on, and further than there is and back.
    app.press("j end k");
    // Seen red: a frame asked for with each one drawn.
    assert!(app.comes_to_rest(), "an idle list draws nothing");
    app.press("enter");
    assert!(!on_dashboard(&mut app));
    assert_eq!(selected(&mut app), Selected::Pull(harbor.id(2)));
}

#[gpui::test]
fn a_click_opens_the_review_of_its_row(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:pull:harbor#3");
    app.click("dashboard:pull:harbor#3");
    assert_eq!(selected(&mut app), Selected::Pull(harbor.id(3)));
}

#[gpui::test]
fn what_is_typed_narrows_the_list_and_escape_takes_one_step_back_at_a_time(
    cx: &mut TestAppContext,
) {
    let harbor = harbor(three);
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:pull:harbor#1");
    app.press("/");
    app.write_text("jonas");
    assert!(app.shown("dashboard:pull:harbor#2") && !app.shown("dashboard:pull:harbor#1"));
    app.write_text(" whale");
    assert!(app.shown("dashboard:blank:NoHit"));
    app.press("escape");
    assert!(app.shown("dashboard:pull:harbor#1"));
    // The letters are the list's again, once the field has been left.
    app.press("escape");
    // Seen red: an Escape that goes on from the empty field to the page.
    assert!(on_dashboard(&mut app));
    app.press("j enter");
    assert_eq!(selected(&mut app), Selected::Pull(harbor.id(2)));
}

#[gpui::test]
fn enter_in_the_filter_opens_the_first_hit(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:pull:harbor#1");
    app.press("/");
    app.write_text("gulls");
    app.press("enter");
    assert_eq!(selected(&mut app), Selected::Pull(harbor.id(3)));
}

#[gpui::test]
fn a_pull_request_goes_to_the_others_once_it_is_their_turn(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:group:Your turn:2");
    harbor.forge.meanwhile(1, |details| {
        details.pull.asked = false;
        details.pull.my_verdict = Some(Verdict::ChangesRequested);
    });
    app.press("r");
    app.wait_for("dashboard:group:Waiting on others:1");
    assert!(app.shown("dashboard:group:Your turn:1"));
    assert!(app.shown("dashboard:says:1 pull request waits for you"));
}

#[gpui::test]
fn what_was_read_stays_while_the_forge_does_not_answer(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:pull:harbor#1");
    let gone = Problem::Offline("no route to host".to_owned());
    harbor.forge.fail_next(gone);
    app.press("r");
    app.wait_for("dashboard:notice:No answer from github.com");
    // Seen red: a failure that takes the list with it.
    assert!(app.shown("dashboard:pull:harbor#1"));
    app.click("dashboard:again:0");
    app.until("the notice is gone", |app| {
        app.draw();
        !app.shown("dashboard:notice:No answer from github.com")
    });
}

#[gpui::test]
fn what_comes_in_of_a_long_list_shows_and_takes_nothing_away(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    harbor.forge.break_off_after(Some(1));
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:notice:No answer from github.com");
    assert!(app.shown("dashboard:pull:harbor#3") && !app.shown("dashboard:pull:harbor#1"));
    harbor.forge.break_off_after(None);
    app.press("r");
    app.wait_for("dashboard:pull:harbor#1");
    harbor.forge.break_off_after(Some(1));
    app.press("r");
    app.wait_for("dashboard:notice:No answer from github.com");
    // Seen red: the part taken for all there is.
    assert!(app.shown("dashboard:pull:harbor#1"));
}

#[gpui::test]
fn a_forge_nobody_is_signed_in_to_leads_to_the_accounts_and_back(cx: &mut TestAppContext) {
    let harbor = harbor(three);
    harbor.forge.fail_next(Problem::SignIn(None));
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:notice:Not signed in to github.com");
    app.click("dashboard:token:0");
    assert!(app.shown("settings"));
    app.press("escape");
    assert!(app.shown("dashboard") && !app.shown("settings"));
    // Seen red: the settings giving the keyboard to the tab behind the dashboard.
    app.press("r");
    app.wait_for("dashboard:pull:harbor#1");
}

#[gpui::test]
fn a_long_rest_is_folded_until_it_is_asked_for(cx: &mut TestAppContext) {
    let harbor = harbor(|repository| {
        (1..=20)
            .map(|number| {
                let mut own = pull(repository, number, "Swab the deck", "mira");
                own.updated = 100 - number as i64;
                own
            })
            .collect()
    });
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:group:Everything else:20");
    assert!(app.shown("dashboard:pull:harbor#5") && !app.shown("dashboard:pull:harbor#6"));
    // The last stop of the keyboard, which then is on the first that has come.
    app.press("end enter");
    assert!(app.shown("dashboard:pull:harbor#6"));
    app.press("enter");
    // Seen red: the cursor staying with the line that unfolds them.
    assert_eq!(selected(&mut app), Selected::Pull(harbor.id(6)));
}

#[gpui::test]
fn a_new_pull_request_starts_from_the_branch_a_clone_is_on(cx: &mut TestAppContext) {
    let harbor = harbor(|_| Vec::new());
    let mut app = harbor.look(cx);
    app.wait_for("dashboard:blank:Nothing");
    app.wait_for("dashboard:new");
    app.click("dashboard:new");
    app.press("down enter");
    assert_eq!(selected(&mut app), Selected::NewPull("feature".to_owned()));
}

#[gpui::test]
fn without_a_repository_on_a_forge_it_says_so(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let clone = repo_with_commit(dir.path(), "local");
    let mut app = look(cx, &clone, FakeWeb::default());
    app.wait_for("dashboard:blank:NoForge");
    assert!(!app.shown("dashboard:new"));
}
