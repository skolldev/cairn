//! Merge, rebase, cherry-pick, revert and reset, and what follows when git stops in one.
//!
//! git exits non-zero when it stops at a conflict, so the Job fails with git's words, and the
//! state read after it says what is in progress. No editor can open in any of these: the runner
//! gives git `:` for one, which takes the message git prepared as it stands.

use std::collections::BTreeMap;

use super::paths::{in_the_way, on_disk};
use super::rebase_plan::{self, Tips};
use super::{Write, kept};
use crate::state::Reading;
use crate::{InProgress, MergeMode, Oid, PullMode, RepoPath, ResetMode, Side, status};

pub(super) fn merge(write: &mut Write, what: &str, mode: MergeMode) -> Result<(), String> {
    let what = short_name(write, what);
    let mut args = vec!["merge", "--no-edit"];
    args.extend_from_slice(match mode {
        MergeMode::Default => &[],
        MergeMode::FastForwardOnly => &["--ff-only"],
        MergeMode::NoFastForward => &["--no-ff"],
        // git refuses a squash where `merge.ff=false` or a branch's `mergeOptions` ask for a
        // merge commit, unless `--ff` overrules them.
        MergeMode::Squash => &["--ff", "--squash"],
    });
    args.extend(["--", &what]);
    write.git(args).map(drop)
}

/// The shortest name that means the full ref name `what`, or `what` itself. git names a merge
/// after what it was given: `Merge branch 'topic'`, but also `Merge branch 'refs/heads/topic'`.
fn short_name(write: &Write, what: &str) -> String {
    let short = || {
        let out = write.ask(["rev-parse", "--abbrev-ref", what]).ok()?;
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (out.status.success() && !name.is_empty()).then_some(name)
    };
    what.starts_with("refs/")
        .then(short)
        .flatten()
        .unwrap_or_else(|| what.to_owned())
}

/// git's refusals to rebase or merge over local changes, as it writes them under the runner's
/// `LC_ALL=C`. An untracked file in the way isn't among them: a stash leaves those alone.
const DIRTY: [&str; 4] = [
    "error: cannot rebase: You have unstaged changes.",
    "error: cannot rebase: Your index contains uncommitted changes.",
    "error: Your local changes to the following files would be overwritten by merge:",
    "error: Your local changes to the following files would be overwritten by checkout:",
];

pub(crate) fn is_dirty(error: &str) -> bool {
    error.lines().any(|line| DIRTY.contains(&line))
}

pub(super) fn rebase(write: &mut Write, onto: &str) -> Result<(), String> {
    rebase_with(write, &["--", onto])
}

fn rebase_with(write: &mut Write, args: &[&str]) -> Result<(), String> {
    let tips = Tips::now(write);
    write.git(["rebase"].iter().chain(args))?;
    if let Some(tips) = tips {
        tips.offer_undo(write);
    }
    Ok(())
}

/// `-m 1` picks a merge commit as what it changed from its first parent, which is the diff
/// Cairn shows for it. Without it git refuses the merge, and stops halfway through a list that
/// holds one. It changes nothing for other commits.
pub(super) fn cherry_pick(write: &mut Write, commits: &[Oid]) -> Result<(), String> {
    let args = ["cherry-pick", "-m", "1"].into_iter();
    write.git(args.chain(commits.iter().map(Oid::as_str)))?;
    Ok(())
}

/// With `-m 1` for merge commits, as [`cherry_pick`].
pub(super) fn revert(write: &mut Write, commits: &[Oid]) -> Result<(), String> {
    let args = ["revert", "--no-edit", "-m", "1"].into_iter();
    write.git(args.chain(commits.iter().map(Oid::as_str)))?;
    Ok(())
}

pub(super) fn reset(write: &mut Write, to: &Oid, mode: ResetMode) -> Result<(), String> {
    if mode == ResetMode::Hard {
        keep_untracked(write, to)?;
    }
    let mode = match mode {
        ResetMode::Soft => "--soft",
        ResetMode::Mixed => "--mixed",
        ResetMode::Hard => "--hard",
    };
    write.git(["reset", mode, to.as_str(), "--"]).map(drop)
}

