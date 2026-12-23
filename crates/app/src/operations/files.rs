//! What the user can do with one file beyond its diff, and with two commits side by side.

use cairn_repo::{BlameRequest, FileHistoryRequest, LocalWrite, Oid, RefEntry, RefName, RepoPath};
use gpui::{App, Window};
use gpui_component::menu::PopupMenu;

use super::dialogs::{Answers, Form, Verdict};
use super::menus::item;
use super::{Operations, command};
use crate::actions::{BlameFile, FileHistory};
use crate::file_list::FileItem;
use crate::icons::IconName;
use crate::reach;
use crate::selection::{Compare, End};

impl Operations {
    /// Opens the commits that changed a file: those up to `from`, or up to HEAD.
    pub fn file_history(&self, path: RepoPath, from: Option<Oid>, cx: &mut App) {
        let request = FileHistoryRequest { path, from };
        (self.selection).update(cx, |selection, cx| selection.open_history(request, cx));
    }

    /// Opens a file's blame, as it is in the commit `at` or in the working tree. `line` counts
    /// from 0.
    pub fn blame(&self, path: RepoPath, at: Option<Oid>, line: Option<usize>, cx: &mut App) {
        let request = BlameRequest {
            path,
            at,
            ignore_whitespace: false,
        };
        (self.selection).update(cx, |selection, cx| selection.open_blame(request, line, cx));
    }

    /// History and Blame, for the menu of a list of files: those of the commit `at`, or of the
    /// working tree.
    pub fn file_items(&self, menu: PopupMenu, files: &[FileItem], at: Option<&Oid>) -> PopupMenu {
        let [file] = files else {
            return menu;
        };
        let untracked = file.is_untracked().then_some("git doesn't track it");
        let deleted = (file.letter == 'D').then_some("It is deleted");
        let (path, commit) = (file.path.clone(), at.cloned());
        let menu = item(IconName::FileClock, "File history")
            .key(FileHistory)
            .unless(untracked)
            .run(menu, {
                let (path, commit) = (path.clone(), commit.clone());
                self.does(move |this, _, cx| this.file_history(path.clone(), commit.clone(), cx))
            });
        item(IconName::UserSearch, "Blame")
            .key(BlameFile)
            .unless(untracked)
            .unless(deleted)
            .run(
                menu,
                self.does(move |this, _, cx| this.blame(path.clone(), commit.clone(), None, cx)),
            )
            .separator()
    }

    /// Asks first, then writes the file into the working tree as it was in this commit. The Job
    /// keeps a copy of what it replaces, which is offered back.
    pub fn restore_file(&self, path: RepoPath, from: Oid, window: &mut Window, cx: &mut App) {
        let shown = path.to_string();
        let name = shown.rsplit('/').next().unwrap_or(&shown).to_owned();
        let write = LocalWrite::RestoreFile {
            path: path.clone(),
            from: from.clone(),
        };
        let check = {
            let (repo, command) = (self.repo.clone(), command::write(&write));
            move |_: &Answers, cx: &App| {
                let repo = repo.read(cx);
                let verdict = Verdict::ready("Restore file")
                    .danger()
                    .list([shown.clone()])
                    .command(command.clone());
                let changed = repo
                    .uncommitted()
                    .is_some_and(|paths| paths.contains(&&path))
                    || repo.untracked().contains(&path);
                let verdict = if changed {
                    verdict.lose("Its changes that aren't committed will be overwritten.")
                } else {
                    verdict.warn("The file in the working tree will be overwritten.")
                };
                verdict.note(
                    "The index stays as it is. Cairn keeps a copy of the file, and offers it back.",
                )
            }
        };
        let this = self.clone();
        Form::new(format!("Restore {name} from {}", from.short(7)))
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(write.clone());
            });
    }

    pub fn compare(&self, compare: Compare, cx: &mut App) {
        (self.selection).update(cx, |selection, cx| selection.compare(compare, cx));
    }

    /// Where HEAD is, as one side of a comparison.
    fn head_end(&self, cx: &App) -> Option<End> {
        let repo = self.repo.read(cx);
        Some(End {
            id: repo.head()?.clone(),
            name: repo.head_entry().map(|branch| branch.name.clone()),
        })
    }

    /// This commit against HEAD, the older one of the two first where the graph can tell.
    pub fn against_head(&self, commit: End, cx: &App) -> Option<Compare> {
        let head = self.head_end(cx).filter(|head| head.id != commit.id)?;
        let history = self.repo.read(cx).history();
        let before = history
            .and_then(|history| reach::led_to(history, &head.id, std::slice::from_ref(&commit.id)))
            .is_some_and(|reached| reached[0]);
        let (from, to) = if before {
            (commit, head)
        } else {
            (head, commit)
        };
        Some(Compare {
            from,
            to,
            since_diverged: false,
        })
    }

    pub(super) fn compare_commit(&self, menu: PopupMenu, commit: &Oid, cx: &App) -> PopupMenu {
        let compare = self.against_head(End::commit(commit.clone()), cx);
        self.compare_item(menu, compare, cx)
    }

    /// What a branch has done since it left HEAD's, as a pull request shows it. HEAD's own is
    /// compared with its upstream. A tag is compared as the commit it is on.
    pub(super) fn compare_ref(&self, menu: PopupMenu, entry: &RefEntry, cx: &App) -> PopupMenu {
        let repo = self.repo.read(cx);
        let end = |entry: &RefEntry| End {
            id: entry.peeled.as_ref().unwrap_or(&entry.target).clone(),
            name: Some(entry.name.clone()),
        };
        if !entry.name.is_local_branch() && !entry.name.is_remote_branch() {
            return self.compare_item(menu, self.against_head(end(entry), cx), cx);
        }
        if repo
            .head_entry()
            .is_some_and(|head| head.name == entry.name)
        {
            let upstream = entry.upstream.as_ref().and_then(|up| repo.find(&up.name));
            let Some(upstream) = upstream else {
                return menu;
            };
            let compare = Compare {
                from: end(upstream),
                to: end(entry),
                since_diverged: true,
            };
            return self.compare_with(menu, upstream.name.clone(), compare);
        }
        self.compare_item(menu, self.of_branch(&entry.name, cx), cx)
    }

    /// What a branch has done since it left HEAD's.
    pub fn of_branch(&self, name: &RefName, cx: &App) -> Option<Compare> {
        let branch = self.repo.read(cx).find(name)?;
        Some(Compare {
            from: self.head_end(cx)?,
            to: End {
                id: branch.target.clone(),
                name: Some(name.clone()),
            },
            since_diverged: true,
        })
    }

    fn compare_with(&self, menu: PopupMenu, name: RefName, compare: Compare) -> PopupMenu {
        item(IconName::FileDiff, format!("Compare with {}", name.short())).run(
            menu,
            self.does(move |this, _, cx| this.compare(compare.clone(), cx)),
        )
    }

    fn compare_item(&self, menu: PopupMenu, compare: Option<Compare>, cx: &App) -> PopupMenu {
        let head = self.repo.read(cx).head_name();
        let label = format!("Compare with {head}");
        match compare {
            Some(compare) => item(IconName::FileDiff, label).run(
                menu,
                self.does(move |this, _, cx| this.compare(compare.clone(), cx)),
            ),
            None => item(IconName::FileDiff, label)
                .unless(Some("HEAD is on it"))
                .run(menu, |_, _| {}),
        }
    }
}
