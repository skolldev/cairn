//! Interactive rebases, whose todo list is a plan the user made in Cairn, and the way back from
//! one.
//!
//! git's own `git rebase -i` does the work, and its sequence editor is a line of sh that puts the
//! prepared list in place of git's. No message ever goes through an editor. A commit that gets a
//! new one is first written again as an object of the same changes, author and date, with that
//! message, and the list picks this copy. So the message goes wherever the commit goes: through a
//! conflict, a `git rebase --continue` in a terminal, or out with it when the step is skipped.
//! With `exec git commit --amend`, skipping would give it to the commit before.
//!
//! See ADR 0016.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use cairn_write::{Invocation, JobClass};

use super::{Write, replaced};
use crate::rebase::{self, InRange, Range};
use crate::state::{Ask, Reading};
use crate::{
    CommitSummary, MovedRef, Oid, RebaseAction, RebasePlan, RebaseStep, RebaseUndo, RefName,
};

/// Where the prepared list waits for git, in the worktree's own git dir: the commit HEAD must be
/// at, and then the list.
const TODO: &str = "cairn-rebase-todo";

/// Puts [`TODO`] in place of the list git made, unless HEAD has moved since the user saw the
/// commits: git has read it by now, and rebases exactly that. It uses nothing but sh itself, and
/// finds everything from the list's own path, `<git dir>/rebase-merge/git-rebase-todo`, so there
/// is no path to quote. git adds the path as an argument at the end.
const INSTALL_TODO: &str = r#"cairn_todo() {
{
IFS= read -r expected
IFS= read -r head <"${1%/*}/orig-head"
[ "$expected" = "$head" ] || return 1
while IFS= read -r line; do printf '%s\n' "$line"; done
} <"${1%/*}/../cairn-rebase-todo" >"$1"
}
cairn_todo"#;

/// In git's own directory of a rebase, which goes when the rebase does: the commit HEAD was at
/// before what was staged was committed for this rebase to meld.
const STAGED_ON: &str = "rebase-merge/cairn-staged-on";

/// Starts the lines of a Job's output that say how to undo it.
const UNDO: &str = "To undo, move ";

const NO_MESSAGE: &str = "A commit needs a message. Nothing was changed.";

const MOVED: &str = "HEAD has moved since these commits were shown. Nothing was changed.";

pub(super) fn run(write: &mut Write, plan: &RebasePlan) -> Result<(), String> {
    let git_dir = nothing_in_progress(write)?;
    expect_head(write, &plan.expected_head)?;
    let range = Range::after(&|args| write.ask(args.iter().copied()), plan.base.clone())?;
    if let Some(message) = only_rewords_head(&range, plan) {
        if message.trim().is_empty() {
            return Err(NO_MESSAGE.to_owned());
        }
        return amending(write, false, |write| {
            write
                .git_with_stdin(
                    [
                        "-c",
                        "i18n.commitEncoding=UTF-8",
                        "commit",
                        "--quiet",
                        "--amend",
                        // Not what is staged.
                        "--only",
                        "--allow-empty",
                        "--cleanup=whitespace",
                        "--file=-",
                    ],
                    message.as_bytes(),
                )
                .map(drop)
        });
    }
    rebase(write, &git_dir, &range, plan, None)
}

