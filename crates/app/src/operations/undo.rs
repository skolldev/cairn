//! Taking back what was done last, and going back to where HEAD was. Each says what it does to
//! the branch and the files before it does it: a key pressed in the wrong place changes nothing.

use cairn_repo::{
    HeadMove, Intent, LocalWrite, MoveBack, Oid, Operation, SwitchTarget, Undo, UndoStep,
};
use gpui::{App, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command, count, shown};
use crate::command_palette::did;
use crate::jobs::undo::{TakeBack, shortened};
use crate::reach;
use crate::when;

impl Operations {
    /// Asks first, and undoes this, or does it again.
    pub fn take_back(&self, take: TakeBack, window: &mut Window, cx: &mut App) {
        let TakeBack {
            undo,
            restore,
            title,
        } = take;
        let mut form = Form::new(title);
        let (mut lines, mut pushed) = (Vec::new(), None);
        match &undo.intent {
            Intent::Write(LocalWrite::Undo(step)) => {
                lines = self.what_it_does(step);
                pushed = self.pushed(step, cx);
            }
            Intent::Write(LocalWrite::RestoreDiscarded(_)) => lines.push(
                "The files get back what was discarded, unless they have changed since.".to_owned(),
            ),
            _ => {}
        }
        if restore.is_some() {
            lines.push("The files it replaced that git didn't track come back too.".to_owned());
        }
        for line in lines {
            form = form.about(line);
        }
        self.confirm(form, undo, restore, pushed, window, cx);
    }

