//! What moves HEAD's branch or adds to it: merge, rebase, cherry-pick, revert and reset. And
//! discarding changes, which goes with them for what it can lose.

use cairn_repo::{
    Head, Intent, JobKind, LocalWrite, LostForGood, MergeMode, Oid, RefEntry, RefName, RepoPath,
    ResetMode,
};
use gpui::{App, SharedString, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command, count, shown};
use crate::reach;

const MERGES: [MergeMode; 4] = [
    MergeMode::Default,
    MergeMode::NoFastForward,
    MergeMode::Squash,
    MergeMode::FastForwardOnly,
];

const RESETS: [ResetMode; 3] = [ResetMode::Soft, ResetMode::Mixed, ResetMode::Hard];

impl Operations {
    /// Asks how, and merges this branch, tag or commit into HEAD.
    pub fn merge(&self, what: &str, window: &mut Window, cx: &mut App) {
        let into = self.repo.read(cx).head_name();
        let seen = self.branch_seen(cx);
        let write = {
            let what = what.to_owned();
            move |answers: &Answers| LocalWrite::Merge {
                what: what.clone(),
                mode: MERGES[answers.choice("mode")],
            }
        };
        let this = self.clone();
        let check = {
            let (this, write) = (this.clone(), write.clone());
            move |answers: &Answers, cx: &App| {
                Verdict::ready(match MERGES[answers.choice("mode")] {
                    MergeMode::Squash => "Squash",
                    MergeMode::FastForwardOnly => "Fast-forward",
                    _ => "Merge",
                })
                .refusal(this.busy(cx))
                .command(command::write(&write(answers)))
            }
        };
        Form::new(format!("Merge {} into {into}", shown(what)))
            .choice(
                "mode",
                options([
                    (
                        "Merge",
                        "Fast-forward if it can, and make a merge commit otherwise",
                    ),
                    ("No fast-forward", "Always make a merge commit"),
                    (
                        "Squash",
                        "Stage all of its changes as one, for you to commit",
                    ),
                    (
                        "Fast-forward only",
                        "Move the branch up, or fail if it has commits of its own",
                    ),
                ]),
                0,
            )
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write_if_still(seen.clone(), write(answers));
            });
    }

    /// Moves HEAD's branch up to this branch, tag or commit, and fails if that would take more
    /// than moving it.
    pub fn fast_forward(&self, to: &str) {
        self.write(LocalWrite::Merge {
            what: to.to_owned(),
            mode: MergeMode::FastForwardOnly,
        });
    }

    /// Asks first, and rebases HEAD's branch onto this branch, tag or commit.
    pub fn rebase(&self, onto: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let branch = repo.head_name();
        let pushed = repo
            .branch()
            .and_then(|name| repo.local(name)?.upstream.as_ref())
            .filter(|up| up.target.is_some())
            .map(|up| up.name.short().to_owned());
        let seen = self.branch_seen(cx);
        let write = LocalWrite::Rebase {
            onto: onto.to_owned(),
        };
        let about = format!(
            "The commits of {branch} that {} doesn't have are made again on top of it, with new \
             ids.",
            shown(onto)
        );
        let this = self.clone();
        let check = {
            let (this, write) = (this.clone(), write.clone());
            move |_: &Answers, cx: &App| {
                let mut verdict = Verdict::ready("Rebase")
                    .refusal(this.busy(cx))
                    .command(command::write(&write));
                if let Some(upstream) = &pushed {
                    verdict = verdict.note(format!(
                        "If some of them are on {upstream} already, the next push has to replace \
                         them there."
                    ));
                }
                verdict
            }
        };
        Form::new(format!("Rebase {branch} onto {}", shown(onto)))
            .about(about)
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write_if_still(seen.clone(), write.clone());
            });
    }

    /// Asks first, and applies these commits to HEAD, oldest first.
    pub fn cherry_pick(&self, commits: Vec<Oid>, window: &mut Window, cx: &mut App) {
        let commits = self.oldest_first(commits, cx);
        let onto = self.repo.read(cx).head_name();
        let title = format!("Cherry-pick {} onto {onto}", named(&commits));
        let about = if commits.len() == 1 {
            "A new commit makes the same changes there."
        } else {
            "New commits make the same changes there, oldest first."
        };
        let write = LocalWrite::CherryPick(commits);
        self.ask_commit(title, about, "Cherry-pick", write, window, cx);
    }

    /// Asks first, and undoes these commits with new ones, newest first.
    pub fn revert(&self, commits: Vec<Oid>, window: &mut Window, cx: &mut App) {
        let mut commits = self.oldest_first(commits, cx);
        commits.reverse();
        let on = self.repo.read(cx).head_name();
        let title = format!("Revert {} on {on}", named(&commits));
        let about = if commits.len() == 1 {
            "A new commit takes its changes back. The commit itself stays."
        } else {
            "New commits take their changes back, newest first. The commits themselves stay."
        };
        let write = LocalWrite::Revert(commits);
        self.ask_commit(title, about, "Revert", write, window, cx);
    }

    /// These commits in the order they were made, which is the graph's from the bottom up. git
    /// takes them as they come, and one that builds on another has to come after it.
    fn oldest_first(&self, mut commits: Vec<Oid>, cx: &App) -> Vec<Oid> {
        if let Some(history) = self.repo.read(cx).history() {
            commits.sort_by_key(|id| std::cmp::Reverse(history.layout.row_of(id)));
        }
        commits
    }

    fn ask_commit(
        &self,
        title: String,
        about: &'static str,
        button: &'static str,
        write: LocalWrite,
        window: &mut Window,
        cx: &mut App,
    ) {
        let seen = self.branch_seen(cx);
        let this = self.clone();
        let check = {
            let (this, write) = (this.clone(), write.clone());
            move |_: &Answers, cx: &App| {
                Verdict::ready(button)
                    .refusal(this.busy(cx))
                    .command(command::write(&write))
            }
        };
        Form::new(title)
            .about(about)
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write_if_still(seen.clone(), write.clone());
            });
    }

    /// Asks which kind of reset, starting with `mode`, and says what a hard one loses.
    pub fn reset(&self, to: Oid, mode: ResetMode, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let branch = repo.head_name();
        let left = self.left_behind(&to, cx);
        let seen = self.head_seen(cx);
        let write = {
            let to = to.clone();
            move |answers: &Answers| LocalWrite::Reset {
                to: to.clone(),
                mode: RESETS[answers.choice("mode")],
            }
        };
        let this = self.clone();
        let check = {
            let (this, write, branch) = (this.clone(), write.clone(), branch.clone());
            move |answers: &Answers, cx: &App| {
                let write = write(answers);
                let mode = RESETS[answers.choice("mode")];
                let mut verdict = Verdict::ready("Reset").command(command::write(&write));
                // A hard reset is git's own way out of a merge; the others refuse in one.
                if mode != ResetMode::Hard {
                    if let Some(n) = left.filter(|n| *n > 0) {
                        verdict = verdict.note(format!(
                            "{} will be on no branch or tag any more. The changes stay with you.",
                            count(n, "commit")
                        ));
                    }
                    return verdict.refusal(this.busy(cx).filter(|_| mode == ResetMode::Soft));
                }
                verdict = Verdict::ready("Reset and lose changes")
                    .danger()
                    .command(command::write(&write));
                match this.repo.read(cx).uncommitted() {
                    Some(changed) if changed.is_empty() => {
                        verdict = verdict.note("You have no uncommitted changes to lose.");
                    }
                    Some(changed) => {
                        verdict = verdict
                            .list(changed.iter().map(|path| path.to_string()))
                            .lose(format!(
                                "Uncommitted changes in {} will be lost for good.",
                                count(changed.len(), "file")
                            ));
                    }
                    None => {
                        verdict = verdict.lose("Uncommitted changes will be lost for good.");
                    }
                }
                match left {
                    Some(0) => verdict,
                    Some(n) => verdict.lose(format!(
                        "{} on no other branch or tag will be lost.",
                        count(n, "commit")
                    )),
                    None => verdict.warn(format!(
                        "Commits that only {branch} has and that this leaves out will be lost."
                    )),
                }
            }
        };
        let chosen = RESETS.iter().position(|m| *m == mode).unwrap_or(1);
        Form::new(format!("Reset {branch} to {}", to.short(7)))
            .choice(
                "mode",
                options([
                    ("Soft", "Move the branch, and keep every change staged"),
                    (
                        "Mixed",
                        "Move the branch, and keep every change, but unstaged",
                    ),
                    (
                        "Hard",
                        "Move the branch, and make every file as it is in that commit",
                    ),
                ]),
                chosen,
            )
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write_if_still(seen.clone(), write(answers));
            });
    }

    /// Asks before `then` throws away part of a file's changes.
    pub fn discard_part(
        &self,
        what: &str,
        file: &str,
        loss: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
        then: impl Fn(&mut App) + 'static,
    ) {
        let (button, loss) = (format!("Discard {what}"), loss.into());
        Form::new(format!("Discard {what} in {file}"))
            .check(move |_, _| Verdict::ready(button.clone()).danger().lose(loss.clone()))
            .open(&self.repo, window, cx, move |_, _, cx| then(cx));
    }

    /// Asks first, then throws away these files' unstaged changes. The Job keeps a copy, which
    /// is offered back.
    pub fn discard(&self, paths: Vec<RepoPath>, window: &mut Window, cx: &mut App) {
        if paths.is_empty() {
            return;
        }
        let repo = self.repo.read(cx);
        let deleted = paths.iter().filter(|path| repo.is_untracked(path)).count();
        let folders = paths.iter().any(|path| path.as_bytes().ends_with(b"/"));
        let changed = paths.len() - deleted;
        let title = match &paths[..] {
            [path] if deleted == 1 => format!("Delete {}", file_name(path)),
            [path] => format!("Discard changes in {}", file_name(path)),
            _ => format!("Discard changes in {}", count(paths.len(), "file")),
        };
        let list: Vec<String> = paths.iter().map(ToString::to_string).collect();
        let check = move |_: &Answers, _: &App| {
            let mut verdict = Verdict::ready(match (changed, deleted) {
                (0, 1) if folders => "Delete folder".to_owned(),
                (0, 1) => "Delete file".to_owned(),
                (0, n) => format!("Delete {}", count(n, "file")),
                _ => "Discard changes".to_owned(),
            })
            .danger()
            .list(list.clone());
            if changed > 0 {
                verdict =
                    verdict.lose("The files go back to what is staged, or to the last commit.");
            }
            if deleted > 0 {
                let which = if folders {
                    "Every file git doesn't track in what is listed will be deleted.".to_owned()
                } else if deleted == 1 {
                    "1 file git doesn't track will be deleted.".to_owned()
                } else {
                    format!("{deleted} files git doesn't track will be deleted.")
                };
                verdict = verdict.lose(which);
            }
            verdict.note("Cairn keeps a copy, and offers it back.")
        };
        let this = self.clone();
        Form::new(title)
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(LocalWrite::Discard(paths.clone()));
            });
    }

    /// The Job of a discard, a restore or a reset did nothing, because it can't keep a copy of
    /// some files. Asks whether to do it all the same, which loses them.
    pub(super) fn lose_for_good(&self, lost: LostForGood, window: &mut Window, cx: &mut App) {
        let LostForGood {
            files,
            more,
            anyway,
        } = lost;
        let button = match anyway.plain() {
            LocalWrite::Reset { .. } => "Reset anyway",
            LocalWrite::RestoreFile { .. } => "Restore anyway",
            _ => "Discard anyway",
        };
        let what = match files.len() + more {
            1 => {
                "It is too large for Cairn to keep a copy of, and will be gone for good.".to_owned()
            }
            n => format!(
                "These {n} files are too large for Cairn to keep a copy of, and will be gone for good."
            ),
        };
        let check = move |_: &Answers, _: &App| {
            Verdict::ready(button)
                .danger()
                .list(files.clone())
                .and_more(more)
                .lose(what.clone())
                .note("Nothing has been changed yet.")
        };
        let (this, seen) = (self.clone(), self.head_seen(cx));
        Form::new("No copy can be kept").check(check).open(
            &self.repo,
            window,
            cx,
            move |_, _, _| this.write_if_still(seen.clone(), anyway.clone()),
        );
    }

    /// Switches to a branch, and does `then` once that has worked: the way to do something to a
    /// branch that isn't checked out.
    pub(super) fn on_branch(
        &self,
        branch: &str,
        then: impl FnOnce(&Operations, &mut Window, &mut App) + 'static,
    ) {
        let kind = JobKind::Switch {
            branch: branch.to_owned(),
        };
        self.after(kind, then);
        self.send(Intent::Switch(branch.to_owned()));
    }

    /// How many commits this branch has that no other branch or tag has, here or on a remote.
    /// `None` when the graph can't tell.
    pub(super) fn only_on(&self, branch: &RefEntry, cx: &App) -> Option<usize> {
        let others = self.commits_of_refs(&[&branch.name], cx)?;
        reach::only_from(self.repo.read(cx).history()?, &branch.target, &others)
    }

    /// How many commits lead to this one that no branch or tag has. `None` when the graph can't
    /// tell, as when it doesn't show it.
    pub(super) fn only_at(&self, commit: &Oid, cx: &App) -> Option<usize> {
        let others = self.commits_of_refs(&[], cx)?;
        reach::only_from(self.repo.read(cx).history()?, commit, &others)
    }

    /// How many commits these two branches have that nothing else has, for when both go.
    pub(super) fn only_on_both(&self, one: &RefEntry, two: &RefEntry, cx: &App) -> Option<usize> {
        let mut others = self.commits_of_refs(&[&one.name, &two.name], cx)?;
        let history = self.repo.read(cx).history()?;
        let of_one = reach::only_from(history, &one.target, &others)?;
        others.push(one.target.clone());
        Some(of_one + reach::only_from(history, &two.target, &others)?)
    }

    /// How many commits no branch or tag has any more once HEAD's branch is reset to `to`.
    pub(super) fn left_behind(&self, to: &Oid, cx: &App) -> Option<usize> {
        let repo = self.repo.read(cx);
        let Head::Branch { name, target } = &repo.refs()?.head else {
            return None;
        };
        let mut others = self.commits_of_refs(&[name], cx)?;
        others.push(to.clone());
        reach::only_from(repo.history()?, target.as_ref()?, &others)
    }

    /// The commits every branch and tag but these is at.
    fn commits_of_refs(&self, but: &[&RefName], cx: &App) -> Option<Vec<Oid>> {
        let refs = self.repo.read(cx).refs()?;
        let entries = refs.local.iter().chain(&refs.remote).chain(&refs.tags);
        let mut commits: Vec<Oid> = entries
            .filter(|entry| !but.contains(&&entry.name))
            .map(|entry| entry.peeled.as_ref().unwrap_or(&entry.target).clone())
            .collect();
        // Being checked out keeps a commit too.
        if let Head::Detached { target } = &refs.head {
            commits.push(target.clone());
        }
        commits.sort_unstable();
        commits.dedup();
        Some(commits)
    }

    /// The local branches whose every commit HEAD has too, but for the one it is on and those a
    /// remote has as its default. `None` when the graph can't tell yet.
    pub(super) fn merged(&self, cx: &App) -> Option<Vec<String>> {
        let repo = self.repo.read(cx);
        let refs = repo.refs()?;
        let remotes = repo.remotes();
        let kept = |name: &str| {
            Some(name) == repo.branch()
                || matches!(name, "main" | "master")
                || remotes
                    .iter()
                    .any(|remote| repo.is_default_branch(remote, name))
        };
        let tips: Vec<Oid> = refs
            .local
            .iter()
            .map(|entry| entry.target.clone())
            .collect();
        let merged = reach::led_to(repo.history()?, repo.head()?, &tips)?;
        let names = refs.local.iter().map(|entry| entry.name.short());
        Some(
            names
                .zip(merged)
                .filter(|(name, merged)| *merged && !kept(name))
                .map(|(name, _)| name.to_owned())
                .collect(),
        )
    }
}

fn options<const N: usize>(
    options: [(&'static str, &'static str); N],
) -> [(SharedString, SharedString); N] {
    options.map(|(label, does)| (label.into(), does.into()))
}

fn named(commits: &[Oid]) -> String {
    match commits {
        [one] => one.short(7).to_owned(),
        _ => count(commits.len(), "commit"),
    }
}

fn file_name(path: &RepoPath) -> String {
    let path = path.to_string();
    let name = path.trim_end_matches('/');
    name.rsplit('/').next().unwrap_or(name).to_owned()
}