/// Commits what is staged as a fixup of `into`, and rebases to meld it.
pub(super) fn fixup_staged(write: &mut Write, into: &Oid, head: &Oid) -> Result<(), String> {
    let git_dir = nothing_in_progress(write)?;
    expect_head(write, head)?;
    if !staged(write)? {
        return Err("Nothing is staged to add to the commit.".to_owned());
    }
    if into == head {
        return amending(write, true, |write| {
            write
                .git(["commit", "--quiet", "--amend", "--no-edit"])
                .map(drop)
        });
    }
    let base = rebase::parent(&|args| write.ask(args.iter().copied()), into)?;
    let update_refs = rebase::moves_branches(&|args| write.ask(args.iter().copied()))?;
    let mut range = Range::after(&|args| write.ask(args.iter().copied()), base.clone())?;
    match range.commits.iter().find(|c| c.summary.id == *into) {
        Some(commit) if commit.is_merge() => {
            return Err("A merge commit can't take in other changes this way.".to_owned());
        }
        Some(_) => {}
        None => {
            return Err(format!("{} isn't in the history of HEAD.", into.short(10)));
        }
    }
    write.git(["commit", "--quiet", &format!("--fixup={into}")])?;
    let fixup = head_of(write)?;
    // It belongs right behind its target, wherever a merge has come in since.
    range.commits = move_fixup(range.commits, into, &fixup);
    range.head = fixup.clone();
    let steps = range.commits.iter().map(|commit| RebaseStep {
        commit: commit.summary.id.clone(),
        action: if commit.summary.id == fixup {
            RebaseAction::Fixup
        } else {
            RebaseAction::Pick
        },
    });
    let plan = RebasePlan {
        base,
        steps: steps.collect(),
        expected_head: fixup.clone(),
        // What isn't staged stays with the user.
        autostash: true,
        update_refs,
    };
    let done = rebase(write, &git_dir, &range, &plan, Some(head));
    if done.is_err() && !in_a_rebase(&git_dir) && head_of(write)? == fixup {
        // git refused, so the changes go back to where they were.
        write.git(["reset", "--quiet", "--soft", head.as_str()])?;
    }
    done
}

fn move_fixup(commits: Vec<InRange>, into: &Oid, fixup: &Oid) -> Vec<InRange> {
    let mut moved = Vec::with_capacity(commits.len() + 1);
    for commit in commits {
        let target = (commit.summary.id == *into).then(|| (commit.stretch, commit.summary.clone()));
        moved.push(commit);
        if let Some((stretch, mut summary)) = target {
            summary.id = fixup.clone();
            summary.subject = format!("fixup! {}", summary.subject);
            moved.push(InRange {
                summary,
                message: String::new(),
                stretch,
            });
        }
    }
    moved
}

/// Runs `git rebase -i` with the list made from `plan`.
fn rebase(
    write: &mut Write,
    git_dir: &Path,
    range: &Range,
    plan: &RebasePlan,
    staged_on: Option<&Oid>,
) -> Result<(), String> {
    let branches = if plan.update_refs {
        rebase::branches(&|args| write.ask(args.iter().copied()))?
    } else {
        HashMap::new()
    };
    let list = List::new(range, plan, &branches)?;
    replaced::before_rebasing(write, plan.base.as_ref().map(Oid::as_str))?;
    let mut messages = HashMap::new();
    let committer = match list.messages[..] {
        [] => String::new(),
        _ => said(write, &["var", "GIT_COMMITTER_IDENT"])?,
    };
    for (commit, message) in &list.messages {
        let message = approved(write, git_dir, commit, message)?;
        if message != commit.message {
            let copy = copy_with_message(write, &committer, commit, &message)?;
            let subject = message.lines().next().unwrap_or_default().to_owned();
            messages.insert(&commit.summary.id, (copy, subject));
        }
    }
    let tips = Tips {
        git_dir: git_dir.to_owned(),
        head: head_name(write)?,
        before: plan.expected_head.clone(),
        staged_on: staged_on.cloned(),
        others: by_name(branches.clone()),
    };
    let todo = git_dir.join(TODO);
    let text = format!("{}\n{}", plan.expected_head, list.text(&messages));
    std::fs::write(&todo, text).map_err(|e| format!("couldn't write {}: {e}", todo.display()))?;

    let mut args = vec![
        // Dropped commits are named, but a copy stands in for each commit with a new message.
        "-c",
        "rebase.missingCommitsCheck=ignore",
        "-c",
        "i18n.commitEncoding=UTF-8",
        // git's default for a pick. `strip` would take the lines that start with `#` from each.
        "-c",
        "commit.cleanup=verbatim",
        "rebase",
        "--interactive",
        "--no-autosquash",
        // A commit that ends up without changes goes, unless others are melded into it: they
        // would go into the commit before it instead.
        if list.melds {
            "--empty=keep"
        } else {
            "--empty=drop"
        },
    ];
    let updates = rebase::can_update_refs();
    if updates {
        args.push(if plan.update_refs {
            "--update-refs"
        } else {
            "--no-update-refs"
        });
    }
    if plan.autostash {
        args.push("--autostash");
    }
    match &plan.base {
        Some(base) => args.push(base.as_str()),
        None => args.push("--root"),
    }
    let invocation = Invocation::new(JobClass::LocalWrite, write.workdir)
        .args(args)
        .sequence_editor(INSTALL_TODO);
    let done = write.run(invocation);
    let _ = std::fs::remove_file(&todo);
    if let Some(on) = staged_on {
        remember_staged(git_dir, on);
    }
    match done {
        Ok(_) => {
            tips.offer_undo(write);
            Ok(())
        }
        // It is done, but for the changes git had put away.
        Err(error) if super::still_stashed(&error) => {
            tips.offer_undo(write);
            Err(error)
        }
        // A stopped rebase has HEAD somewhere in the middle.
        Err(_) if !in_a_rebase(git_dir) && head_of(write)? != plan.expected_head => {
            Err(MOVED.to_owned())
        }
        Err(error) => Err(error),
    }
}

