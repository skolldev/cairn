//! What the keyboard does in the sidebar.

use gpui::{
    App, Context, Div, InteractiveElement as _, KeyBinding, Stateful, Window, actions, point, px,
};
use gpui_component::menu::ShowContextMenu;

use super::{ROW_HEIGHT, RefsView, Row};

actions!(
    sidebar,
    [
        /// Switches to a branch, or opens and closes a folder.
        Activate,
        Rename,
        Delete,
        Next,
        Previous,
        First,
        Last,
        ExtendNext,
        ExtendPrevious,
        /// Opens a folder, or goes into an open one.
        Expand,
        /// Closes a folder, or goes out of it.
        Collapse,
        Filter,
        Deselect,
    ]
);

const CONTEXT: &str = "Sidebar";

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("enter", Activate, context),
        KeyBinding::new("f2", Rename, context),
        KeyBinding::new("backspace", Delete, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("shift-down", ExtendNext, context),
        KeyBinding::new("shift-up", ExtendPrevious, context),
        KeyBinding::new("right", Expand, context),
        KeyBinding::new("left", Collapse, context),
        KeyBinding::new("/", Filter, context),
        KeyBinding::new("escape", Deselect, context),
    ]);
}

impl RefsView {
    /// Makes `list` the element these keys work in.
    pub(super) fn on_keys(&self, list: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        list.key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &Activate, window, cx| {
                if let Some(ix) = view.at() {
                    view.activate(ix, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &Rename, window, cx| view.rename(window, cx)))
            .on_action(cx.listener(|view, _: &Delete, window, cx| view.delete(window, cx)))
            .on_action(cx.listener(|view, _: &Next, _, cx| {
                let next = view.at().map_or(0, |ix| ix + 1);
                view.go_to(next, cx);
            }))
            .on_action(cx.listener(|view, _: &Previous, _, cx| {
                let previous = view.at().map_or(0, |ix| ix.saturating_sub(1));
                view.go_to(previous, cx);
            }))
            .on_action(cx.listener(|view, _: &First, _, cx| view.go_to(0, cx)))
            .on_action(cx.listener(|view, _: &Last, _, cx| {
                view.go_to(view.rows.len().saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|view, _: &ExtendNext, _, cx| {
                view.extend_to(view.at().map_or(0, |ix| ix + 1), cx);
            }))
            .on_action(cx.listener(|view, _: &ExtendPrevious, _, cx| {
                view.extend_to(view.at().map_or(0, |ix| ix.saturating_sub(1)), cx);
            }))
            .on_action(cx.listener(|view, _: &Expand, _, cx| view.expand(cx)))
            .on_action(cx.listener(|view, _: &Collapse, _, cx| view.collapse(cx)))
            .on_action(cx.listener(|view, _: &Filter, window, cx| view.focus_filter(window, cx)))
            .on_action(cx.listener(|view, _: &Deselect, _, cx| {
                // One selected row stays: the next Escape is for the rest of the window.
                if view.selected.len() < 2 {
                    cx.propagate();
                    return;
                }
                view.selected = view.cursor.iter().cloned().collect();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &ShowContextMenu, window, cx| {
                view.menu_at_cursor(window, cx);
            }))
    }

    fn at(&self) -> Option<usize> {
        self.row_of(self.cursor.as_deref()?)
    }

    fn expand(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.at() else {
            return;
        };
        let row = &self.rows[ix];
        let (Row::Section { open, .. } | Row::Folder { open, .. }) = row else {
            return;
        };
        if !*open {
            let id = row.id();
            self.toggle(&id, cx);
            return;
        }
        // Into it, unless it is empty.
        let depth = row.depth();
        if self.rows.get(ix + 1).is_some_and(|row| row.depth() > depth) {
            self.go_to(ix + 1, cx);
        }
    }

    fn collapse(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.at() else {
            return;
        };
        let row = &self.rows[ix];
        let open = matches!(
            row,
            Row::Section { open: true, .. } | Row::Folder { open: true, .. }
        );
        if open && !self.filtering(cx) {
            let id = row.id();
            self.toggle(&id, cx);
            return;
        }
        let depth = row.depth();
        let outer = self.rows[..ix].iter().rposition(|row| row.depth() < depth);
        if let Some(outer) = outer {
            self.go_to(outer, cx);
        }
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.at().map(|ix| &self.rows[ix]) else {
            return;
        };
        let operations = self.operations.clone();
        if let Some(branch) = row.local_branch() {
            operations.rename_branch(&branch, window, cx);
        } else if let Some(remote) = self.remote_of(row) {
            operations.rename_remote(&remote, window, cx);
        }
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let operations = self.operations.clone();
        let branches = self.selected_branches();
        if branches.len() > 1 {
            operations.delete_branches(&branches, window, cx);
            return;
        }
        let Some(row) = self.at().map(|ix| self.rows[ix].clone()) else {
            return;
        };
        if let Row::Worktree(worktree) = &row {
            if operations.can_remove(worktree).is_ok() {
                operations.remove_worktree(worktree, window, cx);
            }
        } else if let Some(branch) = row.local_branch() {
            operations.delete_branch(&branch, window, cx);
        } else if let Some(remote) = row.remote_branch() {
            operations.delete_remote_branch(&remote, window, cx);
        } else if let Some(tag) = row.name() {
            operations.delete_tag(tag.short(), window, cx);
        } else if let Some(stash) = row.stash() {
            operations.drop_stash(stash, window, cx);
        } else if let Some(remote) = self.remote_of(&row) {
            operations.remove_remote(&remote, window, cx);
        }
    }

    /// Opens the cursor's menu under its row.
    fn menu_at_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.at() else {
            return;
        };
        let list = self.scroll.0.borrow().base_handle.clone();
        let bounds = list.bounds();
        let below = px(ROW_HEIGHT * (ix + 1) as f32) + list.offset().y;
        let y = bounds.origin.y + below.max(px(0.)).min(bounds.size.height);
        self.open_row_menu(ix, point(bounds.origin.x + px(24.), y), window, cx);
    }
}
