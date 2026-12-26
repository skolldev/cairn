//! From a branch to its pull request: the one that is open, the page that makes one, or for a forge
//! Cairn doesn't speak to, that forge's own page.

use cairn_forge::PullId;
use gpui::{App, Window};

use super::web::Web;
use super::{Operations, web};
use crate::pulls::{self, new_pull::Route};

/// Where a branch's pull request is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// It has one, which is open.
    Show(PullId),
    /// Cairn can make one.
    Create,
    /// The site's own page can, once the branch is there, and what the site calls one.
    OnTheWeb {
        url: Option<String>,
        called: &'static str,
    },
}

impl Operations {
    /// The way to the pull request of a branch: a local one by its short name, or one that only
    /// the remote has. `there` is where it is, if it is on a remote. `None` when its remote is on
    /// no site that has them.
    pub fn pull_way(&self, branch: &str, there: Option<(&str, &str)>, cx: &App) -> Option<Way> {
        let repo = self.repo.read(cx);
        let pulls = pulls::known(cx).map(|pulls| pulls.read(cx));
        // A branch of some other remote's is that remote's business, and its site's.
        let ours = |route: &Route| match there {
            Some((remote, _)) if repo.local(branch).is_none() => remote == route.from.remote,
            Some((remote, _)) => remote == route.from.remote || route.side(remote).is_some(),
            None => true,
        };
        if let Some(route) = Route::of(repo, branch, pulls).ok().filter(ours) {
            let open = pulls.and_then(|pulls| route.open(pulls).next());
            return Some(match open {
                Some(pull) => Way::Show(pull.id.clone()),
                None => Way::Create,
            });
        }
        let web: Web = self.web(there.map(|(remote, _)| remote), cx)?;
        Some(Way::OnTheWeb {
            url: there.map(|(_, name)| web.new_pull_request(name)),
            called: web.pull_request(),
        })
    }

    /// Goes to the pull request of a local branch, or to where one is made.
    pub fn go_to_pull(&self, branch: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let upstream = repo.local(branch).and_then(|entry| entry.upstream.as_ref());
        let there = upstream
            .filter(|upstream| upstream.target.is_some())
            .and_then(|upstream| repo.on_remote(&upstream.name));
        let there = (there.as_ref()).map(|(remote, name)| (remote.as_str(), name.as_str()));
        match self.pull_way(branch, there, cx) {
            Some(Way::Show(pull)) => self.show_pull(pull, cx),
            Some(Way::OnTheWeb { url: Some(url), .. }) => cx.open_url(&url),
            Some(Way::OnTheWeb { url: None, called }) => {
                self.tell(
                    format!("Push {branch} first, to make a {called} of it."),
                    window,
                    cx,
                );
            }
            // The page says why, if it can't.
            Some(Way::Create) | None => self.new_pull(branch.to_owned(), cx),
        }
    }

    /// Whether the user has the tab before them, and neither another nor a page of the window.
    pub fn is_on_screen(&self, cx: &App) -> bool {
        (self.tabs.upgrade()).is_some_and(|tabs| tabs.read(cx).shows(&self.selection, cx))
    }

    /// Opens the Accounts page, ready for a token for the remote at `url`.
    pub fn ask_for_token(&self, url: &str, window: &mut Window, cx: &mut App) {
        let (tabs, url) = (self.tabs.clone(), web::public_url(url));
        // Deferred, because the page looks at the workspace this is called from.
        window.defer(cx, move |window, cx| {
            let _ = tabs.update(cx, |tabs, cx| tabs.ask_for_token(url, window, cx));
        });
    }
}
