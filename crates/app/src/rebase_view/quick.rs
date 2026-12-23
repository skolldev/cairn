//! Changing one commit of HEAD's history from its menu: what a whole plan is too much for. Each
//! reads the commits it rewrites, asks where there is something to ask, and sends one Local write.

use std::rc::Rc;
use std::sync::Arc;

use cairn_repo::{
    Intent, JobKind, JobSnapshot, LocalWrite, Oid, RebaseAction, RebaseFrom, RebaseRange,
    RebaseSnapshot, RebaseUndo,
};
use gpui::{App, Window};

use super::plan::{Action, Plan};
use crate::operations::{Answers, Form, Operations, Verdict, count};
use crate::repo_model::RepoModel;

/// What the user can do to one commit without making a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quick {
    Reword,
    /// Stop at it, for the user to change its files.
    Edit,
    SquashIntoParent,
    /// Meld what is staged into it.
    FixupStaged,
    Drop,
    MoveUp,
    MoveDown,
}

/// Why the commits a rebase would replay are being read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Plan,
    Quick(Oid, Quick),
}

/// What follows once the commits were read.
pub(super) enum Next {
    Plan(Arc<RebaseRange>),
    /// The commit to edit is HEAD's own, which takes no rebase.
    AmendHead,
    Nothing,
}

impl Operations {
    /// Opens the plan of an interactive rebase, once its commits have been read.
    pub fn plan_rebase(&self, from: RebaseFrom, window: &mut Window, cx: &mut App) {
        self.ask_rebase(Asked::Plan, from, window, cx);
    }

    /// Changes this commit of HEAD's history, once those built on it have been read.
    pub fn change_commit(&self, commit: Oid, how: Quick, window: &mut Window, cx: &mut App) {
        let from = match how {
            // The parent changes too.
            Quick::SquashIntoParent | Quick::MoveDown => RebaseFrom::Parent(commit.clone()),
            _ => RebaseFrom::Commit(commit.clone()),
        };
        self.ask_rebase(Asked::Quick(commit, how), from, window, cx);
    }

    fn ask_rebase(&self, asked: Asked, from: RebaseFrom, window: &mut Window, cx: &mut App) {
        if let Some(busy) = self.busy(cx) {
            self.tell(format!("{busy}."), window, cx);
            return;
        }
        if self.planning() {
            let message = "Carry out the plan that is open, or cancel it, first.";
            self.tell(message, window, cx);
            return;
        }
        *self.rebase_asked().borrow_mut() = Some(asked);
        self.send(Intent::ShowRebase(Some(from)));
    }

