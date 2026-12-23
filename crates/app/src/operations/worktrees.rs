//! The other worktrees of the repository: making, opening and removing them, and switching to a
//! branch that one of them has.

use std::path::{Path, PathBuf};

use cairn_repo::{Intent, JobKind, LocalWrite, RefName, Worktree, WorktreeHead};
use gpui::{App, Window};
use gpui_component::menu::PopupMenu;

use super::dialogs::{Answers, Form, Verdict};
use super::menus::{copy, item};
use super::{Operations, command, count, names};
use crate::icons::IconName;
use crate::recent::repo_name;
use crate::refs_view;

/// What a worktree has checked out, in a few words.
pub fn checked_out(worktree: &Worktree) -> String {
    match (&worktree.branch, &worktree.head) {
        _ if worktree.is_bare => "bare".to_owned(),
        (Some(branch), _) => branch.short().to_owned(),
        (None, Some(head)) => format!("{}, detached", head.short(7)),
        (None, None) => "no commits yet".to_owned(),
    }
}

/// The folder a worktree for `branch` gets when nobody names one: beside the main worktree, and
/// named after it and the branch.
fn beside(main: &Path, branch: &str) -> PathBuf {
    let repository = main.file_name().unwrap_or_default().to_string_lossy();
    // A slash would make a folder in a folder, and Windows takes none of these in a name.
    let branch = branch.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "-");
    main.with_file_name(format!("{repository}-{branch}"))
}

impl Operations {
    /// Opens a worktree in a tab. One whose folder is gone can only be forgotten.
    pub fn open_worktree(&self, worktree: &Worktree, window: &mut Window, cx: &mut App) {
        if worktree.prunable.is_some() {
            self.prune_worktrees(window, cx);
        } else if worktree.is_bare {
            self.tell("The main one is bare: it has no files to show.", window, cx);
        } else if !worktree.is_current {
            self.open_in_tab(&worktree.path, window, cx);
        }
    }