fn remember_staged(git_dir: &Path, on: &Oid) {
    if git_dir.join("rebase-merge").exists()
        && let Err(error) = std::fs::write(git_dir.join(STAGED_ON), on.as_str())
    {
        tracing::warn!(%error, "an abort will leave the fixup commit");
    }
}

/// The new message if the last commit's is all the plan changes. An amend does that whatever the
/// worktree looks like.
fn only_rewords_head<'p>(range: &Range, plan: &'p RebasePlan) -> Option<&'p str> {
    let (last, before) = plan.steps.split_last()?;
    let RebaseAction::Reword(message) = &last.action else {
        return None;
    };
    let in_order = (plan.steps.iter().map(|step| &step.commit))
        .eq(range.commits.iter().map(|commit| &commit.summary.id));
    let picks = before.iter().all(|step| step.action == RebaseAction::Pick);
    (!range.flattened && last.commit == range.head && in_order && picks).then_some(message)
}

/// git's todo list for a plan.
struct List<'p> {
    lines: Vec<Line<'p>>,
    /// The commits that get a message.
    messages: Vec<(&'p InRange, &'p str)>,
    /// Some commit is melded into another.
    melds: bool,
}

enum Line<'p> {
    /// A command and the commit it is about.
    Step(&'static str, &'p InRange),
    /// The merge, made again of HEAD and these.
    Merge(&'p InRange, Vec<String>),
    Label(String),
    Reset(String),
    UpdateRef(RefName),
}

/// A commit that stays, with those melded into it.
struct Kept<'p> {
    command: &'static str,
    commit: &'p InRange,
    message: Option<&'p str>,
    melded: Vec<&'p InRange>,
    /// The branches at any of them, and at commits dropped after them.
    branches: Vec<RefName>,
}

impl<'p> List<'p> {
    fn new(
        range: &'p Range,
        plan: &'p RebasePlan,
        branches: &HashMap<Oid, Vec<RefName>>,
    ) -> Result<Self, String> {
        let steps = matched(range, plan)?;
        if range.base.is_none()
            && (steps.iter()).all(|(_, action)| matches!(action, RebaseAction::Drop))
        {
            return Err("That would leave no commit at all.".to_owned());
        }
        let mut list = Self {
            lines: Vec::new(),
            messages: Vec::new(),
            melds: false,
        };
        let children = range.children();
        // The commit whose place HEAD has taken so far, by its id before the rebase.
        let mut at = range.base.as_ref();
        let mut start = 0;
        for original in range.commits.chunk_by(|a, b| a.stretch == b.stretch) {
            let (first, last) = (&original[0], &original[original.len() - 1]);
            let onto = first.summary.parents.first();
            if !range.flattened && onto != at {
                list.lines.push(Line::Reset(match onto {
                    Some(onto) => range.name_of(onto),
                    None => "[new root]".to_owned(),
                }));
            }
            let steps = &steps[start..start + original.len()];
            start += original.len();
            list.stretch(range, steps, branches)?;
            at = Some(&last.summary.id);
            // Once for the next commit, and again for each other place that comes back to it.
            let next = range.commits.get(start);
            let goes_on = next.is_some_and(|next| next.summary.parents.first() == at);
            let children = children.get(&last.summary.id).copied().unwrap_or(0);
            if children > usize::from(goes_on) {
                list.lines.push(Line::Label(label(&last.summary.id)));
            }
        }
        Ok(list)
    }

