//! Opening a pull request from a branch: on the left what it says, on the right what it would
//! contain, as git compares the two branches. One press pushes the branch if that is needed, opens
//! the pull request, and goes to its review.
//!
//! What was typed is the user's work. Each branch has a [`Page`] of its own that stays until its
//! pull request is there: through a failure, and while the user is elsewhere. The title and the
//! description are kept through a restart too, in `kept.rs`.

mod contents;
mod creating;
mod page;
mod picker;
mod prefill;
mod route;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cairn_forge::{NewPull, Person, Repository, Ticket};
use cairn_repo::{
    Compared, Comparison, ComparisonSnapshot, DiffSource, Intent, JobId, Oid, Outgoing,
    PushRequest, first_text, outgoing,
};
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, Task,
    Window,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};

use self::picker::{Item, Picked, Picker};
use self::prefill::Offered;
pub use self::route::Route;
use self::route::{Nowhere, Push, Side};
use super::{Pulls, kept};
use crate::diff_view::DiffView;
use crate::file_list::{FileItem, FileList, FileListEvent};
use crate::operations::Operations;
use crate::selection::{Selected, Selection};

/// How many commits are listed. Nobody reads more, and the files say what they come to.
const COMMITS: usize = 200;

pub fn bind_keys(cx: &mut gpui::App) {
    picker::bind_keys(cx);
}

/// How long the page says nothing of a comparison that isn't there yet.
const PATIENCE: Duration = Duration::from_millis(250);

/// The branch of a repository.
type Key = (PathBuf, String);

/// The names of the two fields what the user wrote in them is kept by.
const TITLE: &str = "title";
const BODY: &str = "body";

/// Where it goes in: a remote, and the branch there.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    remote: String,
    branch: String,
}

/// A pull request that isn't there yet.
struct Page {
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    /// The description is shown as it will read.
    preview: bool,
    /// The target the user chose. Without one it is the repository's default branch.
    chosen: Option<Target>,
    reviewers: Vec<Person>,
    draft: bool,
    /// What Cairn put in the two fields. One the user has changed is theirs.
    offered: Offered,
    /// The target and the branch as they were when what is here was read, and who was asked.
    of: Option<(Oid, Oid)>,
    commits: Option<Result<Arc<Outgoing>, SharedString>>,
    files: Option<Result<Arc<Compared>, SharedString>>,
    /// They take long enough to say so, once that is over.
    slow: Option<Task<()>>,
    going: Option<Going>,
    failure: Option<Failure>,
    _typed: Vec<Subscription>,
}

/// It was asked for, and is on its way.
struct Going {
    new: NewPull,
    repository: Repository,
    step: Step,
}

enum Step {
    Pushing {
        push: PushRequest,
        /// The Jobs up to this one are something else's.
        after: Option<JobId>,
        /// What git said last.
        progress: Option<SharedString>,
    },
    Opening(Ticket),
}

/// Why it didn't happen.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Failure {
    title: SharedString,
    /// In git's or the forge's own words.
    said: SharedString,
    /// Where a token would help.
    token_for: Option<String>,
}

/// All there is to know of where the branch on screen goes.
struct Plan {
    route: Route,
    into: Side,
    target: String,
    /// Where the target is here, if it was ever fetched.
    from: Option<Oid>,
    to: Oid,
    push: Push,
}

/// Why there is no plan.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NoPlan {
    Nowhere(Nowhere),
    /// The branch was renamed or deleted.
    BranchGone,
    /// The remote has no other branch to go into.
    NoTarget,
}

