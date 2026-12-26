//! What the user can do to a row: its context menu, and what a double click does.

use gpui::{
    AnyElement, App, Context, DismissEvent, Entity, IntoElement, ParentElement, Pixels, Point,
    Subscription, Window, anchored, deferred, div, point, px,
};
use gpui_component::menu::{PopupMenu, ShowContextMenu};

use super::GraphView;
use super::badges::{Badge, Kind};
use super::commits::Key;
use super::scroll::ROW;
use crate::actions;
use crate::operations::Operations;
use crate::selection::Selected;

pub struct OpenMenu {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    _dismissed: Subscription,
}

/// The menu of whatever `badge` stands for.
fn badge_menu(menu: PopupMenu, badge: &Badge, operations: &Operations, cx: &App) -> PopupMenu {
    match (&badge.name, &badge.stash) {
        (Some(name), _) => operations.ref_menu(menu, name, cx),
        (None, Some(stash)) => operations.stash_menu(menu, stash, cx),
        (None, None) => menu,
    }
}

/// One submenu for each of these badges, and for the remote branches they stand for too.
fn badge_menus(
    mut menu: PopupMenu,
    badges: Vec<Badge>,
    operations: &Operations,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for badge in badges {
        let remotes = badge.level_with.clone();
        if badge.name.is_some() || badge.stash.is_some() {
            let operations = operations.clone();
            let label = badge.label.clone();
            menu = menu.submenu(label, window, cx, move |menu, _, cx| {
                badge_menu(menu, &badge, &operations, cx)
            });
        }
        for name in remotes {
            let operations = operations.clone();
            menu = menu.submenu(name.short().to_owned(), window, cx, move |menu, _, cx| {
                operations.ref_menu(menu, &name, cx)
            });
        }
    }
    menu
}

impl GraphView {
    /// Opens the menu `build` fills, unless it leaves it empty.
    fn open_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
    ) {
        let focus = self.focus.clone();
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            // All of it, as long as the window has the room.
            let most = window.viewport_size().height - gpui::px(16.);
            build(menu.action_context(focus).max_h(most), window, cx)
        });
        if menu.read(cx).is_empty() {
            return;
        }
        window.focus(&gpui::Focusable::focus_handle(menu.read(cx), cx), cx);
        let dismissed = cx.subscribe(&menu, |view, _, _: &DismissEvent, cx| {
            view.menu = None;
            cx.notify();
        });
        self.menu = Some(OpenMenu {
            menu,
            at,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    /// The menu of the selected row.
    pub(super) fn open_row_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let operations = self.operations.clone();
        match self.selected.clone() {
            Selected::WorkingTree => {
                let changes = operations.repo().read(cx).changes();
                if changes.is_none_or(|changes| changes == Default::default()) {
                    return;
                }
                self.open_menu(at, window, cx, |menu, _, _| {
                    menu.menu(
                        "Write commit message",
                        Box::new(actions::FocusCommitMessage),
                    )
                    .menu("Stage all changes", Box::new(actions::StageAll))
                    .menu("Stash changes…", Box::new(actions::StashChanges))
                });
            }
            Selected::Comparison(_) | Selected::Pull(_) | Selected::NewPull(_) => {}
            Selected::Commit(commit) => {
                let badges = self.badges.get(&Key::of(&commit)).to_vec();
                // A stash is a commit only to git.
                if let Some(stash) = badges.iter().find(|badge| badge.stash.is_some()) {
                    self.open_badge_menu(stash, at, window, cx);
                    return;
                }
                self.open_menu(at, window, cx, |menu, window, cx| {
                    let menu = operations.commit_menu(menu, &commit, cx);
                    if badges.is_empty() {
                        return menu;
                    }
                    badge_menus(menu.separator(), badges, &operations, window, cx)
                });
            }
        }
    }

    pub(super) fn open_badge_menu(
        &mut self,
        badge: &Badge,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let operations = self.operations.clone();
        self.open_menu(at, window, cx, |menu, _, cx| {
            badge_menu(menu, badge, &operations, cx)
        });
    }

    /// The menu of a row's badges that didn't fit.
    pub(super) fn open_badges_menu(
        &mut self,
        badges: Vec<Badge>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let operations = self.operations.clone();
        self.open_menu(at, window, cx, |menu, window, cx| {
            badge_menus(menu, badges, &operations, window, cx)
        });
    }

    /// The keyboard's way to the menu: it opens at the selected row.
    pub(super) fn open_menu_of_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.selected_row() else {
            return;
        };
        self.scroll.reveal(row);
        let viewport = self.scroll.viewport();
        let below = self.scroll.row_top(row) + ROW;
        let at = viewport.origin + point(px(self.lanes.shown()), px(below));
        self.open_row_menu(at, window, cx);
    }

    pub(super) fn show_context_menu(
        &mut self,
        _: &ShowContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_menu_of_selected(window, cx);
    }

    pub(super) fn menu_layer(&self) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let menu = anchored()
            .position(open.at)
            .snap_to_window_with_margin(px(8.))
            .child(open.menu.clone());
        Some(
            deferred(div().child(menu))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// Goes to the branch or tag the user double-clicked.
    pub(super) fn switch_to_badge(
        &mut self,
        badge: &Badge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if badge.kind != Kind::Current
            && let Some(name) = &badge.name
        {
            self.operations.check_out(name, window, cx);
        }
    }

    /// Goes to the selected commit: to the branch there if there is one, and otherwise away from
    /// any branch, which is asked about first. HEAD is on it already, or it is a stash, which is
    /// no place to be: then nothing happens.
    pub(super) fn switch_to_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let commit = match self.selected.clone() {
            Selected::WorkingTree => {
                window.dispatch_action(Box::new(actions::FocusCommitMessage), cx);
                return;
            }
            Selected::Commit(commit) => commit,
            Selected::Comparison(_) | Selected::Pull(_) | Selected::NewPull(_) => return,
        };
        let badges = self.badges.get(&Key::of(&commit)).to_vec();
        let stays = |badge: &Badge| matches!(badge.kind, Kind::Current | Kind::Stash);
        if badges.iter().any(stays) {
            return;
        }
        let of = |kind: Kind| -> Vec<&Badge> {
            badges.iter().filter(|badge| badge.kind == kind).collect()
        };
        match (&of(Kind::Local)[..], &of(Kind::Remote)[..]) {
            ([branch], _) | ([], [branch]) => self.switch_to_badge(branch, window, cx),
            // Two branches here leave it open which one is meant.
            _ => self.operations.check_out_commit(commit, window, cx),
        }
    }
}
