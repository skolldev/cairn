//! The title bar, which is the toolbar too: the repository and its branch, what the user does to
//! them all day, and on the right the command palette and the settings. Labels give way to icons
//! in a narrow window.

#[cfg(test)]
mod tests;

use cairn_repo::{Head, JobKind, LocalWrite, PullMode};
use gpui::{
    Anchor, AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, Window,
    div, prelude::*, px, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{Disableable, Icon, Sizable, TitleBar};

use crate::actions::{self, Command, Needs};
use crate::command_palette::Scope;
use crate::icons::IconName;
use crate::jobs::undo::TakeBack;
use crate::recent::{Place, RecentView, repo_name};
use crate::settings_view::Page;
use crate::tabs::Tabs;
use crate::theme::ActivePalette;
use crate::workspace::Workspace;

/// How high the bar is. The traffic lights on macOS are centred in it.
pub const HEIGHT: f32 = 40.;

/// Below this width the buttons are only icons.
const LABELS_FIT: f32 = 1080.;

/// One of the toolbar's buttons.
struct Tool {
    id: &'static str,
    icon: IconName,
    /// What it does. Its title and keys in the tooltip come from here.
    command: &'static Command,
    label: &'static str,
    /// A Job it started is still running.
    busy: bool,
    /// A number to show beside it.
    count: Option<(char, usize)>,
}

impl Tool {
    fn button(self, workspace: &Workspace, labels: bool, cx: &App) -> Button {
        let refused = workspace.refuses(self.command.needs, cx);
        let id = self.id;
        let count = self.count.filter(|(_, count)| *count > 0);
        let text = match (labels, count) {
            (true, Some((arrow, count))) => Some(format!("{} {arrow}{count}", self.label)),
            (true, None) => Some(self.label.to_owned()),
            (false, Some((arrow, count))) => Some(format!("{arrow}{count}")),
            (false, None) => None,
        };
        let button = Button::new(id)
            .debug_selector(move || format!("toolbar:{id}"))
            .ghost()
            .small()
            .icon(Icon::new(self.icon))
            .when_some(text, |button, text| button.label(text))
            .accessibility_label(self.label)
            .loading(self.busy)
            .disabled(refused.is_some());
        match refused {
            Some(reason) => button.tooltip(format!("{}: {reason}", self.command.title)),
            None => {
                let action = self.command.action();
                button.tooltip_with_action(self.command.title, action.as_ref(), None)
            }
        }
    }
}

fn command(action: impl gpui::Action) -> &'static Command {
    Command::of(&action).expect("every toolbar button is a listed command")
}

pub fn render(tabs: &Tabs, window: &Window, cx: &mut Context<Tabs>) -> impl IntoElement + use<> {
    let palette = cx.palette().clone();
    let width = f32::from(window.viewport_size().width);
    let labels = width >= LABELS_FIT;
    let workspace = tabs.active().clone();
    TitleBar::new()
        .h(px(HEIGHT))
        .bg(palette.panel)
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .children((!cfg!(target_os = "macos")).then(|| {
                    svg()
                        .path(crate::icons::CAIRN)
                        .size(px(18.))
                        .mr_1()
                        .flex_none()
                        .text_color(palette.accent)
                }))
                .child(
                    controls("toolbar:start")
                        .min_w_0()
                        .child(repository(tabs, labels, cx))
                        .children(branch(workspace.read(cx), labels, cx))
                        .child(
                            div()
                                .w(px(1.))
                                .h(px(18.))
                                .mx_1()
                                .flex_none()
                                .bg(palette.border),
                        )
                        .children(tools(workspace.read(cx), labels, cx)),
                ),
        )
        .child(
            controls("toolbar:end")
                .flex_none()
                .mr_2()
                .child(
                    Button::new("palette")
                        .debug_selector(|| "toolbar:palette".to_owned())
                        .ghost()
                        .small()
                        .icon(IconName::Command)
                        .accessibility_label("Command palette")
                        .tooltip_with_action(
                            command(actions::CommandPalette).title,
                            &actions::CommandPalette,
                            None,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_palette(Scope::Everything, window, cx);
                        })),
                )
                .child(
                    Button::new("settings")
                        .debug_selector(|| "toolbar:settings".to_owned())
                        .ghost()
                        .small()
                        .icon(IconName::Settings)
                        .accessibility_label("Settings")
                        .tooltip_with_action(
                            command(actions::OpenSettings).title,
                            &actions::OpenSettings,
                            None,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.settings_open() {
                                this.close_settings(window, cx);
                            } else {
                                this.open_settings(Page::General, window, cx);
                            }
                        })),
                ),
        )
}