    /// Whether git would remove this worktree, or why not.
    pub fn can_remove(&self, worktree: &Worktree) -> Result<(), &'static str> {
        if worktree.is_main {
            Err("The repository is in it")
        } else if worktree.is_current {
            Err("It is open here")
        } else if worktree.locked.is_some() {
            Err("Unlock it first")
        } else {
            Ok(())
        }
    }

    /// What the user can do to a worktree.
    pub fn worktree_menu(&self, menu: PopupMenu, worktree: &Worktree) -> PopupMenu {
        let gone = worktree.prunable.is_some();
        let this = worktree.clone();
        let closed = if gone {
            Some("Its folder is gone")
        } else if worktree.is_bare {
            Some("It is bare")
        } else {
            worktree.is_current.then_some("It is open here")
        };
        let menu = item(IconName::ExternalLink, "Open in a tab")
            .key(refs_view::Activate)
            .unless(closed)
            .run(menu, {
                let this = this.clone();
                self.does(move |operations, window, cx| operations.open_worktree(&this, window, cx))
            });
        let menu = item(IconName::FolderOpen, "Show its folder")
            .unless(gone.then_some("Its folder is gone"))
            .run(menu, {
                let path = this.path.clone();
                move |_, cx| cx.reveal_path(&path)
            });
        let menu = copy(menu, "Copy path", this.path.display().to_string()).separator();
        let menu = if worktree.locked.is_some() {
            item(IconName::LockOpen, "Unlock").run(menu, {
                let path = this.path.clone();
                self.does(move |operations, _, _| {
                    operations.write(LocalWrite::UnlockWorktree(path.clone()));
                })
            })
        } else {
            item(IconName::Lock, "Lock…")
                .unless(worktree.is_main.then_some("The repository is in it"))
                .run(menu, {
                    let this = this.clone();
                    self.does(move |operations, window, cx| {
                        operations.lock_worktree(&this, window, cx);
                    })
                })
        };
        if gone {
            return item(IconName::Trash, "Forget it…")
                .unless(worktree.locked.as_ref().map(|_| "Unlock it first"))
                .run(
                    menu,
                    self.does(|operations, window, cx| operations.prune_worktrees(window, cx)),
                );
        }
        item(IconName::Trash, "Remove…")
            .key(refs_view::Delete)
            .danger()
            .unless(self.can_remove(worktree).err())
            .run(
                menu,
                self.does(move |operations, window, cx| {
                    operations.remove_worktree(&this, window, cx);
                }),
            )
    }

    /// What belongs to the section of them.
    pub(super) fn worktrees_menu(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        let gone = (self.repo.read(cx).worktrees().iter())
            .filter(|worktree| worktree.prunable.is_some())
            .count();
        let menu = item(IconName::Plus, "Add worktree…").run(
            menu,
            self.does(|this, window, cx| this.add_worktree(None, window, cx)),
        );
        item(IconName::Trash, "Forget those whose folder is gone…")
            .unless((gone == 0).then_some("There are none"))
            .run(
                menu,
                self.does(|this, window, cx| this.prune_worktrees(window, cx)),
            )
    }

    /// Switches to a local branch, or offers the worktree that has it: git refuses to have one
    /// branch in two.
    pub fn switch(&self, branch: &str, window: &mut Window, cx: &mut App) {
        let Some(worktree) = self.repo.read(cx).elsewhere(branch).cloned() else {
            self.send(Intent::Switch(branch.to_owned()));
            return;
        };
        let name = repo_name(&worktree.path);
        let shown = worktree.path.display().to_string();
        let this = self.clone();
        if worktree.prunable.is_some() {
            let branch = branch.to_owned();
            Form::new(format!("{branch} belongs to another worktree"))
                .about("git keeps it for this worktree, but its folder is gone.")
                .check(move |_, _| {
                    Verdict::ready("Forget it and switch")
                        .list([shown.clone()])
                        .note("git forgets every worktree whose folder is gone.")
                        .command(command::write(&LocalWrite::PruneWorktrees))
                })
                .open(&self.repo, window, cx, move |_, _, _| {
                    let to = branch.clone();
                    let pruned = JobKind::Write(LocalWrite::PruneWorktrees);
                    this.after(pruned, move |this, _, _| this.send(Intent::Switch(to)));
                    this.write(LocalWrite::PruneWorktrees);
                });
            return;
        }
        Form::new(format!("{branch} is checked out in {name}"))
            .about("git lets a branch be in one worktree at a time, and it is in this one.")
            .check(move |_, _| Verdict::ready("Open that worktree").list([shown.clone()]))
            .open(&self.repo, window, cx, move |_, window, cx| {
                this.open_in_tab(&worktree.path, window, cx);
            });
    }

    /// Switches to the local branch that tracks this remote one, or to a new one.
    pub fn switch_to_remote(&self, remote: &RefName, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let tracks = repo.refs().and_then(|refs| {
            let mut tracking = refs.local.iter().filter(|entry| {
                let upstream = entry.upstream.as_ref();
                upstream.is_some_and(|upstream| upstream.name == *remote)
            });
            // With several, git's Job has its own pick.
            let first = tracking.next()?;
            tracking.next().is_none().then_some(first)
        });
        let elsewhere = tracks
            .map(|entry| entry.name.short().to_owned())
            .filter(|branch| repo.elsewhere(branch).is_some());
        match elsewhere {
            Some(branch) => self.switch(&branch, window, cx),
            None => self.send(Intent::SwitchToRemote(remote.clone())),
        }
    }

    /// Asks for a branch, one there is or a new one, and a folder, and makes a worktree there.
    pub fn add_worktree(&self, branch: Option<&str>, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(here) = repo.workdir().map(Path::to_owned) else {
            return;
        };
        if repo.head().is_none() {
            self.tell(
                "A worktree needs a commit to check out, and there is none yet.",
                window,
                cx,
            );
            return;
        }
        let main = repo.worktrees().iter().find(|worktree| worktree.is_main);
        let main = main.map_or(here, |main| main.path.clone());
        let from = repo.head_name();
        let make = {
            let repo = self.repo.clone();
            move |answers: &Answers, cx: &App| {
                let name = answers.text("branch").to_owned();
                let path = answers.given("folder").map_or_else(
                    || beside(&main, &name),
                    |folder| main.parent().unwrap_or(&main).join(folder),
                );
                let head = if repo.read(cx).local(&name).is_some() {
                    WorktreeHead::Branch(name)
                } else {
                    WorktreeHead::New { name, at: None }
                };
                (path, head)
            }
        };
        let this = self.clone();
        let check = {
            let (this, make) = (this.clone(), make.clone());
            move |answers: &Answers, cx: &App| {
                let name = answers.text("branch");
                let repo = this.repo.read(cx);
                let exists = repo.local(name).is_some();
                let taken = if repo.branch() == Some(name) {
                    Some(format!("{name} is checked out here"))
                } else {
                    let other = repo.elsewhere(name);
                    other.map(|w| format!("{name} is checked out in {}", repo_name(&w.path)))
                };
                let problem = taken.or_else(|| {
                    if exists {
                        return None;
                    }
                    let refs = repo.refs().map_or(&[][..], |refs| &refs.local);
                    names::problem_with(name)
                        .or_else(|| names::clash(name, refs.iter().map(|e| e.name.short())))
                });
                let (path, head) = make(answers, cx);
                let verdict = Verdict::ready("Add worktree")
                    .missing(name.is_empty())
                    .problem("branch", problem.filter(|_| !name.is_empty()));
                if name.is_empty() {
                    return verdict;
                }
                verdict
                    .note(if exists {
                        format!("Checks out the branch {name}.")
                    } else {
                        format!("Makes the branch {name}, starting at {from}.")
                    })
                    .list([path.display().to_string()])
                    .command(command::write(&LocalWrite::AddWorktree { path, head }))
            }
        };
        let repo = self.repo.clone();
        Form::new("Add worktree")
            .about(
                "Another folder with a branch of this repository checked out, to work on two at \
                 once.",
            )
            .text(
                "branch",
                "Branch, one there is or a new one",
                branch.unwrap_or_default(),
                "feature/login",
            )
            .suggest(move |cx| {
                let repo = repo.read(cx);
                let refs = repo.refs().map_or(&[][..], |refs| &refs.local);
                refs.iter()
                    .map(|entry| entry.name.short())
                    .filter(|name| Some(*name) != repo.branch() && repo.elsewhere(name).is_none())
                    .map(str::to_owned)
                    .collect()
            })
            .text(
                "folder",
                "Folder, new or empty (optional)",
                "",
                "Beside this repository",
            )
            .browse()
            .toggle("open", "Open it in a new tab", true)
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, cx| {
                let (path, head) = make(answers, cx);
                let write = LocalWrite::AddWorktree {
                    path: path.clone(),
                    head,
                };
                if answers.on("open") {
                    this.after(JobKind::Write(write.clone()), move |this, window, cx| {
                        this.open_in_tab(&path, window, cx);
                    });
                }
                this.write(write);
            });
    }

    /// Asks first, and once more, by name of what is lost, where git finds changes in it.
    pub fn remove_worktree(&self, worktree: &Worktree, window: &mut Window, cx: &mut App) {
        let name = repo_name(&worktree.path);
        let open = self.is_open_in_a_tab(&worktree.path, cx);
        let write = LocalWrite::RemoveWorktree {
            path: worktree.path.clone(),
            force: false,
        };
        let shown = worktree.path.display().to_string();
        let kept = match &worktree.branch {
            Some(branch) => format!("The branch {} and its commits stay. ", branch.short()),
            None => String::new(),
        };
        let lost = self.lost_with_head_of(worktree, cx);
        let command = command::write(&write);
        let this = self.clone();
        Form::new(format!("Remove the worktree {name}"))
            .check(move |_, _| {
                let verdict = Verdict::ready("Remove worktree")
                    .danger()
                    .refusal(open.then_some("It is open in a tab. Close that first."))
                    .list([shown.clone()])
                    .lose("The folder is deleted, with the files in it that git ignores.");
                let verdict = match &lost {
                    Some(lost) => verdict.lose(lost.clone()),
                    None => verdict,
                };
                verdict
                    .note(format!(
                        "{kept}Where it has uncommitted changes, git refuses and Cairn asks again."
                    ))
                    .command(command.clone())
            })
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(write.clone());
            });
    }

    /// What goes with a worktree whose HEAD is on no branch: nothing else remembers where that was.
    fn lost_with_head_of(&self, worktree: &Worktree, cx: &App) -> Option<String> {
        let head = worktree
            .head
            .as_ref()
            .filter(|_| worktree.branch.is_none())?;
        let there = format!("HEAD there is at {}, on no branch.", head.short(10));
        match self.only_at(head, cx) {
            Some(0) => None,
            Some(n) => Some(format!(
                "{there} {} that no branch or tag has will be lost.",
                count(n, "commit")
            )),
            None => Some(format!(
                "{there} If no branch or tag has its commits, they will be lost."
            )),
        }
    }

    /// git wouldn't remove it, because that would lose work.
    pub(super) fn force_remove_worktree(&self, path: &Path, window: &mut Window, cx: &mut App) {
        let write = LocalWrite::RemoveWorktree {
            path: path.to_owned(),
            force: true,
        };
        let shown = path.display().to_string();
        let command = command::write(&write);
        let (this, look, at) = (self.clone(), self.clone(), path.to_owned());
        Form::new(format!("{} has uncommitted work", repo_name(path)))
            .about("Nothing was removed.")
            .toggle(
                "look",
                "Open it in a tab instead, to see what that is",
                false,
            )
            .check(move |answers, _| {
                if answers.on("look") {
                    return Verdict::ready("Open worktree").list([shown.clone()]);
                }
                Verdict::ready("Remove it anyway")
                    .danger()
                    .list([shown.clone()])
                    .lose(
                        "Every changed file in it, and every file git doesn't track, will be lost \
                         for good.",
                    )
                    .command(command.clone())
            })
            .open(&self.repo, window, cx, move |answers, window, cx| {
                if answers.on("look") {
                    look.open_in_tab(&at, window, cx);
                } else {
                    this.write(write.clone());
                }
            });
    }

    fn is_open_in_a_tab(&self, path: &Path, cx: &App) -> bool {
        let tabs = self.tabs.upgrade();
        tabs.is_some_and(|tabs| tabs.read(cx).has(path, cx))
    }

    /// Asks for a reason, and keeps git from removing or forgetting this worktree.
    pub fn lock_worktree(&self, worktree: &Worktree, window: &mut Window, cx: &mut App) {
        let path = worktree.path.clone();
        let make = move |answers: &Answers| LocalWrite::LockWorktree {
            path: path.clone(),
            reason: answers.text("reason").to_owned(),
        };
        let this = self.clone();
        let check = {
            let make = make.clone();
            move |answers: &Answers, _: &App| {
                Verdict::ready("Lock worktree").command(command::write(&make(answers)))
            }
        };
        Form::new(format!("Lock {}", repo_name(&worktree.path)))
            .about(
                "git won't remove it, nor forget it while its folder can't be found, as on a disk \
                 that isn't always there.",
            )
            .text("reason", "Reason (optional)", "", "On the external disk")
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(make(answers));
            });
    }

    /// Asks first, and has git forget the worktrees whose folder is gone.
    pub fn prune_worktrees(&self, window: &mut Window, cx: &mut App) {
        let worktrees = self.repo.read(cx).worktrees();
        let gone: Vec<String> = worktrees
            .iter()
            .filter(|worktree| worktree.prunable.is_some())
            .map(|worktree| worktree.path.display().to_string())
            .collect();
        if gone.is_empty() {
            self.tell("The folder of every worktree is there.", window, cx);
            return;
        }
        let lost: Vec<String> = worktrees
            .iter()
            .filter(|worktree| worktree.prunable.is_some())
            .filter_map(|worktree| self.lost_with_head_of(worktree, cx))
            .collect();
        let this = self.clone();
        Form::new("Forget the worktrees whose folder is gone")
            .check(move |_, _| {
                let verdict = Verdict::ready("Forget them")
                    .list(gone.clone())
                    .note("Their branches stay, with every commit on them.")
                    .command(command::write(&LocalWrite::PruneWorktrees));
                let lost = lost.iter().cloned();
                lost.fold(verdict, |verdict, lost| verdict.danger().lose(lost))
            })
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(LocalWrite::PruneWorktrees);
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worktree_goes_beside_the_repository_in_one_folder() {
        assert_eq!(
            beside(Path::new("/src/cairn"), "feature/a:b"),
            Path::new("/src/cairn-feature-a-b")
        );
    }
}
