//! The Network Jobs: fetch, push and clone, and how each runs git.

mod clone;
mod links;
mod pull_request;
mod push;
mod submodules;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use cairn_write::{Git, Invocation, JobClass, Output, RunError, Stop};

use crate::{JobState, Tokens};

pub(crate) use clone::{clone, existing_parent, init};
pub(crate) use links::remote_links;
pub(crate) use pull_request::fetch_pull;
pub use push::PushRejection;
pub(crate) use push::{push, rejection};
pub(crate) use submodules::update_submodules;

/// What a Network Job runs git with: where, the Stop that kills it, where git's output goes as it
/// is written, and the user's tokens.
pub(crate) struct Transfer<'a> {
    pub(crate) workdir: &'a Path,
    pub(crate) stop: &'a Stop,
    pub(crate) output: &'a mut dyn FnMut(&[u8]),
    pub(crate) tokens: Option<&'a Tokens>,
    /// Nobody asked for this Job, so nothing in it may ask the user.
    pub(crate) automatic: bool,
}

/// Why a Network Job didn't succeed.
#[derive(Debug)]
pub(crate) enum Ended {
    Stopped,
    /// git's own words, or Cairn's where git didn't run.
    Failed(String),
}

impl From<RunError> for Ended {
    fn from(e: RunError) -> Self {
        match e {
            RunError::Stopped { .. } => Ended::Stopped,
            e => Ended::Failed(e.to_string()),
        }
    }
}

impl From<Result<(), Ended>> for JobState {
    fn from(ended: Result<(), Ended>) -> Self {
        match ended {
            Ok(()) => JobState::Done(Ok(())),
            Err(Ended::Stopped) => JobState::Stopped,
            Err(Ended::Failed(error)) => JobState::Done(Err(error)),
        }
    }
}

impl Transfer<'_> {
    /// Runs git to its end, showing what it, its hooks and the remote write. It asks Cairn for
    /// the tokens of the accounts Cairn has, and the user's own credential helpers for the rest.
    fn git<I>(&mut self, args: I) -> Result<(), Ended>
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        let config = self.credentials(None)?;
        self.run(config, args)
    }

    /// Like [`git`](Self::git), for a remote no repository names yet.
    fn git_to<I>(&mut self, url: &str, args: I) -> Result<(), Ended>
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        let config = self.credentials(Some(url))?;
        self.run(config, args)
    }

    /// Runs git with `config` before `args`, and nothing of Cairn's credentials but what is in it.
    pub(crate) fn run<I>(&mut self, config: Vec<OsString>, args: I) -> Result<(), Ended>
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        let mut invocation = Invocation::new(JobClass::Network, self.workdir)
            .args(config)
            .stop_on(self.stop);
        if self.automatic {
            // Git Credential Manager would open a window.
            invocation = invocation.args(["-c", "credential.interactive=false"]);
        }
        let out = shared()?.run_streaming(&invocation.args(args), &mut *self.output)?;
        if out.status.success() {
            return Ok(());
        }
        let said = out.stderr_text();
        Err(Ended::Failed(if said.trim().is_empty() {
            format!("git failed with {}", out.status)
        } else {
            said.into_owned()
        }))
    }

    /// Asks git something this Job needs to know, without showing it.
    fn ask<I>(&self, args: I) -> Result<Output, Ended>
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        let invocation = Invocation::new(JobClass::Read, self.workdir)
            .args(args)
            .stop_on(self.stop);
        Ok(shared()?.run(&invocation)?)
    }

    fn ask_with_stdin<I>(&self, args: I, stdin: String) -> Result<Output, Ended>
    where
        I: IntoIterator,
        I::Item: Into<OsString>,
    {
        let invocation = Invocation::new(JobClass::Read, self.workdir)
            .args(args)
            .stdin(stdin)
            .stop_on(self.stop);
        Ok(shared()?.run(&invocation)?)
    }

    /// The arguments that make git ask Cairn for tokens, for `url` or for the repository's remotes.
    fn credentials(&self, url: Option<&str>) -> Result<Vec<OsString>, Ended> {
        let Some(tokens) = self.tokens else {
            return Ok(Vec::new());
        };
        let saved = tokens.store.list();
        let remotes = match url {
            Some(url) => vec![url.to_owned()],
            // Only an Azure DevOps organisation can be spelled in more than one way.
            None if saved.iter().any(|s| s.account.organisation().is_some()) => self.urls()?,
            None => Vec::new(),
        };
        let remotes: Vec<&str> = remotes.iter().map(String::as_str).collect();
        Ok(tokens.helper.config_args(&saved, &remotes))
    }

    /// Every remote's URLs, as `url.<base>.insteadOf` leaves them.
    fn urls(&self) -> Result<Vec<String>, Ended> {
        let out = self.ask(["remote", "-v"])?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let (_, url) = line.split_once('\t')?;
                let end = url.rfind(" (fetch)").or_else(|| url.rfind(" (push)"))?;
                Some(url[..end].to_owned())
            })
            .collect())
    }
}

fn shared() -> Result<&'static Git, Ended> {
    Git::shared().map_err(|e| Ended::Failed(e.to_string()))
}

