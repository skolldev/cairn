//! Push, and what git says when it is rejected.

use super::{Ended, Transfer, line};
use crate::PushRequest;

/// `git push --progress` of what `request` names, always as full refspecs, so a branch and a tag
/// of one name can't be taken for each other.
pub(crate) fn push(transfer: &mut Transfer, request: &PushRequest) -> Result<(), Ended> {
    let mut args = vec!["push".to_owned(), "--progress".to_owned()];
    let mut to = |options: &[String], remote: &str, refspec: String| {
        args.extend_from_slice(options);
        args.extend(["--".to_owned(), remote.to_owned(), refspec]);
    };
    match request {
        PushRequest::Configured => {}
        PushRequest::Branch {
            branch,
            remote,
            to: name,
            set_upstream,
            force_with_lease,
            tags,
        } => {
            let mut options = Vec::new();
            if *set_upstream {
                options.push("--set-upstream".to_owned());
            }
            if *tags {
                options.push("--follow-tags".to_owned());
            }
            if *force_with_lease {
                options.extend(lease(transfer, branch, remote, name)?);
            }
            to(
                &options,
                remote,
                format!("refs/heads/{branch}:refs/heads/{name}"),
            );
        }
        PushRequest::Overwrite {
            branch,
            remote,
            to: name,
            expected,
        } => to(
            &[format!("--force-with-lease=refs/heads/{name}:{expected}")],
            remote,
            format!("refs/heads/{branch}:refs/heads/{name}"),
        ),
        PushRequest::Tag { remote, tag } => {
            to(&[], remote, format!("refs/tags/{tag}:refs/tags/{tag}"))
        }
        PushRequest::DeleteBranch {
            remote,
            branch,
            expected,
        } => to(
            &[
                format!("--force-with-lease=refs/heads/{branch}:{expected}"),
                "--delete".to_owned(),
            ],
            remote,
            format!("refs/heads/{branch}"),
        ),
        PushRequest::DeleteTag { remote, tag } => {
            to(&["--delete".to_owned()], remote, format!("refs/tags/{tag}"))
        }
    }
    transfer.git(args)
}

/// What a forced push of `branch` is refused with when the remote's branch has moved on, where
/// git can't tell.
const MOVED_ON: &str = "has commits that were never on";

/// The options that let a push replace the branch `to` on `remote`, but only what `branch` once
/// had. A plain `--force-with-lease` would compare the remote with the remote-tracking branch,
/// which an automatic fetch has just moved to commits nobody has looked at.
///
/// `--force-if-includes` closes that gap by looking in a reflog, but in that of the local branch
/// with the *remote* branch's name (`docs/git-versions.md`). So where the names differ, Cairn looks in
/// `branch`'s, and then leases exactly the commit it found there.
fn lease(transfer: &Transfer, branch: &str, remote: &str, to: &str) -> Result<Vec<String>, Ended> {
    let on_remote = format!("refs/heads/{to}");
    if branch == to {
        return Ok(vec![
            format!("--force-with-lease={on_remote}"),
            "--force-if-includes".to_owned(),
        ]);
    }
    let tracking = format!("refs/remotes/{remote}/{to}^{{commit}}");
    let tip = transfer.ask(["rev-parse", "--verify", "--quiet", &tracking])?;
    let tip = line(&tip);
    if tip.is_empty() {
        // As far as this repository knows the remote has no such branch, so it must have none.
        return Ok(vec![format!("--force-with-lease={on_remote}:")]);
    }
    let local = format!("refs/heads/{branch}");
    let had = transfer.ask(["rev-list", "--walk-reflogs", &local, "--"])?;
    let mut revisions = format!("{tip}\n^{local}\n");
    for commit in String::from_utf8_lossy(&had.stdout).lines() {
        revisions += &format!("^{commit}\n");
    }
    let never_had = transfer.ask_with_stdin(["rev-list", "--max-count=1", "--stdin"], revisions)?;
    if !never_had.status.success() {
        return Err(Ended::Failed(never_had.stderr_text().into_owned()));
    }
    if !never_had.stdout.is_empty() {
        return Err(Ended::Failed(format!(
            "The branch {to} on {remote} {MOVED_ON} {branch}, and a forced push would lose them. \
             Nothing was pushed."
        )));
    }
    Ok(vec![format!("--force-with-lease={on_remote}:{tip}")])
}

/// Why a push was rejected, where the user can do something about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushRejection {
    /// The branch has no upstream, so git doesn't know where to push it. Offer
    /// [`PushRequest::Branch`] with `set_upstream`.
    NoUpstream,
    /// The remote's branch has commits that this one doesn't. Offer a Pull, or a push with
    /// `force_with_lease`, which loses them.
    Behind,
    /// A forced push or a deletion would lose commits that the branch never had, or that came to
    /// the remote since the last fetch. Fetch, show them, and offer [`PushRequest::Overwrite`] of
    /// the commit then shown.
    StaleLease,
    /// The remote has a different tag of this name.
    TagExists,
    /// The remote took the push and refused it, as a protected branch or a hook does. This is its
    /// reason in short, and the output holds the rest. Forcing wouldn't help.
    Refused(String),
}

/// How git says that a push was rejected. It is the same at 2.37.0 and 2.56.0
/// (`print_one_push_report` in `transport.c`, `builtin/push.c`), and the tests pin it.
pub(crate) fn rejection(error: &str) -> Option<PushRejection> {
    error.split(['\n', '\r']).find_map(|line| {
        if let Some(rejected) = line.strip_prefix(" ! [rejected]") {
            return Some(match reason(rejected)? {
                "fetch first" | "non-fast-forward" => PushRejection::Behind,
                "stale info" | "remote ref updated since checkout" => PushRejection::StaleLease,
                "already exists" => PushRejection::TagExists,
                _ => return None,
            });
        }
        if let Some(refused) = line.strip_prefix(" ! [remote rejected]") {
            return Some(PushRejection::Refused(reason(refused)?.to_owned()));
        }
        if line.starts_with("fatal: The current branch ")
            && line.ends_with(" has no upstream branch.")
        {
            return Some(PushRejection::NoUpstream);
        }
        (line.starts_with("The branch ") && line.contains(MOVED_ON))
            .then_some(PushRejection::StaleLease)
    })
}

/// The part in brackets of ` main -> main (fetch first)`, which is ` (delete) -> main (stale info)`
/// for a deletion. No ref's name has a space, but the remote's own reason can hold anything.
fn reason(status: &str) -> Option<&str> {
    let refs = status.trim_start();
    let refs = refs.strip_prefix("(delete)").unwrap_or(refs);
    let (_, reason) = refs.split_once(" (")?;
    reason.trim_end().strip_suffix(')')
}
