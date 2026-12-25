//! The rows of what is somewhere else on the disk: the other worktrees, and the submodules. Each
//! opens in a tab.

use cairn_repo::{Submodule, Worktree};
use gpui::{Context, Div, Stateful, Window, div, prelude::*};

use super::RefsView;
use super::row::{aside, described, icon, marked, marked_label};
use super::rows::{Row, matched};
use crate::icons::IconName;
use crate::operations::{checked_out, standing};
use crate::recent::repo_name;
use crate::theme::ActivePalette;

impl RefsView {
    /// Opens the worktree or the submodule of this row. Returns whether it is one.
    pub(super) fn activate_place(
        &mut self,
        row: &Row,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let operations = self.operations.clone();
        match row {
            Row::Worktree(worktree) => operations.open_worktree(worktree, window, cx),
            Row::Submodule(submodule) => operations.open_submodule(submodule, window, cx),
            _ => return false,
        }
        true
    }

    pub(super) fn worktree_row(
        &self,
        element: Stateful<Div>,
        worktree: &Worktree,
        needle: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = cx.palette().clone();
        let (kind, color) = if worktree.prunable.is_some() {
            (IconName::TriangleAlert, palette.warning)
        } else if worktree.is_current {
            (IconName::CircleDot, palette.accent)
        } else {
            (IconName::FolderTree, palette.muted)
        };
        let locked = worktree.locked.as_ref().map(|reason| {
            if reason.is_empty() {
                "Locked".to_owned()
            } else {
                format!("Locked: {reason}")
            }
        });
        let gone = worktree.prunable.is_some();
        let lines = [
            Some(worktree.path.display().to_string()),
            worktree
                .is_current
                .then(|| "The one that is open".to_owned()),
            Some(format!("Has {}", checked_out(worktree))),
            gone.then(|| "Its folder is gone".to_owned()),
            locked.clone(),
        ];
        let selector = format!("sidebar:locked:{}", worktree.path.display());
        let name = repo_name(&worktree.path);
        // Its name is what tells it from the others, so what it has gives way first.
        let mut has = aside(
            if gone {
                "folder gone".to_owned()
            } else {
                checked_out(worktree)
            },
            cx,
        );
        has.style().flex_shrink = Some(10_000.);
        element
            .when(worktree.is_current, |row| {
                row.text_color(cx.palette().accent)
            })
            .child(icon(kind, color))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .map(|label| match matched(&name, &name, needle) {
                        Some(found) => label.child(marked(name.clone(), found, cx)),
                        None => label.child(name.clone()),
                    }),
            )
            .child(div().flex_1())
            .children(locked.map(|_| {
                div()
                    .debug_selector(|| selector)
                    .flex_none()
                    .child(icon(IconName::Lock, palette.muted))
            }))
            .child(
                has.min_w_0()
                    .truncate()
                    .when(gone, |has| has.text_color(palette.warning)),
            )
            .when(self.menu.is_none(), |row| {
                row.tooltip(described(lines.into_iter().flatten().collect()))
            })
    }

    pub(super) fn submodule_row(
        &self,
        element: Stateful<Div>,
        submodule: &Submodule,
        needle: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = cx.palette().clone();
        let standing = standing(submodule);
        let short = |id: &cairn_repo::Oid| id.short(7).to_owned();
        let recorded = submodule.recorded.as_ref().map(short);
        let at = submodule.checkout.as_ref().and_then(|c| c.at.as_ref());
        let lines = [
            Some(submodule.path.to_string()),
            submodule.url.clone(),
            match (&submodule.checkout, &recorded) {
                (None, _) => Some("Not cloned yet".to_owned()),
                (_, None) => Some("The commits to have here are in conflict".to_owned()),
                (_, Some(recorded)) if submodule.has_moved() => Some(format!(
                    "At {}, and {recorded} is recorded here",
                    at.map_or("no commit".to_owned(), short)
                )),
                (_, Some(recorded)) => Some(format!("At {recorded}, as recorded")),
            },
            (submodule.checkout.as_ref())
                .filter(|checkout| checkout.changed || checkout.untracked)
                .map(|_| "Has uncommitted changes".to_owned()),
        ];
        let there = submodule.checkout.is_some();
        let path = submodule.path.to_string();
        let selector = format!(
            "sidebar:submodule:{}:{}",
            submodule.path,
            standing.unwrap_or("level")
        );
        element
            .when(!there, |row| row.text_color(palette.muted))
            .child(icon(IconName::Package, palette.muted))
            .child(marked_label(&path, &path, needle, cx))
            .child(
                aside(standing.unwrap_or_default(), cx)
                    .debug_selector(|| selector)
                    .text_color(match standing {
                        Some("in conflict") => palette.conflicted,
                        Some("not cloned") | None => palette.muted,
                        Some(_) => palette.modified,
                    }),
            )
            .when(self.menu.is_none(), |row| {
                row.tooltip(described(lines.into_iter().flatten().collect()))
            })
    }
}