/// Controls in the bar. The bar is where the window is dragged from, and Windows takes a press there
/// for itself: the control under it would never see the click. So the controls hide the bar.
fn controls(selector: &'static str) -> gpui::Div {
    div()
        .debug_selector(move || selector.to_owned())
        .occlude()
        .flex()
        .items_center()
        .gap_1()
}

/// The repository's name, with the way to every other one under it.
fn repository(tabs: &Tabs, labels: bool, cx: &mut Context<Tabs>) -> impl IntoElement + use<> {
    let workspace = tabs.active().read(cx);
    let name: SharedString = match workspace.path() {
        Some(path) => repo_name(path),
        None => "Open a repository".into(),
    };
    let recent = tabs.recent.clone();
    let open = recent.read(cx).menu_open();
    let handle = cx.weak_entity();
    Popover::new("switch-repository")
        .anchor(Anchor::TopLeft)
        .open(open)
        .on_open_change(move |open, _, cx| {
            let open = *open;
            recent.update(cx, |recent, cx| recent.set_menu_open(open, cx));
        })
        .trigger(
            Button::new("open-recent")
                .debug_selector(|| "open-recent".to_owned())
                .ghost()
                .small()
                .max_w(px(if labels { 220. } else { 150. }))
                .label(name)
                .dropdown_caret(true)
                .tooltip_with_action("Switch repository", &actions::SwitchRepository, None),
        )
        .content({
            let recent = tabs.recent.clone();
            move |_, _, cx| switcher(&recent, handle.clone(), cx)
        })
}

fn switcher(
    recent: &gpui::Entity<RecentView>,
    tabs: gpui::WeakEntity<Tabs>,
    cx: &mut App,
) -> AnyElement {
    let palette = cx.palette().clone();
    let list = recent.update(cx, |recent, cx| {
        recent.list(Place::Menu, cx).into_any_element()
    });
    let item = |icon: IconName, action: Box<dyn gpui::Action>| {
        let command = Command::of(action.as_ref()).expect("a listed command");
        let (tabs, recent) = (tabs.clone(), recent.clone());
        let title = command.title;
        div()
            .id(title)
            .debug_selector(move || format!("switcher:{title}"))
            .tab_index(0)
            .flex()
            .items_center()
            .gap_2()
            .h(px(26.))
            .px_2()
            .rounded_sm()
            .cursor_pointer()
            .hover(|style| style.bg(palette.row_hover))
            .focus_visible(|style| style.bg(palette.row_selected))
            .on_click(move |_, window, cx| {
                recent.update(cx, |recent, cx| recent.set_menu_open(false, cx));
                let action = action.boxed_clone();
                let _ = tabs.update(cx, |tabs, cx| tabs.run(action, window, cx));
            })
            .child(Icon::new(icon).size(px(14.)).text_color(palette.muted))
            .child(div().flex_1().child(title))
            .children(crate::shortcuts::keys_of(command, cx))
    };
    div()
        .w(px(460.))
        .flex()
        .flex_col()
        .child(
            div()
                .id("switcher-list")
                .max_h(px(380.))
                .overflow_y_scroll()
                .child(list),
        )
        .child(div().h(px(1.)).my_1().bg(palette.border))
        .child(item(
            IconName::FolderOpen,
            Box::new(actions::OpenRepository),
        ))
        .child(item(
            IconName::CloudDownload,
            Box::new(actions::CloneRepository),
        ))
        .child(item(IconName::FolderPlus, Box::new(actions::NewRepository)))
        .into_any_element()
}

