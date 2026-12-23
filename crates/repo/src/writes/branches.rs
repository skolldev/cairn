//! Local branches, and a detached HEAD.

use super::Write;
use crate::{Oid, RefName};

pub(super) fn switch_detached(write: &mut Write, id: &Oid) -> Result<(), String> {
    super::replaced::before_taking(write, id.as_str())?;
    write
        .git(["switch", "--detach", "--", id.as_str()])
        .map(drop)
}

/// The new branch never tracks anything, whatever `branch.autoSetupMerge` says: git would make
/// one started from `origin/main` track it, and a later push of `feature` go to `main`.
/// [`Intent::SwitchToRemote`](crate::Intent::SwitchToRemote) makes a tracking branch, and
/// [`LocalWrite::SetUpstream`](crate::LocalWrite::SetUpstream) sets the upstream of any.
pub(super) fn create(
    write: &mut Write,
    name: &str,
    at: Option<&str>,
    switch: bool,
) -> Result<(), String> {
    let mut args = if switch {
        vec!["switch", "--no-track", "-c", name, "--"]
    } else {
        vec!["branch", "--no-track", "--", name]
    };
    args.extend(at);
    if let (Some(at), true) = (at, switch) {
        super::replaced::before_taking(write, at)?;
    }
    write.git(args).map(drop)
}

pub(super) fn rename(write: &mut Write, from: &str, to: &str) -> Result<(), String> {
    // On a filesystem that ignores case git finds `topic` when asked whether `Topic` exists,
    // and refuses. `-M` goes ahead, so it is used only where no other branch would be lost.
    let same_file = from != to && from.to_lowercase() == to.to_lowercase();
    let force = same_file && !is_branch(write, to)?;
    let rename = if force { "-M" } else { "-m" };
    write.git(["branch", rename, "--", from, to]).map(drop)
}

/// Whether there is a branch of exactly this name, case included.
fn is_branch(write: &Write, name: &str) -> Result<bool, String> {
    let full = format!("refs/heads/{name}");
    let out = write
        .ask(["for-each-ref", "--format=%(refname)", "refs/heads/"])?
        .success()
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line == full))
}

pub(super) fn delete(write: &mut Write, name: &str, force: bool) -> Result<(), String> {
    let delete = if force { "-D" } else { "-d" };
    write.git(["branch", delete, "--", name]).map(drop)
}

/// Whether `git branch -d` failed only because the branch isn't merged, as git writes it under
/// the runner's `LC_ALL=C`. git 2.43 and later start the sentence in lower case.
pub(crate) fn is_unmerged(error: &str, branch: &str) -> bool {
    let refusal = format!("he branch '{branch}' is not fully merged");
    error.lines().any(|line| {
        line.strip_prefix("error: T")
            .or(line.strip_prefix("error: t"))
            .is_some_and(|line| line.starts_with(&refusal))
    })
}

pub(super) fn set_upstream(
    write: &mut Write,
    branch: &str,
    upstream: Option<&RefName>,
) -> Result<(), String> {
    match upstream {
        Some(upstream) => {
            let upstream = format!("--set-upstream-to={upstream}");
            write.git(["branch", &upstream, "--", branch])
        }
        None => write.git(["branch", "--unset-upstream", "--", branch]),
    }
    .map(drop)
}