pub struct NewPullView {
    pulls: Entity<Pulls>,
    diff: Entity<DiffView>,
    operations: Operations,
    selection: Entity<Selection>,
    pages: HashMap<Key, Page>,
    /// The page on screen.
    current: Option<Key>,
    files: Entity<FileList>,
    targets: Entity<Picker>,
    /// What `targets` lists, in its order.
    listed: Vec<Target>,
    choosing_target: bool,
    people: Entity<Picker>,
    choosing_people: bool,
    /// The repository whose choices were asked for, and when its list was last read by then.
    asked: Option<(Repository, Option<i64>)>,
    /// The newest Job seen.
    last_job: Option<JobId>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl NewPullView {
    pub fn new(
        pulls: Entity<Pulls>,
        diff: Entity<DiffView>,
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let files = cx.new(|cx| {
            let (operations, selection) = (operations.clone(), selection.clone());
            FileList::new("new-pull-files", cx).menu(move |menu, files, _, cx| {
                let at = match selection.read(cx).file().map(|file| &file.source) {
                    Some(DiffSource::Between { to, .. }) => Some(to.clone()),
                    _ => None,
                };
                let menu = operations.file_items(menu, files, at.as_ref());
                crate::file_list::path_menu(menu, operations.repo().read(cx).workdir(), files)
            })
        });
        let targets = cx.new(|cx| Picker::new("new-pull:target", "Find a branch", window, cx));
        let people = cx.new(|cx| Picker::new("new-pull:person", "Find somebody", window, cx));
        let subscriptions = vec![
            cx.observe_in(&selection, window, |view, _, window, cx| {
                view.selection_changed(window, cx);
            }),
            cx.observe_in(operations.repo(), window, |view, _, window, cx| {
                view.follow(window, cx);
            }),
            cx.observe_in(&pulls, window, |view, _, window, cx| {
                view.follow(window, cx)
            }),
            cx.subscribe_in(&pulls, window, |view, _, done, window, cx| {
                view.done(done, window, cx);
            }),
            cx.subscribe(&files, |view, _, event, cx| {
                if let FileListEvent::Show(file) = event {
                    view.show(file, cx);
                }
            }),
            cx.subscribe_in(&targets, window, |view, _, Picked(ix), window, cx| {
                view.choose_target(*ix, window, cx);
            }),
            cx.subscribe(&people, |view, _, Picked(ix), cx| {
                view.toggle_person(*ix, cx)
            }),
        ];
        Self {
            pulls,
            diff,
            operations,
            selection,
            pages: HashMap::new(),
            current: None,
            files,
            targets,
            listed: Vec::new(),
            choosing_target: false,
            people,
            choosing_people: false,
            asked: None,
            last_job: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Gives the keyboard to what the user most likely goes on with.
    fn focus_first(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.read(cx).file().is_some() {
            window.focus(&self.files.focus_handle(cx), cx);
        } else if let Some(page) = self.page() {
            window.focus(&page.title.focus_handle(cx), cx);
        }
    }

    fn page(&self) -> Option<&Page> {
        self.pages.get(self.current.as_ref()?)
    }

    fn page_mut(&mut self) -> Option<&mut Page> {
        self.pages.get_mut(self.current.as_ref()?)
    }

    /// The branch on screen, by its short name.
    fn branch(&self) -> Option<&str> {
        self.current.as_ref().map(|(_, branch)| branch.as_str())
    }

    fn selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.current.clone();
        let workdir = (self.operations.repo().read(cx).workdir()).map(ToOwned::to_owned);
        self.current = match (self.selection.read(cx).selected(), workdir) {
            (Selected::NewPull(branch), Some(workdir)) => Some((workdir, branch.clone())),
            _ => None,
        };
        let Some(key) = self.current.clone() else {
            return;
        };
        if before.as_ref() != Some(&key) {
            self.enter(key, window, cx);
        }
        // The diff isn't drawn any more, and the user goes on in the list they opened it from.
        let selection = self.selection.read(cx);
        let open = selection.file().map(|file| file.path.clone());
        if open.is_none() && self.diff.focus_handle(cx).contains_focused(window, cx) {
            window.focus(&self.files.focus_handle(cx), cx);
        }
        self.files.update(cx, |files, cx| files.set_open(open, cx));
        self.follow(window, cx);
    }

    /// Comes to the page of a branch, as the user left it if they were here before.
    fn enter(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        self.choosing_target = false;
        self.choosing_people = false;
        self.asked = None;
        let page = (self.pages.entry(key.clone())).or_insert_with(|| {
            let title = cx.new(|cx| InputState::new(window, cx).placeholder("What it does"));
            let body = cx.new(|cx| {
                TextareaState::new(window, cx).placeholder("Why, and what to look at, in Markdown")
            });
            let subscriptions = vec![
                cx.subscribe(&title, {
                    let key = key.clone();
                    move |view, _, event, cx| view.typed(&key, event, cx)
                }),
                cx.subscribe(&body, {
                    let key = key.clone();
                    move |view, _, event, cx| view.typed(&key, event, cx)
                }),
            ];
            Page {
                title,
                body,
                preview: false,
                chosen: None,
                reviewers: Vec::new(),
                draft: false,
                offered: Offered::default(),
                of: None,
                commits: None,
                files: None,
                slow: None,
                going: None,
                failure: None,
                _typed: subscriptions,
            }
        });
        // Another view can have had the answer's place meanwhile.
        if !matches!(page.files, Some(Ok(_))) || !matches!(page.commits, Some(Ok(_))) {
            page.of = None;
        }
        self.fill_files(cx);
        self.pulls.update(cx, |pulls, cx| pulls.look(cx));
        if kept::is_read(&key, cx) {
            self.restore(&key, window, cx);
        } else {
            let read = kept::read(&key, cx);
            cx.spawn_in(window, async move |this, cx| {
                let found = read.await;
                let _ = this.update_in(cx, |view, window, cx| {
                    kept::was_read(&key, found, cx);
                    view.restore(&key, window, cx);
                });
            })
            .detach();
        }
    }

    /// Puts what was typed before into the fields the user hasn't changed here.
    fn restore(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get(key).filter(|page| page.going.is_none()) else {
            return;
        };
        let kept = kept::of(key, cx);
        let (title, body) = (kept.words(TITLE).to_owned(), kept.words(BODY).to_owned());
        if !title.is_empty() && *page.title.read(cx).value() == page.offered.title {
            (page.title).update(cx, |field, cx| field.set_value(title, window, cx));
        }
        if !body.is_empty() && *page.body.read(cx).value() == page.offered.body {
            (page.body).update(cx, |field, cx| field.set_value(body, window, cx));
        }
        cx.notify();
    }

    fn typed(&mut self, key: &Key, event: &InputEvent, cx: &mut Context<Self>) {
        let Some(page) = self.pages.get(key) else {
            return;
        };
        if let InputEvent::Change = event {
            let own = |now: &str, offered: &str| match now == offered {
                true => String::new(),
                false => now.to_owned(),
            };
            let title = own(&page.title.read(cx).value(), &page.offered.title);
            let body = own(&page.body.read(cx).value(), &page.offered.body);
            kept::change(key, cx, |kept| {
                kept.write(TITLE, &title);
                kept.write(BODY, &body);
            });
            cx.notify();
        }
    }

    /// The refs moved, or a forge answered: asks for what is needed to show it.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current.is_none() {
            // The page can be selected before the repository has been read.
            if matches!(self.selection.read(cx).selected(), Selected::NewPull(_))
                && self.operations.repo().read(cx).workdir().is_some()
            {
                self.selection_changed(window, cx);
            }
            return;
        }
        cx.notify();
        let Ok(plan) = self.plan(cx) else {
            return;
        };
        self.ask_choices(&plan.into.repository, cx);
        self.list_people(cx);
        self.compare(&plan, window, cx);
    }