    fn confirm(
        &self,
        form: Form,
        undo: Undo,
        then: Option<Undo>,
        warning: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let this = self.clone();
        let Undo { what, intent } = undo;
        let command = match &intent {
            Intent::Write(write) => command::write(write),
            Intent::Switch(branch) => Some(command::switch(branch)),
            _ => None,
        };
        // Bringing back a branch or a file can be done at any time.
        let moves = matches!(
            &intent,
            Intent::Switch(_)
                | Intent::Write(
                    LocalWrite::SwitchDetached(_)
                        | LocalWrite::Undo(UndoStep::Move { .. } | UndoStep::SwitchBack { .. })
                )
        );
        let check = move |_: &Answers, cx: &App| {
            let verdict = Verdict::ready(what.clone())
                .refusal(this.busy(cx).filter(|_| moves))
                .command(command.clone());
            match &warning {
                Some(warning) => verdict.warn(warning.clone()),
                None => verdict,
            }
        };
        let this = self.clone();
        form.check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.send(intent.clone());
                if let Some(then) = &then {
                    this.send(then.intent.clone());
                }
            });
    }

    /// What a step does to the branch and the files, a line each.
    fn what_it_does(&self, step: &UndoStep) -> Vec<String> {
        match step {
            UndoStep::Move {
                from,
                to,
                how,
                operation,
                redo,
            } => {
                let branch = from.branch.as_deref().unwrap_or("HEAD");
                let goes = match to {
                    Some(to) if *redo => format!("{branch} goes to {} again.", to.short(7)),
                    Some(to) => format!("{branch} goes back to {}.", to.short(7)),
                    None => format!("{branch} is left without commits."),
                };
                let files = match how {
                    MoveBack::KeepAll if *redo => "Your files stay as they are.",
                    MoveBack::KeepAll => {
                        "Your files stay as they are, and what was in the commit is staged again."
                    }
                    MoveBack::KeepWorktree => "Your files stay as they are.",
                    MoveBack::KeepChanges => {
                        "Your files change with it. Uncommitted changes stay, and where they are \
                         in the way git refuses."
                    }
                };
                let message = (*operation == Operation::Commit && !redo)
                    .then(|| "The commit message is kept for the next commit.".to_owned());
                [Some(format!("{goes} {files}")), message]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            UndoStep::SwitchBack { from, to, remove } => {
                let to = match to {
                    SwitchTarget::Branch(name) | SwitchTarget::New { name, .. } => name.clone(),
                    SwitchTarget::Remote(name) => name.short().to_owned(),
                    SwitchTarget::Detached(id) => format!("{}, on no branch", id.short(7)),
                };
                let gone = from.branch.as_ref().filter(|_| *remove);
                let goes = format!("HEAD goes back to {to}. Uncommitted changes stay.");
                let deleted = gone.map(|name| {
                    format!("The branch {name}, which that switch made, is deleted again.")
                });
                [Some(goes), deleted].into_iter().flatten().collect()
            }
            UndoStep::RestoreBranch { name, at, config } => {
                let merge = config.iter().any(|(key, _)| key.ends_with(".merge"));
                let upstream = if merge { ", with its upstream" } else { "" };
                vec![format!("{name} is at {} again{upstream}.", at.short(7))]
            }
            UndoStep::RemoveBranch { name, at } => {
                vec![format!(
                    "{name} has had no commits of its own since it was made at {}.",
                    at.short(7)
                )]
            }
            UndoStep::RestoreTag { name, at } => {
                vec![format!("{name} is on {} again.", at.short(7))]
            }
            UndoStep::RestoreStash { message, .. } => {
                vec![format!("“{message}” is the newest stash again.")]
            }
            UndoStep::ReopenConflicts(_) => vec![
                "The files are as they were before, and in conflict again. Where one has changed \
                 since, nothing is brought back."
                    .to_owned(),
            ],
        }
    }

    /// What to say of a commit that the upstream has already, before it is undone here alone.
    fn pushed(&self, step: &UndoStep, cx: &App) -> Option<String> {
        let UndoStep::Move {
            from,
            operation,
            redo: false,
            ..
        } = step
        else {
            return None;
        };
        // The commits a pull or a reset brought aren't this branch's own work.
        if matches!(operation, Operation::Pull | Operation::Reset) {
            return None;
        }
        let upstream = self.upstream_with(from.at.as_ref()?, cx)?;
        let what = match operation {
            Operation::Other => "what is here now",
            Operation::Rebase => "the rebased commits",
            _ => "this commit",
        };
        Some(format!(
            "{upstream} has {what} already. To take it back there too, the next push has to \
             replace it, for everyone."
        ))
    }

    /// The upstream of HEAD's branch, by its short name, if it has this commit.
    fn upstream_with(&self, commit: &Oid, cx: &App) -> Option<String> {
        let repo = self.repo.read(cx);
        let head = repo.head_entry()?;
        let upstream = head.upstream.as_ref()?;
        let target = upstream.target.as_ref()?;
        let counted = repo
            .count(head)
            .filter(|_| head.target == *commit)
            .map(|count| count.ahead == 0);
        let has = counted
            .or_else(|| {
                let led = reach::led_to(repo.history()?, target, std::slice::from_ref(commit))?;
                Some(led[0])
            })
            .unwrap_or(target == commit);
        has.then(|| upstream.name.short().to_owned())
    }

    /// Asks first, and goes back to where HEAD was right after this.
    pub fn go_back(&self, to: &HeadMove, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(undo) = repo.refs().and_then(|refs| to.go_back(refs)) else {
            self.tell("HEAD is there now.", window, cx);
            return;
        };
        let was = format!(
            "HEAD was there after “{}”, {}.",
            shortened(&did(to)),
            when::relative(to.at, when::now())
        );
        let mut form = Form::new(undo.what.clone()).about(was);
        let mut warning = None;
        match &undo.intent {
            Intent::Write(LocalWrite::Undo(UndoStep::Move { from, .. })) => {
                let branch = from.branch.as_deref().unwrap_or("HEAD");
                form = form.about(
                    "Your files change with it. Uncommitted changes stay, and where they are in \
                     the way git refuses.",
                );
                warning = self.left_behind(&to.to, cx).filter(|n| *n > 0).map(|n| {
                    format!(
                        "{} will be on no branch or tag any more. Until git cleans up, Recent \
                         actions leads back to where {branch} is now.",
                        count(n, "commit")
                    )
                });
            }
            Intent::Write(LocalWrite::SwitchDetached(_)) => {
                form = form.about(
                    "HEAD will be detached: on this commit, and on no branch. No branch moves.",
                );
            }
            Intent::Switch(branch) => {
                form = form.about(format!(
                    "{} is still there, so nothing moves.",
                    shown(branch)
                ));
            }
            _ => {}
        }
        self.confirm(form, undo, None, warning, window, cx);
    }
}
