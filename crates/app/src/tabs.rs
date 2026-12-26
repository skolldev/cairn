//! The window: the title bar with its toolbar, a strip of tabs when there is more than one, and
//! the tab on screen. Each tab is a [`Workspace`] with a Repo service of its own. A tab restored
//! from the last session starts neither until the user first looks at it.

mod highlight;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cairn_forge::PullId;
use gpui::{
    AnyElement, App, Context, Entity, ExternalPaths, Focusable as _, IntoElement, MouseButton,
    ParentElement, PathPromptOptions, Render, SharedString, Styled, Subscription, Task, Window,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, WindowExt};

use crate::actions;
use crate::clone_dialog;
use crate::command_palette::{self, Scope};
use crate::icons::IconName;
use crate::jobs::signs;
use crate::motion;
use crate::pulls::dashboard::Dashboard;
use crate::pulls::{self, Pulls};
use crate::quit::{QuitView, TabClosing, TabId, TabQuit};
use crate::recent::{
    OpenRecent, Opened, OpenedInside, RecentRepos, RecentView, parent_shown, repo_name,
};
use crate::selection::Selection;
use crate::session::{Place, Session, SessionFile};
use crate::settings::{DiffLayout, Settings};
use crate::settings_view::{Page, SettingsView};
use crate::theme::{self, ActivePalette};
use crate::toolbar;
use crate::workspace::{Host, Workspace};
use highlight::Highlight;

/// How long the window rests after a move or resize before its place is saved.
const SETTLED: Duration = Duration::from_millis(500);

/// Longer than a dialog takes to go.
const FADED: Duration = Duration::from_millis(300);

/// What the window starts from.
pub struct Launch {
    /// The repository named on the command line. It wins over the last session's.
    pub path: Option<PathBuf>,
    pub recent: RecentRepos,
    pub session: SessionFile,
    /// What ends the app once every Repo service has quit.
    pub exit: Rc<dyn Fn(&mut App)>,
}

struct Tab {
    id: TabId,
    /// The repository's worktree root, once it has opened or as the last session had it.
    root: Option<PathBuf>,
    /// `None` until the tab is first on screen.
    workspace: Option<Entity<Workspace>>,
}

pub struct Tabs {
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    /// Closed tabs whose service hasn't quit yet. Dropped on [`TabQuit`], never before.
    closing: Vec<(TabId, Entity<Workspace>)>,
    pub quit: Entity<QuitView>,
    pub recent: Entity<RecentView>,
    settings: Option<Entity<SettingsView>>,
    pub pulls: Entity<Pulls>,
    /// The pull requests of every repository, in the place of the tab.
    dashboard: Option<Entity<Dashboard>>,
    highlight: Highlight,
    session: SessionFile,
    save_place: Option<Task<()>>,
    title: SharedString,
    _subscriptions: Vec<Subscription>,
}