    /// Adds what becomes of the commits of one stretch.
    fn stretch(
        &mut self,
        range: &'p Range,
        steps: &[(&'p InRange, &'p RebaseAction)],
        branches: &HashMap<Oid, Vec<RefName>>,
    ) -> Result<(), String> {
        let mut kept: Option<Kept> = None;
        for &(commit, action) in steps {
            let here = branches.get(&commit.summary.id).cloned();
            let here = here.unwrap_or_default();
            if commit.is_merge() {
                let message = match action {
                    RebaseAction::Pick => None,
                    RebaseAction::Reword(message) => Some(message),
                    _ => return Err("A merge commit can only be kept or reworded.".to_owned()),
                };
                self.messages
                    .extend(message.map(|message| (commit, message.as_str())));
                let others = commit.summary.parents[1..].iter();
                let others = others.map(|id| range.name_of(id)).collect();
                self.lines.push(Line::Merge(commit, others));
                self.lines.extend(here.into_iter().map(Line::UpdateRef));
                continue;
            }
            let (command, message) = match action {
                RebaseAction::Pick => ("pick", None),
                RebaseAction::Reword(message) => ("pick", Some(message.as_str())),
                RebaseAction::Edit => ("edit", None),
                RebaseAction::Drop => {
                    self.lines.push(Line::Step("drop", commit));
                    match &mut kept {
                        Some(kept) => kept.branches.extend(here),
                        None => self.lines.extend(here.into_iter().map(Line::UpdateRef)),
                    }
                    continue;
                }
                RebaseAction::Squash(_) | RebaseAction::Fixup => {
                    let Some(kept) = &mut kept else {
                        return Err(format!(
                            "{} has no commit before it to be melded into.",
                            commit.summary.id.short(10)
                        ));
                    };
                    if let RebaseAction::Squash(message) = action {
                        kept.message = Some(message);
                    }
                    kept.melded.push(commit);
                    kept.branches.extend(here);
                    self.melds = true;
                    continue;
                }
            };
            let next = Kept {
                command,
                commit,
                message,
                melded: Vec::new(),
                branches: here,
            };
            if let Some(done) = kept.replace(next) {
                self.keep(done);
            }
        }
        if let Some(done) = kept {
            self.keep(done);
        }
        Ok(())
    }

    fn keep(&mut self, kept: Kept<'p>) {
        self.messages
            .extend(kept.message.map(|message| (kept.commit, message)));
        self.lines.push(Line::Step(kept.command, kept.commit));
        let melded = kept.melded.into_iter();
        self.lines
            .extend(melded.map(|commit| Line::Step("fixup", commit)));
        self.lines
            .extend(kept.branches.into_iter().map(Line::UpdateRef));
    }

    /// `messages` has the copy and the subject of each commit with a new message.
    fn text(&self, messages: &HashMap<&Oid, (Oid, String)>) -> String {
        let named = |commit: &InRange| match messages.get(&commit.summary.id) {
            Some((copy, subject)) => (copy.to_string(), subject.clone()),
            None => {
                let summary = &commit.summary;
                (summary.id.to_string(), summary.subject.clone())
            }
        };
        let mut text = String::new();
        for line in &self.lines {
            text += &match line {
                Line::Step(command, commit) => {
                    let (id, subject) = named(commit);
                    format!("{command} {id} {subject}\n")
                }
                Line::Merge(commit, others) => {
                    let (id, subject) = named(commit);
                    format!("merge -C {id} {} # {subject}\n", others.join(" "))
                }
                Line::Label(label) => format!("label {label}\n"),
                Line::Reset(to) => format!("reset {to}\n"),
                Line::UpdateRef(name) => format!("update-ref {}\n", name.as_str()),
            };
        }
        text
    }
}