/// Keeps a copy of the files outside the index that a hard reset to `to` replaces. git writes over
/// a file it doesn't track, ignored or not, and removes a directory that is in a file's place,
/// without a word of either.
fn keep_untracked(write: &mut Write, to: &Oid) -> Result<(), String> {
    let names = ["-z", "--name-only", "--no-renames", "--diff-filter=D"];
    let ask = |args: &[&str]| write.list(&[args, &names[..]].concat(), &[]);
    // What that commit has and the index doesn't, and what the index has and the disk doesn't.
    let mut written = ask(&["diff-index", "--cached", to.as_str()])?;
    written.extend(ask(&["diff-files"])?);
    let mut lose = Vec::new();
    for path in written {
        match in_the_way(write.workdir, &path) {
            Some(way) if way.ends_with(b"/") => {
                for file in write.list(&["ls-files", "-o", "-z"], &[&way])? {
                    // git lists a repository inside this one as a directory.
                    if file.ends_with(b"/") {
                        return Err(format!(
                            "Nothing was reset, because git would delete the repository in {}.",
                            String::from_utf8_lossy(&file)
                        ));
                    }
                    lose.push(file);
                }
            }
            Some(way) => lose.push(way),
            None => {
                let at = on_disk(write.workdir, &path);
                if at.is_some_and(|at| at.symlink_metadata().is_ok_and(|meta| !meta.is_dir())) {
                    lose.push(path);
                }
            }
        }
    }
    lose.sort();
    lose.dedup();
    let lose: Vec<&[u8]> = lose.iter().map(Vec::as_slice).collect();
    kept::keep(write, &lose)
}

/// What `git pull` does once it has fetched, except that a merge's message names the
/// remote-tracking branch, where `git pull` names the remote's URL.
pub(super) fn upstream(write: &mut Write, mode: PullMode) -> Result<(), String> {
    match mode {
        PullMode::FastForwardOnly => write.git(["merge", "--ff-only", "@{upstream}"]),
        PullMode::Merge => {
            let mut args = vec!["merge", "--no-edit"];
            args.extend(pull_ff(write)?);
            args.push("@{upstream}");
            write.git(args)
        }
        // There is nothing to rebase before the first commit, and `git rebase` refuses.
        PullMode::Rebase if is_unborn(write)? => write.git(["merge", "--ff-only", "@{upstream}"]),
        // `--fork-point` leaves out commits the upstream itself has dropped since, as after a
        // force push, rather than bringing them back.
        PullMode::Rebase => return rebase_with(write, &["--fork-point", "@{upstream}"]),
    }
    .map(drop)
}

/// How `pull.ff` changes the merge of `git pull --no-rebase`, which `git merge` alone doesn't
/// read. Asking for a merge outright overrules `only`.
fn pull_ff(write: &Write) -> Result<Option<&'static str>, String> {
    if config(write, &["pull.ff"])?.is_none() {
        return Ok(None);
    }
    // `only` is no boolean, so git fails for it.
    let as_bool = config(write, &["--type=bool", "pull.ff"]).unwrap_or_default();
    Ok(Some(match as_bool.as_deref() {
        Some("false") => "--no-ff",
        _ => "--ff",
    }))
}

fn is_unborn(write: &Write) -> Result<bool, String> {
    let head = write.ask(["rev-parse", "--quiet", "--verify", "HEAD"])?;
    Ok(!head.status.success())
}

/// One config value, or `None` when it isn't set.
fn config(write: &Write, args: &[&str]) -> Result<Option<String>, String> {
    let get = ["config", "--get"].iter().chain(args).copied();
    let out = write.ask(get)?;
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    let out = out.success().map_err(|e| e.to_string())?;
    let value = String::from_utf8_lossy(&out.stdout);
    Ok(Some(value.trim_end_matches(['\r', '\n']).to_owned()))
}

/// What git is in the middle of, read now rather than from what the user last saw.
fn stopped_in(write: &Write) -> Result<(InProgress, Reading), String> {
    let ask = |args: &[&str]| write.ask(args.iter().copied());
    let reading = Reading::take(write.workdir, &ask)?;
    match reading.state.in_progress.clone() {
        Some(operation) => Ok((operation, reading)),
        None => Err("git isn't in the middle of anything in this repository.".to_owned()),
    }
}

/// Without a new message git commits the step itself. With one, `git commit` does, as it would
/// from a terminal, and then git goes on with the steps that are left. It keeps a picked or
/// rebased commit's author.
pub(super) fn go_on(write: &mut Write, message: Option<&str>) -> Result<(), String> {
    let (operation, reading) = stopped_in(write)?;
    let tips = Tips::of_rebase(&reading.git_dir);
    go_on_from(write, operation, &reading, message)?;
    if let Some(tips) = tips {
        tips.offer_undo(write);
    }
    Ok(())
}