impl Tabs {
    pub fn new(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Launch {
            path,
            recent,
            session,
            exit,
        } = launch;
        let pulls = pulls::shared(cx);
        let quit = cx.new(|cx| QuitView::new(exit, pulls.clone(), cx));
        let recent = cx.new(|_| RecentView::new(recent));
        let subscriptions = vec![
            cx.subscribe_in(&recent, window, |this, _, OpenRecent(path), window, cx| {
                this.open(path.clone(), window, cx);
            }),
            cx.subscribe_in(&recent, window, |this, _, opened: &Opened, window, cx| {
                this.opened(opened, window, cx);
            }),
            cx.subscribe(&recent, |this, _, OpenedInside { tab, root }, cx| {
                let workspace = this
                    .index_of(*tab)
                    .and_then(|ix| this.tabs[ix].workspace.clone());
                if let Some(workspace) = workspace {
                    workspace.update(cx, |workspace, cx| workspace.open(root.clone(), cx));
                }
            }),
            cx.subscribe_in(&quit, window, |this, _, TabClosing(id), window, cx| {
                // A tab with a Local write running stays in sight, so that its end is seen.
                if this.quit.read(cx).closing_waits_on(*id).is_none() {
                    this.remove(*id, window, cx);
                }
            }),
            cx.subscribe_in(&quit, window, |this, _, TabQuit(id), window, cx| {
                this.remove(*id, window, cx);
                if let Some(at) = this.closing.iter().position(|(closed, _)| closed == id) {
                    let_go(this.closing.remove(at).1, cx);
                }
            }),
            cx.observe(&quit, |_, _, cx| cx.notify()),
            cx.observe(&recent, |this, _, cx| {
                this.tell_pulls(cx);
                cx.notify();
            }),
            cx.observe(&pulls, |_, _, cx| cx.notify()),
            cx.on_focus_lost(window, |_, window, cx| {
                // A closing dialog gives the focus back itself, once it has faded.
                if window.focused(cx).is_some() {
                    cx.on_next_frame(window, Self::catch_focus);
                    cx.notify();
                }
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(FADED).await;
                    let _ = this.update_in(cx, Self::catch_focus);
                })
                .detach();
            }),
            cx.observe_window_appearance(window, |_, _, cx| theme::follow_settings(cx)),
            cx.observe_window_activation(window, |_, _, cx| motion::follow_settings(cx)),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.save_place = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(SETTLED).await;
                    let _ = this.update_in(cx, |this, window, cx| this.save_session(window, cx));
                }));
            }),
        ];
        // The window stays open until every Repo service says it has quit, and the last one
        // exits the app. Deferred, so that a question isn't asked inside the platform's callback.
        window.on_window_should_close(cx, {
            let quit = quit.clone();
            move |window, cx| {
                let quit = quit.clone();
                window.defer(cx, move |window, cx| {
                    quit.update(cx, |view, cx| view.close_requested(window, cx));
                });
                false
            }
        });
        let mut this = Self {
            tabs: Vec::new(),
            active: session.last.active,
            next_id: 0,
            closing: Vec::new(),
            quit,
            recent,
            settings: None,
            pulls,
            dashboard: None,
            highlight: Highlight::default(),
            session,
            save_place: None,
            title: SharedString::default(),
            _subscriptions: subscriptions,
        };
        for root in this.session.last.tabs.clone() {
            this.add(Some(root));
        }
        match path {
            Some(path) => {
                this.active = match this.tab_of(&path, cx) {
                    Some(ix) => ix,
                    None => this.add(Some(path)),
                };
            }
            None if this.tabs.is_empty() => this.active = this.add(None),
            None => {}
        }
        this.show(this.active, window, cx);
        this.tell_pulls(cx);
        this
    }

    fn add(&mut self, root: Option<PathBuf>) -> usize {
        let id = TabId(self.next_id);
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            root,
            workspace: None,
        });
        self.tabs.len() - 1
    }

    /// The tab on screen. There always is one.
    pub fn active(&self) -> &Entity<Workspace> {
        self.tabs[self.active]
            .workspace
            .as_ref()
            .expect("the tab on screen has started")
    }

    /// The tab with the repository at `path`, if one has it.
    fn tab_of(&self, path: &Path, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|tab| {
            tab.root.as_deref() == Some(path)
                || tab
                    .workspace
                    .as_ref()
                    .is_some_and(|workspace| workspace.read(cx).path() == Some(path))
        })
    }

    /// What the strip calls each tab.
    #[cfg(test)]
    pub fn names(&self, cx: &App) -> Vec<String> {
        let started = self.tabs.iter().filter_map(|tab| tab.workspace.as_ref());
        started.map(|tab| tab.read(cx).name().to_string()).collect()
    }

    /// Whether a tab has the repository at `path` open.
    pub fn has(&self, path: &Path, cx: &App) -> bool {
        self.tab_of(path, cx).is_some()
    }

    /// Puts a tab on screen, starting its Repo service if this is the first time.
    pub fn show(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let ix = ix.min(self.tabs.len() - 1);
        // A Quit that has begun knows of every service there will be.
        if self.tabs[ix].workspace.is_none() && self.quit.read(cx).quitting() {
            return;
        }
        if ix != self.active
            && let Some(before) = self.tabs.get(self.active)
            && let Some(before) = &before.workspace
        {
            before.update(cx, |workspace, cx| workspace.set_active(false, cx));
        }
        self.settings = None;
        self.dashboard = None;
        self.active = ix;
        let tab = &self.tabs[ix];
        match &tab.workspace {
            Some(workspace) => workspace.update(cx, |workspace, cx| workspace.set_active(true, cx)),
            None => {
                let host = Host {
                    tab: tab.id,
                    tabs: cx.weak_entity(),
                    quit: self.quit.clone(),
                    recent: self.recent.clone(),
                    pulls: self.pulls.clone(),
                };
                let path = tab.root.clone();
                let workspace = cx.new(|cx| Workspace::new(host, path, window, cx));
                // Not notified for each Snapshot: the title bar reads only these.
                let repo = workspace.read(cx).repo.clone();
                cx.observe(&repo, |_, _, cx| cx.notify()).detach();
                let jobs = workspace.read(cx).jobs.clone();
                cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
                self.tabs[ix].workspace = Some(workspace);
                self.active()
                    .clone()
                    .update(cx, |workspace, cx| workspace.set_active(true, cx));
            }
        }
        if self.active().read(cx).path().is_none() {
            self.recent
                .update(cx, |recent, cx| recent.look_for_missing(cx));
        }
        self.active()
            .clone()
            .update(cx, |workspace, cx| workspace.focus(window, cx));
        self.save_session(window, cx);
        cx.notify();
    }

    /// Opens the repository at `path`: in the tab that has it, or in this one if it has none, or
    /// in a new one.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit.read(cx).quitting() {
            return;
        }
        // One that failed to open is tried again where it is.
        if let Some(ix) = self.tab_of(&path, cx)
            && self.tabs[ix]
                .workspace
                .as_ref()
                .is_none_or(|workspace| !workspace.read(cx).is_free())
        {
            self.show(ix, window, cx);
            return;
        }
        self.settings = None;
        self.dashboard = None;
        if self.active().read(cx).is_free() {
            self.active()
                .clone()
                .update(cx, |workspace, cx| workspace.open(path, cx));
        } else {
            let ix = self.add(Some(path));
            self.show(ix, window, cx);
        }
        cx.notify();
    }

    /// A tab's Open succeeded, so now its worktree root is known.
    fn opened(&mut self, opened: &Opened, window: &mut Window, cx: &mut Context<Self>) {
        // A tab of the last session can turn out to be the same repository by another name.
        let active = self.tabs[self.active].id;
        self.tabs.retain(|tab| {
            tab.id == opened.tab || tab.workspace.is_some() || tab.root != Some(opened.root.clone())
        });
        self.active = self.index_of(active).unwrap_or(0);
        if let Some(ix) = self.index_of(opened.tab) {
            self.tabs[ix].root = Some(opened.root.clone());
        }
        self.save_session(window, cx);
        cx.notify();
    }

    fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit.read(cx).quitting() {
            return;
        }
        // One empty tab is enough.
        let empty = self.tabs.iter().position(|tab| {
            tab.workspace
                .as_ref()
                .is_some_and(|workspace| workspace.read(cx).path().is_none())
        });
        let ix = empty.unwrap_or_else(|| self.add(None));
        self.show(ix, window, cx);
    }

    /// Closes a tab: its service quits first, as the whole window's would.
    pub fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let id = tab.id;
        let Some(workspace) = &tab.workspace else {
            self.remove(id, window, cx);
            return;
        };
        if self.tabs.len() == 1 && workspace.read(cx).path().is_none() {
            return;
        }
        self.quit
            .update(cx, |quit, cx| quit.close_tab(id, window, cx));
    }

    /// Takes a tab out of the strip. Its workspace is kept until its service has quit.
    fn remove(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.index_of(id) else {
            return;
        };
        if let Some(workspace) = self.tabs.remove(ix).workspace {
            workspace.update(cx, |workspace, cx| workspace.set_active(false, cx));
            self.closing.push((id, workspace));
        }
        if self.quit.read(cx).quitting() && self.tabs.is_empty() {
            return;
        }
        if self.tabs.is_empty() {
            self.add(None);
        }
        let was_active = ix == self.active;
        if ix < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        if was_active {
            self.show(self.active, window, cx);
        } else {
            self.save_session(window, cx);
        }
        cx.notify();
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.tabs.len();
        if count > 1 {
            let by = if forward { 1 } else { count - 1 };
            self.show((self.active + by) % count, window, cx);
        }
    }

    fn save_session(&mut self, window: &Window, _cx: &mut Context<Self>) {
        let kept: Vec<&Tab> = self.tabs.iter().filter(|tab| tab.root.is_some()).collect();
        let active = self.tabs[self.active].id;
        let session = Session {
            window: Some(Place::of(window.window_bounds())),
            active: kept.iter().position(|tab| tab.id == active).unwrap_or(0),
            tabs: kept.iter().filter_map(|tab| tab.root.clone()).collect(),
        };
        self.session.save(session);
    }

    /// Asks for a folder and opens the repository in it.
    pub fn choose_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_folder("Open", window, cx, |this, path, window, cx| {
            this.open(path, window, cx);
        });
    }

    /// Asks for a folder and makes a repository there. It opens once git has made it.
    pub fn create_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_folder("Create repository here", window, cx, |this, path, _, cx| {
            let service = this.active().read(cx).service.clone();
            service.send(cairn_repo::Intent::Init(path));
        });
    }

    fn choose_folder(
        &mut self,
        prompt: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| then(this, path, window, cx));
            }
        })
        .detach();
    }

    pub fn clone_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let nearby = self.recent.read(cx).entries().first();
        let beside = nearby.and_then(|recent| recent.path.parent().map(Path::to_owned));
        let workspace = self.active().read(cx);
        let (service, jobs) = (workspace.service.clone(), workspace.jobs.clone());
        clone_dialog::open(service, jobs, beside, window, cx);
    }

    pub fn open_palette(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if !window.has_active_dialog(cx) {
            command_palette::open(cx.entity(), scope, window, cx);
        }
    }

    /// Lists what moved HEAD lately, to go back to.
    pub fn open_recent_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let refused = self
            .active()
            .read(cx)
            .refuses(actions::Needs::Repository, cx);
        if refused.is_none() {
            self.open_palette(Scope::Moves, window, cx);
        }
    }

    pub fn open_settings(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        match &self.settings {
            Some(settings) => settings.update(cx, |settings, cx| settings.show(page, cx)),
            None => {
                let workspace = self.active().clone();
                let settings = cx.new(|cx| SettingsView::new(page, &workspace, window, cx));
                settings.update(cx, |settings, cx| settings.focus(window, cx));
                self.settings = Some(settings);
            }
        }
        cx.notify();
    }

    /// Opens the Accounts page, ready for a token for the remote at `url`.
    pub fn ask_for_token(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Page::Accounts, window, cx);
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.ask_for_token(url, window, cx));
        }
    }

    /// Tells what knows the pull requests which clones there are: those open, then the recent ones.
    fn tell_pulls(&mut self, cx: &mut Context<Self>) {
        let mut folders: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| tab.root.clone())
            .collect();
        for recent in self.recent.read(cx).entries() {
            if !folders.contains(&recent.path) {
                folders.push(recent.path.clone());
            }
        }
        self.pulls
            .update(cx, |pulls, cx| pulls.set_folders(folders, cx));
    }

    /// Whether the tab with this selection is on screen, and nothing is in its place.
    pub fn shows(&self, selection: &Entity<Selection>, cx: &App) -> bool {
        !self.has_page() && self.active().read(cx).selection == *selection
    }

    /// Whether a page of the window is in the tab's place.
    pub fn has_page(&self) -> bool {
        self.settings.is_some() || self.dashboard.is_some()
    }

    pub fn dashboard_open(&self) -> bool {
        self.dashboard.is_some() && self.settings.is_none()
    }

    /// Shows the pull requests of every repository, in the place of the tab.
    pub fn open_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        if self.dashboard.is_none() {
            let (pulls, tabs) = (self.pulls.clone(), cx.weak_entity());
            self.dashboard = Some(cx.new(|cx| Dashboard::new(pulls, tabs, window, cx)));
        }
        if let Some(dashboard) = &self.dashboard {
            window.focus(&dashboard.focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub fn close_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dashboard.take().is_some() {
            self.active()
                .clone()
                .update(cx, |workspace, cx| workspace.focus(window, cx));
            cx.notify();
        }
    }

    /// Opens the review of a pull request, in the tab of its clone.
    pub fn open_pull(&mut self, pull: PullId, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.pulls.read(cx).place_of(&pull.repository).cloned();
        let Some(place) = place else {
            return;
        };
        self.open(place.folder, window, cx);
        self.dashboard = None;
        let workspace = self.active().clone();
        workspace.update(cx, |workspace, cx| {
            workspace.operations.show_pull(pull, cx);
            workspace.focus(window, cx);
        });
        cx.notify();
    }

    /// Opens the page that makes a pull request of `branch`, in the tab of the clone in `folder`.
    pub fn open_new_pull(
        &mut self,
        folder: PathBuf,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(folder, window, cx);
        self.dashboard = None;
        let workspace = self.active().clone();
        workspace.update(cx, |workspace, cx| {
            workspace.operations.new_pull(branch, cx);
            workspace.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            match &self.dashboard {
                Some(dashboard) => window.focus(&dashboard.focus_handle(cx), cx),
                None => self
                    .active()
                    .clone()
                    .update(cx, |workspace, cx| workspace.focus(window, cx)),
            }
            cx.notify();
        }
    }

    /// Takes the focus when what had it is gone, such as the button of a dialog, or the menu a
    /// dialog was opened from. Without it no shortcut would do anything until the next click.
    fn catch_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let held = window
            .focused(cx)
            .is_some_and(|focus| focus.is_rendered(window));
        if held || window.has_active_dialog(cx) {
            return;
        }
        match self.settings.clone() {
            Some(settings) => settings.update(cx, |settings, cx| settings.focus(window, cx)),
            None => match &self.dashboard {
                Some(dashboard) => window.focus(&dashboard.focus_handle(cx), cx),
                None => self
                    .active()
                    .clone()
                    .update(cx, |workspace, cx| workspace.focus(window, cx)),
            },
        }
    }

    pub fn settings_open(&self) -> bool {
        self.settings.is_some()
    }

    /// Runs a command as if its keys had been pressed in the tab on screen.
    pub fn run(
        &mut self,
        action: Box<dyn gpui::Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_none() && self.dashboard.is_none() {
            self.active()
                .clone()
                .update(cx, |workspace, cx| workspace.focus(window, cx));
        }
        window.dispatch_action(action, cx);
    }

    fn strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let names: Vec<SharedString> = self
            .tabs
            .iter()
            .map(|tab| match (&tab.root, &tab.workspace) {
                (Some(root), _) => repo_name(root),
                (None, Some(workspace)) => workspace.read(cx).name(),
                (None, None) => "New tab".into(),
            })
            .collect();
        // A step under the panels: the active tab comes up to them.
        let recess = if palette.dark {
            palette.background
        } else {
            palette.panel.blend(palette.border.opacity(0.45))
        };
        let mut strip = div()
            .debug_selector(|| "tabs".to_owned())
            .relative()
            .flex()
            .flex_none()
            .h(px(30.))
            .px_2()
            .pt(px(4.))
            .bg(recess)
            .child(self.highlight.paint(self.tabs[self.active].id));
        for (ix, tab) in self.tabs.iter().enumerate() {
            let active = ix == self.active;
            let name = names[ix].clone();
            // Two clones of one repository are told apart by where they are.
            let twin = names.iter().filter(|other| **other == name).count() > 1;
            let beside = tab.root.as_deref().filter(|_| twin).map(parent_shown);
            let busy = tab
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.read(cx).jobs.read(cx).running(|_| true));
            let group = SharedString::from(format!("tab-{ix}"));
            let close = Button::new(("close-tab", tab.id.0))
                .debug_selector(|| format!("tab:close:{name}"))
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .tab_stop(false)
                .tooltip_with_action("Close tab", &actions::CloseTab, None)
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close(ix, window, cx);
                }));
            // The close button's place is always there, so that nothing moves when it shows. A
            // Job of the tab turns in it meanwhile.
            let end = div()
                .relative()
                .flex_none()
                .children(busy.then(|| {
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(signs::running(px(12.), palette.accent))
                        .group_hover(group.clone(), |style| style.opacity(0.))
                }))
                .child(
                    div()
                        .when(!active || busy, |this| {
                            this.opacity(0.)
                                .group_hover(group.clone(), |style| style.opacity(1.))
                        })
                        .child(close),
                );
            strip = strip.child(
                div()
                    .id(("tab", tab.id.0))
                    .debug_selector(|| format!("tab:{name}"))
                    .group(group.clone())
                    .relative()
                    .flex()
                    .flex_initial()
                    // Room for the close button clear of a short name, or a click on the name closes it.
                    .min_w(px(120.))
                    .max_w(px(240.))
                    .items_center()
                    .gap_1()
                    .pl_3()
                    .pr(px(5.))
                    .cursor_pointer()
                    .map(|this| {
                        if active {
                            return this
                                .text_color(palette.text)
                                .child(self.highlight.measure());
                        }
                        this.text_color(palette.muted)
                            .hover(|style| style.text_color(palette.text))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .bottom(px(3.))
                                    .left(px(2.))
                                    .right(px(2.))
                                    .rounded(px(6.))
                                    .group_hover(group, |style| style.bg(palette.row_hover)),
                            )
                    })
                    // The active tab has edges of its own.
                    .children((!active && ix > 0 && ix - 1 != self.active).then(|| {
                        div()
                            .absolute()
                            .left_0()
                            .top(px(6.))
                            .w(px(1.))
                            .h(px(12.))
                            .bg(palette.border)
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| this.show(ix, window, cx)))
                    .on_aux_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                            if event.is_middle_click() {
                                this.close(ix, window, cx);
                            }
                        }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(beside.is_none(), |this| this.flex_1())
                            .child(name.clone()),
                    )
                    .children(beside.map(|beside| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.muted)
                            .text_size(px(11.))
                            .child(beside)
                    }))
                    .child(end),
            );
        }
        strip
            .child(
                div().flex().items_center().px_1().pb(px(3.)).child(
                    Button::new("new-tab")
                        .debug_selector(|| "tab:new".to_owned())
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .tooltip_with_action("New tab", &actions::NewTab, None)
                        .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx))),
                ),
            )
            .into_any_element()
    }

    /// Keeps the window's title, which the OS shows in the taskbar and the window switcher.
    fn set_title(&mut self, window: &mut Window, cx: &App) {
        let workspace = self.active().read(cx);
        let title: SharedString = match workspace.path() {
            Some(path) => format!("{} - Cairn", repo_name(path)).into(),
            None => "Cairn".into(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
    }

    #[cfg(test)]
    pub fn title(&self) -> &SharedString {
        &self.title
    }
}

/// Drops a closed tab's workspace. Dropping the last handle on its Repo service waits for the
/// Read Jobs still running, so that happens on a thread of its own, once every view that holds
/// one is gone.
fn let_go(workspace: Entity<Workspace>, cx: &App) {
    let service = workspace.read(cx).service.clone();
    let _ = std::thread::Builder::new()
        .name("close-tab".into())
        .spawn(move || {
            while Arc::strong_count(&service) > 1 {
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(service);
        });
}

impl Render for Tabs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.set_title(window, cx);
        let palette = cx.palette().clone();
        let title_bar = toolbar::render(self, window, cx);
        let strip = (self.tabs.len() > 1).then(|| self.strip(cx));
        let content: AnyElement = match &self.settings {
            Some(settings) => settings.clone().into_any_element(),
            None => match &self.dashboard {
                Some(dashboard) => dashboard.clone().into_any_element(),
                None => self.active().clone().into_any_element(),
            },
        };
        div()
            .key_context("Window")
            .on_action(
                cx.listener(|this, _: &actions::OpenRepository, window, cx| {
                    this.choose_repo(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &actions::CloneRepository, window, cx| {
                    this.clone_repo(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::NewRepository, window, cx| {
                this.create_repo(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::SwitchRepository, window, cx| {
                    this.open_palette(Scope::Repositories, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::RecentActions, window, cx| {
                this.open_recent_actions(window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::NewTab, window, cx| {
                this.new_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::CloseTab, window, cx| {
                if this.settings_open() {
                    this.close_settings(window, cx);
                } else if this.dashboard_open() {
                    this.close_dashboard(window, cx);
                } else {
                    this.close(this.active, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::NextTab, window, cx| {
                this.step(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::PreviousTab, window, cx| {
                this.step(false, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &actions::CommandPalette, window, cx| {
                    this.open_palette(Scope::Everything, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &actions::OpenSettings, window, cx| {
                this.open_settings(Page::General, window, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::PullRequests, window, cx| {
                if this.dashboard_open() {
                    this.close_dashboard(window, cx);
                } else {
                    this.open_dashboard(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::ShowShortcuts, window, cx| {
                this.open_settings(Page::Keyboard, window, cx);
            }))
            .on_action(cx.listener(|_, _: &actions::ToggleDiffLayout, _, cx| {
                Settings::update(cx, |settings| {
                    settings.diff_layout = match settings.diff_layout {
                        DiffLayout::Unified => DiffLayout::SideBySide,
                        DiffLayout::SideBySide => DiffLayout::Unified,
                    };
                });
            }))
            .on_action(cx.listener(|_, _: &actions::ToggleWhitespace, _, cx| {
                Settings::update(cx, |settings| {
                    settings.ignore_whitespace = !settings.ignore_whitespace;
                });
            }))
            .on_action(cx.listener(|this, _: &actions::Quit, window, cx| {
                this.quit
                    .update(cx, |quit, cx| quit.close_requested(window, cx));
            }))
            // Escape, in the settings: a workspace handles its own.
            .on_action(cx.listener(|this, _: &actions::CloseFile, window, cx| {
                if this.settings_open() {
                    this.close_settings(window, cx);
                } else {
                    this.close_dashboard(window, cx);
                }
            }))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                for path in dropped.paths() {
                    this.open(path.clone(), window, cx);
                }
            }))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_2().border_color(palette.accent)
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .text_color(palette.text)
            .font_family(cx.theme().font_family.clone())
            .text_size(px(Settings::get(cx).font_size))
            .on_mouse_up(MouseButton::Navigate(gpui::NavigationDirection::Back), {
                let tabs = cx.weak_entity();
                move |_, window, cx| {
                    let _ = tabs.update(cx, |this, cx| {
                        this.run(Box::new(actions::CloseFile), window, cx);
                    });
                }
            })
            .child(title_bar)
            .children(strip)
            .child(self.quit.clone())
            .child(div().flex_1().min_h_0().child(content))
    }
}