fn label(id: &Oid) -> String {
    format!("cairn-{id}")
}

impl Range {
    /// What the todo list calls `id`: by its label when it is replayed, since it has another id
    /// by then.
    fn name_of(&self, id: &Oid) -> String {
        if self.commits.iter().any(|c| c.summary.id == *id) {
            label(id)
        } else {
            id.to_string()
        }
    }
}

/// The plan's steps with their commits, if it says what becomes of each commit of the range and
/// moves none past a merge or a fork. A plan that forgot one would lose it.
fn matched<'p>(
    range: &'p Range,
    plan: &'p RebasePlan,
) -> Result<Vec<(&'p InRange, &'p RebaseAction)>, String> {
    let mut commits: HashMap<&Oid, &InRange> =
        (range.commits.iter().map(|c| (&c.summary.id, c))).collect();
    let steps: Option<Vec<_>> = plan
        .steps
        .iter()
        .map(|step| Some((commits.remove(&step.commit)?, &step.action)))
        .collect();
    let Some(steps) = steps.filter(|_| commits.is_empty()) else {
        return Err("The plan doesn't name each commit once. Nothing was changed.".to_owned());
    };
    if !steps.is_sorted_by_key(|(commit, _)| commit.stretch) {
        return Err("A commit can't move past a merge or onto another line.".to_owned());
    }
    Ok(steps)
}

/// `message` as the user's `commit-msg` hook leaves it, or the hook's refusal: before anything
/// has changed, rather than halfway through. git runs that hook for `reword` too, but not for a
/// pick.
fn approved(
    write: &mut Write,
    git_dir: &Path,
    commit: &InRange,
    message: &str,
) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err(NO_MESSAGE.to_owned());
    }
    let file = git_dir.join("COMMIT_EDITMSG");
    let failed = |e: std::io::Error| format!("couldn't use {}: {e}", file.display());
    std::fs::write(&file, tidy(message) + "\n").map_err(failed)?;
    let path = file.to_string_lossy().replace('\\', "/");
    write
        .git(["hook", "run", "--ignore-missing", "commit-msg", "--", &path])
        .map_err(|said| {
            format!(
                "The commit-msg hook refused the new message of {}. Nothing was changed.\n{said}",
                commit.summary.id.short(10)
            )
        })?;
    let left = std::fs::read(&file).map_err(failed)?;
    let left = tidy(&String::from_utf8_lossy(&left));
    if left.is_empty() {
        return Err(NO_MESSAGE.to_owned());
    }
    Ok(left)
}

/// Without space at the ends of lines, blank lines too many or a line break at the end, as `git
/// commit` keeps a message no editor showed: lines that start with `#` are part of it.
fn tidy(message: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in message.lines().map(str::trim_end) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim_end().to_owned()
}

