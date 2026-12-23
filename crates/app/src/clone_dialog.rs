//! Cloning: where from, where to, and git's progress while it runs. The repository opens once it
//! is there. Closing the dialog leaves the Job running, and the status bar shows it.

use std::path::PathBuf;
use std::sync::Arc;

use cairn_repo::{Intent, JobKind, JobSnapshot, JobState, RepoService};
use gpui::{
    App, AppContext, Context, Entity, Focusable, IntoElement, ParentElement, PathPromptOptions,
    Render, SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::label::Label;
use gpui_component::spinner::Spinner;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt};

use crate::jobs::JobsView;
use crate::theme::ActivePalette;

pub struct CloneDialog {
    service: Arc<RepoService>,
    jobs: Entity<JobsView>,
    url: Entity<InputState>,
    folder: Entity<InputState>,
    name: Entity<InputState>,
    /// The name is the user's own, so a change of the URL leaves it alone.
    named: bool,
    /// What the clone asked for, once it was.
    asked: Option<(String, PathBuf)>,
    _subscriptions: Vec<Subscription>,
}

/// Asks what to clone. `beside` is the folder to suggest: where the user keeps another one.
pub fn open(
    service: Arc<RepoService>,
    jobs: Entity<JobsView>,
    beside: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| CloneDialog::new(service, jobs, beside, window, cx));
    let first = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            let url = form.read(cx).url.clone();
            url.focus_handle(cx).focus(window, cx);
        }
        dialog
            .title("Clone repository")
            .w(px(520.))
            .child(form.clone())
    });
}

