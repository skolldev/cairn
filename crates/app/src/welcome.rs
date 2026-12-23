//! What a tab shows without a repository: the ways to get one, and the recent ones. And what it
//! shows when the repository asked for didn't open.

use std::path::Path;

use cairn_repo::Intent;
use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::label::Label;
use gpui_component::{ActiveTheme, Icon, Sizable};

use crate::actions::{self, Command};
use crate::icons::IconName;
use crate::recent::{Place, repo_name};
use crate::theme::ActivePalette;
use crate::workspace::{OpenFailure, Workspace};

/// Runs a window command from a tab.
fn run(
    action: impl gpui::Action,
    cx: &Context<Workspace>,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
    cx.listener(move |workspace: &mut Workspace, _, window, cx| {
        let tabs = workspace.host.tabs.clone();
        let action = action.boxed_clone();
        // Deferred, because the tabs look at this workspace.
        window.defer(cx, move |window, cx| {
            let _ = tabs.update(cx, |tabs, cx| tabs.run(action, window, cx));
        });
    })
}

pub fn page(workspace: &Workspace, _: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let palette = cx.palette().clone();
    let list = workspace.recent.update(cx, |recent, cx| {
        recent.list(Place::Empty, cx).into_any_element()
    });
    let way = |icon: IconName, action: Box<dyn gpui::Action>| {
        let command = Command::of(action.as_ref()).expect("a listed command");
        let title = command.title;
        let handler = {
            let tabs = workspace.host.tabs.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                let _ = tabs.update(cx, |tabs, cx| tabs.run(action.boxed_clone(), window, cx));
            }
        };
        div()
            .id(title)
            .debug_selector(move || format!("welcome:{title}"))
            .tab_index(0)
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .px_2()
            .rounded_sm()
            .cursor_pointer()
            .hover(|style| style.bg(palette.row_hover))
            .focus_visible(|style| style.bg(palette.row_selected))
            .active(|style| style.bg(palette.row_selected))
            .on_click(handler)
            .child(Icon::new(icon).size(px(15.)).text_color(palette.accent))
            .child(div().flex_1().child(title))
            .children(crate::shortcuts::keys_of(command, cx))
    };
    let heading = |text: &'static str| div().px_2().pb_1().text_color(palette.muted).child(text);
    div()
        .id("welcome")
        .debug_selector(|| "welcome".to_owned())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .mx_auto()
                .w_full()
                .max_w(px(620.))
                .px_4()
                .pt(px(48.))
                .pb_4()
                .flex()
                .flex_col()
                .gap_6()
                .child(
                    div()
                        .child(heading("Start"))
                        .child(way(IconName::FolderOpen, Box::new(actions::OpenRepository)))
                        .child(way(
                            IconName::CloudDownload,
                            Box::new(actions::CloneRepository),
                        ))
                        .child(way(IconName::FolderPlus, Box::new(actions::NewRepository)))
                        .child(
                            div()
                                .px_2()
                                .pt_1()
                                .text_color(palette.muted)
                                .child("Or drop a folder on this window."),
                        ),
                )
                .child(div().child(heading("Recent")).child(list)),
        )
        .into_any_element()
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
    let page = div()
        .debug_selector(|| "open-failed".to_owned())
        .flex_1()
        .min_h_0();
    if failure == OpenFailure::Looking {
        return page.into_any_element();
    }
    let create = (failure == OpenFailure::NoRepository).then(|| {
        let path = path.to_owned();
        Button::new("create-here")
            .debug_selector(|| "open-failed:create".to_owned())
            .primary()
            .small()
            .label("Create a repository here")
            .on_click(cx.listener(move |workspace, _, _, _| {
                workspace.service.send(Intent::Init(path.clone()));
            }))
    });
    let again = (failure == OpenFailure::Unreadable).then(|| {
        let path = path.to_owned();
        Button::new("try-again")
            .debug_selector(|| "open-failed:again".to_owned())
            .primary()
            .small()
            .label("Try again")
            .on_click(cx.listener(move |workspace, _, _, cx| {
                workspace.open(path.clone(), cx);
            }))
    });
    page.child(
        div()
            .mx_auto()
            .w_full()
            .max_w(px(620.))
            .px_4()
            .pt(px(64.))
            .flex()
            .flex_col()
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
                    .child(heading),
            )
            .child(
                Label::new(path.display().to_string())
                    .selectable(true)
                    .text_color(palette.muted),
            )
            .children(words.map(|words| {
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(cx.theme().mono_font_size)
                    .text_color(palette.danger)
                    .child(Label::new(words).selectable(true))
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .children(create)
                    .children(again)
                    .child(
                        Button::new("open-another")
                            .debug_selector(|| "open-failed:another".to_owned())
                            .small()
                            .label("Open another…")
                            .on_click(run(actions::OpenRepository, cx)),
                    ),
            ),
    )
    .into_any_element()
}