fn go_on_from(
    write: &mut Write,
    operation: InProgress,
    reading: &Reading,
    message: Option<&str>,
) -> Result<(), String> {
    let prepared = reading.state.prepared_message.as_deref().unwrap_or("");
    let message =
        message.filter(|message| !message.trim().is_empty() && message.trim() != prepared.trim());
    let step = match (&operation, message) {
        (InProgress::Rebase { .. }, None) => rebase_plan::message_of_step(write, &reading.git_dir),
        _ => None,
    };
    let message = message.or(step.as_deref());
    // Without the help text git writes for the user of an editor, which would be committed where
    // `commit.cleanup` keeps comment lines.
    let mut on = vec!["-c", "commit.status=false"];
    // The conflicts git listed start with `#`. With `auto`, git 2.37 takes that for the user's own
    // text, and commits the list.
    if comments_start_with_auto(write)? {
        on.extend(["-c", "core.commentChar=#"]);
    }
    on.extend([operation.command(), "--continue"]);
    let has = |name: &str| reading.git_dir.join(name).exists();
    let Some(message) = message else {
        return match operation {
            InProgress::Bisect => {
                Err("A bisect goes on when a commit is marked good or bad.".to_owned())
            }
            _ => write.git(on).map(drop),
        };
    };
    match operation {
        InProgress::Merge => commit(write, &[], message),
        InProgress::CherryPick { .. } | InProgress::Revert { .. } => {
            commit(write, &[], message)?;
            // Committing the last step ends it.
            if has("sequencer/todo") {
                write.git(on)?;
            }
            Ok(())
        }
        InProgress::Rebase { .. } if has("rebase-merge") => {
            // git stopped after making a commit for the user to edit, or for a squash to join.
            let amends = match std::fs::read_to_string(reading.git_dir.join("rebase-merge/amend")) {
                Ok(id) => {
                    let head = write.ask(["rev-parse", "HEAD"])?;
                    String::from_utf8_lossy(&head.stdout).trim() == id.trim()
                }
                Err(_) => false,
            };
            // A step whose changes are all gone has nothing to commit, and git leaves it out.
            let staged = || -> Result<bool, String> {
                let diff = write.ask(["diff", "--no-ext-diff", "--cached", "--quiet"])?;
                Ok(!diff.status.success())
            };
            // A rebase runs no `pre-commit` or `commit-msg` hook.
            if amends {
                // A commit that others were melded into can end up without changes.
                commit(write, &["--no-verify", "--amend", "--allow-empty"], message)?;
            } else if has("MERGE_HEAD") {
                commit(write, &["--no-verify"], message)?;
            } else if staged()? {
                let (author, date) = author_of(write, "REBASE_HEAD")?;
                commit(write, &["--no-verify", &author, &date], message)?;
            }
            write.git(on).map(drop)
        }
        InProgress::Rebase { .. } | InProgress::ApplyMailbox => Err(
            "git takes this commit's message from its patch. Continue with that one, then amend \
             the commit."
                .to_owned(),
        ),
        InProgress::Bisect => Err("A bisect has no commit to write a message for.".to_owned()),
    }
}

fn comments_start_with_auto(write: &Write) -> Result<bool, String> {
    let key = r"^core\.comment(char|string)$";
    let out = write.ask(["config", "--get-regexp", key, "^auto$"])?;
    Ok(out.status.success())
}

/// The options that make a commit by the author of `commit`, at the time they wrote it. `git
/// commit` does that by itself for a cherry-pick, but not in a rebase.
fn author_of(write: &Write, commit: &str) -> Result<(String, String), String> {
    let format = "--format=%an <%ae>%x00%ad";
    let out = write
        .ask([
            "show",
            "--no-patch",
            "--no-show-signature",
            "--date=raw",
            format,
            commit,
        ])?
        .success()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (author, date) = text
        .trim_end()
        .split_once('\0')
        .ok_or("git show returned an invalid record")?;
    Ok((format!("--author={author}"), format!("--date=@{date}")))
}

fn commit(write: &mut Write, options: &[&str], message: &str) -> Result<(), String> {
    let args = ["commit"].iter().chain(options).chain(&["-F", "-"]);
    write.git_with_stdin(args.copied(), message).map(drop)
}

