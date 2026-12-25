//! The command palette: every command with its keys, the branches to switch to, and the recent
//! repositories, found by typing a few letters of them.

mod fuzzy;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use cairn_repo::{HeadAction, HeadMove, RefName};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, Focusable, FontWeight, HighlightStyle,
    IntoElement, KeyBinding, ParentElement, Pixels, Render, Role, SharedString, Size, Styled,
    StyledText, Subscription, Window, actions, canvas, div, fill, point, prelude::*, px, rems,
    size, svg,
};
use gpui_component::dialog::{Cancel, Confirm};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, VirtualListScrollHandle, WindowExt, v_virtual_list};

use crate::actions::{COMMANDS, Command, Needs, Section};
use crate::icons::{self, IconName};
use crate::motion::{Glide, SETTLE};
use crate::operations::{Opening, checked_out, shown};
use crate::recent::{parent_shown, repo_name};
use crate::shortcuts;
use crate::tabs::Tabs;
use crate::theme::ActivePalette;

actions!(command_palette, [SelectNext, SelectPrevious]);

const CONTEXT: &str = "CommandPalette";

/// The keys that move in the list while the words are being typed.
pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, context),
        KeyBinding::new("up", SelectPrevious, context),
        KeyBinding::new("enter", Confirm { secondary: false }, context),
        KeyBinding::new("escape", Cancel, context),
    ]);
}

/// How far below the window's top edge it opens.
const TOP: f32 = 64.;
const SEARCH_HEIGHT: f32 = 46.;
const ROW_HEIGHT: f32 = 32.;
const HEADING_HEIGHT: f32 = 30.;
/// Between the list's rows and the edges of the panel.
const INSET: f32 = 6.;
const MOST_HEIGHT: f32 = 432.;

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
    /// What moved HEAD lately, to go back to.
    Moves,
}

/// What choosing an entry does.
#[derive(Clone)]
enum Does {
    Run(&'static Command),
    Switch(String),
    SwitchToRemote(RefName),
    Open(PathBuf),
    GoBack(HeadMove),
}

#[derive(Clone)]
struct Entry {
    does: Does,
    label: SharedString,
    /// Said after the label, muted.
    detail: SharedString,
    icon: IconName,
    keys: Option<&'static str>,
    /// Why it can't be chosen now.
    refused: Option<&'static str>,
    /// The letters of the label that were typed.
    marked: Vec<Range<usize>>,
    score: i32,
}

/// A line of the list.
enum Line {
    Heading(&'static str),
    Entry(Box<Entry>),
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Heading(_) => HEADING_HEIGHT,
            Line::Entry(_) => ROW_HEIGHT,
        }
    }

    fn can_be_chosen(&self) -> bool {
        matches!(self, Line::Entry(entry) if entry.refused.is_none())
    }
}

/// Where the selected row's highlight is. A key sends it from one row to the next. It never trails
/// behind: keys that come faster than it settles, the pointer and new results all make it jump.
#[derive(Clone, Copy)]
struct Highlight {
    /// How far it still is from its row, so that scrolling carries it along with the row.
    behind: Glide,
    /// Where it was last painted, from the list's top edge.
    painted: Option<f32>,
    /// It sets off when it is next painted, once the list has scrolled to the row.
    leaves: bool,
    last_key: Option<Instant>,
}

impl Highlight {
    /// Farther than this, it is another place rather than the next row.
    const FAR: f32 = 2. * ROW_HEIGHT + HEADING_HEIGHT;

    fn new() -> Self {
        Self {
            behind: Glide::at(0.),
            painted: None,
            leaves: false,
            last_key: None,
        }
    }

    fn key(&mut self, now: Instant) {
        let before = self.last_key.replace(now);
        self.leaves = before.is_none_or(|before| now - before >= SETTLE);
        self.behind.jump(0.);
    }

    fn jump(&mut self) {
        self.leaves = false;
        self.behind.jump(0.);
    }

