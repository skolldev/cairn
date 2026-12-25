//! The git log: every Job of this session, newest first, with what git wrote. Not to be mistaken
//! for the repository's history. It is how a user checks what Cairn ran.

use std::time::{Duration, UNIX_EPOCH};

use cairn_repo::{JobId, JobSnapshot, JobState};
use gpui::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Svg, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::clipboard::Clipboard;
use gpui_component::label::Label;
use gpui_component::scroll::ScrollableElement;
use gpui_component::{ActiveTheme, Sizable};
use jiff::{Timestamp, tz::TimeZone};

use super::{JobsView, Seen, readable, signs, title};
use crate::actions::ToggleGitLog;
use crate::icons::IconName;
use crate::theme;
use crate::theme::{ActivePalette, Palette};

const ROW_HEIGHT: f32 = 22.;

pub struct LogPanel {
    jobs: Entity<JobsView>,
    /// The Job whose output is shown. The newest, until the user picks one.
    selected: Option<JobId>,
}

impl LogPanel {
    pub fn new(jobs: Entity<JobsView>, cx: &mut Context<Self>) -> Self {
        cx.observe(&jobs, |_, _, cx| cx.notify()).detach();
        Self {
            jobs,
            selected: None,
        }
    }

    fn row(&self, seen: &Seen, selected: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let id = seen.job.id;
        let beside = || div().flex_none().text_color(palette.muted);
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .size_full()
            .px_2()
            .rounded(px(6.))
            .map(|row| {
                if selected {
                    row.bg(palette.row_selected)
                } else {
                    row.group_hover("log-row", |style| style.bg(palette.row_hover))
                }
            })
            .child(state_icon(&seen.job, palette))
            .child(beside().child(clock(seen)))
            .child(
                git_text(cx)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title(&seen.job.kind)),
            )
            .children(seen.job.automatic.then(|| beside().child("automatic")))
            .children(seen.took.map(|took| beside().child(duration(took))));
        // The whole row takes the click, and its highlight stays clear of the panel's edges.
        div()
            .id(("job", id.get()))
            .debug_selector(|| format!("log:{}", title(&seen.job.kind)))
            .group("log-row")
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_1()
            .cursor_pointer()
            // So that the times line up from row to row.
            .font_features(theme::figures())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id);
                cx.notify();
            }))
            .child(row)
    }
}

fn state_icon(job: &JobSnapshot, palette: &Palette) -> Svg {
    let (name, color) = match &job.state {
        JobState::Queued => (IconName::Clock, palette.muted),
        JobState::Running => return signs::running(px(13.), palette.accent),
        JobState::Done(Ok(())) => (IconName::Check, palette.success),
        JobState::Done(Err(_)) if job.stopped_in_conflicts() => {
            (IconName::TriangleAlert, palette.conflicted)
        }
        JobState::Done(Err(_)) => (IconName::CircleAlert, palette.danger),
        JobState::Stopped => (IconName::CircleStop, palette.muted),
    };
    signs::picture(name, px(13.), color)
}

/// What git reads or writes, in the font it has in a terminal.
fn git_text(cx: &App) -> gpui::Div {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(cx.theme().mono_font_size)
}

/// When the Job was asked for, by the user's clock.
fn clock(seen: &Seen) -> SharedString {
    let since = seen.asked.duration_since(UNIX_EPOCH).unwrap_or_default();
    Timestamp::from_second(since.as_secs() as i64)
        .map(|time| {
            time.to_zoned(TimeZone::system())
                .strftime("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
        .into()
}

fn duration(took: Duration) -> String {
    let seconds = took.as_secs();
    match seconds {
        0 => format!("{} ms", took.as_millis()),
        1..60 => format!("{:.1} s", took.as_secs_f32()),
        _ => format!("{} min {} s", seconds / 60, seconds % 60),
    }
}

impl Render for LogPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let jobs = self.jobs.clone();
        let jobs = jobs.read(cx);
        let count = jobs.jobs.len();
        let shown = self
            .selected
            .and_then(|id| jobs.jobs.get(&id))
            .or_else(|| jobs.history().next());
        let (shown_id, words, status) = match shown {
            None => (None, SharedString::default(), SharedString::default()),
            Some(seen) => {
                let words = match &seen.job.state {
                    JobState::Done(Err(error)) if !error.trim().is_empty() => error,
                    _ => &seen.job.output,
                };
                let status = match &seen.job.state {
                    JobState::Queued => "waiting for the Job before it",
                    JobState::Running => "running",
                    JobState::Done(Ok(())) => "done",
                    JobState::Done(Err(_)) if seen.job.stopped_in_conflicts() => {
                        "stopped, because files are in conflict"
                    }
                    JobState::Done(Err(_)) => "failed",
                    JobState::Stopped => "stopped",
                };
                (
                    Some(seen.job.id),
                    SharedString::from(readable(words)),
                    SharedString::from(status),
                )
            }
        };
        let shown_links = shown
            .map(|seen| super::failure::links_shown(&seen.job))
            .unwrap_or_default();
        let undos = shown_id.map_or_else(Vec::new, |id| jobs.undos_of(id, cx));
        let undo = undos.first().map(|undo| undo.what.clone()).map(|what| {
            Button::new("undo-job")
                .debug_selector(|| "log:undo".to_owned())
                .xsmall()
                .label(what)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let undos = undos.clone();
                    this.jobs.update(cx, |jobs, cx| jobs.take_undo(undos, cx));
                }))
        });
        let shown_state = shown.map(|seen| state_icon(&seen.job, &palette));
        let shown_title = shown.map(|seen| title(&seen.job.kind)).unwrap_or_default();
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(28.))
            .pl_3()
            .pr_1()
            .border_b_1()
            .border_color(palette.border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Git log"))
            .child(
                div()
                    .flex_1()
                    .text_color(palette.muted)
                    .child("What Cairn ran since it started"),
            )
            .child(
                Button::new("close-log")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .tooltip_with_action("Close", &ToggleGitLog, None)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.jobs.update(cx, |jobs, cx| jobs.toggle_log(cx));
                    })),
            );
        let panel = div()
            .debug_selector(|| "git-log".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .border_t_1()
            .border_color(palette.border)
            .child(head);
        if count == 0 {
            return panel.child(
                div().p_3().text_color(palette.muted).child(
                    "Nothing yet. Fetches, commits and every other git command show up here.",
                ),
            );
        }
        let list = uniform_list(
            "jobs",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let jobs = this.jobs.clone();
                let jobs = jobs.read(cx);
                jobs.history()
                    .skip(range.start)
                    .take(range.len())
                    .map(|seen| {
                        this.row(seen, Some(seen.job.id) == shown_id, cx)
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        let output = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .pl_3()
                    .pr_1()
                    .children(shown_state)
                    .child(
                        git_text(cx)
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(shown_title),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(palette.muted)
                            .child(status),
                    )
                    .children(undo)
                    .child(
                        Clipboard::new("copy-output")
                            .value(words.clone())
                            .tooltip("Copy output"),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    div().size_full().overflow_y_scrollbar().child(
                        git_text(cx)
                            .px_3()
                            .pb_2()
                            .line_height(gpui::relative(1.45))
                            .children(shown_links)
                            .child(if words.is_empty() {
                                Label::new("git wrote nothing.").text_color(palette.muted)
                            } else {
                                Label::new(words).selectable(true)
                            }),
                    ),
                ),
            );
        panel.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .w(gpui::relative(0.42))
                        .flex_none()
                        .border_r_1()
                        .border_color(palette.border)
                        .py_1()
                        .child(list),
                )
                .child(output),
        )
    }
}
