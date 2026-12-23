//! The window: the toolbar, the sidebar, the graph or an open file's diff in the middle, and the
//! panel of the working tree or the selected commit on the right.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use cairn_repo::{Intent, RepoService};
use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, ParentElement,
    PathPromptOptions, Render, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::{h_resizable, resizable_panel};

use crate::actions;
use crate::bridge::{self, Bridge};
use crate::commit_panel::CommitPanel;
use crate::details_panel::DetailsPanel;
use crate::diff_view::DiffView;
use crate::fetch;
use crate::graph_view::GraphView;
use crate::jobs::{JobsView, StashAndSwitch, StopJob};
use crate::operations::Operations;
use crate::quit::QuitView;
use crate::recent::{OpenRecent, Place, RecentRepos, RecentView};
use crate::refs_view::{RefsView, ShowCounts, SwitchTo, SwitchToRemote};
use crate::repo_model::RepoModel;
use crate::selection::{Selected, Selection};
use crate::settings::Settings;
use crate::theme::ActivePalette;

pub struct Workspace {
    pub service: Arc<RepoService>,
    pub operations: Operations,
    pub repo: Entity<RepoModel>,
    pub selection: Entity<Selection>,
    pub refs: Entity<RefsView>,
    pub graph: Entity<GraphView>,
    pub commit_panel: Entity<CommitPanel>,
    pub details: Entity<DetailsPanel>,
    pub diff: Entity<DiffView>,
    pub quit: Entity<QuitView>,
    pub jobs: Entity<JobsView>,
    pub recent: Entity<RecentView>,
    /// An Open has been sent. Until then, the window shows the empty state.
    opened: bool,
    /// Holds focus when nothing inside the window does, so that the window's shortcuts
    /// still reach it: with nothing focused, GPUI dispatches keys to no element.
    focus: gpui::FocusHandle,
    _bridge: Entity<Bridge>,
    _subscriptions: Vec<Subscription>,
    #[cfg(debug_assertions)]
    frame_clock: Option<Rc<crate::frame_overlay::FrameClock>>,
    #[cfg(feature = "measure")]
    pub probe: Option<crate::measure::Probe>,
}

