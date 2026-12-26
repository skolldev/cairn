//! The dashboard: every open pull request of the user's repositories, by whose turn it is.
//!
//! What it lists, in which order and in which words is in [`order`]. This holds where the user is in
//! it: what they typed, the row the keyboard is on, and what still moves.

mod keys;
mod moves;
mod order;
mod page;
mod rows;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use cairn_forge::{Problem, PullId, Repository};
use gpui::{
    App, ClipboardItem, Context, DismissEvent, Entity, FocusHandle, Focusable, Global, Pixels,
    Point, Size, Subscription, WeakEntity, Window, point, prelude::*, px, size,
};
use gpui_component::VirtualListScrollHandle;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable as _};

use super::Pulls;
use crate::icons::IconName;
use crate::tabs::Tabs;
pub use keys::bind_keys;
use moves::{Highlight, Moves, Places, Spot};
use order::{Entry, Filter, Group, Notice};

/// How long nothing is said of a first reading: most are over by then.
const MOMENT: Duration = Duration::from_millis(400);
/// How often "2 minutes ago" is looked at again.
const MINUTE: Duration = Duration::from_secs(60);

/// One line of the list. Each kind has one height, so that where a row is needs no layout.
enum Line {
    Notice(usize),
    Heading {
        group: Group,
        count: usize,
        /// Nothing is above it that it has to stand clear of.
        first: bool,
    },
    Pull(Entry),
    /// Opens the rest of the last group, this many, or closes it again.
    More {
        hidden: usize,
    },
}

/// What the keyboard is on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Cursor {
    Pull(PullId),
    More,
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Notice(_) => rows::NOTICE,
            Line::Heading { first: true, .. } => rows::HEADING,
            Line::Heading { .. } => rows::HEADING + rows::APART,
            Line::Pull(_) => rows::ROW,
            Line::More { .. } => rows::MORE,
        }
    }

    fn cursor(&self) -> Option<Cursor> {
        match self {
            Line::Pull(pull) => Some(Cursor::Pull(pull.id.clone())),
            Line::More { .. } => Some(Cursor::More),
            Line::Notice(_) | Line::Heading { .. } => None,
        }
    }
}

/// A repository the list can be narrowed to.
struct Chip {
    repository: Repository,
    /// Its name, with its owner where two have the same.
    name: String,
    open: usize,
    yours: usize,
}

/// Why there is no row to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Blank {
    /// The first answers are on their way.
    Looking,
    /// None of the user's repositories is on a forge that Cairn knows.
    NoForge,
    /// Nothing could be read. The notices say why.
    Unread,
    /// There is no open pull request.
    Nothing,
    /// The filter hides them all.
    NoHit,
}

/// The branch a clone is on, as something to make a pull request of.
struct Offer {
    repository: Repository,
    name: String,
    folder: PathBuf,
    branch: String,
}

struct OpenMenu {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    _dismissed: Subscription,
}

/// The repository the list was narrowed to when the user left it, as for a review.
#[derive(Default)]
struct Left(Option<Repository>);

impl Global for Left {}

pub struct Dashboard {
    pulls: Entity<Pulls>,
    tabs: WeakEntity<Tabs>,
    focus: FocusHandle,
    filter: Entity<InputState>,
    only: Option<Repository>,
    /// The user asked for the whole of a long last group.
    whole: bool,
    lines: Vec<Line>,
    /// Where each line starts in the whole list, and where the last one ends.
    tops: Vec<f32>,
    heights: Rc<Vec<Size<Pixels>>>,
    notices: Vec<Notice>,
    chips: Vec<Chip>,
    /// The branch each clone is on, by its folder.
    branches: HashMap<PathBuf, String>,
    asked_branches: Vec<PathBuf>,
    cursor: Option<Cursor>,
    /// The user has moved the cursor. Until then it stays on the first row, whatever comes in.
    chosen: bool,
    scroll: VirtualListScrollHandle,
    moves: Moves,
    highlight: Highlight,
    menu: Option<OpenMenu>,
    /// A first reading takes long enough to say so.
    slow: bool,
    _subscriptions: Vec<Subscription>,
}