/// Writes `commit` again with another message and returns the copy, which no ref names. Its
/// parent is a stand-in with the files of the real one: `git rebase` takes a commit that is in its
/// place already as it is, and this one has yet to be signed and to get its committer.
fn copy_with_message(
    write: &mut Write,
    committer: &str,
    commit: &InRange,
    message: &str,
) -> Result<Oid, String> {
    let CommitSummary {
        id,
        parents,
        author,
        ..
    } = &commit.summary;
    let trees = match parents.first() {
        Some(parent) => {
            let trees = [id, parent].map(|commit| format!("{commit}^{{tree}}"));
            said(write, &["rev-parse", &trees[0], &trees[1]])?
        }
        None => {
            let tree = said(write, &["rev-parse", &format!("{id}^{{tree}}")])?;
            tree + "\n" + &object(write, "tree", b"")?
        }
    };
    let (tree, before) = trees
        .split_once('\n')
        .ok_or("git rev-parse left out a tree")?;
    let stand_in = format!(
        "tree {before}\nauthor {committer}\ncommitter {committer}\n\n\
         The commit before {id}, for a rebase in Cairn\n"
    );
    let stand_in = object(write, "commit", stand_in.as_bytes())?;
    let (sign, zone) = (author.offset < 0, author.offset.unsigned_abs() / 60);
    let author = format!(
        "{} <{}> {} {}{:02}{:02}",
        author.name,
        author.email,
        author.time,
        if sign { '-' } else { '+' },
        zone / 60,
        zone % 60
    );
    let copy = format!(
        "tree {tree}\nparent {stand_in}\nauthor {author}\ncommitter {committer}\n\n{message}\n"
    );
    object(write, "commit", copy.as_bytes()).map(Oid::from_hex)
}

