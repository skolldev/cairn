//! The git command that does the same as a dialog's button, as the user would type it. Dialogs
//! show it, so that nobody has to guess what Cairn is about to do.

use cairn_repo::{
    LocalWrite, MergeMode, MoveBack, PushRequest, RepoPath, ResetMode, StashRef, SwitchTarget,
    UndoStep, WorktreeHead,
};

use super::{shown, web};

/// `None` for a write no dialog asks about.
pub fn write(write: &LocalWrite) -> Option<String> {
    let words: Vec<String> = match write {
        LocalWrite::SwitchDetached(id) => words(["switch", "--detach", id.short(10)]),
        LocalWrite::RestoreFile { path, from } => {
            let source = format!("--source={}", from.short(10));
            words(["restore", &source, "--", &path.to_str_lossy()])
        }
        LocalWrite::CreateBranch { name, at, switch } => {
            let mut words = if *switch {
                words(["switch", "-c", name])
            } else {
                words(["branch", name])
            };
            if let Some(at) = at {
                // git would have a branch made from a remote one track it, and Cairn asks.
                if !at.bytes().all(|b| b.is_ascii_hexdigit()) {
                    words.insert(1, "--no-track".to_owned());
                }
                words.push(shown(at).to_owned());
            }
            words
        }
        LocalWrite::RenameBranch { from, to } => words(["branch", "-m", from, to]),
        LocalWrite::DeleteBranch { name, force } => {
            words(["branch", if *force { "-D" } else { "-d" }, name])
        }
        LocalWrite::SetUpstream { branch, upstream } => match upstream {
            Some(upstream) => words([
                "branch",
                &format!("--set-upstream-to={}", upstream.short()),
                branch,
            ]),
            None => words(["branch", "--unset-upstream", branch]),
        },
        LocalWrite::CreateTag { name, at, message } => {
            let mut words = words(["tag"]);
            if let Some(message) = message {
                words.extend(["-a".to_owned(), "-m".to_owned(), message.clone()]);
            }
            words.push(name.clone());
            words.extend(at.as_ref().map(|id| id.short(10).to_owned()));
            words
        }
        LocalWrite::DeleteTag(name) => words(["tag", "-d", name]),
        LocalWrite::Merge { what, mode } => {
            let mut words = words(["merge"]);
            words.extend(
                match mode {
                    MergeMode::Default => None,
                    MergeMode::FastForwardOnly => Some("--ff-only"),
                    MergeMode::NoFastForward => Some("--no-ff"),
                    MergeMode::Squash => Some("--squash"),
                }
                .map(str::to_owned),
            );
            words.push(shown(what).to_owned());
            words
        }
        LocalWrite::Rebase { onto } => words(["rebase", shown(onto)]),
        LocalWrite::CherryPick(commits) => commits_after("cherry-pick", commits),
        LocalWrite::Revert(commits) => commits_after("revert", commits),
        LocalWrite::Reset { to, mode } => words([
            "reset",
            match mode {
                ResetMode::Soft => "--soft",
                ResetMode::Mixed => "--mixed",
                ResetMode::Hard => "--hard",
            },
            to.short(10),
        ]),
        LocalWrite::StashPush {
            message, untracked, ..
        } => {
            let mut words = words(["stash", "push"]);
            if *untracked {
                words.push("--include-untracked".to_owned());
            }
            if let Some(message) = message {
                words.extend(["-m".to_owned(), message.clone()]);
            }
            words
        }
        LocalWrite::StashDrop(stash) => words(["stash", "drop", &stash_name(stash)]),
        // Nor for a URL with a sign-in in it, which is no one's to read off the screen.
        LocalWrite::AddRemote { url, .. } | LocalWrite::SetRemoteUrl { url, .. }
            if web::public_url(url) != *url =>
        {
            return None;
        }
        LocalWrite::AddRemote { name, url } => words(["remote", "add", name, url]),
        LocalWrite::RenameRemote { from, to } => words(["remote", "rename", from, to]),
        LocalWrite::SetRemoteUrl { name, url } => words(["remote", "set-url", name, url]),
        LocalWrite::RemoveRemote(name) => words(["remote", "remove", name]),
        LocalWrite::AddWorktree { path, head } => {
            let path = path.display().to_string();
            match head {
                WorktreeHead::Branch(name) => words(["worktree", "add", &path, name]),
                WorktreeHead::New { name, at } => {
                    let mut words = words(["worktree", "add", "-b", name, &path]);
                    words.extend(at.as_deref().map(|at| shown(at).to_owned()));
                    words
                }
                WorktreeHead::Detached(id) => {
                    words(["worktree", "add", "--detach", &path, id.short(10)])
                }
            }
        }
        LocalWrite::RemoveWorktree { path, force } => {
            let mut words = words(["worktree", "remove"]);
            words.extend(force.then(|| "--force".to_owned()));
            words.push(path.display().to_string());
            words
        }
        LocalWrite::LockWorktree { path, reason } => {
            let mut words = words(["worktree", "lock"]);
            if !reason.is_empty() {
                words.extend(["--reason".to_owned(), reason.clone()]);
            }
            words.push(path.display().to_string());
            words
        }
        LocalWrite::PruneWorktrees => words(["worktree", "prune", "--expire=now"]),
        LocalWrite::Undo(step) => return undo(step),
        _ => return None,
    };
    Some(line(&words))
}

