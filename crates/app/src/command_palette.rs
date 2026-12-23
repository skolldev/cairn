//! The command palette: every command with its keys, the branches to switch to, and the recent
//! repositories, found by typing a few letters of them.

mod fuzzy;
#[cfg(test)]
mod tests;

use std::ops::Range;
use std::path::PathBuf;

use cairn_repo::{Intent, RefName};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, HighlightStyle, IntoElement, ParentElement,
    Render, SharedString, Styled, StyledText, Window, div, prelude::*, px,
};
use gpui_component::command::{Command as Palette, CommandGroup, CommandItem, CommandState};
use gpui_component::{Disableable, Icon, IndexPath, WindowExt};

use crate::actions::{self, COMMANDS, Command, Section};
use crate::icons::IconName;
use crate::recent::{parent_shown, repo_name};
use crate::tabs::Tabs;
use crate::theme::ActivePalette;

/// How many branches or repositories a search shows. More letters find the rest.
const SHOWN: usize = 40;
/// And before anything is typed, below the commands.
const SHOWN_UNASKED: usize = 8;

/// What the palette lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Everything,
    Branches,
    Repositories,
}

/// What choosing an entry does.
#[derive(Clone)]
enum Does {
    Run(&'static Command),
    Switch(String),
    SwitchToRemote(RefName),
    Open(PathBuf),
}

#[derive(Clone)]
struct Entry {
    does: Does,
    label: SharedString,
    /// Said after the label, muted.
    detail: SharedString,
    icon: Option<IconName>,
    keys: Option<SharedString>,
    /// Why it can't be chosen now.
    refused: Option<&'static str>,
    /// The letters of the label that were typed.
    marked: Vec<Range<usize>>,
    score: i32,
}

pub struct CommandPalette {
    tabs: Entity<Tabs>,
    scope: Scope,
    state: Entity<CommandState>,
    /// The groups shown, best first, for the query typed.
    groups: Vec<(&'static str, Vec<Entry>)>,
}

/// Opens the palette over the window.
pub fn open(tabs: Entity<Tabs>, scope: Scope, window: &mut Window, cx: &mut App) {
    // Deferred, because the palette reads the tabs that are opening it.
    window.defer(cx, move |window, cx| {
        let palette = cx.new(|cx| CommandPalette::new(tabs, scope, window, cx));
        let first = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if first.replace(false) {
                let state = palette.read(cx).state.clone();
                // Its first render makes it searchable, so the focus waits for that.
                window.defer(cx, move |window, cx| {
                    state.update(cx, |state, cx| state.focus(window, cx));
                });
            }
            dialog
                .close_button(false)
                .w(px(600.))
                .margin_top(px(64.))
                .p_0()
                .child(palette.clone())
        });
    });
}

impl CommandPalette {
    fn new(tabs: Entity<Tabs>, scope: Scope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(|cx| CommandState::new(window, cx));
        let mut this = Self {
            tabs,
            scope,
            state,
            groups: Vec::new(),
        };
        this.search("", cx);
        this
    }

    fn commands(&self, cx: &App) -> Vec<Entry> {
        let workspace = self.tabs.read(cx).active().read(cx);
        // The other way round than in a menu: what is done to a repository comes before what is
        // done to the window.
        Section::ALL
            .into_iter()
            .rev()
            .flat_map(|section| COMMANDS.iter().filter(move |c| c.section == section))
            .filter(|command| !command.action().partial_eq(&actions::CommandPalette))
            .map(|command| Entry {
                does: Does::Run(command),
                label: workspace.title_of(command, cx),
                detail: SharedString::default(),
                icon: None,
                keys: command
                    .keys
                    .first()
                    .and_then(|keys| crate::shortcuts::written(keys, cx)),
                refused: workspace.refuses(command.needs, cx),
                marked: Vec::new(),
                score: 0,
            })
            .collect()
    }

    fn branches(&self, cx: &App) -> Vec<Entry> {
        let workspace = self.tabs.read(cx).active().read(cx);
        let repo = workspace.repo.read(cx);
        let Some(refs) = repo.refs() else {
            return Vec::new();
        };
        let current = repo.branch();
        let entry = |does, label: &str, icon, detail: &str| Entry {
            does,
            label: label.to_owned().into(),
            detail: detail.to_owned().into(),
            icon: Some(icon),
            keys: None,
            refused: None,
            marked: Vec::new(),
            score: 0,
        };
        let local = refs.local.iter().map(|branch| {
            let name = branch.name.short();
            let here = current == Some(name);
            let mut entry = entry(
                Does::Switch(name.to_owned()),
                name,
                IconName::GitBranch,
                if here { "current" } else { "" },
            );
            entry.refused = here.then_some("You are on it");
            entry
        });
        // One that a local branch tracks is reached through that branch.
        let tracked: std::collections::HashSet<&RefName> = refs
            .local
            .iter()
            .filter_map(|branch| Some(&branch.upstream.as_ref()?.name))
            .collect();
        let remote = refs
            .remote
            .iter()
            .filter(|branch| branch.symref.is_none() && !tracked.contains(&branch.name))
            .map(|branch| {
                entry(
                    Does::SwitchToRemote(branch.name.clone()),
                    branch.name.short(),
                    IconName::Globe,
                    "makes a local branch",
                )
            });
        local.chain(remote).collect()
    }

    fn repositories(&self, cx: &App) -> Vec<Entry> {
        let tabs = self.tabs.read(cx);
        let here = tabs.active().read(cx).path();
        tabs.recent
            .read(cx)
            .entries()
            .iter()
            .filter(|recent| Some(recent.path.as_path()) != here)
            .map(|recent| Entry {
                does: Does::Open(recent.path.clone()),
                label: repo_name(&recent.path),
                detail: parent_shown(&recent.path),
                icon: Some(IconName::FolderGit2),
                keys: None,
                refused: None,
                marked: Vec::new(),
                score: 0,
            })
            .collect()
    }