impl Workspace {
    pub fn new(
        path: Option<PathBuf>,
        recent: RecentRepos,
        exit: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A bounded channel of one: wakes that arrive before the bridge runs coalesce.
        let (wake, woken) = async_channel::bounded(1);
        let service = Arc::new(RepoService::start(move || {
            let _ = wake.try_send(());
        }));
        let repo = cx.new(|_| RepoModel::default());
        let operations = Operations::new(service.clone(), repo.clone());
        let selection = cx.new(|_| Selection::new(service.clone()));
        let refs = cx.new(|cx| RefsView::new(operations.clone(), selection.clone(), window, cx));
        let graph = cx.new(|cx| GraphView::new(operations.clone(), selection.clone(), window, cx));
        let commit_panel =
            cx.new(|cx| CommitPanel::new(operations.clone(), selection.clone(), window, cx));
        let details = cx.new(|cx| DetailsPanel::new(operations.clone(), selection.clone(), cx));
        let diff = cx.new(|cx| DiffView::new(operations.clone(), selection.clone(), window, cx));
        let quit = cx.new(|_| QuitView::new(service.clone(), exit));
        let jobs = cx.new(|_| JobsView::default());
        let recent = cx.new(|_| RecentView::new(recent, path.clone()));
        let subscriptions = vec![
            cx.subscribe(&recent, |workspace, _, OpenRecent(path), cx| {
                workspace.open(path.clone(), cx);
            }),
            cx.subscribe(&refs, |workspace, _, SwitchTo(branch), _| {
                workspace.service.send(Intent::Switch(branch.clone()));
            }),
            cx.subscribe(&refs, |workspace, _, SwitchToRemote(remote), _| {
                workspace
                    .service
                    .send(Intent::SwitchToRemote(remote.clone()));
            }),
            cx.subscribe(&refs, |workspace, _, ShowCounts(branches), _| {
                workspace.service.send(Intent::ShowCounts(branches.clone()));
            }),
            cx.subscribe(&jobs, |workspace, _, StashAndSwitch(intent), _| {
                workspace.service.send(intent.clone());
            }),
            cx.subscribe(&jobs, |workspace, _, StopJob(id), _| {
                workspace.service.send(Intent::Stop(*id));
            }),
            cx.observe_in(&selection, window, |workspace, _, window, cx| {
                workspace.settle_focus(window, cx);
                cx.notify();
            }),
            cx.observe_in(&graph, window, |workspace, _, window, cx| {
                workspace.settle_focus(window, cx);
            }),
            // Coming back to the window is when the user looks again, often after fixing in a
            // terminal what a read failed on (ADR 0009). The service ignores it with nothing
            // open.
            cx.observe_window_activation(window, |workspace, window, _| {
                if window.is_window_active() {
                    workspace.service.send(Intent::Recheck);
                }
            }),
        ];
        // The window stays open until the Repo service says it has quit, and the bridge then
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
        let bridge = cx.new(|cx| {
            Bridge::new(
                service.clone(),
                woken,
                bridge::Views {
                    operations: operations.clone(),
                    refs: refs.clone(),
                    status: commit_panel.clone(),
                    quit: quit.clone(),
                    jobs: jobs.clone(),
                    recent: recent.clone(),
                    repo: repo.clone(),
                    graph: graph.clone(),
                    details: details.clone(),
                    diff: diff.clone(),
                },
                window,
                cx,
            )
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        service.send(Intent::ShowGraph(Settings::get(cx).graph.clone()));
        let opened = path.is_some();
        if let Some(path) = path {
            service.send(Intent::Open(path));
        }
        #[cfg(feature = "measure")]
        crate::measure::mark(cairn_budget::probe::Mark::Service);
        Self {
            service,
            operations,
            repo,
            selection,
            refs,
            graph,
            commit_panel,
            details,
            diff,
            quit,
            jobs,
            recent,
            opened,
            focus,
            _bridge: bridge,
            _subscriptions: subscriptions,
            #[cfg(debug_assertions)]
            frame_clock: crate::frame_overlay::FrameClock::enabled().then(Default::default),
            #[cfg(feature = "measure")]
            probe: None,
        }
    }

    fn choose_repo(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |workspace, cx| workspace.open(path, cx));
            }
        })
        .detach();
    }

    /// Fetches every remote, while a repository is open and no fetch is queued or running.
    fn fetch(&mut self, cx: &mut Context<Self>) {
        if !self.opened || self.jobs.read(cx).fetching() {
            return;
        }
        self.jobs.update(cx, |jobs, _| jobs.record_fetch_sent());
        self.service.send(Intent::Fetch);
    }

    /// Opens the repository at `path`. It joins the recent list only once it has opened.
    pub fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.opened = true;
        self.recent
            .update(cx, |recent, _| recent.opening(path.clone()));
        self.refs.update(cx, |refs, _| refs.opening());
        self.repo.update(cx, |repo, cx| repo.opening(cx));
        self.selection
            .update(cx, |selection, cx| selection.opening(cx));
        self.graph.update(cx, |graph, cx| graph.opening(cx));
        self.service.send(Intent::Open(path));
        cx.notify();
    }

    /// Gives the keyboard to the graph when nothing else has it, and takes it back while an open
    /// diff is in the graph's place: keys sent to an element that isn't drawn reach nothing.
    fn settle_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = self.graph.focus_handle(cx);
        let shows_graph = self.opened && self.selection.read(cx).file().is_none();
        if shows_graph && self.focus.is_focused(window) {
            window.focus(&graph, cx);
        } else if !shows_graph && graph.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// Runs a command of the graph, which an open diff gives its place back to first.
    fn in_graph(
        &mut self,
        cx: &mut Context<Self>,
        command: impl FnOnce(&mut GraphView, &mut Context<GraphView>),
    ) {
        self.selection
            .update(cx, |selection, cx| selection.close_file(cx));
        self.graph.update(cx, command);
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(
                div()
                    .id("open")
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(palette.button)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| this.choose_repo(cx)))
                    .child("Open repository…"),
            )
            .child(
                div()
                    .id("open-recent")
                    .debug_selector(|| "open-recent".to_owned())
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(palette.button)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.recent.update(cx, |recent, cx| recent.toggle_menu(cx))
                    }))
                    .child(if self.recent.read(cx).menu_open() {
                        "Open Recent ▴"
                    } else {
                        "Open Recent ▾"
                    }),
            )
            .child(fetch::button(
                self.opened,
                cx.listener(|this, _, _, cx| this.fetch(cx)),
            ))
            .into_any_element()
    }

    /// The panels of an open repository.
    fn panels(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = Settings::get(cx);
        let (sidebar, details) = (settings.sidebar_width, settings.details_width);
        let selection = self.selection.read(cx);
        let middle: AnyElement = if selection.file().is_some() {
            self.diff.clone().into_any_element()
        } else {
            self.graph.clone().into_any_element()
        };
        let right: AnyElement = match selection.selected() {
            Selected::WorkingTree => self.commit_panel.clone().into_any_element(),
            Selected::Commit(_) => self.details.clone().into_any_element(),
        };
        div()
            .flex_1()
            .min_h_0()
            .child(
                h_resizable("panels")
                    .child(
                        resizable_panel()
                            .size(px(sidebar))
                            .size_range(px(160.)..px(600.))
                            .child(self.refs.clone()),
                    )
                    .child(resizable_panel().child(middle))
                    .child(
                        resizable_panel()
                            .size(px(details))
                            .size_range(px(240.)..px(800.))
                            .child(right),
                    ),
            )
            .into_any_element()
    }

    /// Nothing open yet, so the recent repositories are the way in.
    fn empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.recent.update(cx, |recent, cx| {
            recent.list(Place::Empty, cx).into_any_element()
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_color(cx.palette().muted).child(
                "No repository open. Pass a path on the command line, use Open, or choose a recent one.",
            ))
            .child(list)
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        if let Some(clock) = &self.frame_clock {
            clock.begin();
        }
        let header = self.header(cx);
        let content = if self.opened {
            self.panels(cx)
        } else {
            self.empty(cx)
        };
        let palette = cx.palette().clone();
        #[allow(unused_mut)]
        let mut root = div()
            .key_context("Cairn")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &actions::Fetch, _, cx| this.fetch(cx)))
            .on_action(cx.listener(|this, _: &actions::OpenRepository, _, cx| {
                this.choose_repo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::FindCommit, window, cx| {
                this.in_graph(cx, |graph, cx| graph.find_commit(window, cx));
            }))
            .on_action(cx.listener(|this, _: &actions::GoToHead, window, cx| {
                this.in_graph(cx, |graph, cx| graph.go_to_head(window, cx));
            }))
            .on_action(
                cx.listener(|this, _: &actions::ShowWorkingTree, window, cx| {
                    this.in_graph(cx, |graph, cx| graph.show_working_tree(window, cx));
                }),
            )
            .on_action(cx.listener(|this, _: &actions::SelectNext, _, cx| {
                this.in_graph(cx, |graph, cx| graph.move_selection(1, cx));
            }))
            .on_action(cx.listener(|this, _: &actions::SelectPrevious, _, cx| {
                this.in_graph(cx, |graph, cx| graph.move_selection(-1, cx));
            }))
            .on_action(cx.listener(|this, _: &actions::CloseFile, _, cx| {
                this.selection
                    .update(cx, |selection, cx| selection.close_file(cx));
            }))
            .on_action(cx.listener(|this, _: &actions::Commit, _, cx| {
                // The message it would commit has to be in view.
                if *this.selection.read(cx).selected() == Selected::WorkingTree {
                    this.commit_panel.update(cx, |panel, cx| panel.commit(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &actions::StageAll, _, cx| {
                this.commit_panel
                    .update(cx, |panel, cx| panel.stage_all(cx));
            }))
            .on_action(cx.listener(|this, _: &actions::UnstageAll, _, cx| {
                this.commit_panel
                    .update(cx, |panel, cx| panel.unstage_all(cx));
            }))
            .on_action(
                cx.listener(|this, _: &actions::FocusCommitMessage, window, cx| {
                    this.selection.update(cx, |selection, cx| {
                        selection.select(Selected::WorkingTree, cx)
                    });
                    this.commit_panel
                        .update(cx, |panel, cx| panel.focus_message(window, cx));
                }),
            )
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(palette.background)
            .text_color(palette.text)
            .text_size(px(13.))
            .child(header)
            .child(self.recent.clone())
            .child(self.quit.clone())
            .child(self.jobs.clone())
            .child(content);
        #[cfg(debug_assertions)]
        if let Some(clock) = &self.frame_clock {
            root = root.child(clock.overlay()).child(clock.end_marker());
        }
        #[cfg(feature = "measure")]
        if let Some(probe) = &self.probe {
            // Last, so that it paints after everything the frame shows.
            root = probe.attach(
                root,
                self.refs.clone(),
                self.commit_panel.clone(),
                _window,
                cx,
            );
        }
        root
    }
}
