//! Fetching what a pull request is made of, without leaving a trace of it in the repository.
//!
//! The commits are asked for by the refs that have them, since every server serves those, and what
//! no ref has any more by its id, which most servers allow. That is how the commit is found that a
//! force push took off the target branch. Where a server doesn't have it, the Job fails and says
//! so. Comparing with what the branch has now instead would show another change than the one the
//! forge describes, and asking the forge again answers with where the branch is.

use crate::{Oid, PullFetch};

use super::{Ended, Transfer};

/// Fetches the commits of a pull request that aren't here yet. They get no ref, so nothing the user
/// lists has them, and git's own garbage collection drops them weeks later.
pub(crate) fn fetch_pull(transfer: &mut Transfer, pull: &PullFetch) -> Result<(), Ended> {
    let target = format!("refs/heads/{}", pull.target);
    let named = pull.refs.iter().chain([&target]);
    if !named.into_iter().all(|name| is_plain_ref(name)) || !pull.commits.iter().all(is_id) {
        // From the forge, and on git's command line it could mean anything.
        return Err(Ended::Failed(format!(
            "The forge describes #{} with something that is no branch or commit.",
            pull.number
        )));
    }
    let Some(tip) = pull.commits.first() else {
        return Ok(());
    };
    let mut missing = missing(transfer, pull)?;
    // Only what isn't here is asked for: the target branch can be gone, as after a merge.
    let mut branch = (missing.iter().any(|id| *id != tip)).then_some(target.as_str());
    for head in &pull.refs {
        let head = missing.contains(&tip).then_some(head.as_str());
        let names: Vec<&str> = head.into_iter().chain(branch.take()).collect();
        if names.is_empty() {
            break;
        }
        fetch_refs(transfer, &pull.remote, names)?;
        missing = self::missing(transfer, pull)?;
    }
    if !missing.is_empty() {
        let ids: Vec<&str> = missing.iter().map(|id| id.as_str()).collect();
        match fetch(transfer, &pull.remote, &ids) {
            Err(Ended::Failed(said)) if is_gone(&said) => {}
            other => other?,
        }
        missing = self::missing(transfer, pull)?;
    }
    if !missing.is_empty() {
        let missing: Vec<&str> = missing.iter().map(|id| id.short(8)).collect();
        return Err(Ended::Failed(format!(
            "{} has no {} any more. Refresh the pull request and try again.",
            pull.remote,
            missing.join(" and "),
        )));
    }
    reaches_back(transfer, pull)
}

/// Fetches those of `names` that the remote has. In one go if it has them all: git fetches nothing
/// if one is gone, and names it.
fn fetch_refs(transfer: &mut Transfer, remote: &str, mut names: Vec<&str>) -> Result<(), Ended> {
    while !names.is_empty() {
        let said = match fetch(transfer, remote, &names) {
            Err(Ended::Failed(said)) if is_gone(&said) => said,
            other => return other,
        };
        let before = names.len();
        names.retain(|name| !said.lines().any(|line| line.ends_with(&format!(" {name}"))));
        if names.len() == before {
            break;
        }
    }
    Ok(())
}

/// Fetches `what`, refs or ids, for its objects alone.
fn fetch(transfer: &mut Transfer, remote: &str, what: &[&str]) -> Result<(), Ended> {
    let options = [
        "fetch",
        "--progress",
        "--no-tags",
        "--no-write-fetch-head",
        // Or the remote-tracking branch of the target would move, which only a fetch does.
        "--refmap=",
        // The user's config can ask for each of these, and none has a place in a look at a change.
        "--no-prune",
        "--no-recurse-submodules",
        "--no-write-commit-graph",
        "--no-auto-maintenance",
        "--",
        remote,
    ];
    transfer.git(options.iter().chain(what))
}

/// Whether git failed because the remote has no such ref or commit, or won't give out a commit that
/// no ref has. Anything else, such as a remote that can't be reached, is git's to explain.
fn is_gone(said: &str) -> bool {
    [
        "couldn't find remote ref",
        "not our ref",
        "no such remote ref",
        "Server does not allow request for unadvertised object",
    ]
    .iter()
    .any(|words| said.contains(words))
}

/// Which of its commits aren't in the repository. `cat-file` would fetch them itself in a partial
/// clone, whole history and all, where `rev-list` can be told not to.
fn missing<'a>(transfer: &Transfer, pull: &'a PullFetch) -> Result<Vec<&'a Oid>, Ended> {
    let args = [
        "rev-list",
        "--no-walk",
        "--ignore-missing",
        "--missing=allow-any",
    ];
    let ids = pull.commits.iter().map(Oid::as_str);
    let out = transfer.ask(args.into_iter().chain(ids))?;
    if !out.status.success() {
        return Err(Ended::Failed(out.stderr_text().into_owned()));
    }
    let here = String::from_utf8_lossy(&out.stdout);
    let here: Vec<&str> = here.lines().collect();
    let commits = pull.commits.iter();
    Ok(commits.filter(|id| !here.contains(&id.as_str())).collect())
}

/// Says why a shallow clone can't compare the two, if it can't: what they have in common can lie
/// before its history begins. Fetching more of it would change what the user's log shows, so that
/// is left to them.
fn reaches_back(transfer: &Transfer, pull: &PullFetch) -> Result<(), Ended> {
    let shallow = transfer.ask(["rev-parse", "--is-shallow-repository"])?;
    if super::line(&shallow) != "true" {
        return Ok(());
    }
    let ids = pull.commits.iter().map(Oid::as_str);
    let base = transfer.ask(["merge-base"].into_iter().chain(ids))?;
    if base.status.success() {
        return Ok(());
    }
    Err(Ended::Failed(format!(
        "This clone is shallow: its history begins after #{} left {}. \
         \"git fetch --unshallow {}\" fetches the rest.",
        pull.number, pull.target, pull.remote
    )))
}

/// Whether `name` is a full ref and nothing more: a `:` in a refspec says where to write it here.
fn is_plain_ref(name: &str) -> bool {
    name.starts_with("refs/")
        && !name.contains(|c: char| c.is_control() || c.is_whitespace() || ":*?[\\^~".contains(c))
}

fn is_id(id: &Oid) -> bool {
    let id = id.as_str();
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