/// The branch HEAD is on, which opens the list of branches to switch to.
fn branch(
    workspace: &Workspace,
    labels: bool,
    cx: &Context<Tabs>,
) -> Option<impl IntoElement + use<>> {
    let repo = workspace.repo.read(cx);
    let (icon, name) = match (&repo.refs()?.head, repo.rebasing()) {
        (Head::Branch { name, .. }, _) => (IconName::GitBranch, name.short().to_owned()),
        (Head::Detached { .. }, Some(branch)) => {
            (IconName::GitBranch, format!("{branch} (rebasing)"))
        }
        (Head::Detached { target }, None) => (
            IconName::GitCommitHorizontal,
            format!("{} (detached)", target.short(8)),
        ),
    };
    Some(
        Button::new("branch-name")
            .debug_selector(|| "toolbar:branch-name".to_owned())
            .ghost()
            .small()
            .max_w(px(if labels { 240. } else { 170. }))
            .icon(Icon::new(icon))
            .label(name)
            .tooltip("Switch branch")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_palette(Scope::Branches, window, cx);
            })),
    )
}

fn tools(workspace: &Workspace, labels: bool, cx: &Context<Tabs>) -> Vec<AnyElement> {
    let repo = workspace.repo.read(cx);
    let jobs = workspace.jobs.read(cx);
    let (ahead, behind) = repo
        .head_entry()
        .and_then(|head| repo.count(head))
        .map_or((0, 0), |count| (count.ahead, count.behind));
    let on = |run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
        cx.listener(move |this, _, window, cx| {
            this.active()
                .clone()
                .update(cx, |workspace, cx| run(workspace, window, cx));
        })
    };
    let pulling = jobs.running(|kind| match kind {
        JobKind::PullFetch => true,
        JobKind::Write(write) => matches!(write.plain(), LocalWrite::IntegrateUpstream(_)),
        _ => false,
    });
    let pull = Tool {
        id: "pull",
        icon: IconName::ArrowDownToLine,
        command: command(actions::Pull),
        label: "Pull",
        busy: pulling,
        count: Some(('↓', behind)),
    };
    let cannot_pull = workspace.refuses(Needs::Branch, cx).is_some();
    let tool = |id, icon, command, label, busy| Tool {
        id,
        icon,
        command,
        label,
        busy,
        count: None,
    };
    vec![
        tool(
            "fetch",
            IconName::RefreshCw,
            command(actions::Fetch),
            "Fetch",
            jobs.fetching(),
        )
        .button(workspace, labels, cx)
        .on_click(on(|workspace, _, cx| workspace.fetch(cx)))
        .into_any_element(),
        div()
            .flex()
            .items_center()
            .child(
                pull.button(workspace, labels, cx)
                    .on_click(on(Workspace::pull)),
            )
            .child(pull_menu(workspace, cannot_pull))
            .into_any_element(),
        Tool {
            id: "push",
            icon: IconName::ArrowUpFromLine,
            command: command(actions::Push),
            label: "Push",
            busy: jobs.running(|kind| matches!(kind, JobKind::Push(_))),
            count: Some(('↑', ahead)),
        }
        .button(workspace, labels, cx)
        .on_click(on(Workspace::push))
        .into_any_element(),
        tool(
            "branch",
            IconName::GitBranchPlus,
            command(actions::CreateBranch),
            "Branch",
            false,
        )
        .button(workspace, labels, cx)
        .on_click(on(Workspace::create_branch))
        .into_any_element(),
        tool(
            "stash",
            IconName::Archive,
            command(actions::StashChanges),
            "Stash",
            jobs.running(|kind| {
                matches!(
                    kind,
                    JobKind::Stash { .. } | JobKind::Write(LocalWrite::StashPush { .. })
                )
            }),
        )
        .button(workspace, labels, cx)
        .on_click(on(Workspace::stash))
        .into_any_element(),
        tool(
            "pop",
            IconName::ArchiveRestore,
            command(actions::PopStash),
            "Pop",
            jobs.running(|kind| {
                matches!(
                    kind,
                    JobKind::Write(LocalWrite::StashApply { pop: true, .. })
                )
            }),
        )
        .button(workspace, labels, cx)
        .on_click(on(Workspace::pop_stash))
        .into_any_element(),
        div()
            .flex()
            .items_center()
            .child(undo_button(workspace, labels, cx).on_click(on(Workspace::undo)))
            .child(undo_menu(workspace, cx))
            .into_any_element(),
    ]
}