    /// Where to paint it at `now`, when its row is at `row`.
    fn place(&mut self, row: f32, now: Instant) -> f32 {
        if std::mem::take(&mut self.leaves)
            && let Some(painted) = self.painted
            && (painted - row).abs() <= Self::FAR
        {
            self.behind.jump(painted - row);
            self.behind.go(0., now);
        }
        let at = row + self.behind.value(now);
        self.painted = Some(at);
        at
    }
}

/// How far a list with this much `room` has to be scrolled to show `line`, when it is scrolled by
/// `scrolled` now: no farther than it must.
fn reveal(scrolled: f32, line: Range<f32>, room: f32) -> f32 {
    scrolled.max(line.end - room).min(line.start)
}

pub struct CommandPalette {
    tabs: Entity<Tabs>,
    scope: Scope,
    input: Entity<InputState>,
    typed: String,
    /// The groups found for what was typed, best first, each under its heading.
    lines: Vec<Line>,
    heights: Rc<Vec<Size<Pixels>>>,
    /// The line Enter chooses. None when nothing in the list can be chosen.
    selected: Option<usize>,
    scroll: VirtualListScrollHandle,
    highlight: Rc<Cell<Highlight>>,
    /// How much of the list the last frame had room for.
    room: f32,
    _subscriptions: Vec<Subscription>,
}

/// Opens the palette over the window.
pub fn open(tabs: Entity<Tabs>, scope: Scope, window: &mut Window, cx: &mut App) {
    // Deferred, because the palette reads the tabs that are opening it.
    window.defer(cx, move |window, cx| {
        let palette = cx.new(|cx| CommandPalette::new(tabs, scope, window, cx));
        let opening = Opening::default();
        window.open_dialog(cx, move |dialog, window, cx| {
            if opening.is_first() {
                let input = palette.read(cx).input.clone();
                input.focus_handle(cx).focus(window, cx);
            }
            opening
                .frame(dialog, window, cx)
                .w(px(600.))
                .margin_top(px(TOP))
                .p_0()
                .child(palette.clone())
        });
    });
}

