//! The repositories checked out inside this one.

use cairn_repo::{Intent, LocalWrite, RepoPath, Submodule};
use gpui::{App, Window};
use gpui_component::menu::PopupMenu;

use super::dialogs::{Answers, Form, Verdict};
use super::menus::{copy, item};
use super::{Operations, command, count};
use crate::file_list::full_path;
use crate::icons::IconName;
use crate::refs_view;

/// Where a submodule stands, in a few words, or `None` when it is as this repository records it.
pub fn standing(submodule: &Submodule) -> Option<&'static str> {
    let Some(checkout) = &submodule.checkout else {
        return Some("not cloned");
    };
    if submodule.recorded.is_none() {
        Some("in conflict")
    } else if submodule.has_moved() {
        Some("moved")
    } else if checkout.changed {
        Some("changed")
    } else if checkout.untracked {
        Some("new files")
    } else {
        None
    }
}

impl Operations {
    /// Opens a submodule in a tab, or clones it first where it isn't there yet.
    pub fn open_submodule(&self, submodule: &Submodule, window: &mut Window, cx: &mut App) {
        if submodule.checkout.is_none() {
            self.update_submodules(vec![submodule.path.clone()], window, cx);
            return;
        }
        let path = self.repo.read(cx).workdir().map(|dir| {
            // One whose name this system can't have was never checked out here.
            full_path(dir, &submodule.path)
        });
        if let Some(Some(path)) = path {
            self.open_in_tab(&path, window, cx);
        }
    }

    /// What the user can do to a submodule.
    pub fn submodule_menu(&self, menu: PopupMenu, submodule: &Submodule, cx: &App) -> PopupMenu {
        let missing = submodule.checkout.is_none();
        let path = submodule.path.clone();
        let full = self.repo.read(cx).workdir();
        let full = full.and_then(|dir| full_path(dir, &submodule.path));
        let not_there = missing.then_some("It isn't cloned yet");
        let menu = item(IconName::ExternalLink, "Open in a tab")
            .key(refs_view::Activate)
            .unless(not_there)
            .run(menu, {
                let submodule = submodule.clone();
                self.does(move |this, window, cx| this.open_submodule(&submodule, window, cx))
            });
        let label = if missing {
            "Clone it"
        } else if submodule.has_moved() {
            "Go back to the recorded commit…"
        } else {
            "Update…"
        };
        let menu = item(IconName::RefreshCw, label).run(menu, {
            let path = path.clone();
            self.does(move |this, window, cx| {
                this.update_submodules(vec![path.clone()], window, cx);
            })
        });
        let menu = item(IconName::RefreshCw, "Update all…")
            .run(
                menu,
                self.does(|this, window, cx| this.update_submodules(Vec::new(), window, cx)),
            )
            .separator();
        let menu = match full {
            Some(full) => item(IconName::FolderOpen, "Show its folder")
                .run(menu, move |_, cx| cx.reveal_path(&full)),
            None => menu,
        };
        let menu = copy(menu, "Copy path", path.to_string());
        match &submodule.url {
            Some(url) => copy(menu, "Copy URL", url.clone()),
            None => menu,
        }
    }

    /// Checks out the commits this repository records in these submodules, or in all when there
    /// are none here. Asks first where another commit is checked out now.
    pub fn update_submodules(&self, paths: Vec<RepoPath>, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let updated: Vec<&Submodule> = repo
            .submodules()
            .iter()
            .filter(|submodule| paths.is_empty() || paths.contains(&submodule.path))
            .collect();
        if updated.is_empty() {
            self.tell("There are no submodules.", window, cx);
            return;
        }
        let moved: Vec<String> = updated
            .iter()
            .filter(|submodule| submodule.has_moved())
            .map(|submodule| {
                let at = submodule.checkout.as_ref().and_then(|c| c.at.as_ref());
                let short = |id: Option<&cairn_repo::Oid>| {
                    id.map_or("no commit".to_owned(), |id| id.short(7).to_owned())
                };
                let (at, to) = (short(at), short(submodule.recorded.as_ref()));
                format!("{}: {at} → {to}", submodule.path)
            })
            .collect();
        let missing = updated.iter().filter(|s| s.checkout.is_none()).count();
        let level = missing == 0 && moved.is_empty();
        // Nothing can be lost in one that isn't there, nor in those inside it.
        if missing == updated.len() {
            self.send(Intent::UpdateSubmodules {
                paths,
                recursive: true,
            });
            return;
        }
        let title = match &updated[..] {
            [one] => format!("Update {}", one.path),
            _ => format!("Update {}", count(updated.len(), "submodule")),
        };
        let this = self.clone();
        let check = {
            let paths = paths.clone();
            move |answers: &Answers, _: &App| {
                let mut verdict = Verdict::ready("Update").command(Some(
                    command::update_submodules(&paths, answers.on("inner")),
                ));
                if !moved.is_empty() {
                    verdict = verdict.list(moved.clone()).warn(
                        "These go back to the commit recorded here, on no branch. Commits made \
                         there that no branch has are left behind.",
                    );
                }
                if missing > 0 {
                    verdict = verdict.note(if missing == 1 {
                        "1 that isn't here yet is cloned.".to_owned()
                    } else {
                        format!("{missing} that aren't here yet are cloned.")
                    });
                }
                if level {
                    verdict = verdict.note("All are at the commit recorded here already.");
                }
                if answers.on("inner") {
                    verdict = verdict.warn(
                        "Cairn doesn't look into the inner ones, so it can't say which of them \
                         would move.",
                    );
                }
                verdict
            }
        };
        Form::new(title)
            .toggle("inner", "Update the submodules inside them too", false)
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.send(Intent::UpdateSubmodules {
                    paths: paths.clone(),
                    recursive: answers.on("inner"),
                });
            });
    }

    /// Takes each submodule's URL from `.gitmodules` again.
    pub fn sync_submodules(&self) {
        self.write(LocalWrite::SyncSubmodules { recursive: true });
    }
}
