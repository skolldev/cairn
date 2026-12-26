//! What a tab shows without a repository: the ways to get one, and the recent ones. And what it
//! shows when the repository asked for didn't open.

use std::path::Path;
use std::time::{Duration, Instant};

use cairn_repo::Intent;
use gpui::{
    AnyElement, App, Context, FontWeight, Global, IntoElement, ParentElement, Styled, Window,
    canvas, div, prelude::*, px, relative, rems,
};
use gpui_component::button::ButtonVariants;
use gpui_component::label::Label;
use gpui_component::{ActiveTheme, Icon};

use crate::actions::{self, Command};
use crate::icons::IconName;
use crate::motion::ease_out;
use crate::operations::answer;
use crate::recent::{Place, repo_name};
use crate::theme::ActivePalette;
use crate::workspace::{OpenFailure, Workspace};

/// Cairn's stones, the lowest first, in the 24 units across that `icons/cairn.svg` has: from the left,
/// from the top, how wide and how high.
const STONES: [(f32, f32, f32, f32); 4] = [
    (3., 17.5, 18., 5.),
    (7., 12.5, 12., 4.),
    (7., 7.5, 9., 4.),
    (9.8, 1.8, 4.4, 4.4),
];
/// How large one of those units is, in logical pixels.
const UNIT: f32 = 4.;
/// Each stone is on its way down for this long, and the next sets off before it has quite settled.
const LOWERED: Duration = Duration::from_millis(320);
const NEXT: Duration = Duration::from_millis(105);
/// How far a stone comes down, in logical pixels.
const DROP: f32 = 22.;

/// When the stones began to stack up. It is kept for the whole app, because they do it once in a
/// launch, and not again in each new tab.
struct Stacking(Instant);

impl Global for Stacking {}

/// How far above its place a stone is, and how much of it shows, `after` the first one set off.
fn stone(ix: usize, after: Duration) -> (f32, f32) {
    let own = after.saturating_sub(NEXT * ix as u32);
    let part = ease_out(own.as_secs_f32() / LOWERED.as_secs_f32());
    // Solid well before it comes to rest, because it has weight.
    (DROP * (1. - part), (part * 1.5).min(1.))
}

fn stacked(after: Duration) -> bool {
    after >= NEXT * (STONES.len() as u32 - 1) + LOWERED
}

/// Cairn's mark, whose stones are put on one another the first time it shows.
fn mark(cx: &App) -> impl IntoElement + use<> {
    let color = cx.palette().accent;
    let reduced = cx.reduce_motion();
    let since = cx.try_global::<Stacking>().map(|stacking| stacking.0);
    let after = match since {
        _ if reduced => Duration::MAX,
        Some(since) => since.elapsed(),
        None => Duration::ZERO,
    };
    div()
        .relative()
        .size(px(24. * UNIT))
        .children(STONES.iter().enumerate().map(|(ix, (x, y, w, h))| {
            let (above, shows) = stone(ix, after);
            div()
                .absolute()
                .left(px(x * UNIT))
                .top(px(y * UNIT - above))
                .w(px(w * UNIT))
                .h(px(h * UNIT))
                .rounded_full()
                .bg(color)
                .opacity(shows)
        }))
        .children((since.is_none() || !stacked(after)).then(|| {
            canvas(
                |_, _, _| {},
                move |_, (), window, cx| {
                    // From the first frame that is painted, which can be long after the launch.
                    if since.is_none() {
                        cx.set_global(Stacking(Instant::now()));
                    }
                    if !reduced {
                        window.request_animation_frame();
                    }
                },
            )
            .absolute()
        }))
}

/// Runs a window command from a tab.
fn run(
    action: impl gpui::Action,
    cx: &Context<Workspace>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |workspace: &mut Workspace, _, window, cx| {
        let tabs = workspace.host.tabs.clone();
        let action = action.boxed_clone();
        // Deferred, because the tabs look at this workspace.
        window.defer(cx, move |window, cx| {
            let _ = tabs.update(cx, |tabs, cx| tabs.run(action, window, cx));
        });
    })
}