impl Dashboard {
    pub fn new(
        pulls: Entity<Pulls>,
        tabs: WeakEntity<Tabs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter")
                .clean_on_escape()
        });
        let subscriptions = vec![
            cx.observe(&pulls, |this, _, cx| this.news(cx)),
            cx.subscribe_in(&filter, window, |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    // What was typed is looked for from the top.
                    this.chosen = false;
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    this.list(cx);
                }
                InputEvent::PressEnter { .. } => this.activate(window, cx),
                _ => {}
            }),
            // Whoever comes back to the window sees what has happened meanwhile.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.pulls.update(cx, |pulls, cx| pulls.look(cx));
                }
            }),
        ];
        pulls.update(cx, |pulls, cx| pulls.watch(cx));
        cx.on_release(|this, cx| {
            this.pulls.update(cx, |pulls, _| pulls.unwatch());
            cx.set_global(Left(this.only.take()));
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MOMENT).await;
            let _ = this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            });
            loop {
                cx.background_executor().timer(MINUTE).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Self {
            pulls,
            tabs,
            focus: cx.focus_handle().tab_stop(true),
            filter,
            only: cx.default_global::<Left>().0.clone(),
            whole: false,
            lines: Vec::new(),
            tops: Vec::new(),
            heights: Rc::default(),
            notices: Vec::new(),
            chips: Vec::new(),
            branches: HashMap::new(),
            asked_branches: Vec::new(),
            cursor: None,
            chosen: false,
            scroll: VirtualListScrollHandle::new(),
            moves: Moves::default(),
            highlight: Highlight::default(),
            menu: None,
            slow: false,
            _subscriptions: subscriptions,
        };
        this.news(cx);
        this
    }

    /// A forge has answered, or a list is being read.
    fn news(&mut self, cx: &mut Context<Self>) {
        self.ask_branches(cx);
        let before = self.places();
        self.relist(cx);
        let now = cx.background_executor().now();
        let top = -f32::from(self.scroll.offset().y);
        let room = f32::from(self.scroll.base_handle().bounds().size.height);
        self.moves
            .go(&before, &self.places(), top - rows::ROW..top + room, now);
        cx.notify();
    }

    /// The user wants to see something else of the list.
    fn list(&mut self, cx: &mut Context<Self>) {
        self.moves.stop();
        self.relist(cx);
        cx.notify();
    }

    fn places(&self) -> Places {
        let mut group = Group::Yours;
        let mut places = Places::new();
        for (line, top) in self.lines.iter().zip(&self.tops) {
            match line {
                Line::Heading { group: own, .. } => {
                    group = *own;
                    places.insert(Spot::Heading(group), (group, *top));
                }
                Line::Pull(pull) => {
                    places.insert(Spot::Pull(pull.id.clone()), (group, *top));
                }
                _ => {}
            }
        }
        places
    }

    /// Lays the list out anew, with the cursor on what it was on.
    fn relist(&mut self, cx: &mut Context<Self>) {
        let at = self.at();
        let pulls = self.pulls.read(cx);
        let repositories: Vec<&Repository> = (pulls.places().unwrap_or_default().iter())
            .map(|place| &place.repository)
            .collect();
        if pulls.places().is_some()
            && self
                .only
                .as_ref()
                .is_some_and(|only| !repositories.contains(&only))
        {
            self.only = None;
        }
        let shown =
            |repository: &Repository| self.only.as_ref().is_none_or(|only| only == repository);
        let filter = Filter::new(&self.filter.read(cx).value());

        let mut chips = Vec::new();
        let mut entries = Vec::new();
        let mut failed: Vec<(&Repository, &Problem, Option<i64>)> = Vec::new();
        for repository in &repositories {
            let Some(list) = pulls.list(repository) else {
                continue;
            };
            if let Some(problem) = &list.problem {
                failed.push((repository, problem, list.read));
            }
            let Some(own) = &list.pulls else {
                continue;
            };
            let twin = |other: &&&Repository| other.name == repository.name;
            chips.push(Chip {
                repository: (*repository).clone(),
                name: match repositories.iter().filter(twin).count() {
                    1 => repository.name.clone(),
                    _ => repository.full_name(),
                },
                open: own.len(),
                yours: (own.iter())
                    .filter(|pull| Group::of(pull) == Group::Yours)
                    .count(),
            });
            if shown(repository) {
                entries.extend(Entry::all(own).filter(|pull| filter.takes(pull)));
            }
        }
        // One with nothing open is nothing to narrow the list to.
        chips.retain(|chip| chip.open > 0);
        chips.sort_by_key(|chip| std::cmp::Reverse((chip.yours, chip.open)));
        let notices = order::notices(failed.into_iter().filter(|(own, ..)| shown(own)));

        let mut lines: Vec<Line> = (0..notices.len()).map(Line::Notice).collect();
        for (group, mut own) in order::arrange(entries) {
            let count = own.len();
            lines.push(Line::Heading {
                group,
                count,
                first: lines.is_empty(),
            });
            let back = match filter.is_empty() {
                true => order::kept_back(group, count),
                false => 0,
            };
            let hidden = if self.whole { 0 } else { back };
            own.truncate(count - hidden);
            lines.extend(own.into_iter().map(Line::Pull));
            if back > 0 {
                lines.push(Line::More { hidden });
            }
        }
        self.notices = notices;
        self.chips = chips;
        self.lines = lines;
        let mut end = 0.;
        self.tops = std::iter::once(0.)
            .chain(self.lines.iter().map(|line| {
                end += line.height();
                end
            }))
            .collect();
        self.heights = Rc::new(
            (self.lines.iter())
                .map(|line| size(px(0.), px(line.height())))
                .collect(),
        );

        // When its row is gone, the cursor takes the one now in its place.
        if !self.chosen || self.at().is_none() {
            let from = at.filter(|_| self.chosen).unwrap_or(0);
            let next = (self.lines.iter().skip(from).find_map(Line::cursor))
                .or_else(|| self.lines.iter().rev().find_map(Line::cursor));
            self.cursor = next;
        }
        self.highlight.stay(self.at().map(|at| self.tops[at]));
    }

    /// The line the cursor is on.
    fn at(&self) -> Option<usize> {
        let cursor = self.cursor.as_ref()?;
        (self.lines.iter()).position(|line| match (line, cursor) {
            (Line::Pull(pull), Cursor::Pull(id)) => pull.id == *id,
            (Line::More { .. }, Cursor::More) => true,
            _ => false,
        })
    }

    fn current(&self) -> Option<&Entry> {
        match &self.lines[self.at()?] {
            Line::Pull(pull) => Some(pull),
            _ => None,
        }
    }

    fn go_to(&mut self, line: usize, cx: &mut Context<Self>) {
        self.cursor = self.lines[line].cursor();
        self.chosen = true;
        let now = cx.background_executor().now();
        self.highlight.go(self.tops[line], now);
        // The first of a group brings the group's name along, and the first of all everything above.
        let first = !(self.lines[..line].iter()).any(|line| line.cursor().is_some());
        let from = match line.checked_sub(1) {
            _ if first => 0,
            Some(above) if self.lines[above].cursor().is_none() => above,
            _ => line,
        };
        let room = f32::from(self.scroll.base_handle().bounds().size.height);
        if room > 0. {
            let scrolled = -f32::from(self.scroll.offset().y);
            let end = self.tops[line + 1] + rows::APART;
            let scrolled = scrolled.max(end - room).min(self.tops[from]);
            self.scroll.set_offset(point(px(0.), px(-scrolled)));
        }
        cx.notify();
    }

    /// Moves the cursor by this many rows, as far as there are any.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let stops: Vec<usize> = (0..self.lines.len())
            .filter(|ix| self.lines[*ix].cursor().is_some())
            .collect();
        let Some(last) = stops.len().checked_sub(1) else {
            return;
        };
        let at = self
            .at()
            .and_then(|at| stops.iter().position(|ix| *ix == at));
        let next = at.map_or(0, |at| at.saturating_add_signed(by).min(last));
        self.go_to(stops[next], cx);
    }

    /// How many rows a page is.
    fn page(&self) -> isize {
        let room = f32::from(self.scroll.base_handle().bounds().size.height);
        ((room / rows::ROW) as isize - 2).max(1)
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.cursor.clone().filter(|_| self.at().is_some()) {
            Some(Cursor::Pull(pull)) => self.open(pull, window, cx),
            Some(Cursor::More) => self.show_whole(cx),
            None => {}
        }
    }

    fn open(&mut self, pull: PullId, window: &mut Window, cx: &mut Context<Self>) {
        self.in_tabs(window, cx, |tabs, window, cx| {
            tabs.open_pull(pull, window, cx)
        });
    }

    /// Deferred, because the tabs look at this page while it is asked.
    fn in_tabs(
        &self,
        window: &mut Window,
        cx: &mut App,
        run: impl FnOnce(&mut Tabs, &mut Window, &mut Context<Tabs>) + 'static,
    ) {
        let tabs = self.tabs.clone();
        window.defer(cx, move |window, cx| {
            let _ = tabs.update(cx, |tabs, cx| run(tabs, window, cx));
        });
    }

    fn show_whole(&mut self, cx: &mut Context<Self>) {
        let at = self.at();
        self.whole = !self.whole;
        self.list(cx);
        // The first of those that have come, where the line was that brought them.
        if let Some(at) = at.filter(|at| self.whole && *at < self.lines.len()) {
            self.go_to(at, cx);
        }
    }

    fn narrow(&mut self, only: Option<Repository>, cx: &mut Context<Self>) {
        self.only = only;
        self.chosen = false;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.list(cx);
    }

    fn step_repository(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.chips.len() < 2 {
            return;
        }
        // All of them is a stop too, before the first.
        let count = self.chips.len() + 1;
        let at = (self.chips.iter())
            .position(|chip| Some(&chip.repository) == self.only.as_ref())
            .map_or(0, |ix| ix + 1);
        let next = (at + if forward { 1 } else { count - 1 }) % count;
        let only = (next.checked_sub(1)).map(|ix| self.chips[ix].repository.clone());
        self.narrow(only, cx);
    }

    fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| {
            filter.focus(window, cx);
            filter.select_all(window, cx);
        });
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_value("", window, cx));
        window.focus(&self.focus, cx);
        self.narrow(None, cx);
    }

    fn read_again(&mut self, cx: &mut Context<Self>) {
        self.pulls.update(cx, |pulls, cx| pulls.refresh(cx));
    }

    /// `None` when there are rows.
    fn blank(&self, cx: &App) -> Option<Blank> {
        if self.lines.iter().any(|line| matches!(line, Line::Pull(_))) {
            return None;
        }
        let pulls = self.pulls.read(cx);
        let places = pulls.places();
        if places.is_some_and(<[_]>::is_empty) {
            return Some(Blank::NoForge);
        }
        if pulls.all().next().is_some() {
            return Some(Blank::NoHit);
        }
        let lists: Vec<_> = (places.unwrap_or_default().iter())
            .filter_map(|place| pulls.list(&place.repository))
            .collect();
        // One without an answer of either kind yet may still have some.
        let waits = lists.iter().any(|list| list.at.is_none());
        Some(if places.is_none() || waits {
            Blank::Looking
        } else if lists.iter().any(|list| list.pulls.is_some()) {
            Blank::Nothing
        } else {
            Blank::Unread
        })
    }

    /// Looks which branch each clone is on, whenever other clones have pull requests.
    fn ask_branches(&mut self, cx: &mut Context<Self>) {
        let places = self.pulls.read(cx).places().unwrap_or_default().iter();
        let folders: Vec<PathBuf> = places.map(|place| place.folder.clone()).collect();
        if folders == self.asked_branches {
            return;
        }
        self.asked_branches.clone_from(&folders);
        let found = cx.background_executor().spawn(async move {
            let branch = |folder: PathBuf| Some((cairn_repo::branch_in(&folder)?, folder));
            (folders.into_iter().filter_map(branch))
                .map(|(branch, folder)| (folder, branch))
                .collect()
        });
        cx.spawn(async move |this, cx| {
            let branches = found.await;
            let _ = this.update(cx, |this, cx| {
                this.branches = branches;
                cx.notify();
            });
        })
        .detach();
    }

    /// What a pull request could be made of: each clone's branch.
    fn offers(&self, cx: &App) -> Vec<Offer> {
        let pulls = self.pulls.read(cx);
        (pulls.places().unwrap_or_default().iter())
            .filter(|place| (self.only.as_ref()).is_none_or(|only| *only == place.repository))
            .filter_map(|place| {
                Some(Offer {
                    repository: place.repository.clone(),
                    name: place.repository.name.clone(),
                    folder: place.folder.clone(),
                    branch: self.branches.get(&place.folder)?.clone(),
                })
            })
            .collect()
    }

    /// Opens the menu of the pull request on a line, at `at`.
    fn open_menu(
        &mut self,
        line: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Line::Pull(pull)) = self.lines.get(line) else {
            return;
        };
        let pull = pull.clone();
        self.go_to(line, cx);
        window.focus(&self.focus, cx);
        let (focus, this) = (self.focus.clone(), cx.weak_entity());
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let id = pull.id.clone();
            let url = id.repository.web_pull(id.number);
            let (link, branch) = (url.clone(), pull.source.name.clone());
            let item = |icon: IconName, label: String| {
                PopupMenuItem::new(label).icon(Icon::new(icon).small().opacity(0.65))
            };
            menu.action_context(focus)
                .item(
                    item(IconName::GitPullRequest, "Review".to_owned())
                        .action(Box::new(keys::Activate))
                        .on_click(move |_, window, cx| {
                            let id = id.clone();
                            let _ = this.update(cx, |this, cx| this.open(id, window, cx));
                        }),
                )
                .item(
                    item(
                        IconName::ExternalLink,
                        format!("Open on {}", pull.id.repository.site.name()),
                    )
                    .action(Box::new(keys::OpenOnSite))
                    .on_click(move |_, _, cx| cx.open_url(&url)),
                )
                .separator()
                .item(
                    item(IconName::Copy, "Copy link".to_owned())
                        .action(Box::new(keys::CopyLink))
                        .on_click(move |_, _, cx| copy(link.clone(), cx)),
                )
                .item(
                    item(IconName::GitBranch, "Copy branch name".to_owned())
                        .on_click(move |_, _, cx| copy(branch.clone(), cx)),
                )
        });
        window.focus(&menu.focus_handle(cx), cx);
        let dismissed = cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            if this.menu.as_ref().is_some_and(|open| open.menu == menu) {
                this.menu = None;
                cx.notify();
            }
        });
        self.menu = Some(OpenMenu {
            menu,
            at,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    /// The same below the row the cursor is on.
    fn menu_at_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(line) = self.at() else {
            return;
        };
        let list = self.scroll.base_handle().bounds();
        let below = px(self.tops[line + 1]) + self.scroll.offset().y;
        let y = list.origin.y + below.clamp(px(0.), list.size.height);
        let x = list.origin.x + rows::margin(list.size.width) + px(44.);
        self.open_menu(line, point(x, y), window, cx);
    }
}

fn copy(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

impl Focusable for Dashboard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