/// The folder git itself would make for `url`: its last part, without `.git`.
fn name_for(url: &str) -> &str {
    let url = url.trim().trim_end_matches(['/', '\\']);
    let url = url.strip_suffix(".git").unwrap_or(url);
    let url = url.trim_end_matches(['/', '\\']);
    url.rsplit(['/', '\\', ':']).next().unwrap_or(url)
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

impl CloneDialog {
    fn new(
        service: Arc<RepoService>,
        jobs: Entity<JobsView>,
        beside: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let folder = beside.or_else(home).unwrap_or_default();
        let folder = folder.display().to_string();
        let url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/owner/repository.git")
        });
        let folder = cx.new(|cx| InputState::new(window, cx).default_value(folder));
        let name = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&url, window, |this, url, event, window, cx| match event {
                InputEvent::Change => {
                    if !this.named {
                        let name = name_for(&url.read(cx).value()).to_owned();
                        this.name
                            .update(cx, |input, cx| input.set_value(name, window, cx));
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            }),
            cx.subscribe(&folder, |this, _, event, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            }),
            cx.subscribe(&name, |this, name, event, cx| match event {
                InputEvent::Change => {
                    this.named = !name.read(cx).value().is_empty();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.start(cx),
                _ => {}
            }),
            cx.observe_in(&jobs, window, |this, jobs, window, cx| {
                let Some(job) = this.job(cx) else {
                    return;
                };
                match &job.state {
                    JobState::Done(Ok(())) => {
                        this.asked = None;
                        window.close_dialog(cx);
                    }
                    // Said here, so the panel under the dialog needn't.
                    JobState::Done(Err(_)) => {
                        let shown = jobs.read(cx).failure().is_some_and(|f| f.id == job.id);
                        if shown {
                            jobs.update(cx, |jobs, cx| jobs.dismiss_failure(cx));
                        }
                    }
                    _ => {}
                }
                cx.notify();
            }),
        ];
        Self {
            service,
            jobs,
            url,
            folder,
            name,
            named: false,
            asked: None,
            _subscriptions: subscriptions,
        }
    }

    /// The clone this dialog asked for, once it has a Job: the newest like it, since the user can
    /// try again.
    fn job(&self, cx: &App) -> Option<Arc<JobSnapshot>> {
        let (url, into) = self.asked.as_ref()?;
        let kind = JobKind::Clone {
            url: url.clone(),
            into: into.clone(),
        };
        let jobs = self.jobs.read(cx);
        jobs.seen().filter(|job| job.kind == kind).last().cloned()
    }

    /// The URL and the new folder, if both are filled in.
    fn wanted(&self, cx: &App) -> Option<(String, PathBuf)> {
        let text = |input: &Entity<InputState>| input.read(cx).value().trim().to_owned();
        let (url, folder, name) = (text(&self.url), text(&self.folder), text(&self.name));
        let into = PathBuf::from(&folder).join(&name);
        let complete = !url.is_empty() && !name.is_empty() && into.is_absolute();
        complete.then_some((url, into))
    }

    fn busy(&self, cx: &App) -> bool {
        self.asked.is_some()
            && self
                .job(cx)
                .is_none_or(|job| matches!(job.state, JobState::Queued | JobState::Running))
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        if let Some((url, into)) = self.wanted(cx) {
            self.service.send(Intent::Clone {
                url: url.clone(),
                into: into.clone(),
            });
            self.asked = Some((url, into));
            cx.notify();
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Clone into this folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.folder.update(cx, |input, cx| {
                        input.set_value(path.display().to_string(), window, cx);
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for CloneDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let busy = self.busy(cx);
        let job = self.job(cx);
        let field = |label: &'static str, input: gpui::AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(palette.muted).child(label))
                .child(input)
        };
        let target = self.wanted(cx).map(|(_, into)| into);
        let status = match job.as_ref().map(|job| &job.state) {
            Some(JobState::Done(Err(error))) => Some(
                div()
                    .id("clone-error")
                    .debug_selector(|| "clone:failed".to_owned())
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .text_color(palette.danger)
                    .child(
                        Label::new(SharedString::from(error.trim_end().to_owned()))
                            .selectable(true),
                    )
                    .into_any_element(),
            ),
            Some(JobState::Stopped) => Some(
                div()
                    .text_color(palette.muted)
                    .child("Stopped.")
                    .into_any_element(),
            ),
            _ if busy => {
                let line = job.as_ref().and_then(|job| job.progress.clone());
                Some(
                    div()
                        .debug_selector(|| "clone:progress".to_owned())
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Spinner::new().small().color(palette.accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(palette.muted)
                                .child(line.unwrap_or_else(|| "Starting…".to_owned())),
                        )
                        .into_any_element(),
                )
            }
            _ => target.map(|into| {
                div()
                    .truncate()
                    .text_color(palette.muted)
                    .child(format!("Creates {}", into.display()))
                    .into_any_element()
            }),
        };
        div()
            .debug_selector(|| "clone-dialog".to_owned())
            .text_sm()
            .flex()
            .flex_col()
            .gap_3()
            .child(field(
                "Repository URL",
                Input::new(&self.url)
                    .small()
                    .disabled(busy)
                    .into_any_element(),
            ))
            .child(field(
                "Folder",
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.folder).small().disabled(busy)),
                    )
                    .child(
                        Button::new("browse")
                            .small()
                            .label("Browse…")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    )
                    .into_any_element(),
            ))
            .child(field(
                "Name of the new folder",
                Input::new(&self.name)
                    .small()
                    .disabled(busy)
                    .into_any_element(),
            ))
            .child(div().min_h(px(20.)).children(status))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .children(busy.then(|| {
                        let id = job.as_ref().map(|job| job.id);
                        Button::new("stop-clone")
                            .debug_selector(|| "clone:stop".to_owned())
                            .small()
                            .label("Stop")
                            .disabled(id.is_none())
                            .on_click(cx.listener(move |this, _, _, _| {
                                if let Some(id) = id {
                                    this.service.send(Intent::Stop(id));
                                }
                            }))
                    }))
                    .children((!busy).then(|| {
                        Button::new("cancel-clone")
                            .small()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx))
                    }))
                    .child(
                        Button::new("start-clone")
                            .debug_selector(|| "clone:start".to_owned())
                            .small()
                            .primary()
                            .label("Clone")
                            .loading(busy)
                            .disabled(self.wanted(cx).is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                    ),
            )
    }
}

#[cfg(test)]
#[test]
fn the_folder_is_named_as_git_would_name_it() {
    for (url, name) in [
        ("https://github.com/owner/repo.git", "repo"),
        ("https://github.com/owner/repo/", "repo"),
        ("git@github.com:owner/repo.git", "repo"),
        ("host:repo", "repo"),
        ("https://dev.azure.com/org/Some%20Project/_git/repo", "repo"),
        (r"C:\work\repo", "repo"),
        ("/srv/git/repo.git/", "repo"),
        ("", ""),
    ] {
        assert_eq!(name_for(url), name, "{url}");
    }
}