/// Only a step that one command takes has one.
fn undo(step: &UndoStep) -> Option<String> {
    let words = match step {
        UndoStep::Move {
            to: Some(to), how, ..
        } => words([
            "reset",
            match how {
                MoveBack::KeepAll => "--soft",
                MoveBack::KeepWorktree => "--mixed",
                MoveBack::KeepChanges => "--keep",
            },
            to.short(10),
        ]),
        UndoStep::SwitchBack {
            to, remove: false, ..
        } => match to {
            SwitchTarget::Branch(name) => words(["switch", name]),
            SwitchTarget::Detached(id) => words(["switch", "--detach", id.short(10)]),
            _ => return None,
        },
        UndoStep::RestoreTag { name, at } => words(["tag", name, at.short(10)]),
        _ => return None,
    };
    Some(line(&words))
}

pub fn switch(branch: &str) -> String {
    line(&words(["switch", branch]))
}

pub fn update_submodules(paths: &[RepoPath], recursive: bool) -> String {
    let mut words = words(["submodule", "update", "--init"]);
    words.extend(recursive.then(|| "--recursive".to_owned()));
    words.extend(paths.iter().map(ToString::to_string));
    line(&words)
}

/// The same for a push.
pub fn push(push: &PushRequest) -> String {
    let words = match push {
        PushRequest::Configured => words(["push"]),
        PushRequest::Branch {
            branch,
            remote,
            to,
            set_upstream,
            force_with_lease,
            tags,
        } => {
            let mut words = words(["push"]);
            for (on, flag) in [
                (*set_upstream, "--set-upstream"),
                (*force_with_lease, "--force-with-lease"),
                (*tags, "--follow-tags"),
            ] {
                if on {
                    words.push(flag.to_owned());
                }
            }
            words.push(remote.clone());
            words.push(if branch == to {
                branch.clone()
            } else {
                format!("{branch}:{to}")
            });
            words
        }
        PushRequest::Overwrite {
            branch,
            remote,
            to,
            expected,
        } => words([
            "push",
            &format!("--force-with-lease={to}:{}", expected.short(10)),
            remote,
            &if branch == to {
                branch.clone()
            } else {
                format!("{branch}:{to}")
            },
        ]),
        PushRequest::Tag { remote, tag } => words(["push", remote, &format!("refs/tags/{tag}")]),
        PushRequest::DeleteBranch { remote, branch, .. } => {
            words(["push", remote, "--delete", branch])
        }
        PushRequest::DeleteTag { remote, tag } => {
            words(["push", remote, "--delete", &format!("refs/tags/{tag}")])
        }
    };
    line(&words)
}

pub fn stash_name(stash: &StashRef) -> String {
    format!("stash@{{{}}}", stash.index)
}

fn words<const N: usize>(words: [&str; N]) -> Vec<String> {
    words.map(str::to_owned).to_vec()
}

fn commits_after(command: &str, commits: &[cairn_repo::Oid]) -> Vec<String> {
    // For a merge commit: its changes are those from its first parent. It is nothing to others.
    [command, "-m", "1"]
        .map(str::to_owned)
        .into_iter()
        .chain(commits.iter().map(|id| id.short(10).to_owned()))
        .collect()
}

fn line(words: &[String]) -> String {
    std::iter::once("git".to_owned())
        .chain(words.iter().map(|word| quote(word)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `word` as a shell reads it back, sh and PowerShell alike unless it holds a single quote.
fn quote(word: &str) -> String {
    // PowerShell and cmd take a backslash as it is, and nothing shows one elsewhere.
    let plain =
        |c: char| c.is_alphanumeric() || "-_./:=@+,%".contains(c) || (cfg!(windows) && c == '\\');
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_repo::Oid;

    #[test]
    fn a_command_is_quoted_so_that_a_shell_reads_the_same_words() {
        let tag = |message: &str| {
            write(&LocalWrite::CreateTag {
                name: "v1.0".to_owned(),
                at: Some(Oid::from_hex("0123456789abcdef")),
                message: Some(message.to_owned()),
            })
            .unwrap()
        };
        assert_eq!(
            tag("First release"),
            "git tag -a -m 'First release' v1.0 0123456789"
        );
        assert_eq!(
            tag("It's out; rm -rf $HOME"),
            r"git tag -a -m 'It'\''s out; rm -rf $HOME' v1.0 0123456789"
        );
        assert_eq!(
            write(&LocalWrite::StashDrop(StashRef {
                index: 2,
                target: Oid::from_hex("ab"),
            }))
            .unwrap(),
            "git stash drop 'stash@{2}'"
        );
    }
}
