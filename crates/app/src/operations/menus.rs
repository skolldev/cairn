//! The context menus. An item that can't be chosen now stays, and says why.

use cairn_graph::EdgeKind;
use cairn_repo::{GraphOptions, Intent, Oid, PullMode, RebaseFrom, RefEntry, RefName, StashRef};
use gpui::{Action, App, ClipboardItem, ParentElement as _, Styled as _, Window, div, px};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{Icon, Sizable as _, h_flex};

use super::web::{Web, public_url};
use super::{Operations, Way, command, count};
use crate::actions;
use crate::icons::IconName;
use crate::reach;
use crate::rebase_view::Quick;
use crate::refs_view::{self, Section};
use crate::settings::Settings;
use crate::theme::ActivePalette as _;

/// One line of a menu.
pub(super) struct Item {
    icon: IconName,
    label: String,
    /// Shows its shortcut. `run` does the work.
    action: Option<Box<dyn Action>>,
    /// Why it can't be chosen now.
    unless: Option<String>,
    danger: bool,
}

pub(super) fn item(icon: IconName, label: impl Into<String>) -> Item {
    Item {
        icon,
        label: label.into(),
        action: None,
        unless: None,
        danger: false,
    }
}

impl Item {
    pub(super) fn key(mut self, action: impl Action) -> Self {
        self.action = Some(Box::new(action));
        self
    }

    pub(super) fn unless(mut self, reason: Option<impl Into<String>>) -> Self {
        if self.unless.is_none() {
            self.unless = reason.map(Into::into);
        }
        self
    }

    pub(super) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub(super) fn run(
        self,
        menu: PopupMenu,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> PopupMenu {
        // Quieter than the words, which are what is read. What destroys something stays red.
        let strength = match (&self.unless, self.danger) {
            (Some(_), _) => 0.5,
            (None, true) => 1.,
            (None, false) => 0.65,
        };
        let icon = Icon::new(self.icon).small().opacity(strength);
        if let Some(reason) = self.unless {
            let label = self.label.clone();
            let named = format!("{label}: {reason}");
            return menu.item(
                PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .flex_1()
                        .gap_4()
                        .justify_between()
                        .text_color(cx.palette().muted)
                        .child(div().child(label.clone()))
                        .child(div().text_size(px(11.)).child(reason.clone()))
                })
                .accessibility_label(named)
                .icon(icon)
                .disabled(true),
            );
        }
        let mut item = PopupMenuItem::new(self.label)
            .icon(icon)
            .on_click(move |_, window, cx| run(window, cx));
        if let Some(action) = self.action {
            item = item.action(action);
        }
        if self.danger {
            item = item.danger();
        }
        menu.item(item)
    }
}