impl CommandPalette {
    fn new(tabs: Entity<Tabs>, scope: Scope, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(match scope {
                Scope::Everything => "Type a command, a branch or a repository",
                Scope::Branches => "Switch to branch",
                Scope::Repositories => "Open a recent repository",
                Scope::Moves => "Recent actions: choose one to go back to",
            })
        });
        let mut subscriptions = vec![cx.subscribe(&input, |this, input, event, cx| {
            if let InputEvent::Change = event {
                let typed = input.read(cx).value();
                this.search(&typed, cx);
            }
        })];
        if scope == Scope::Moves {
            // They can still be on their way, and the terminal can make another.
            let repo = tabs.read(cx).active().read(cx).repo.clone();
            subscriptions.push(cx.observe(&repo, |this, _, cx| {
                let typed = this.typed.clone();
                let (selected, scrolled) = (this.selected, this.scroll.offset());
                this.search(&typed, cx);
                if let Some(line) = selected
                    && this.lines.get(line).is_some_and(Line::can_be_chosen)
                {
                    this.selected = selected;
                    this.scroll.set_offset(scrolled);
                }
            }));
        }
        let mut this = Self {
            tabs,
            scope,
            input,
            typed: String::new(),
            lines: Vec::new(),
            heights: Rc::default(),
            selected: None,
            scroll: VirtualListScrollHandle::new(),
            highlight: Rc::new(Cell::new(Highlight::new())),
            room: MOST_HEIGHT,
            _subscriptions: subscriptions,
        };
        this.search("", cx);
        this
    }

    fn commands(&self, section: Section, cx: &App) -> Vec<Entry> {
        let workspace = self.tabs.read(cx).active().read(cx);
        let jobs = workspace.jobs.read(cx);
        COMMANDS
            .iter()
            .filter(|command| command.section == section)
            .filter(|command| !command.action().partial_eq(&crate::actions::CommandPalette))
            .map(|command| Entry {
                does: Does::Run(command),
                label: workspace.title_of(command, cx),
                detail: match command.needs {
                    Needs::Undo => jobs.next_undo(cx).map(|next| next.title.into()),
                    Needs::Redo => jobs.next_redo(cx).map(|next| next.title.into()),
                    _ => None,
                }
                .unwrap_or_default(),
                icon: icons::of_command(command),
                keys: command.keys.first().copied(),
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
            icon,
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
                    IconName::Cloud,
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
                icon: IconName::FolderGit2,
                keys: None,
                refused: None,
                marked: Vec::new(),
                score: 0,
            })
            .collect()
    }

    fn worktrees(&self, cx: &App) -> Vec<Entry> {
        let workspace = self.tabs.read(cx).active().read(cx);
        let repo = workspace.repo.read(cx);
        repo.worktrees()
            .iter()
            .filter(|worktree| {
                !worktree.is_current && !worktree.is_bare && worktree.prunable.is_none()
            })
            .map(|worktree| Entry {
                does: Does::Open(worktree.path.clone()),
                label: repo_name(&worktree.path),
                detail: checked_out(worktree).into(),
                icon: IconName::FolderTree,
                keys: None,
                refused: None,
                marked: Vec::new(),
                score: 0,
            })
            .collect()
    }

    fn moves(&self, cx: &App) -> Vec<Entry> {
        let workspace = self.tabs.read(cx).active().read(cx);
        let repo = workspace.repo.read(cx);
        let Some(refs) = repo.refs() else {
            return Vec::new();
        };
        let now = crate::when::now();
        repo.head_moves()
            .iter()
            .map(|entry| {
                let on = entry.branch.as_deref().unwrap_or("detached");
                let goes = entry.go_back(refs);
                Entry {
                    label: did(entry).into(),
                    detail: format!(
                        "{} on {on}, {}",
                        entry.to.short(7),
                        crate::when::relative(entry.at, now)
                    )
                    .into(),
                    icon: match entry.action {
                        HeadAction::Merge | HeadAction::Pull => IconName::GitMerge,
                        HeadAction::Switch { .. } => IconName::GitBranch,
                        HeadAction::Clone => IconName::CloudDownload,
                        HeadAction::Reset | HeadAction::Revert => IconName::Undo2,
                        HeadAction::Rebase => IconName::GitCompareArrows,
                        _ => IconName::GitCommitHorizontal,
                    },
                    keys: None,
                    refused: goes.is_none().then_some("HEAD is there now"),
                    marked: Vec::new(),
                    score: 0,
                    does: Does::GoBack(entry.clone()),
                }
            })
            .collect()
    }

    fn search(&mut self, typed: &str, cx: &mut Context<Self>) {
        self.typed = typed.to_owned();
        let typed = typed.trim();
        let everything = self.scope == Scope::Everything;
        let mut groups = Vec::new();
        // Listed all the same, with the reason, but out of the way of what can be done.
        let mut not_now = Vec::new();
        if everything {
            // The other way round than in a menu: what is done to a repository comes before what is
            // done to the window.
            let sections = Section::ALL.into_iter().rev();
            let commands = sections.map(|section| (section.title(), self.commands(section, cx)));
            if typed.is_empty() {
                for (title, commands) in commands {
                    let (refused, commands): (Vec<_>, Vec<_>) = commands
                        .into_iter()
                        .partition(|entry| entry.refused.is_some());
                    groups.push((title, commands, usize::MAX));
                    not_now.extend(refused);
                }
            } else {
                // The best of them all comes first, wherever it is listed.
                let commands = commands.flat_map(|(_, commands)| commands).collect();
                groups.push(("Commands", commands, usize::MAX));
            }
        }
        let few = if typed.is_empty() && everything {
            SHOWN_UNASKED
        } else {
            SHOWN
        };
        if everything || self.scope == Scope::Branches {
            groups.push(("Switch to branch", self.branches(cx), few));
        }
        if self.scope == Scope::Moves {
            groups.push(("Go back to where HEAD was", self.moves(cx), usize::MAX));
        }
        if everything {
            groups.push(("Open worktree", self.worktrees(cx), few));
        }
        if everything || self.scope == Scope::Repositories {
            groups.push(("Open repository", self.repositories(cx), few));
        }
        groups.push(("Not available now", not_now, usize::MAX));
        let mut groups: Vec<_> = groups
            .into_iter()
            .map(|(title, entries, most)| (title, pick(entries, typed, most)))
            .filter(|(_, entries)| !entries.is_empty())
            .collect();
        if !typed.is_empty() {
            // The group with the best match first, so that Enter takes it.
            groups.sort_by_key(|(_, entries)| std::cmp::Reverse(entries[0].score));
        }
        self.lines = groups
            .into_iter()
            .flat_map(|(title, entries)| {
                std::iter::once(Line::Heading(title)).chain(
                    entries
                        .into_iter()
                        .map(|entry| Line::Entry(Box::new(entry))),
                )
            })
            .collect();
        let height = |line: &Line| size(px(0.), px(line.height()));
        self.heights = Rc::new(self.lines.iter().map(height).collect());
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.selected = None;
        self.move_highlight(Highlight::jump);
        if let Some(first) = self.lines.iter().position(Line::can_be_chosen) {
            self.select(first);
        }
        cx.notify();
    }

    fn move_highlight(&self, how: impl FnOnce(&mut Highlight)) {
        let mut highlight = self.highlight.get();
        how(&mut highlight);
        self.highlight.set(highlight);
    }

    /// How high the whole list is.
    fn whole(&self) -> f32 {
        2. * INSET + self.lines.iter().map(Line::height).sum::<f32>()
    }

    /// Where a line is in the whole list, with the space around the rows.
    fn place_of(&self, line: usize) -> Range<f32> {
        let top = INSET + self.lines[..line].iter().map(Line::height).sum::<f32>();
        top..top + self.lines[line].height()
    }

    /// Selects a line and scrolls to it. The first of a group brings the group's name along.
    fn select(&mut self, line: usize) {
        self.selected = Some(line);
        let mut place = self.place_of(line);
        if line > 0 && matches!(self.lines[line - 1], Line::Heading(_)) {
            place.start -= HEADING_HEIGHT;
        }
        let place = place.start - INSET..place.end + INSET;
        let scrolled = -f32::from(self.scroll.offset().y);
        let scrolled = reveal(scrolled, place, self.whole().min(self.room));
        self.scroll.set_offset(point(px(0.), px(-scrolled)));
    }

    /// The next line that can be chosen, `step` lines on, and round from the last to the first.
    fn select_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let lines = self.lines.len() as isize;
        let from = self.selected.map_or(-1, |line| line as isize);
        let next = (1..=lines)
            .map(|steps| (from + step * steps).rem_euclid(lines) as usize)
            .find(|line| self.lines[*line].can_be_chosen());
        if let Some(next) = next.filter(|next| Some(*next) != self.selected) {
            self.select(next);
            let reduced = cx.reduce_motion();
            self.move_highlight(|highlight| {
                if reduced {
                    highlight.jump();
                } else {
                    highlight.key(Instant::now());
                }
            });
            cx.notify();
        }
    }

    /// Selects what the pointer is on, without scrolling: that would slide the next row under it.
    fn point_at(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.selected != Some(line) {
            self.selected = Some(line);
            self.move_highlight(Highlight::jump);
            cx.notify();
        }
    }

    fn choose(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Line::Entry(entry)) = self.lines.get(line) else {
            return;
        };
        if entry.refused.is_some() {
            return;
        }
        let does = entry.does.clone();
        let tabs = self.tabs.clone();
        window.close_dialog(cx);
        // After the dialog has handed the focus back, so that the command lands in the window.
        window.defer(cx, move |window, cx| {
            tabs.update(cx, |tabs, cx| match does {
                Does::Run(command) => tabs.run(command.action(), window, cx),
                Does::Switch(branch) => {
                    let operations = tabs.active().read(cx).operations.clone();
                    operations.switch(&branch, window, cx);
                }
                Does::SwitchToRemote(remote) => {
                    let operations = tabs.active().read(cx).operations.clone();
                    operations.switch_to_remote(&remote, window, cx);
                }
                Does::GoBack(to) => {
                    let operations = tabs.active().read(cx).operations.clone();
                    operations.go_back(&to, window, cx);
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
    // HEAD's moves stay in the order they were made.
    let in_order = |entry: &Entry| matches!(entry.does, Does::GoBack(_));
    if !found.first().is_some_and(in_order) {
        found.sort_by_key(|entry| (entry.refused.is_some(), -entry.score));
    }
    found.truncate(most);
    found
}

/// What moved HEAD, in a few words.
pub fn did(entry: &HeadMove) -> String {
    let detail = entry.detail.as_str();
    let named = |what: &str| match detail {
        "" => what.to_owned(),
        detail => format!("{what} “{detail}”"),
    };
    match &entry.action {
        HeadAction::Commit => named("Commit"),
        HeadAction::Amend => named("Amend"),
        HeadAction::Merge => format!("Merge {detail}"),
        HeadAction::Rebase => "Rebase".to_owned(),
        HeadAction::CherryPick => named("Cherry-pick"),
        HeadAction::Revert => named("Revert"),
        HeadAction::Reset => {
            let to = detail.strip_prefix("moving to ").unwrap_or(detail);
            format!("Reset to {}", shown(to))
        }
        HeadAction::Pull => "Pull".to_owned(),
        HeadAction::Switch { from, to } => format!("Switch from {} to {}", shown(from), shown(to)),
        HeadAction::Clone => "Clone".to_owned(),
        HeadAction::Other(what) if detail.is_empty() => what.clone(),
        HeadAction::Other(what) => format!("{what}: {detail}"),
    }
}

/// What stands in a row, over the highlight.
fn row(entry: &Entry, selected: bool, cx: &App) -> impl IntoElement + use<> {
    let palette = cx.palette();
    let quiet = if selected {
        // The highlight takes some of the contrast.
        palette.quiet()
    } else {
        palette.muted
    };
    let refused = entry.refused.is_some();
    let marks = entry.marked.iter().map(|range| {
        let mark = HighlightStyle {
            color: Some(palette.accent),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        (range.clone(), mark)
    });
    let label = entry.label.clone();
    div()
        .debug_selector(|| format!("palette:{label}"))
        .flex()
        .size_full()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .child(
            Icon::new(entry.icon)
                .size(px(15.))
                .text_color(quiet)
                .when(refused, |icon| icon.opacity(0.6)),
        )
        .child(
            div()
                .flex_none()
                .max_w(gpui::relative(0.7))
                .truncate()
                .text_color(if refused { quiet } else { palette.text })
                .child(StyledText::new(entry.label.clone()).with_highlights(marks)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(quiet)
                .child(match entry.refused {
                    Some(reason) => reason.into(),
                    None => entry.detail.clone(),
                }),
        )
        .children(
            (entry.keys.and_then(|keys| shortcuts::keycaps(keys, cx)))
                .map(|keys| div().when(refused, |keys| keys.opacity(0.6)).child(keys)),
        )
}

impl CommandPalette {
    fn line(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let entry = match &self.lines[ix] {
            Line::Heading(title) => {
                return div()
                    .size_full()
                    .flex()
                    .items_end()
                    .px(px(10.))
                    .pb(px(5.))
                    .text_size(rems(0.8))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.palette().muted)
                    .child(*title)
                    .into_any_element();
            }
            Line::Entry(entry) => entry,
        };
        let selected = self.selected == Some(ix);
        let keys = entry.keys.and_then(|keys| shortcuts::written(keys, cx));
        div()
            .id(ix)
            .size_full()
            .role(Role::ListBoxOption)
            .aria_label(entry.label.clone())
            .aria_selected(selected)
            .when_some(keys, |row, keys| row.aria_keyshortcuts(keys))
            .when_some(entry.refused, |row, why| row.aria_description(why))
            .when(entry.refused.is_none(), |row| {
                row.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.point_at(ix, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.choose(ix, window, cx)))
            })
            .child(row(entry, selected, cx))
            .into_any_element()
    }

    /// Paints the highlight under the rows. Its place is asked for as it is painted, because only
    /// then has the list scrolled.
    fn highlight(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let row = self.place_of(self.selected?);
        let (highlight, scroll) = (self.highlight.clone(), self.scroll.clone());
        let color = cx.palette().row_selected;
        Some(
            canvas(
                |_, _, _| {},
                move |list: Bounds<Pixels>, (), window, _| {
                    let now = Instant::now();
                    let mut placed = highlight.get();
                    let top = placed.place(row.start + f32::from(scroll.offset().y), now);
                    highlight.set(placed);
                    let bounds = Bounds::new(
                        list.origin + point(px(INSET), px(top)),
                        size(list.size.width - px(2. * INSET), px(row.end - row.start)),
                    );
                    window.paint_quad(fill(bounds, color).corner_radii(px(6.)));
                    if placed.behind.moving(now) {
                        window.request_animation_frame();
                    }
                },
            )
            .absolute()
            .size_full(),
        )
    }

    /// What to do when nothing was found.
    fn nothing(&self, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let (title, help) = match (self.typed.trim(), self.scope) {
            ("", Scope::Everything | Scope::Branches) => ("There is no branch to switch to", ""),
            ("", Scope::Repositories) => (
                "No other recent repositories",
                "A repository is listed here once you have opened it.",
            ),
            ("", Scope::Moves) => ("There is nothing to go back to", ""),
            (_, Scope::Everything) => (
                "Nothing by that name",
                "A few letters of a command, a branch or a recent repository are enough.",
            ),
            (_, Scope::Branches) => (
                "No branch by that name",
                "Fetch, if somebody has only just pushed it.",
            ),
            (_, Scope::Repositories) => (
                "No recent repository by that name",
                "Open its folder, or drop it on the window.",
            ),
            (_, Scope::Moves) => ("Nothing by that name", ""),
        };
        div()
            .debug_selector(|| "palette-empty".to_owned())
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .px_6()
            .py_8()
            .child(
                svg()
                    .path(icons::CAIRN)
                    .size(px(24.))
                    .mb_2()
                    .text_color(palette.muted.opacity(0.6)),
            )
            .child(title)
            .when(!help.is_empty(), |empty| {
                empty.child(div().text_color(palette.muted).child(help))
            })
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let window_height = f32::from(window.viewport_size().height);
        // As much stays free under it as beside a dialog that fills the window.
        let most = (window_height - TOP - SEARCH_HEIGHT - 24.).clamp(ROW_HEIGHT, MOST_HEIGHT);
        self.room = most;
        let list = (!self.lines.is_empty()).then(|| {
            div()
                .id("palette-list")
                .role(Role::ListBox)
                .relative()
                .h(px(self.whole().min(self.room)))
                .overflow_hidden()
                .children(self.highlight(cx))
                .child(
                    v_virtual_list(
                        cx.entity(),
                        "palette-lines",
                        self.heights.clone(),
                        |this, lines, _, cx| lines.map(|ix| this.line(ix, cx)).collect::<Vec<_>>(),
                    )
                    .p(px(INSET))
                    .track_scroll(&self.scroll),
                )
                .child(Scrollbar::vertical(&self.scroll))
        });
        div()
            .debug_selector(|| "command-palette".to_owned())
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select_by(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.select_by(-1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                if let Some(selected) = this.selected {
                    this.choose(selected, window, cx);
                }
            }))
            // What was typed goes first, and then the palette.
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                if this.typed.is_empty() {
                    cx.propagate();
                    return;
                }
                this.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.search("", cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(SEARCH_HEIGHT))
                    .px(px(INSET + 10.))
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        Input::new(&self.input)
                            .appearance(false)
                            .p_0()
                            .text_size(rems(1.))
                            .prefix(
                                Icon::new(IconName::Search)
                                    .size(px(15.))
                                    .text_color(palette.muted),
                            ),
                    ),
            )
            .children(list)
            .children(self.lines.is_empty().then(|| self.nothing(cx)))
    }
}