pub fn page(workspace: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let palette = cx.palette().clone();
    let list = workspace.recent.update(cx, |recent, cx| {
        recent.list(Place::Empty, cx).into_any_element()
    });
    let remembers = !workspace.recent.read(cx).entries().is_empty();
    let way = |icon: IconName, action: Box<dyn gpui::Action>| {
        let command = Command::of(action.as_ref()).expect("a listed command");
        let title = command.title;
        let handler = {
            let tabs = workspace.host.tabs.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = tabs.update(cx, |tabs, cx| tabs.run(action.boxed_clone(), window, cx));
            }
        };
        div()
            .id(title)
            .debug_selector(move || format!("welcome:{title}"))
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(32.))
            .px(px(10.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|style| style.bg(palette.row_hover))
            .focus_visible(|style| style.bg(palette.row_selected))
            .active(|style| style.bg(palette.row_selected))
            .on_click(handler)
            .child(Icon::new(icon).size(px(15.)).text_color(palette.muted))
            .child(div().flex_1().child(title))
            .children(crate::shortcuts::keys_of(command, cx))
    };
    let heading = |text: &'static str| {
        div()
            .px(px(10.))
            .pb(px(6.))
            .text_size(rems(0.8))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.muted)
            .child(text)
    };
    sheet("welcome")
        .debug_selector(|| "welcome".to_owned())
        .child(
            column()
                .gap_6()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(mark(cx))
                        .child(
                            div()
                                .text_size(rems(1.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Cairn"),
                        ),
                )
                .child(
                    div()
                        .child(heading("Start"))
                        .child(way(IconName::FolderOpen, Box::new(actions::OpenRepository)))
                        .child(way(
                            IconName::CloudDownload,
                            Box::new(actions::CloneRepository),
                        ))
                        .child(way(IconName::FolderPlus, Box::new(actions::NewRepository)))
                        // Those of the recent repositories, so not before there are any.
                        .children(remembers.then(|| {
                            way(IconName::GitPullRequest, Box::new(actions::PullRequests))
                        }))
                        .child(
                            div()
                                .px(px(10.))
                                .pt(px(6.))
                                .text_color(palette.muted)
                                .child("Or drop a folder on this window."),
                        ),
                )
                .child(div().child(heading("Recent")).child(list)),
        )
        .into_any_element()
}

/// A page that scrolls. What is on it starts at the same part of the window's height whatever is
/// listed, so that removing a row never moves the ones above it.
fn sheet(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_none()
                .h(relative(0.13))
                .min_h(px(20.))
                .max_h(px(200.)),
        )
}

fn column() -> gpui::Div {
    div()
        .flex_none()
        .mx_auto()
        .w_full()
        .max_w(px(592.))
        .px_4()
        .pb_8()
        .flex()
        .flex_col()
}

/// The repository asked for didn't open: why, in plain words and then git's, and what to do.
pub fn failed(
    workspace: &Workspace,
    path: &Path,
    failure: OpenFailure,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let palette = cx.palette().clone();
    let (heading, words) = match failure {
        OpenFailure::Looking => (String::new(), None),
        OpenFailure::Missing => ("There is no folder here any more".to_owned(), None),
        OpenFailure::NoRepository => ("This folder isn't in a git repository".to_owned(), None),
        OpenFailure::Unreadable => (
            format!("Couldn't open {}", repo_name(path)),
            workspace.repo.read(cx).open_error().map(str::to_owned),
        ),
    };
    let page = sheet("open-failed").debug_selector(|| "open-failed".to_owned());
    if failure == OpenFailure::Looking {
        return page.into_any_element();
    }
    let create = (failure == OpenFailure::NoRepository).then(|| {
        let path = path.to_owned();
        answer("create-here", "Create a repository here")
            .debug_selector(|| "open-failed:create".to_owned())
            .primary()
            .on_click(cx.listener(move |workspace, _, _, _| {
                workspace.service.send(Intent::Init(path.clone()));
            }))
    });
    let again = (failure == OpenFailure::Unreadable).then(|| {
        let path = path.to_owned();
        answer("try-again", "Try again")
            .debug_selector(|| "open-failed:again".to_owned())
            .primary()
            .on_click(cx.listener(move |workspace, _, _, cx| {
                workspace.open(path.clone(), cx);
            }))
    });
    page.child(
        column()
            .gap_2()
            .child(
                div()
                    .debug_selector(move || format!("open-failed:{failure:?}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(16.))
                            .text_color(palette.warning),
                    )
                    .child(
                        div()
                            .text_size(rems(1.15))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading),
                    ),
            )
            .child(
                Label::new(path.display().to_string())
                    .selectable(true)
                    .text_color(palette.muted),
            )
            .children(words.map(|words| {
                div()
                    .mt_2()
                    .p_3()
                    .rounded(px(6.))
                    .bg(palette.panel)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .text_color(palette.danger)
                    .child(Label::new(words).selectable(true))
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_4()
                    .children(create)
                    .children(again)
                    .child(
                        answer("open-another", "Open another…")
                            .debug_selector(|| "open-failed:another".to_owned())
                            .on_click(run(actions::OpenRepository, cx)),
                    ),
            ),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stones_come_to_rest_from_the_lowest_up_in_under_700_ms() {
        let mut before = [(DROP, 0.); STONES.len()];
        for ms in (0..700).step_by(5) {
            let after = Duration::from_millis(ms);
            let now: Vec<_> = (0..STONES.len()).map(|ix| stone(ix, after)).collect();
            for (ix, (above, shows)) in now.iter().enumerate() {
                // Never up again, nor below its place: nothing bounces.
                assert!((0. ..=before[ix].0).contains(above));
                assert!(*shows >= before[ix].1);
                before[ix] = (*above, *shows);
            }
            assert!(now.windows(2).all(|pair| pair[0].0 <= pair[1].0));
            // Seen red: `stacked` looking only at the first stone.
            assert_eq!(stacked(after), now.iter().all(|now| *now == (0., 1.)));
        }
        assert!(stacked(Duration::from_millis(700)));
    }
}
