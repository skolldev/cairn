//! The title bar, which is the toolbar too: the repository and its branch, what the user does to
//! them all day, and on the right the command palette and the settings. Labels give way to icons
//! in a narrow window.

pub mod face;
#[cfg(test)]
mod tests;

use cairn_repo::{Head, PullMode};
use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, FontWeight, IntoElement, ParentElement,
    SharedString, Styled, Window, div, prelude::*, px, svg,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{Disableable, Icon, Selectable as _, Sizable, TitleBar};

use crate::actions::{self, Command, Needs};
use crate::command_palette::Scope;
use crate::icons::IconName;
use crate::jobs::undo::TakeBack;
use crate::jobs::{Errand, Standing};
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
    /// The Jobs it starts, which its icon follows.
    errand: Option<Errand>,
    /// A number to show beside it, if it isn't 0. `None` in it until it has been counted.
    count: Option<(char, Option<usize>)>,
}

impl Tool {
    fn button(
        self,
        workspace: &Workspace,
        labels: bool,
        run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Button {
        let refused = workspace.refuses(self.command.needs, cx);
        let (id, tab) = (self.id, workspace.host.tab);
        let standing = self.errand.map_or(Standing::Idle, |errand| {
            workspace.jobs.read(cx).standing(errand, cx)
        });
        let only_icon = !labels && self.count.is_none_or(|(_, count)| count.unwrap_or(0) == 0);
        let button = Button::new(id)
            .debug_selector(move || format!("toolbar:{id}"))
            .ghost()
            .small()
            // As square as a button with an icon of its own.
            .when(only_icon, |button| button.px(px(5.)))
            .accessibility_label(self.label)
            .child(face::Face {
                id,
                tab,
                icon: self.icon,
                standing,
            })
            .when(labels, |button| button.child(self.label))
            .children(self.count.map(|(arrow, count)| face::Count {
                id,
                tab,
                arrow,
                count,
            }))
            .disabled(refused.is_some())
            // Another would only wait for the one that runs.
            .when(standing != Standing::Busy, |button| button.on_click(run));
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
                                .h(px(16.))
                                .mx_2()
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
                .child(pull_requests(tabs, labels, cx))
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

/// The way to every repository's pull requests, with how many wait for the user once that is known.
fn pull_requests(tabs: &Tabs, labels: bool, cx: &mut Context<Tabs>) -> impl IntoElement + use<> {
    let palette = cx.palette().clone();
    let yours = tabs.pulls.read(cx).yours();
    Button::new("pull-requests")
        .debug_selector(|| "toolbar:pull-requests".to_owned())
        .ghost()
        .small()
        .selected(tabs.dashboard_open())
        .icon(IconName::GitPullRequest)
        .when(labels, |button| button.child("Pull requests"))
        .when(yours > 0, |button| {
            button.child(
                div()
                    .debug_selector(|| "toolbar:pull-requests:yours".to_owned())
                    .min_w(px(16.))
                    .px(px(4.))
                    .rounded(px(5.))
                    .bg(palette.accent.opacity(0.18))
                    .text_color(palette.legible(palette.accent))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_center()
                    .child(yours.to_string()),
            )
        })
        .accessibility_label("Pull requests")
        .tooltip_with_action(
            command(actions::PullRequests).title,
            &actions::PullRequests,
            None,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            if this.dashboard_open() {
                this.close_dashboard(window, cx);
            } else {
                this.open_dashboard(window, cx);
            }
        }))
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
                // Where the user is reads before what they can do there.
                .font_weight(FontWeight::SEMIBOLD)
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
            .icon(Icon::new(icon).text_color(cx.palette().accent))
            .label(name)
            .tooltip("Switch branch")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_palette(Scope::Branches, window, cx);
            })),
    )
}

fn tools(workspace: &Workspace, labels: bool, cx: &Context<Tabs>) -> Vec<AnyElement> {
    let repo = workspace.repo.read(cx);
    let (ahead, behind) = repo
        .head_entry()
        .and_then(|head| repo.count(head))
        .map(|count| (count.ahead, count.behind))
        .unzip();
    let on = |run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
        cx.listener(move |this, _, window, cx| {
            this.active()
                .clone()
                .update(cx, |workspace, cx| run(workspace, window, cx));
        })
    };
    let tool = |id, icon, command, label, errand| Tool {
        id,
        icon,
        command,
        label,
        errand,
        count: None,
    };
    let fetch = tool(
        "fetch",
        IconName::RefreshCw,
        command(actions::Fetch),
        "Fetch",
        Some(Errand::Fetch),
    )
    .button(
        workspace,
        labels,
        on(|workspace, _, cx| workspace.fetch(cx)),
        cx,
    );
    let pull = Tool {
        count: Some(('↓', behind)),
        ..tool(
            "pull",
            IconName::ArrowDownToLine,
            command(actions::Pull),
            "Pull",
            Some(Errand::Pull),
        )
    }
    .button(workspace, labels, on(Workspace::pull), cx);
    let push = Tool {
        count: Some(('↑', ahead)),
        ..tool(
            "push",
            IconName::ArrowUpFromLine,
            command(actions::Push),
            "Push",
            Some(Errand::Push),
        )
    }
    .button(workspace, labels, on(Workspace::push), cx);
    let branch = tool(
        "branch",
        IconName::GitBranchPlus,
        command(actions::CreateBranch),
        "Branch",
        None,
    )
    .button(workspace, labels, on(Workspace::create_branch), cx);
    let stash = tool(
        "stash",
        IconName::Archive,
        command(actions::StashChanges),
        "Stash",
        Some(Errand::Stash),
    )
    .button(workspace, labels, on(Workspace::stash), cx);
    let pop = tool(
        "pop",
        IconName::ArchiveRestore,
        command(actions::PopStash),
        "Pop",
        Some(Errand::Pop),
    )
    .button(workspace, labels, on(Workspace::pop_stash), cx);
    let cannot_pull = workspace.refuses(Needs::Branch, cx).is_some();
    let cannot_undo = workspace.refuses(Needs::Repository, cx).is_some();
    let hover = cx.palette().row_hover;
    // A button and the menu that belongs to it: the pointer on one lights both, and it more.
    let split = |disabled: bool| {
        div()
            .flex()
            .items_center()
            .rounded(px(6.))
            .when(!disabled, |split| split.hover(|style| style.bg(hover)))
    };
    let group = || div().flex().flex_none().items_center().gap_0p5();
    [
        // To and from the remote.
        group()
            .child(fetch)
            .child(
                split(cannot_pull)
                    .child(pull)
                    .child(pull_menu(workspace, cannot_pull)),
            )
            .child(push),
        // Here.
        group().child(branch).child(stash).child(pop),
        group().child(
            split(cannot_undo)
                .child(undo_button(workspace, labels, cx).on_click(on(Workspace::undo)))
                .child(undo_menu(workspace, cx)),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(ix, group)| group.when(ix > 0, |group| group.ml_2()).into_any_element())
    .collect()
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