    fn search(&mut self, typed: &str, cx: &mut Context<Self>) {
        let typed = typed.trim();
        let everything = self.scope == Scope::Everything;
        let mut groups = Vec::new();
        if everything {
            groups.push(("Commands", self.commands(cx), usize::MAX));
        }
        let few = if typed.is_empty() && everything {
            SHOWN_UNASKED
        } else {
            SHOWN
        };
        if everything || self.scope == Scope::Branches {
            groups.push(("Switch to branch", self.branches(cx), few));
        }
        if everything || self.scope == Scope::Repositories {
            groups.push(("Open repository", self.repositories(cx), few));
        }
        self.groups = groups
            .into_iter()
            .map(|(title, entries, most)| (title, pick(entries, typed, most)))
            .filter(|(_, entries)| !entries.is_empty())
            .collect();
        if !typed.is_empty() {
            // The group with the best match first, so that Enter takes it.
            self.groups
                .sort_by_key(|(_, entries)| std::cmp::Reverse(entries[0].score));
        }
        cx.notify();
    }

    fn choose(&mut self, at: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self
            .groups
            .get(at.section)
            .and_then(|(_, entries)| entries.get(at.row))
        else {
            return;
        };
        let does = entry.does.clone();
        let tabs = self.tabs.clone();
        window.close_dialog(cx);
        // After the dialog has handed the focus back, so that the command lands in the window.
        window.defer(cx, move |window, cx| {
            tabs.update(cx, |tabs, cx| match does {
                Does::Run(command) => tabs.run(command.action(), window, cx),
                Does::Switch(branch) => {
                    tabs.active().read(cx).service.send(Intent::Switch(branch));
                }
                Does::SwitchToRemote(remote) => {
                    let service = tabs.active().read(cx).service.clone();
                    service.send(Intent::SwitchToRemote(remote));
                }
                Does::Open(path) => tabs.open(path, window, cx),
            });
        });
    }
}

/// The entries that `typed` finds, the best first, and no more than `most`. What can't be chosen
/// now comes after what can.
fn pick(entries: Vec<Entry>, typed: &str, most: usize) -> Vec<Entry> {
    let mut found: Vec<Entry> = entries
        .into_iter()
        .filter_map(|mut entry| {
            if let Some(found) = fuzzy::find(typed, &entry.label) {
                entry.score = found.score;
                entry.marked = found
                    .at
                    .iter()
                    .map(|at| {
                        let letter = entry.label[*at..].chars().next();
                        *at..*at + letter.map_or(1, char::len_utf8)
                    })
                    .collect();
                return Some(entry);
            }
            // By another word for it, or the folder it is in: a weaker match than any name.
            let other = match &entry.does {
                Does::Run(command) => command.words,
                _ => &entry.detail,
            };
            let typed = typed.to_lowercase();
            other.to_lowercase().contains(&typed).then(|| {
                entry.score = i32::MIN / 2;
                entry
            })
        })
        .collect();
    found.sort_by_key(|entry| (entry.refused.is_some(), -entry.score));
    found.truncate(most);
    found
}

fn row(entry: Entry, cx: &App) -> AnyElement {
    let palette = cx.palette();
    let color = if entry.refused.is_some() {
        palette.muted
    } else {
        palette.text
    };
    let marks = entry.marked.iter().map(|range| {
        (
            range.clone(),
            HighlightStyle {
                color: Some(palette.accent),
                ..Default::default()
            },
        )
    });
    let label = entry.label.clone();
    div()
        .debug_selector(|| format!("palette:{label}"))
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .children(
            entry
                .icon
                .map(|icon| Icon::new(icon).size(px(14.)).text_color(palette.muted)),
        )
        .child(
            div()
                .flex_none()
                .max_w(gpui::relative(0.7))
                .truncate()
                .text_color(color)
                .child(StyledText::new(entry.label.clone()).with_highlights(marks)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(palette.muted)
                .child(match entry.refused {
                    Some(reason) => reason.into(),
                    None => entry.detail.clone(),
                }),
        )
        .children(entry.keys.clone().map(|keys| {
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(palette.muted)
                .child(keys)
        }))
        .into_any_element()
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let mut palette = Palette::new(&self.state)
            .filterable(false)
            .bordered(false)
            .placeholder(match self.scope {
                Scope::Everything => "Type a command, a branch or a repository",
                Scope::Branches => "Switch to branch",
                Scope::Repositories => "Open a recent repository",
            })
            .max_h(px(420.))
            .empty(|_, _, cx| {
                div()
                    .p_4()
                    .text_color(cx.palette().muted)
                    .child("Nothing by that name.")
            })
            .on_query({
                let this = this.clone();
                move |typed, _, cx| this.update(cx, |this, cx| this.search(typed, cx))
            })
            .on_confirm(move |at, window, cx| {
                this.update(cx, |this, cx| this.choose(at, window, cx));
            });
        for (title, entries) in &self.groups {
            let items = entries.iter().map(|entry| {
                let shown = entry.clone();
                CommandItem::new()
                    .label(entry.label.clone())
                    .disabled(entry.refused.is_some())
                    .child(move |_, cx| row(shown.clone(), cx))
            });
            palette = palette.group(CommandGroup::new().label(*title).items(items));
        }
        div()
            .debug_selector(|| "command-palette".to_owned())
            .child(palette)
    }
}