    fn plan(&self, cx: &gpui::App) -> Result<Plan, NoPlan> {
        let (Some(page), Some(branch)) = (self.page(), self.branch()) else {
            return Err(NoPlan::BranchGone);
        };
        let repo = self.operations.repo().read(cx);
        let pulls = self.pulls.read(cx);
        let route = Route::of(repo, branch, Some(pulls)).map_err(NoPlan::Nowhere)?;
        let (to, push) = route::standing(repo, branch, &route).ok_or(NoPlan::BranchGone)?;
        let chosen = (page.chosen.as_ref()).and_then(|chosen| {
            let side = route.side(&chosen.remote)?;
            Some((side.clone(), chosen.branch.clone()))
        });
        let (into, target) = match chosen {
            Some(chosen) => chosen,
            None => {
                let side = route.into[0].clone();
                let said = match pulls.choices(&side.repository) {
                    Some(Ok(choices)) => Some(choices.default_branch.clone()),
                    _ => None,
                };
                let target = said
                    .filter(|name| !name.is_empty())
                    .or_else(|| route::default_of(repo, &side.remote))
                    .or_else(|| {
                        let mut targets = route.targets(repo).into_iter();
                        let first = targets.find(|(remote, _)| *remote == side.remote);
                        first.map(|(_, name)| name)
                    })
                    .ok_or(NoPlan::NoTarget)?;
                (side, target)
            }
        };
        let from = repo.find(&route::on_remote(&into.remote, &target));
        Ok(Plan {
            from: from.map(|entry| entry.target.clone()),
            route,
            into,
            target,
            to,
            push,
        })
    }