    /// Takes the commits asked for, and does what they were read for unless that is up to the view.
    pub(super) fn rebase_read(
        &self,
        read: &RebaseSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Next {
        let Some(asked) = self.rebase_asked().borrow_mut().take() else {
            return Next::Nothing;
        };
        let range = match &read.result {
            Ok(range) => range,
            Err(error) => {
                self.tell(error.trim().to_owned(), window, cx);
                return Next::Nothing;
            }
        };
        if range.commits.is_empty() {
            let message = match &range.from {
                RebaseFrom::Unpushed => {
                    "There is nothing to push yet. To change a commit that is on a remote \
                     already, choose it in the graph."
                }
                _ => "HEAD has no commits of its own to put there.",
            };
            self.tell(message, window, cx);
            return Next::Nothing;
        }
        let range = Arc::new(range.clone());
        match asked {
            Asked::Plan => return Next::Plan(range),
            Asked::Quick(commit, Quick::Edit) if commit == range.head => return Next::AmendHead,
            Asked::Quick(commit, how) => self.quickly(&commit, how, range, window, cx),
        }
        Next::Nothing
    }

    fn quickly(
        &self,
        commit: &Oid,
        how: Quick,
        range: Arc<RebaseRange>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut plan = Plan::new(range);
        let Some(row) = plan.row_of_id(commit) else {
            return;
        };
        let id = commit.short(7).to_owned();
        let subject = plan.commit(row).summary.subject.clone();
        let action = match how {
            Quick::Reword => Action::Reword,
            Quick::Edit => Action::Edit,
            Quick::SquashIntoParent => Action::Squash,
            Quick::Drop => Action::Drop,
            Quick::FixupStaged | Quick::MoveUp | Quick::MoveDown => Action::Pick,
        };
        let refused = plan.refuses(row, action).or_else(|| {
            let merge = plan.commit(row).is_merge();
            (merge && how != Quick::Reword).then_some("A merge commit stays where it is.")
        });
        if let Some(reason) = refused {
            self.tell(reason, window, cx);
            return;
        }
        match how {
            Quick::MoveUp | Quick::MoveDown => {
                if !plan.shift(&[row], how == Quick::MoveUp) {
                    let end = match how {
                        Quick::MoveUp => "above",
                        _ => "below",
                    };
                    let message = format!(
                        "{id} can't change places with what is {end} it: there is a merge or a \
                         fork between them, or nothing."
                    );
                    self.tell(message, window, cx);
                    return;
                }
            }
            Quick::FixupStaged => {}
            _ => plan.set_action(&[row], action),
        }
        if let Some(problem) = plan.problem(row) {
            self.tell(format!("{problem}."), window, cx);
            return;
        }
        // Only HEAD's own message: git amends the commit, whatever is uncommitted.
        let amends = how == Quick::Reword && row + 1 == plan.len();
        let stash = !amends && is_dirty(self.repo().read(cx));
        // `rebase.updateRefs` is what the user wants of every rebase.
        let along = plan.range().update_refs.unwrap_or(false);
        let head = plan.range().head.clone();
        match how {
            Quick::Reword | Quick::SquashIntoParent => {
                let target = plan.target(row).unwrap_or(row);
                let (title, label, button) = if how == Quick::Reword {
                    (format!("Reword {id}"), "Message", "Reword commit")
                } else {
                    let parent = plan.commit(target).summary.id.short(7).to_owned();
                    let title = format!("Squash {id} into {parent}");
                    (title, "Message of both", "Squash commits")
                };
                let message = plan.message(target);
                let original = message.clone();
                let plan = Rc::new(plan);
                let check = {
                    let (this, plan) = (self.clone(), plan.clone());
                    move |answers: &Answers, cx: &App| {
                        let typed = answers.text("message");
                        let mut plan = (*plan).clone();
                        plan.set_message(target, typed.to_owned());
                        let same = how == Quick::Reword && typed == original.trim();
                        let verdict = Verdict::ready(button).missing(typed.is_empty() || same);
                        this.rewrites(verdict, &plan, &head, stash, cx)
                    }
                };
                let this = self.clone();
                Form::new(title)
                    .text("message", label, message, "Commit message")
                    .several_lines()
                    .check(check)
                    .open(self.repo(), window, cx, move |answers, _, _| {
                        let mut plan = (*plan).clone();
                        plan.set_message(target, answers.text("message").to_owned());
                        this.write(LocalWrite::RebasePlan(plan.to_write(stash, along)));
                    });
            }
            Quick::Drop => {
                let check = {
                    let (this, plan) = (self.clone(), plan.clone());
                    move |_: &Answers, cx: &App| {
                        let verdict = Verdict::ready("Drop commit")
                            .danger()
                            .list([format!("{id} {subject}")])
                            .lose("Its changes leave the branch and your files.");
                        this.rewrites(verdict, &plan, &head, stash, cx)
                            .note("You can undo this until the branch moves on.")
                    }
                };
                let this = self.clone();
                Form::new("Drop commit").check(check).open(
                    self.repo(),
                    window,
                    cx,
                    move |_, _, _| {
                        this.write(LocalWrite::RebasePlan(plan.to_write(stash, along)));
                    },
                );
            }
            Quick::Edit | Quick::MoveUp | Quick::MoveDown | Quick::FixupStaged => {
                let write = if how == Quick::FixupStaged {
                    // The rest is rewritten as if this one had another message.
                    plan.set_action(&[row], Action::Reword);
                    plan.set_message(row, format!("{}\n", plan.message(row)) + "with more");
                    LocalWrite::FixupStaged {
                        into: commit.clone(),
                        head: head.clone(),
                    }
                } else {
                    LocalWrite::RebasePlan(plan.to_write(stash, along))
                };
                let staged = self.repo().read(cx).changes().is_some_and(|c| c.staged > 0);
                let unstages = staged && how != Quick::FixupStaged;
                if plan.effect().pushed == 0 && !unstages {
                    self.write(write);
                    return;
                }
                let (title, button) = match how {
                    Quick::Edit => (format!("Edit {id}"), "Edit commit"),
                    Quick::FixupStaged => {
                        (format!("Add the staged changes to {id}"), "Add to commit")
                    }
                    Quick::MoveUp => (format!("Move {id} up"), "Move commit"),
                    _ => (format!("Move {id} down"), "Move commit"),
                };
                let stash = stash && how != Quick::FixupStaged;
                let check = {
                    let this = self.clone();
                    move |_: &Answers, cx: &App| {
                        this.rewrites(Verdict::ready(button), &plan, &head, stash, cx)
                    }
                };
                let this = self.clone();
                Form::new(title).about(subject).check(check).open(
                    self.repo(),
                    window,
                    cx,
                    move |_, _, _| this.write(write.clone()),
                );
            }
        }
    }

    /// Adds to a dialog's verdict what the plan rewrites, and what can keep it from happening.
    fn rewrites(
        &self,
        mut verdict: Verdict,
        plan: &Plan,
        head: &Oid,
        stash: bool,
        cx: &App,
    ) -> Verdict {
        let effect = plan.effect();
        if effect.pushed > 0 {
            verdict = verdict.warn(pushed(effect.pushed));
        }
        if effect.rewritten > 1 {
            verdict = verdict.note(format!(
                "{} are made again, with new ids.",
                count(effect.rewritten, "commit")
            ));
        }
        if stash {
            verdict = verdict.note(STASHED);
        }
        let moved = self.repo().read(cx).head() != Some(head);
        verdict
            .refusal(moved.then_some("HEAD has moved since. Close this and start again."))
            .refusal(self.busy(cx))
    }

    /// What a finished rebase did, in a few words.
    pub(crate) fn rebased(&self, job: &JobSnapshot, undo: &RebaseUndo) -> String {
        // Not from the refs, which can still be those of the middle of the rebase.
        let branch = undo.head.name.short();
        let JobKind::Write(write) = &job.kind else {
            return format!("Rebased {branch}.");
        };
        match write {
            LocalWrite::FixupStaged { into, .. } => {
                format!("Added the staged changes to {}.", into.short(7))
            }
            LocalWrite::RebasePlan(plan) => {
                let changed: Vec<_> = (plan.steps.iter())
                    .filter(|step| step.action != RebaseAction::Pick)
                    .collect();
                match changed[..] {
                    [step] => {
                        let id = step.commit.short(7);
                        match step.action {
                            RebaseAction::Reword(_) => format!("Reworded {id}."),
                            RebaseAction::Drop => format!("Dropped {id}."),
                            RebaseAction::Squash(_) | RebaseAction::Fixup => {
                                format!("Squashed {id}.")
                            }
                            _ => format!("Rebased {branch}."),
                        }
                    }
                    _ => format!("Rebased {branch}."),
                }
            }
            _ => format!("Rebased {branch}."),
        }
    }
}

/// Whether git would refuse to start without a stash. Until the files were read that counts as a
/// yes: with nothing to stash, git stashes nothing.
pub(super) fn is_dirty(repo: &RepoModel) -> bool {
    repo.uncommitted().is_none_or(|files| !files.is_empty())
}

pub(super) const STASHED: &str = "Your uncommitted changes are stashed meanwhile. They come back \
                                  at the end, none of them staged.";

/// What it means to rewrite this many commits a remote has.
pub(super) fn pushed(commits: usize) -> String {
    match commits {
        1 => "1 of the commits that change is on a remote already. The next push has to replace \
              it there."
            .to_owned(),
        n => format!(
            "{n} of the commits that change are on a remote already. The next push has to replace \
             them there."
        ),
    }
}