/// Undo, whose tooltip says what it would undo.
fn undo_button(workspace: &Workspace, labels: bool, cx: &App) -> Button {
    let next = workspace.jobs.read(cx).next_undo(cx);
    let button = Button::new("undo")
        .debug_selector(|| "toolbar:undo".to_owned())
        .ghost()
        .small()
        .icon(IconName::Undo2)
        .when(labels, |button| button.label("Undo"))
        .accessibility_label("Undo");
    match (
        workspace.refuses(Needs::Undo, cx),
        next.map(|next| as_undo(&next)),
    ) {
        (None, Some(title)) => button.tooltip_with_action(title, &actions::UndoLast, Some("Cairn")),
        (reason, _) => button
            .disabled(true)
            .tooltip(reason.unwrap_or("There is nothing to undo")),
    }
}

/// An offer's title as something Undo does: the way back from a deletion doesn't say it is one.
fn as_undo(take: &TakeBack) -> String {
    let title = &take.title;
    if title.starts_with("Undo ") {
        return title.clone();
    }
    let mut letters = title.chars();
    let first = letters.next().map(|first| first.to_ascii_lowercase());
    format!("Undo: {}{}", String::from_iter(first), letters.as_str())
}

/// What else there is to undo, and to do again.
fn undo_menu(workspace: &Workspace, cx: &App) -> impl IntoElement + use<> {
    let tabs = workspace.host.tabs.clone();
    let jobs = workspace.jobs.clone();
    let focus = workspace.focus_handle();
    Button::new("undo-more")
        .debug_selector(|| "toolbar:undo-more".to_owned())
        .ghost()
        .xsmall()
        .icon(IconName::ChevronDown)
        .disabled(workspace.refuses(Needs::Repository, cx).is_some())
        .accessibility_label("Redo and recent actions")
        .tooltip("Redo and recent actions")
        .dropdown_menu(move |menu, _, cx| {
            let undo = jobs.read(cx).next_undo(cx).map(|next| as_undo(&next));
            let redo = jobs.read(cx).next_redo(cx).map(|next| next.title);
            let item = |label: Option<String>, otherwise: &str, action: Box<dyn gpui::Action>| {
                let tabs = tabs.clone();
                let run = action.boxed_clone();
                PopupMenuItem::new(label.clone().unwrap_or_else(|| otherwise.to_owned()))
                    .action(action)
                    .disabled(label.is_none())
                    .on_click(move |_, window, cx| {
                        let (tabs, run) = (tabs.clone(), run.boxed_clone());
                        // Once the menu has given the focus back, so that it lands in the window.
                        window.defer(cx, move |window, cx| {
                            let _ = tabs.update(cx, |tabs, cx| tabs.run(run, window, cx));
                        });
                    })
            };
            let recent = Some(command(actions::RecentActions).title.to_owned());
            // Where these keys work, so that the menu can name them.
            menu.action_context(focus.clone())
                .item(item(undo, "Nothing to undo", Box::new(actions::UndoLast)))
                .item(item(redo, "Nothing to redo", Box::new(actions::RedoLast)))
                .separator()
                .item(item(recent, "", Box::new(actions::RecentActions)))
        })
}

/// The other ways to pull, once each. The check marks the one the button takes.
fn pull_menu(workspace: &Workspace, disabled: bool) -> impl IntoElement + use<> {
    let operations = workspace.operations.clone();
    let tabs = workspace.host.tabs.clone();
    Button::new("pull-mode")
        .debug_selector(|| "toolbar:pull-mode".to_owned())
        .ghost()
        .xsmall()
        .icon(IconName::ChevronDown)
        .disabled(disabled)
        .accessibility_label("Ways to pull")
        .tooltip("Ways to pull")
        .dropdown_menu(move |menu, _, cx| {
            let tabs = tabs.clone();
            operations.pull_menu(menu, cx).separator().item(
                PopupMenuItem::new("Change what Pull does…").on_click(move |_, window, cx| {
                    let _ = tabs.update(cx, |tabs, cx| {
                        tabs.open_settings(Page::Git, window, cx);
                    });
                }),
            )
        })
}

/// The ways to pull, in the user's words.
pub const PULL_MODES: [(PullMode, &str); 3] = [
    (PullMode::FastForwardOnly, "Fast-forward only"),
    (PullMode::Merge, "Merge if needed"),
    (PullMode::Rebase, "Rebase if needed"),
];