pub(super) fn copy(menu: PopupMenu, label: &str, text: impl Into<String>) -> PopupMenu {
    let text = text.into();
    item(IconName::Copy, label).run(menu, move |_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

fn open(menu: PopupMenu, label: String, url: String) -> PopupMenu {
    item(IconName::ExternalLink, label).run(menu, move |_, cx| cx.open_url(&url))
}

impl Operations {
    /// `run`, as what one of this menu's items does.
    pub(super) fn does(
        &self,
        run: impl Fn(&Operations, &mut Window, &mut App) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let this = self.clone();
        move |window, cx| run(&this, window, cx)
    }

    /// The site behind a remote, or behind the one a push goes to by default.
    pub(super) fn web(&self, remote: Option<&str>, cx: &App) -> Option<Web> {
        let repo = self.repo.read(cx);
        let remote = remote
            .map(str::to_owned)
            .or_else(|| repo.default_remote())?;
        Web::of(repo.remote_url(&remote)?)
    }

    /// What the user can do to a commit, for its row's context menu.
    pub fn commit_menu(&self, menu: PopupMenu, commit: &Oid, cx: &App) -> PopupMenu {
        let repo = self.repo.read(cx);
        let head = repo.head_name();
        let busy = self.busy(cx);
        let here = repo.head() == Some(commit);
        let at_head = here.then_some("HEAD is on it");
        let local = repo.refs().map_or(&[][..], |refs| &refs.local);
        let id = commit.clone();
        let mut menu = menu;
        for branch in local
            .iter()
            .filter(|branch| branch.target == id && Some(branch.name.short()) != repo.branch())
            .take(3)
        {
            let name = branch.name.short().to_owned();
            menu = item(IconName::GitBranch, format!("Switch to {name}")).run(
                menu,
                self.does(move |this, window, cx| this.switch(&name, window, cx)),
            );
        }
        let detached = repo.branch().is_none().then_some("HEAD is on it");
        let menu = item(IconName::GitCommitHorizontal, "Check out commit…")
            .unless(detached.filter(|_| here))
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| this.check_out_commit(id.clone(), window, cx))
            })
            .separator();
        let menu = item(IconName::GitBranchPlus, "Create branch here…").run(menu, {
            let id = id.clone();
            self.does(move |this, window, cx| this.create_branch(Some(id.to_string()), window, cx))
        });
        let menu = item(IconName::Tag, "Create tag here…")
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| this.create_tag(Some(id.clone()), window, cx))
            })
            .separator();
        let menu = item(IconName::Copy, format!("Cherry-pick onto {head}…"))
            .unless(at_head)
            .unless(busy.clone())
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| this.cherry_pick(vec![id.clone()], window, cx))
            });
        let menu = item(IconName::Undo2, "Revert…")
            .unless(busy.clone())
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| this.revert(vec![id.clone()], window, cx))
            })
            .separator();
        // HEAD has all of its own history already, so there is nothing to merge or rebase onto in
        // it. What can be done to it is changing it.
        let menu = if self.in_history_of_head(&id, cx) {
            self.rewrite_items(menu, &id, busy, cx)
        } else {
            let menu = item(IconName::GitMerge, format!("Merge into {head}…"))
                .unless(at_head)
                .unless(busy.clone())
                .run(menu, {
                    let id = id.clone();
                    self.does(move |this, window, cx| this.merge(id.as_str(), window, cx))
                });
            let menu = item(
                IconName::GitCompareArrows,
                format!("Rebase {head} onto this…"),
            )
            .unless(at_head)
            .unless(busy.clone())
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| this.rebase(id.as_str(), window, cx))
            });
            self.rebase_interactively(menu, id.as_str(), "this", busy, cx)
        };
        let menu = item(IconName::ArrowDownToLine, format!("Reset {head} to here…"))
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| {
                    this.reset(id.clone(), cairn_repo::ResetMode::Mixed, window, cx);
                })
            })
            .separator();
        let menu = self.compare_commit(menu, &id, cx);
        let menu = match self.web(None, cx) {
            Some(web) => open(
                menu,
                format!("Open on {}", web.site()),
                web.commit(id.as_str()),
            ),
            None => menu,
        };
        let menu = copy(menu, "Copy commit id", id.as_str());
        copy(menu, "Copy short id", id.short(7))
    }

    /// Whether HEAD leads to this commit, as far as the graph can tell.
    fn in_history_of_head(&self, commit: &Oid, cx: &App) -> bool {
        let repo = self.repo.read(cx);
        let led_to = || reach::led_to(repo.history()?, repo.head()?, std::slice::from_ref(commit));
        led_to().is_some_and(|reached| reached[0])
    }

    /// What changes a commit of HEAD's history, and with it every one made on top.
    fn rewrite_items(
        &self,
        menu: PopupMenu,
        id: &Oid,
        busy: Option<String>,
        cx: &App,
    ) -> PopupMenu {
        let repo = self.repo.read(cx);
        let at_head = repo.head() == Some(id);
        // A commit and the lines out of it are in every graph that shows it.
        let parents = repo.history().and_then(|history| {
            let row = history.layout.row_of(id)?;
            let lanes = history.layout.rows(row..row + 1).into_iter().next()?;
            let out = lanes.edges.iter().filter(|e| e.kind == EdgeKind::FromNode);
            Some(out.count())
        });
        let merge = parents
            .is_some_and(|parents| parents > 1)
            .then_some("It is a merge");
        let first = (parents == Some(0)).then_some("It is the first commit");
        let staged = repo.changes().is_some_and(|changes| changes.staged > 0);
        let change = |how: Quick| {
            let id = id.clone();
            self.does(move |this, window, cx| this.change_commit(id.clone(), how, window, cx))
        };
        let menu = item(IconName::Pencil, "Reword…")
            .unless(busy.clone())
            .run(menu, change(Quick::Reword));
        let menu = item(IconName::SquarePen, "Edit its files")
            .unless(merge)
            .unless(busy.clone())
            .run(menu, change(Quick::Edit));
        let menu = item(IconName::Plus, "Add staged changes to it")
            .unless(merge)
            .unless((!staged).then_some("Nothing is staged"))
            .unless(busy.clone())
            .run(menu, change(Quick::FixupStaged));
        let menu = item(IconName::CornerLeftDown, "Squash into parent…")
            .unless(merge)
            .unless(first)
            .unless(busy.clone())
            .run(menu, change(Quick::SquashIntoParent));
        let menu = item(IconName::ArrowUp, "Move up")
            .unless(merge)
            .unless(at_head.then_some("It is the newest"))
            .unless(busy.clone())
            .run(menu, change(Quick::MoveUp));
        let menu = item(IconName::ArrowDown, "Move down")
            .unless(merge)
            .unless(first)
            .unless(busy.clone())
            .run(menu, change(Quick::MoveDown));
        let menu = item(IconName::Trash, "Drop…")
            .danger()
            .unless(merge)
            .unless(busy.clone())
            .run(menu, change(Quick::Drop));
        item(IconName::ListOrdered, "Interactive rebase from here…")
            .unless(busy)
            .run(menu, {
                let id = id.clone();
                self.does(move |this, window, cx| {
                    this.plan_rebase(RebaseFrom::Commit(id.clone()), window, cx);
                })
            })
    }

    /// Plans HEAD's commits onto this branch, tag or commit.
    fn rebase_interactively(
        &self,
        menu: PopupMenu,
        onto: &str,
        named: &str,
        busy: Option<String>,
        cx: &App,
    ) -> PopupMenu {
        let head = self.repo.read(cx).head_name();
        let onto = onto.to_owned();
        item(
            IconName::ListOrdered,
            format!("Rebase {head} interactively onto {named}…"),
        )
        .unless(busy)
        .run(
            menu,
            self.does(move |this, window, cx| {
                this.plan_rebase(RebaseFrom::Onto(onto.clone()), window, cx);
            }),
        )
    }

    /// What the user can do to a local branch, a remote one or a tag.
    pub fn ref_menu(&self, menu: PopupMenu, name: &RefName, cx: &App) -> PopupMenu {
        let Some(entry) = self.repo.read(cx).find(name) else {
            return menu;
        };
        if name.is_local_branch() {
            self.local_menu(menu, entry, cx)
        } else if name.is_remote_branch() {
            self.remote_branch_menu(menu, entry, cx)
        } else {
            self.tag_menu(menu, entry, cx)
        }
    }

    fn local_menu(&self, menu: PopupMenu, entry: &RefEntry, cx: &App) -> PopupMenu {
        let repo = self.repo.read(cx);
        let name = entry.name.short().to_owned();
        let current = repo.branch() == Some(&name);
        let on_it = if current {
            Some("You are on it")
        } else {
            repo.elsewhere(&name).map(|_| "Another worktree has it")
        };
        let upstream = entry.upstream.as_ref();
        let there = upstream
            .filter(|up| up.target.is_some())
            .and_then(|up| repo.on_remote(&up.name));

        let mut menu = menu;
        if !current {
            let full = entry.name.clone();
            menu = item(IconName::GitBranch, format!("Switch to {name}"))
                .key(refs_view::Activate)
                .run(
                    menu,
                    self.does(move |this, window, cx| this.check_out(&full, window, cx)),
                );
        } else {
            menu = item(IconName::ArrowDownToLine, "Pull")
                .key(actions::Pull)
                .run(menu, self.does(|this, window, cx| this.pull(window, cx)));
        }
        let push = item(
            IconName::ArrowUpFromLine,
            if there.is_some() { "Push" } else { "Push…" },
        );
        let push = if current {
            push.key(actions::Push)
        } else {
            push
        };
        let menu = push.run(menu, {
            let name = name.clone();
            self.does(move |this, window, cx| this.push_branch(&name, window, cx))
        });
        let menu = item(IconName::Cloud, "Set upstream…").run(menu, {
            let name = name.clone();
            self.does(move |this, window, cx| this.set_upstream(&name, window, cx))
        });
        let menu = if current {
            menu.separator()
        } else {
            self.onto_head(menu.separator(), &entry.name, cx)
                .separator()
        };
        let menu = self.made_from(menu, entry);
        let menu = match repo.elsewhere(&name) {
            None if current => menu,
            None => item(IconName::FolderTree, "Check out in a new worktree…").run(menu, {
                let name = name.clone();
                self.does(move |this, window, cx| this.add_worktree(Some(&name), window, cx))
            }),
            Some(worktree) => item(IconName::FolderTree, "Open its worktree").run(menu, {
                let path = worktree.path.clone();
                self.does(move |this, window, cx| this.open_in_tab(&path, window, cx))
            }),
        };
        let menu = item(IconName::Pencil, "Rename…")
            .key(refs_view::Rename)
            .run(menu, {
                let name = name.clone();
                self.does(move |this, window, cx| this.rename_branch(&name, window, cx))
            });
        let menu = item(IconName::Trash, "Delete…")
            .key(refs_view::Delete)
            .danger()
            .unless(on_it)
            .run(menu, {
                let name = name.clone();
                self.does(move |this, window, cx| this.delete_branch(&name, window, cx))
            })
            .separator();
        let menu = self.compare_ref(menu, entry, cx);
        let menu = self.in_graph(menu, &entry.name, cx).separator();
        let menu = self.on_the_web(menu, &name, there, cx);
        copy(menu, "Copy name", name)
    }

    fn remote_branch_menu(&self, menu: PopupMenu, entry: &RefEntry, cx: &App) -> PopupMenu {
        let repo = self.repo.read(cx);
        let full = entry.name.clone();
        let short = full.short().to_owned();
        let there = repo.on_remote(&full);
        let menu = item(IconName::GitBranch, "Switch to it")
            .key(refs_view::Activate)
            .run(menu, {
                let full = full.clone();
                self.does(move |this, window, cx| this.check_out(&full, window, cx))
            });
        let menu = self.onto_head(menu.separator(), &full, cx).separator();
        let menu = self.made_from(menu, entry);
        let label = match &there {
            Some((remote, _)) => format!("Delete on {remote}…"),
            None => "Delete…".to_owned(),
        };
        let menu = item(IconName::Trash, label)
            .key(refs_view::Delete)
            .danger()
            .run(menu, {
                let full = full.clone();
                self.does(move |this, window, cx| this.delete_remote_branch(&full, window, cx))
            })
            .separator();
        let menu = self.compare_ref(menu, entry, cx);
        let menu = self.in_graph(menu, &full, cx).separator();
        // The local branch that tracks it, whose pull request would be the same one.
        let locals = repo.refs().map_or(&[][..], |refs| &refs.local).iter();
        let mut tracking = locals.filter(|local| {
            let upstream = local.upstream.as_ref();
            upstream.is_some_and(|upstream| upstream.name == full)
        });
        let on_it = there.as_ref().map(|(_, branch)| branch.clone());
        let branch = (tracking.next().map(|local| local.name.short().to_owned()))
            .or(on_it)
            .unwrap_or_default();
        let menu = self.on_the_web(menu, &branch, there, cx);
        copy(menu, "Copy name", short)
    }

    fn tag_menu(&self, menu: PopupMenu, entry: &RefEntry, cx: &App) -> PopupMenu {
        let repo = self.repo.read(cx);
        let full = entry.name.clone();
        let name = full.short().to_owned();
        let menu = item(IconName::GitCommitHorizontal, "Check out…")
            .key(refs_view::Activate)
            .run(menu, {
                let full = full.clone();
                self.does(move |this, window, cx| this.check_out(&full, window, cx))
            });
        let remotes = repo.remotes();
        let mut menu = menu;
        if remotes.is_empty() {
            menu = item(IconName::ArrowUpFromLine, "Push")
                .unless(Some("There is no remote"))
                .run(menu, |_, _| {});
        }
        for remote in remotes.into_iter().take(4) {
            let name = name.clone();
            menu = item(IconName::ArrowUpFromLine, format!("Push to {remote}")).run(
                menu,
                self.does(move |this, _, _| this.push_tag(&remote, &name)),
            );
        }
        let menu = self.onto_head(menu.separator(), &full, cx).separator();
        let at = full.as_str().to_owned();
        let menu = item(
            IconName::GitBranchPlus,
            format!("Create branch from {name}…"),
        )
        .run(
            menu,
            self.does(move |this, window, cx| this.create_branch(Some(at.clone()), window, cx)),
        );
        let menu = item(IconName::Trash, "Delete…")
            .key(refs_view::Delete)
            .danger()
            .run(menu, {
                let name = name.clone();
                self.does(move |this, window, cx| this.delete_tag(&name, window, cx))
            })
            .separator();
        let menu = self.compare_ref(menu, entry, cx);
        let menu = self.in_graph(menu, &full, cx).separator();
        let menu = match self.web(None, cx) {
            Some(web) => open(menu, format!("Open on {}", web.site()), web.tag(&name)),
            None => menu,
        };
        copy(menu, "Copy name", name)
    }

    /// Merge and Rebase, which both act on the branch the user is on.
    fn onto_head(&self, menu: PopupMenu, what: &RefName, cx: &App) -> PopupMenu {
        let head = self.repo.read(cx).head_name();
        let busy = self.busy(cx);
        // By its full name, since a tag can have the same short one.
        let merged = what.as_str().to_owned();
        let onto = merged.clone();
        let planned = merged.clone();
        let menu = item(IconName::GitMerge, format!("Merge into {head}…"))
            .unless(busy.clone())
            .run(
                menu,
                self.does(move |this, window, cx| this.merge(&merged, window, cx)),
            );
        let menu = item(
            IconName::GitCompareArrows,
            format!("Rebase {head} onto it…"),
        )
        .unless(busy.clone())
        .run(
            menu,
            self.does(move |this, window, cx| this.rebase(&onto, window, cx)),
        );
        self.rebase_interactively(menu, &planned, "it", busy, cx)
    }

    fn made_from(&self, menu: PopupMenu, entry: &RefEntry) -> PopupMenu {
        let at = entry.name.as_str().to_owned();
        let commit = entry.target.clone();
        let menu = item(IconName::GitBranchPlus, "Create branch from it…").run(
            menu,
            self.does(move |this, window, cx| this.create_branch(Some(at.clone()), window, cx)),
        );
        item(IconName::Tag, "Create tag here…").run(
            menu,
            self.does(move |this, window, cx| this.create_tag(Some(commit.clone()), window, cx)),
        )
    }

    /// The pull request of a branch, in Cairn where it can, and the branch's own page.
    fn on_the_web(
        &self,
        menu: PopupMenu,
        branch: &str,
        there: Option<(String, String)>,
        cx: &App,
    ) -> PopupMenu {
        let on = (there.as_ref()).map(|(remote, name)| (remote.as_str(), name.as_str()));
        let menu = match self.pull_way(branch, on, cx) {
            Some(Way::Show(pull)) => {
                let label = format!("Show pull request #{}", pull.number);
                item(IconName::GitPullRequest, label).run(
                    menu,
                    self.does(move |this, _, cx| this.show_pull(pull.clone(), cx)),
                )
            }
            Some(Way::Create) => {
                let branch = branch.to_owned();
                item(IconName::GitPullRequestCreateArrow, "Create pull request…").run(
                    menu,
                    self.does(move |this, _, cx| this.new_pull(branch.clone(), cx)),
                )
            }
            Some(Way::OnTheWeb { url, called }) => {
                let create = format!("Create {called}…");
                let first = url.is_none().then_some("Push it first");
                item(IconName::GitPullRequestCreateArrow, create)
                    .unless(first)
                    .run(menu, move |_, cx| {
                        if let Some(url) = &url {
                            cx.open_url(url);
                        }
                    })
            }
            None => menu,
        };
        match (self.web(on.map(|(remote, _)| remote), cx), on) {
            (Some(web), Some((_, name))) => {
                open(menu, format!("Open on {}", web.site()), web.branch(name))
            }
            _ => menu,
        }
    }

    /// Whether the graph shows only this ref.
    fn in_graph(&self, menu: PopupMenu, name: &RefName, cx: &App) -> PopupMenu {
        let only = &Settings::get(cx).graph.only;
        if only.contains(name) {
            return item(IconName::Eye, "Show every branch in the graph").run(
                menu,
                self.does(|this, _, cx| this.show_only(Vec::new(), cx)),
            );
        }
        let shown = only.clone();
        let name = name.clone();
        let menu = item(IconName::ListFilter, "Show only this in the graph").run(menu, {
            let name = name.clone();
            self.does(move |this, _, cx| this.show_only(vec![name.clone()], cx))
        });
        if shown.is_empty() {
            return menu;
        }
        item(IconName::Eye, "Show this in the graph too").run(
            menu,
            self.does(move |this, _, cx| {
                let mut shown = shown.clone();
                shown.push(name.clone());
                this.show_only(shown, cx);
            }),
        )
    }

    /// Draws the graph of these refs and HEAD alone, or of everything when there are none.
    pub fn show_only(&self, refs: Vec<RefName>, cx: &mut App) {
        self.show_graph(|graph| graph.only = refs, cx);
    }

    /// Changes which refs the graph starts from, in the settings, which the tab on screen
    /// follows.
    pub fn show_graph(&self, change: impl FnOnce(&mut GraphOptions), cx: &mut App) {
        Settings::update(cx, |settings| change(&mut settings.graph));
    }

    /// What the user can do to several local branches at once.
    pub fn branches_menu(&self, menu: PopupMenu, names: &[String], cx: &App) -> PopupMenu {
        let current = self.repo.read(cx).branch().unwrap_or_default();
        let deletable: Vec<String> = names
            .iter()
            .filter(|name| *name != current)
            .cloned()
            .collect();
        let refs: Vec<RefName> = names
            .iter()
            .map(|name| RefName::new(format!("refs/heads/{name}")))
            .collect();
        let menu = item(IconName::ListFilter, "Show only these in the graph").run(
            menu,
            self.does(move |this, _, cx| this.show_only(refs.clone(), cx)),
        );
        let menu = copy(menu, "Copy names", names.join("\n")).separator();
        item(
            IconName::Trash,
            format!("Delete {}…", count(deletable.len(), "branch")),
        )
        .key(refs_view::Delete)
        .danger()
        .run(
            menu,
            self.does(move |this, window, cx| this.delete_branches(&deletable, window, cx)),
        )
    }

    pub fn stash_menu(&self, menu: PopupMenu, stash: &StashRef, cx: &App) -> PopupMenu {
        let busy = self.busy(cx);
        let entry = stash.clone();
        let menu = item(IconName::ArchiveRestore, "Apply")
            .unless(busy.clone())
            .run(menu, {
                let entry = entry.clone();
                self.does(move |this, _, _| this.apply_stash(entry.clone(), false))
            });
        let menu = item(IconName::ArrowUpToLine, "Pop: apply, then drop")
            .unless(busy)
            .run(menu, {
                let entry = entry.clone();
                self.does(move |this, _, _| this.apply_stash(entry.clone(), true))
            })
            .separator();
        let menu = item(IconName::GitBranchPlus, "Create branch where it was made…").run(menu, {
            let at = format!("{}^", stash.target.short(10));
            self.does(move |this, window, cx| this.create_branch(Some(at.clone()), window, cx))
        });
        let menu = copy(menu, "Copy commit id", stash.target.as_str());
        let menu = copy(menu, "Copy name", command::stash_name(stash)).separator();
        item(IconName::Trash, "Drop…")
            .key(refs_view::Delete)
            .danger()
            .run(
                menu,
                self.does(move |this, window, cx| this.drop_stash(entry.clone(), window, cx)),
            )
    }

    /// What the user can do to a remote.
    pub fn remote_menu(&self, menu: PopupMenu, name: &str, cx: &App) -> PopupMenu {
        let repo = self.repo.read(cx);
        let url = repo.remote_url(name).map(str::to_owned);
        let web = url.as_deref().and_then(Web::of);
        let remote = name.to_owned();
        let menu = item(IconName::RefreshCw, "Fetch all remotes")
            .key(actions::Fetch)
            .run(menu, self.does(|this, _, _| this.send(Intent::Fetch)))
            .separator();
        let menu = item(IconName::Pencil, "Rename…")
            .key(refs_view::Rename)
            .run(menu, {
                let remote = remote.clone();
                self.does(move |this, window, cx| this.rename_remote(&remote, window, cx))
            });
        let menu = item(IconName::Server, "Change URL…").run(menu, {
            let remote = remote.clone();
            self.does(move |this, window, cx| this.edit_remote_url(&remote, window, cx))
        });
        let mut menu = item(IconName::Trash, "Remove…")
            .key(refs_view::Delete)
            .danger()
            .run(
                menu,
                self.does(move |this, window, cx| this.remove_remote(&remote, window, cx)),
            )
            .separator();
        if let Some(web) = web {
            menu = open(menu, format!("Open on {}", web.site()), web.repository());
        }
        if let Some(url) = url {
            menu = copy(menu, "Copy URL", public_url(&url));
        }
        menu
    }

    /// What belongs to a whole section of the sidebar.
    pub fn section_menu(&self, menu: PopupMenu, section: Section, cx: &App) -> PopupMenu {
        let graph = &Settings::get(cx).graph;
        match section {
            Section::Local => {
                let menu = item(IconName::GitBranchPlus, "Create branch…")
                    .key(actions::CreateBranch)
                    .run(
                        menu,
                        self.does(|this, window, cx| this.create_branch(None, window, cx)),
                    )
                    .separator();
                let gone = self.gone(cx);
                let menu = item(
                    IconName::CloudOff,
                    match gone.len() {
                        0 => "Delete branches whose upstream is gone…".to_owned(),
                        n => format!("Delete {} whose upstream is gone…", count(n, "branch")),
                    },
                )
                .unless(gone.is_empty().then_some("There are none"))
                .run(
                    menu,
                    self.does(move |this, window, cx| this.delete_branches(&gone, window, cx)),
                );
                let merged = self.merged(cx);
                let unknown = merged.is_none().then_some("The graph is loading");
                let merged = merged.unwrap_or_default();
                let head = self.repo.read(cx).head_name();
                let menu = item(
                    IconName::GitMerge,
                    match merged.len() {
                        0 => "Delete merged branches…".to_owned(),
                        n => format!("Delete {} merged into {head}…", count(n, "branch")),
                    },
                )
                .unless(unknown)
                .unless(merged.is_empty().then_some("There are none"))
                .run(
                    menu,
                    self.does(move |this, window, cx| this.delete_branches(&merged, window, cx)),
                );
                if graph.only.is_empty() {
                    return menu;
                }
                item(IconName::Eye, "Show every branch in the graph").run(
                    menu.separator(),
                    self.does(|this, _, cx| this.show_only(Vec::new(), cx)),
                )
            }
            Section::Remotes => {
                let menu = item(IconName::Plus, "Add remote…").run(
                    menu,
                    self.does(|this, window, cx| this.add_remote(window, cx)),
                );
                let menu = item(IconName::RefreshCw, "Fetch")
                    .key(actions::Fetch)
                    .run(menu, self.does(|this, _, _| this.send(Intent::Fetch)))
                    .separator();
                self.shown_in_graph(menu, "remote branches", graph.remotes, |graph| {
                    graph.remotes = !graph.remotes;
                })
            }
            Section::Tags => {
                let menu = item(IconName::Tag, "Create tag…")
                    .run(
                        menu,
                        self.does(|this, window, cx| this.create_tag(None, window, cx)),
                    )
                    .separator();
                self.shown_in_graph(menu, "tags", graph.tags, |graph| graph.tags = !graph.tags)
            }
            Section::Stashes => {
                let menu = item(IconName::Archive, "Stash changes…")
                    .key(actions::StashChanges)
                    .run(menu, self.does(|this, window, cx| this.stash(window, cx)))
                    .separator();
                self.shown_in_graph(menu, "stashes", graph.stashes, |graph| {
                    graph.stashes = !graph.stashes;
                })
            }
            Section::Worktrees => self.worktrees_menu(menu, cx),
            Section::Submodules => {
                let menu = item(IconName::RefreshCw, "Update all…").run(
                    menu,
                    self.does(|this, window, cx| this.update_submodules(Vec::new(), window, cx)),
                );
                item(IconName::Globe, "Take URLs from .gitmodules again")
                    .run(menu, self.does(|this, _, _| this.sync_submodules()))
            }
        }
    }

    fn shown_in_graph(
        &self,
        menu: PopupMenu,
        what: &str,
        shown: bool,
        change: impl Fn(&mut GraphOptions) + 'static,
    ) -> PopupMenu {
        let (icon, verb) = if shown {
            (IconName::EyeOff, "Hide")
        } else {
            (IconName::Eye, "Show")
        };
        item(icon, format!("{verb} {what} in the graph")).run(
            menu,
            self.does(move |this, _, cx| this.show_graph(&change, cx)),
        )
    }

    /// The local branches whose upstream the remote has deleted, but for the current one.
    fn gone(&self, cx: &App) -> Vec<String> {
        let repo = self.repo.read(cx);
        let refs = repo.refs().map_or(&[][..], |refs| &refs.local);
        refs.iter()
            .filter(|entry| {
                entry
                    .upstream
                    .as_ref()
                    .is_some_and(|up| up.target.is_none())
            })
            .map(|entry| entry.name.short())
            .filter(|name| Some(*name) != repo.branch())
            .map(str::to_owned)
            .collect()
    }

    /// The ways to pull, for the arrow beside a Pull button: one of them this once.
    pub fn pull_menu(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        let default = Settings::get(cx).pull_mode;
        [
            (PullMode::FastForwardOnly, "Pull, fast-forward only"),
            (PullMode::Merge, "Pull and merge"),
            (PullMode::Rebase, "Pull and rebase"),
        ]
        .into_iter()
        .fold(menu, |menu, (mode, label)| {
            let this = self.clone();
            let mut item = PopupMenuItem::new(label)
                .checked(mode == default)
                .on_click(move |_, window, cx| this.pull_as(mode, window, cx));
            if mode == default {
                item = item.action(Box::new(actions::Pull));
            }
            menu.item(item)
        })
    }

    /// What dropping one branch on another offers.
    pub fn drop_menu(
        &self,
        menu: PopupMenu,
        dragged: &RefName,
        onto: &RefName,
        cx: &App,
    ) -> PopupMenu {
        let repo = self.repo.read(cx);
        let busy = self.busy(cx);
        let (from, to) = (dragged.short().to_owned(), onto.short().to_owned());
        let on_target = repo.branch() == Some(&to);
        // Each acts on the branch HEAD is on, so another one is switched to first.
        let onto_target = |label: String| {
            if on_target {
                let mut chars = label.chars();
                let first = chars.next().map(|c| c.to_ascii_uppercase());
                first.into_iter().chain(chars).collect()
            } else {
                format!("Switch to {to}, then {label}")
            }
        };
        let then = |target: String, there: bool, run: Run| {
            self.does(move |this, window, cx| {
                if there {
                    run(this, window, cx);
                } else {
                    let run = run.clone();
                    this.on_branch(&target, move |this, window, cx| run(this, window, cx));
                }
            })
        };
        type Run = std::rc::Rc<dyn Fn(&Operations, &mut Window, &mut App)>;
        let menu = item(
            IconName::ArrowUpToLine,
            onto_target(format!("fast-forward {to} to {from}")),
        )
        .unless(busy.clone())
        .run(menu, {
            let from = dragged.as_str().to_owned();
            let run: Run = std::rc::Rc::new(move |this, _, _| this.fast_forward(&from));
            then(to.clone(), on_target, run)
        });
        let menu = item(
            IconName::GitMerge,
            onto_target(format!("merge {from} into {to}…")),
        )
        .unless(busy.clone())
        .run(menu, {
            let from = dragged.as_str().to_owned();
            let run: Run = std::rc::Rc::new(move |this, window, cx| this.merge(&from, window, cx));
            then(to.clone(), on_target, run)
        });
        // A rebase rewrites the branch that was dragged, which only a local one can be.
        let on_dragged = repo.branch() == Some(&from);
        let label = if on_dragged {
            format!("Rebase {from} onto {to}…")
        } else {
            format!("Switch to {from}, then rebase it onto {to}…")
        };
        item(IconName::GitCompareArrows, label)
            .unless((!dragged.is_local_branch()).then_some("It is on a remote"))
            .unless(busy)
            .run(menu, {
                let onto = onto.as_str().to_owned();
                let run: Run =
                    std::rc::Rc::new(move |this, window, cx| this.rebase(&onto, window, cx));
                then(from, on_dragged, run)
            })
    }
}