pub(super) fn skip(write: &mut Write) -> Result<(), String> {
    let (operation, Reading { git_dir, .. }) = stopped_in(write)?;
    match operation {
        InProgress::Merge => Err("A merge is one step, so there is nothing to skip to.".to_owned()),
        InProgress::Bisect => write.git(["bisect", "skip"]).map(drop),
        operation => {
            let tips = Tips::of_rebase(&git_dir);
            write.git([operation.command(), "--skip"])?;
            if let Some(tips) = tips {
                tips.offer_undo(write);
            }
            Ok(())
        }
    }
}

pub(super) fn abort(write: &mut Write) -> Result<(), String> {
    let (operation, Reading { git_dir, .. }) = stopped_in(write)?;
    match operation {
        InProgress::Bisect => write.git(["bisect", "reset"]).map(drop),
        operation => {
            let tips = Tips::of_rebase(&git_dir);
            write.git([operation.command(), "--abort"])?;
            tips.map_or(Ok(()), |tips| tips.stage_again(write))
        }
    }
}

/// Paths on stdin, each exactly itself whatever pathspec magic it looks like, so a long list
/// fits and none is read as an option.
const PATHS_ON_STDIN: [&str; 2] = ["--pathspec-from-file=-", "--pathspec-file-nul"];

fn nul_terminated<'p>(paths: impl IntoIterator<Item = &'p RepoPath>) -> Vec<u8> {
    let mut stdin = Vec::new();
    for path in paths {
        stdin.extend_from_slice(path.as_bytes());
        stdin.push(0);
    }
    stdin
}

/// A file that is gone from the worktree is resolved as deleted.
pub(super) fn mark_resolved(write: &mut Write, paths: &[RepoPath]) -> Result<(), String> {
    // `--sparse`, because a merge can leave a conflict outside the sparse checkout.
    let add = ["--literal-pathspecs", "add", "--all", "--sparse"].into_iter();
    write.git_with_stdin(add.chain(PATHS_ON_STDIN), nul_terminated(paths))?;
    Ok(())
}

/// One side's version of a conflicted path, as `git ls-files --unmerged` prints it.
struct Version {
    mode: String,
    id: String,
}

impl Version {
    fn is_submodule(&self) -> bool {
        self.mode == "160000"
    }
}

/// What a conflicted path is on each side: `None` where that side has no such file.
#[derive(Default)]
struct Conflict {
    ours: Option<Version>,
    theirs: Option<Version>,
}

fn conflicts(write: &Write) -> Result<BTreeMap<Vec<u8>, Conflict>, String> {
    let out = write
        .ask(["ls-files", "--unmerged", "-z"])?
        .success()
        .map_err(|e| e.to_string())?;
    let mut conflicts: BTreeMap<Vec<u8>, Conflict> = BTreeMap::new();
    for record in out.records() {
        let invalid = || "git ls-files returned an invalid record".to_owned();
        let tab = record
            .iter()
            .position(|&b| b == b'\t')
            .ok_or_else(invalid)?;
        let entry = String::from_utf8_lossy(&record[..tab]);
        let [mode, id, stage] = entry.split(' ').collect::<Vec<_>>()[..] else {
            return Err(invalid());
        };
        let conflict = conflicts.entry(record[tab + 1..].to_vec()).or_default();
        let version = Version {
            mode: mode.to_owned(),
            id: id.to_owned(),
        };
        match stage {
            "2" => conflict.ours = Some(version),
            "3" => conflict.theirs = Some(version),
            // Stage 1 is what both sides started from.
            _ => {}
        }
    }
    Ok(conflicts)
}

fn no_conflict(path: &RepoPath) -> String {
    format!("{path} has no conflict to resolve.")
}