fn object(write: &mut Write, kind: &str, content: &[u8]) -> Result<String, String> {
    let args = ["hash-object", "-w", "-t", kind, "--stdin"];
    let out = write.git_with_stdin(args, content)?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// What stands where before a rebase, for the way back once it is over.
pub(super) struct Tips {
    git_dir: PathBuf,
    /// HEAD's branch by its full name, or `HEAD` itself.
    head: String,
    before: Oid,
    staged_on: Option<Oid>,
    others: Vec<(RefName, Oid)>,
}

impl Tips {
    /// Before a rebase of HEAD starts. `None` with no commit yet.
    pub(super) fn now(write: &Write) -> Option<Self> {
        let ask: Ask = &|args| write.ask(args.iter().copied());
        // git may move other branches along, because the user's config says so.
        let others = match rebase::moves_branches(ask) {
            Ok(true) => rebase::branches(ask).ok()?,
            _ => HashMap::new(),
        };
        Some(Self {
            git_dir: said(write, &["rev-parse", "--absolute-git-dir"])
                .ok()?
                .into(),
            head: head_name(write).ok()?,
            before: head_of(write).ok()?,
            staged_on: None,
            others: by_name(others),
        })
    }

    /// Of the rebase git is in the middle of, from its own files.
    pub(super) fn of_rebase(git_dir: &Path) -> Option<Self> {
        let read = |name: &str| std::fs::read_to_string(git_dir.join(name)).ok();
        let line = |name: &str| Some(read(name)?.trim().to_owned()).filter(|l| !l.is_empty());
        let dir = ["rebase-merge", "rebase-apply"]
            .into_iter()
            .find(|dir| git_dir.join(dir).exists())?;
        let name = line(&format!("{dir}/head-name"))?;
        // Three lines for each branch: its name, where it was, and where it is going.
        let others = read("rebase-merge/update-refs").unwrap_or_default();
        let others: Vec<&str> = others.lines().collect();
        Some(Self {
            git_dir: git_dir.to_owned(),
            head: if name.starts_with("refs/") {
                name
            } else {
                "HEAD".to_owned()
            },
            before: Oid::from_hex(line(&format!("{dir}/orig-head"))?),
            staged_on: line(STAGED_ON).map(Oid::from_hex),
            others: (others.as_chunks::<3>().0.iter())
                .map(|branch| (RefName::new(branch[0]), Oid::from_hex(branch[1])))
                .collect(),
        })
    }

    /// Says in the Job's output how to undo the rebase, if it is over and has moved anything.
    pub(super) fn offer_undo(&self, write: &mut Write) {
        let Ok(now) = head_of(write) else { return };
        if in_a_rebase(&self.git_dir) || now == self.before {
            return;
        }
        let mut offer = format!("{UNDO}{} from {now} back to {}", self.head, self.before);
        if let Some(on) = &self.staged_on {
            offer += &format!(" and stage what came after {on}");
        }
        offer.push('\n');
        if !self.others.is_empty() {
            let args = [
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads",
            ];
            let refs = said(write, &args).unwrap_or_default();
            let refs: HashMap<&str, &str> =
                refs.lines().filter_map(|l| l.split_once(' ')).collect();
            for (name, before) in &self.others {
                match refs.get(name.as_str()) {
                    Some(now) if *now != before.as_str() => {
                        offer += &format!("{UNDO}{} from {now} back to {before}\n", name.as_str());
                    }
                    _ => {}
                }
            }
        }
        (write.output)(offer.as_bytes());
    }

    /// After the rebase was aborted, takes back the commit Cairn made of what was staged.
    pub(super) fn stage_again(&self, write: &mut Write) -> Result<(), String> {
        match &self.staged_on {
            Some(on) if head_of(write)? == self.before => write
                .git(["reset", "--quiet", "--soft", on.as_str()])
                .map(drop),
            _ => Ok(()),
        }
    }
}

fn by_name(branches: HashMap<Oid, Vec<RefName>>) -> Vec<(RefName, Oid)> {
    let named = |(at, names): (Oid, Vec<RefName>)| names.into_iter().map(move |n| (n, at.clone()));
    let mut branches: Vec<_> = branches.into_iter().flat_map(named).collect();
    branches.sort();
    branches
}

/// The way back that a Job with this `output` offers.
pub(crate) fn undo_in(output: &str) -> Option<RebaseUndo> {
    let mut staged_on = None;
    let mut refs = Vec::new();
    for line in output.lines().filter_map(|line| line.strip_prefix(UNDO)) {
        let words: Vec<&str> = line.split(' ').collect();
        let [name, "from", from, "back", "to", to, rest @ ..] = &words[..] else {
            continue;
        };
        if let ["and", "stage", "what", "came", "after", on] = rest {
            staged_on = Some(Oid::from_hex(*on));
        }
        refs.push(MovedRef {
            name: RefName::new(*name),
            from: Oid::from_hex(*from),
            to: Oid::from_hex(*to),
        });
    }
    let mut refs = refs.into_iter();
    Some(RebaseUndo {
        head: refs.next()?,
        others: refs.collect(),
        staged_on,
    })
}

/// Moves everything back, if nothing has moved since. Uncommitted changes stay as they are, and
/// where one is in the way git changes nothing.
pub(super) fn undo(write: &mut Write, undo: &RebaseUndo) -> Result<(), String> {
    nothing_in_progress(write)?;
    let moved = |name: &RefName| {
        format!(
            "{} has moved since, so this can't be undone any more. Nothing was changed.",
            name.short()
        )
    };
    if head_name(write)? != undo.head.name.as_str() || head_of(write)? != undo.head.from {
        return Err(moved(&undo.head.name));
    }
    for branch in &undo.others {
        let now = write.ask(["rev-parse", "--verify", "--quiet", branch.name.as_str()])?;
        if String::from_utf8_lossy(&now.stdout).trim() != branch.from.as_str() {
            return Err(moved(&branch.name));
        }
    }
    // Its files would stay as they are, and look like changes that take the commits back.
    let free = rebase::branches(&|args| write.ask(args.iter().copied()))?;
    let is_free = |name| free.values().flatten().any(|branch| branch == name);
    if let Some(branch) = undo.others.iter().find(|branch| !is_free(&branch.name)) {
        return Err(format!(
            "{} is checked out in another worktree by now. Nothing was changed.",
            branch.name.short()
        ));
    }
    if same_files(write, &undo.head.from, &undo.head.to)? {
        write.git(["reset", "--quiet", "--soft", undo.head.to.as_str()])?;
    } else {
        if staged(write)? {
            // `--keep` would leave them there, but no longer staged.
            return Err("Commit, unstage or stash the staged changes first.".to_owned());
        }
        replaced::before_taking(write, undo.head.to.as_str())?;
        write.git(["reset", "--quiet", "--keep", undo.head.to.as_str()])?;
    }
    if let Some(on) = &undo.staged_on {
        write.git(["reset", "--quiet", "--soft", on.as_str()])?;
    }
    if undo.others.is_empty() {
        return Ok(());
    }
    let updates: String = (undo.others.iter())
        .map(|b| format!("update {} {} {}\n", b.name.as_str(), b.to, b.from))
        .collect();
    write
        .git_with_stdin(["update-ref", "-m", "undo rebase", "--stdin"], updates)
        .map(drop)
}

/// Runs `amend`, which replaces HEAD's commit, and offers the way back. `takes_staged` if it takes
/// in what is staged, which the way back stages again.
fn amending(
    write: &mut Write,
    takes_staged: bool,
    amend: impl FnOnce(&mut Write) -> Result<(), String>,
) -> Result<(), String> {
    let (name, before) = (head_name(write)?, head_of(write)?);
    amend(write)?;
    let now = head_of(write)?;
    let line = if takes_staged {
        format!("{UNDO}{name} from {now} back to {now} and stage what came after {before}\n")
    } else {
        format!("{UNDO}{name} from {now} back to {before}\n")
    };
    (write.output)(line.as_bytes());
    Ok(())
}

/// The message to commit the stopped step of a rebase with, where git would lose some of it:
/// after a conflict it takes every line that starts with `#` for a comment. `None` where the step
/// isn't one this can tell the message of.
pub(super) fn message_of_step(write: &Write, git_dir: &Path) -> Option<String> {
    let of = |commit: &str| {
        let format = "--format=%B";
        let args = ["show", "--no-patch", "--no-show-signature", format, commit];
        said(write, &args).ok()
    };
    let dir = git_dir.join("rebase-merge");
    let done = std::fs::read_to_string(dir.join("done")).ok()?;
    match done.lines().next_back()?.split(' ').next()? {
        "pick" | "p" | "edit" | "e" => {
            // There is a commit to amend already, unless its changes didn't fit.
            let amends = dir.join("amend").exists();
            of(if amends { "HEAD" } else { "REBASE_HEAD" })
                .filter(|message| message.lines().any(|line| line.starts_with('#')))
        }
        // Only fixups so far, so the commit keeps the message it has.
        "fixup" | "f" if dir.join("message-fixup").exists() => of("HEAD"),
        _ => None,
    }
}

fn in_a_rebase(git_dir: &Path) -> bool {
    ["rebase-merge", "rebase-apply"]
        .iter()
        .any(|dir| git_dir.join(dir).exists())
}

/// The git dir, unless git has something else to finish first.
fn nothing_in_progress(write: &Write) -> Result<PathBuf, String> {
    let reading = Reading::take(write.workdir, &|args| write.ask(args.iter().copied()))?;
    match reading.state.in_progress {
        None => Ok(reading.git_dir),
        Some(operation) => Err(format!(
            "Finish or abort the {} in progress first.",
            operation.command()
        )),
    }
}

fn expect_head(write: &Write, expected: &Oid) -> Result<(), String> {
    if head_of(write)? == *expected {
        Ok(())
    } else {
        Err(MOVED.to_owned())
    }
}

fn head_of(write: &Write) -> Result<Oid, String> {
    said(write, &["rev-parse", "--verify", "HEAD"]).map(Oid::from_hex)
}

fn head_name(write: &Write) -> Result<String, String> {
    let name = write.ask(["symbolic-ref", "--quiet", "HEAD"])?;
    Ok(if name.status.success() {
        String::from_utf8_lossy(&name.stdout).trim().to_owned()
    } else {
        "HEAD".to_owned()
    })
}

fn staged(write: &Write) -> Result<bool, String> {
    let diff = write.ask(["diff", "--no-ext-diff", "--cached", "--quiet"])?;
    Ok(!diff.status.success())
}

fn same_files(write: &Write, a: &Oid, b: &Oid) -> Result<bool, String> {
    let tree = |id: &Oid| said(write, &["rev-parse", "--verify", &format!("{id}^{{tree}}")]);
    Ok(tree(a)? == tree(b)?)
}

fn said(write: &Write, args: &[&str]) -> Result<String, String> {
    rebase::said(&|args| write.ask(args.iter().copied()), args)
}
