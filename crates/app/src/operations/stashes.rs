//! Stashes.

use cairn_repo::{LocalWrite, StashRef};
use gpui::{App, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command, count};

impl Operations {
    /// Asks for a message, and stashes everything.
    pub fn stash(&self, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        // With nothing else to stash, untracked files are what the user means.
        let only_untracked = repo.uncommitted().is_some_and(|paths| paths.is_empty())
            && !repo.untracked().is_empty();
        let make = |answers: &Answers| LocalWrite::StashPush {
            message: answers.given("message"),
            untracked: answers.on("untracked"),
            paths: Vec::new(),
        };
        let this = self.clone();
        let check = {
            let this = this.clone();
            move |answers: &Answers, cx: &App| {
                let repo = this.repo.read(cx);
                let untracked = repo.untracked().len();
                let changed = repo.uncommitted().map(|paths| paths.len());
                let nothing = match (changed, answers.on("untracked")) {
                    (Some(0), false) if untracked > 0 => {
                        Some("Only files git doesn't track have changed")
                    }
                    (Some(0), _) if untracked == 0 => Some("There are no changes to stash"),
                    _ => None,
                };
                let mut verdict = Verdict::ready("Stash")
                    .refusal(nothing)
                    .command(command::write(&make(answers)));
                if let Some(n) = changed.filter(|n| *n > 0) {
                    verdict = verdict.note(format!(
                        "Changes in {} are put away, and the files go back to the last commit.",
                        count(n, "file")
                    ));
                }
                if untracked > 0 && answers.on("untracked") {
                    verdict = verdict
                        .note("Files git doesn't track are put away too, and leave the folder.");
                }
                verdict
            }
        };
        Form::new("Stash changes")
            .text("message", "Message (optional)", "", "What you were doing")
            .toggle("untracked", "Include untracked files", only_untracked)
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(make(answers));
            });
    }

    /// Applies a stash, and keeps it unless `pop`.
    pub fn apply_stash(&self, stash: StashRef, pop: bool) {
        self.write(LocalWrite::StashApply { stash, pop });
    }

    /// Applies the newest stash and drops it.
    pub fn pop_newest_stash(&self, window: &mut Window, cx: &mut App) {
        let refs = self.repo.read(cx).refs();
        let newest = refs.and_then(|refs| refs.stashes.first());
        match newest {
            Some(stash) => {
                let stash = StashRef {
                    index: 0,
                    target: stash.target.clone(),
                };
                self.apply_stash(stash, true);
            }
            None => self.tell("There is no stash to pop.", window, cx),
        }
    }

    pub fn drop_stash(&self, stash: StashRef, window: &mut Window, cx: &mut App) {
        let refs = self.repo.read(cx).refs();
        let message = refs
            .and_then(|refs| refs.stashes.get(stash.index))
            .filter(|entry| entry.target == stash.target)
            .map(|entry| entry.message.clone());
        let write = LocalWrite::StashDrop(stash.clone());
        let check = {
            let write = write.clone();
            move |_: &Answers, _: &App| {
                Verdict::ready("Drop stash")
                    .danger()
                    .list(message.clone())
                    .lose("The changes in it will be lost.")
                    .command(command::write(&write))
            }
        };
        let this = self.clone();
        Form::new(format!("Drop {}", command::stash_name(&stash)))
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(write.clone());
            });
    }
}