/// Where the side deleted the file, or never had it, that is its version: the file goes.
/// `git checkout --ours` refuses there.
pub(super) fn take_side(write: &mut Write, paths: &[RepoPath], side: Side) -> Result<(), String> {
    let mut conflicts = conflicts(write)?;
    let (mut files, mut gone, mut index) = (Vec::new(), Vec::new(), Vec::new());
    let taken = paths
        .iter()
        .map(|path| {
            let conflict = conflicts.remove(path.as_bytes());
            Ok((path, conflict.ok_or_else(|| no_conflict(path))?))
        })
        .collect::<Result<Vec<_>, String>>()?;
    // The file can be resolved in part already.
    let lose: Vec<_> = taken
        .iter()
        .map(|(path, conflict)| {
            let id = |version: &Option<Version>| version.as_ref().map(|v| v.id.clone());
            (path.as_bytes(), [id(&conflict.ours), id(&conflict.theirs)])
        })
        .collect();
    kept::keep_conflicted(write, &lose)?;
    for (path, conflict) in taken {
        let version = match side {
            Side::Ours => conflict.ours,
            Side::Theirs => conflict.theirs,
        };
        let Some(version) = version else {
            gone.push(path);
            continue;
        };
        // Cairn never checks out a submodule, so only the index records which commit it is at.
        if !version.is_submodule() {
            files.push(path);
        }
        index.extend_from_slice(format!("{} {}\t", version.mode, version.id).as_bytes());
        index.extend_from_slice(path.as_bytes());
        index.push(0);
    }
    if !files.is_empty() {
        let side = match side {
            Side::Ours => "--ours",
            Side::Theirs => "--theirs",
        };
        let checkout = ["--literal-pathspecs", "checkout", side].into_iter();
        write.git_with_stdin(checkout.chain(PATHS_ON_STDIN), nul_terminated(files))?;
    }
    // After the worktree, so that a file git couldn't write is still a conflict. The side's own
    // entries, rather than `git add`, which would convert line endings and take a submodule's
    // checked-out commit.
    if !index.is_empty() {
        write.git_with_stdin(["update-index", "-z", "--index-info"], index)?;
    }
    if !gone.is_empty() {
        let rm = [
            "--literal-pathspecs",
            "rm",
            "--force",
            "--quiet",
            "--sparse",
        ]
        .into_iter();
        write.git_with_stdin(rm.chain(PATHS_ON_STDIN), nul_terminated(gone))?;
    }
    Ok(())
}

/// Runs the user's own merge tool, whose config is git's: `merge.guitool`, or else
/// `merge.tool`, and `mergetool.keepBackup`, by which git leaves a `.orig` file unless told not
/// to. Everything `git mergetool` would ask about on a terminal nobody sees is refused here
/// first, because this Job can't be stopped.
pub(super) fn mergetool(write: &mut Write, path: &RepoPath) -> Result<(), String> {
    match conflicts(write)?.remove(path.as_bytes()) {
        None => return Err(no_conflict(path)),
        Some(Conflict {
            ours: Some(ours),
            theirs: Some(theirs),
        }) if !ours.is_submodule() && !theirs.is_submodule() => {}
        Some(Conflict {
            ours: Some(_),
            theirs: Some(_),
        }) => {
            return Err(format!(
                "{path} is a submodule, which a merge tool can't open. Take one side's version."
            ));
        }
        Some(_) => {
            return Err(format!(
                "One side deleted {path}, so a merge tool has nothing to compare. Take one \
                 side's version."
            ));
        }
    }
    let gui = config(write, &["merge.guitool"])?;
    let which = if gui.is_some() { "--gui" } else { "--no-gui" };
    let Some(tool) = gui.map_or_else(|| config(write, &["merge.tool"]), |tool| Ok(Some(tool)))?
    else {
        // git would pick one itself, and end up at `vimdiff`.
        return Err(
            "No merge tool is set. Choose one with `git config --global merge.tool \
                    <tool>`: `git mergetool --tool-help` lists those git knows."
                .to_owned(),
        );
    };
    let needs_terminal = tool.starts_with("vimdiff") || tool.starts_with("nvimdiff");
    if needs_terminal && config(write, &[&format!("mergetool.{tool}.cmd")])?.is_none() {
        return Err(format!(
            "The merge tool {tool} runs in a terminal, which Cairn has none of. Set a graphical \
             one as `merge.guitool`, or run `git mergetool` in a terminal."
        ));
    }
    let mut args: Vec<std::ffi::OsString> = [
        "--literal-pathspecs",
        "mergetool",
        "--no-prompt",
        which,
        "--",
    ]
    .map(Into::into)
    .into();
    args.push(
        status::os(path.as_bytes().to_vec())
            .ok_or_else(|| format!("{path} can't be passed to a merge tool on Windows."))?,
    );
    write.git(args)?;
    // `git mergetool` reads a name such as `[ab].txt` as a pattern when a file matches it, and
    // then may do nothing and call that success.
    if conflicts(write)?.contains_key(path.as_bytes()) {
        return Err(format!("git mergetool ended without resolving {path}."));
    }
    Ok(())
}