    /// Asks the forge who can review and which branch is the default, once each time the page is
    /// come to, and again after a sign-in that works.
    fn ask_choices(&mut self, repository: &Repository, cx: &mut Context<Self>) {
        let pulls = self.pulls.read(cx);
        // Until the places are known, nobody is signed in to them.
        if pulls.places().is_none() {
            return;
        }
        let list = pulls.list(repository);
        let read_at = list
            .filter(|list| list.problem.is_none())
            .and_then(|list| list.at);
        let refused = matches!(pulls.choices(repository), Some(Err(_)));
        let ask = match &self.asked {
            Some((asked, at)) if asked == repository => refused && *at != read_at,
            _ => true,
        };
        if ask {
            self.asked = Some((repository.clone(), read_at));
            self.pulls
                .update(cx, |pulls, cx| pulls.ask_choices(repository, cx));
        }
    }

    /// Has git compare the two branches, unless what is here is still what they are.
    fn compare(&mut self, plan: &Plan, window: &mut Window, cx: &mut Context<Self>) {
        let of = plan.from.clone().map(|from| (from, plan.to.clone()));
        let (key, folder) = match &self.current {
            Some(key) => (key.clone(), key.0.clone()),
            None => return,
        };
        let Some(page) = self.page_mut().filter(|page| page.of != of) else {
            return;
        };
        page.of.clone_from(&of);
        let Some((from, to)) = of.clone() else {
            page.commits = None;
            page.files = None;
            self.fill_files(cx);
            return;
        };
        page.slow = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |view, cx| {
                if let Some(page) = view.page_mut() {
                    page.slow = None;
                    cx.notify();
                }
            });
        }));
        self.operations
            .send(Intent::ShowComparison(Some(Comparison {
                from: from.clone(),
                to: to.clone(),
                merge_base: true,
            })));
        let templates = prefill::templates(plan.into.repository.site, &plan.target);
        let read = cx.background_executor().spawn(async move {
            let commits = outgoing(&folder, &from, &to, COMMITS);
            (commits, first_text(&folder, &templates))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (commits, template) = read.await;
            let _ = this.update_in(cx, |view, window, cx| {
                let Some(page) = view.pages.get_mut(&key).filter(|page| page.of == of) else {
                    return;
                };
                if let Ok(commits) = &commits {
                    let offered = prefill::offered(&key.1, commits, template.as_deref());
                    page.offer(offered, window, cx);
                }
                page.commits = Some(commits.map(Arc::new).map_err(Into::into));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The commits between the target and the branch, and the files they change.
    pub fn set_comparison(&mut self, snapshot: &ComparisonSnapshot, cx: &mut Context<Self>) {
        let Some(page) = self.page_mut() else {
            return;
        };
        let answer = match &snapshot.result {
            Ok(compared) => {
                let Comparison {
                    from,
                    to,
                    merge_base,
                } = &compared.comparison;
                let asked = (page.of.as_ref()).is_some_and(|of| (&of.0, &of.1) == (from, to));
                if !asked || !merge_base {
                    return;
                }
                Ok(Arc::new(compared.clone()))
            }
            // Which question it answers it doesn't say, so only one that is still open.
            Err(_) if matches!(page.files, Some(Ok(_))) => return,
            Err(error) => Err(error.trim().to_owned().into()),
        };
        page.files = Some(answer);
        self.fill_files(cx);
        cx.notify();
    }

    fn compared(&self) -> Option<&Arc<Compared>> {
        self.page()?.files.as_ref()?.as_ref().ok()
    }

    fn fill_files(&mut self, cx: &mut Context<Self>) {
        let compared = self.compared().cloned();
        let items: Vec<FileItem> = (compared.iter())
            .flat_map(|compared| compared.files.iter().map(FileItem::from))
            .collect();
        self.files.update(cx, |files, cx| {
            if files.items() != items {
                files.replace_items(items, cx);
            }
        });
    }

    /// Opens a file's diff in the form's place. The form is there again when it closes.
    fn show(&mut self, file: &FileItem, cx: &mut Context<Self>) {
        let Some(compared) = self.compared() else {
            return;
        };
        let source = DiffSource::Between {
            from: compared.base.clone(),
            to: compared.comparison.to.clone(),
        };
        self.selection.update(cx, |selection, cx| {
            selection.open_file(source, file.path.clone(), file.from.clone(), cx);
        });
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        self.selection.update(cx, |selection, cx| {
            selection.select(Selected::WorkingTree, cx);
        });
    }

    fn open_targets(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.choosing_target = open;
        if let (true, Ok(plan)) = (open, self.plan(cx)) {
            let repo = self.operations.repo().read(cx);
            self.listed = (plan.route.targets(repo).into_iter())
                .map(|(remote, branch)| Target { remote, branch })
                .collect();
            let several = plan.route.into.len() > 1;
            let items = (self.listed.iter())
                .map(|target| {
                    let side = plan.route.side(&target.remote).filter(|_| several);
                    let named = side.map(|side| side.repository.full_name());
                    let here = target.remote == plan.into.remote && target.branch == plan.target;
                    Item {
                        label: target.branch.clone().into(),
                        detail: named.unwrap_or_default().into(),
                        person: None,
                        chosen: here,
                    }
                })
                .collect();
            let empty = format!("{} has no other branch", plan.into.remote);
            self.targets
                .update(cx, |picker, cx| picker.begin(items, empty, window, cx));
        }
        cx.notify();
    }

    fn choose_target(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.listed.get(ix).cloned();
        let before = self.plan(cx).ok().map(|plan| plan.into.remote);
        self.choosing_target = false;
        if let (Some(target), Some(page)) = (target, self.page_mut()) {
            // Whoever can review it is another matter in another repository.
            if before.is_some_and(|before| before != target.remote) {
                page.reviewers.clear();
            }
            page.chosen = Some(target);
            page.failure = None;
        }
        self.follow(window, cx);
    }

    /// Everybody who can be asked, and why there may be nobody.
    fn people(&self, cx: &gpui::App) -> (Vec<Person>, SharedString) {
        let Ok(plan) = self.plan(cx) else {
            return (Vec::new(), SharedString::default());
        };
        match self.pulls.read(cx).choices(&plan.into.repository) {
            Some(Ok(choices)) => (
                choices.reviewers.clone(),
                "Nobody else can review here".into(),
            ),
            Some(Err(problem)) => (Vec::new(), problem.to_string().into()),
            None => (Vec::new(), "Asking who can review…".into()),
        }
    }

    fn person_items(&self, cx: &gpui::App) -> (Vec<Item>, SharedString) {
        let (people, empty) = self.people(cx);
        let chosen = self.page().map_or(&[][..], |page| &page.reviewers);
        let items = people.into_iter().map(|person| Item {
            label: person.name.clone().into(),
            detail: if person.team { "Team" } else { "" }.into(),
            chosen: chosen.contains(&person),
            person: Some(person),
        });
        (items.collect(), empty)
    }

    fn open_people(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.choosing_people = open;
        if open {
            let (items, empty) = self.person_items(cx);
            self.people
                .update(cx, |picker, cx| picker.begin(items, empty, window, cx));
        }
        cx.notify();
    }

    fn list_people(&mut self, cx: &mut Context<Self>) {
        if self.choosing_people {
            let (items, empty) = self.person_items(cx);
            self.people
                .update(cx, |picker, cx| picker.set_items(items, empty, cx));
        }
    }

    fn toggle_person(&mut self, ix: usize, cx: &mut Context<Self>) {
        let person = self.people(cx).0.get(ix).cloned();
        if let (Some(person), Some(page)) = (person, self.page_mut()) {
            match page.reviewers.iter().position(|other| *other == person) {
                Some(at) => {
                    page.reviewers.remove(at);
                }
                None => page.reviewers.push(person),
            }
            self.list_people(cx);
            cx.notify();
        }
    }
}

impl Page {
    /// Puts these in the fields the user hasn't changed.
    fn offer(&mut self, offered: Offered, window: &mut Window, cx: &mut Context<NewPullView>) {
        if self.going.is_some() {
            return;
        }
        if *self.title.read(cx).value() == self.offered.title {
            let title = offered.title.clone();
            self.title
                .update(cx, |field, cx| field.set_value(title, window, cx));
            self.offered.title = offered.title;
        }
        if *self.body.read(cx).value() == self.offered.body {
            let body = offered.body.clone();
            self.body
                .update(cx, |field, cx| field.set_value(body, window, cx));
            self.offered.body = offered.body;
        }
    }
}