/// git's stdout as one line of text.
fn line(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

/// Fetches every remote, pruning what each deleted, as `git fetch --all --prune` does.
///
/// With several remotes it runs `git fetch <remote>` for one after another, because `--all` hands
/// each to a sub-fetch without `--progress` (`docs/git-versions.md`). A remote that fails doesn't
/// keep the others from being fetched: the Job then fails with what git said about each that did.
pub(crate) fn fetch(transfer: &mut Transfer) -> Result<(), Ended> {
    let remotes = remotes(transfer)?;
    if remotes.len() < 2 {
        let mut args = fetch_args(transfer);
        args.push("--all");
        return transfer.git(args);
    }
    let mut failures = String::new();
    for (i, remote) in remotes.iter().enumerate() {
        (transfer.output)(format!("Fetching {remote}\n").as_bytes());
        let mut args: Vec<&str> = fetch_args(transfer);
        // FETCH_HEAD names what every remote had, as after `--all`.
        if i > 0 {
            args.push("--append");
        }
        if i + 1 < remotes.len() {
            args.push("--no-auto-maintenance");
        }
        args.extend(["--", remote]);
        match transfer.git(args) {
            Ok(()) => {}
            Err(Ended::Stopped) => return Err(Ended::Stopped),
            Err(Ended::Failed(error)) => {
                // git's own line, from `fetch --all`.
                let which = format!("error: could not fetch {remote}\n");
                (transfer.output)(which.as_bytes());
                failures += &error;
                if !failures.ends_with('\n') {
                    failures.push('\n');
                }
                failures += &which;
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Ended::Failed(failures))
    }
}

/// `git -c fetch.writeCommitGraph=true fetch --prune --progress`, for the remotes that follow. The
/// commit-graph keeps repositories opened in Cairn fast without a separate Job. `--progress` makes
/// git report progress although its stderr isn't a terminal.
fn fetch_args(transfer: &Transfer) -> Vec<&'static str> {
    let mut args = vec![
        "-c",
        "fetch.writeCommitGraph=true",
        "fetch",
        "--prune",
        "--progress",
    ];
    if transfer.automatic {
        // Nobody expects an automatic fetch to replace what their own left in FETCH_HEAD.
        args.push("--no-write-fetch-head");
    }
    args
}

/// The remotes `git fetch --all` would fetch, sorted by name. None when git can't say, which the
/// fetch itself then explains.
fn remotes(transfer: &Transfer) -> Result<Vec<String>, Ended> {
    let out = transfer.ask(["remote"])?;
    let mut remotes: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    if remotes.len() > 1 {
        let skipped = transfer.ask([
            "config",
            "-z",
            "--type=bool",
            "--get-regexp",
            r"^remote\..*\.skip(defaultupdate|fetchall)$",
        ])?;
        // Either setting may come more than once for a remote, and the last one counts.
        let mut skip = BTreeMap::new();
        for record in skipped.records() {
            let record = String::from_utf8_lossy(record);
            if let Some((key, value)) = record.split_once('\n')
                && let Some((remote, _)) = key["remote.".len()..].rsplit_once('.')
            {
                skip.insert(remote.to_owned(), value == "true");
            }
        }
        remotes.retain(|name| skip.get(name) != Some(&true));
    }
    Ok(remotes)
}

/// The first Job of a Pull: fetches the remote that HEAD's branch tracks, and returns the branch,
/// by its short name, once its upstream is there to integrate. For an upstream in this repository
/// (`branch.<name>.remote = .`) there is nothing to fetch.
///
/// It prunes as Cairn's own fetch does, where `git pull` leaves that to the user's config. So an
/// upstream that was deleted on the remote fails here, as it does in `git pull`, rather than being
/// integrated from a stale remote-tracking branch.
pub(crate) fn fetch_upstream(transfer: &mut Transfer) -> Result<String, Ended> {
    let head = transfer.ask(["symbolic-ref", "--quiet", "HEAD"])?;
    let head = line(&head);
    let Some(branch) = head.strip_prefix("refs/heads/") else {
        return Err(Ended::Failed(
            "HEAD is detached, so there is no branch to pull into. Switch to a branch first."
                .to_owned(),
        ));
    };
    let config = |key: &str| -> Result<String, Ended> {
        let out = transfer.ask(["config", "--get", &format!("branch.{branch}.{key}")])?;
        Ok(line(&out))
    };
    let (remote, merge) = (config("remote")?, config("merge")?);
    if remote.is_empty() || merge.is_empty() {
        return Err(Ended::Failed(format!(
            "The branch {branch} has no upstream to pull from. Set one, or push the branch with one."
        )));
    }
    if remote != "." {
        let mut args: Vec<&str> = fetch_args(transfer);
        args.extend(["--", &remote]);
        transfer.git(args)?;
    }
    // Asked of git, because only it knows which ref the remote's fetch refspecs put it in.
    let upstream = transfer.ask([
        "rev-parse",
        "--verify",
        &format!("{branch}@{{upstream}}^{{commit}}"),
    ])?;
    if upstream.status.success() {
        return Ok(branch.to_owned());
    }
    let said = upstream.stderr_text();
    Err(Ended::Failed(
        if said.contains("not stored as a remote-tracking branch") {
            said.into_owned()
        } else {
            let gone = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
            let whose = if remote == "." {
                "in this repository".to_owned()
            } else {
                format!("on {remote}")
            };
            format!(
                "The upstream of {branch} is gone: there is no branch {gone} {whose} any more. \
                 Nothing was pulled."
            )
        },
    ))
}
