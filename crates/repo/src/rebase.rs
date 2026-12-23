//! The commits an interactive rebase replays, as a Read Job shows them to the user and as the
//! Local write Job that rebases checks them again.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use cairn_write::{Git, GitVersion, Output};

use crate::commits::signature;
use crate::scheduler::JobContext;
use crate::state::Ask;
use crate::{CommitSummary, Oid, RefName, fallback};

/// More commits than this are nobody's plan, and in a large history they would take long to list.
const MOST: usize = 2000;

/// `git rebase --update-refs`.
const UPDATE_REFS: GitVersion = GitVersion {
    major: 2,
    minor: 38,
    patch: 0,
};

/// Where an interactive rebase of HEAD starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebaseFrom {
    /// At this commit, one of HEAD's history: it and those made on top of it are replayed where
    /// they are.
    Commit(Oid),
    /// At this commit's first parent, for a change that takes both. At the commit itself where it
    /// has none.
    Parent(Oid),
    /// The commits HEAD has that this branch, tag or commit doesn't, onto it.
    Onto(String),
    /// The commits HEAD has that its upstream doesn't, where they are.
    Unpushed,
}

/// The answer to [`Intent::ShowRebase`](crate::Intent::ShowRebase).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseRange {
    pub from: RebaseFrom,
    /// What the first commit is replayed onto. `None` when that is the first of all.
    pub base: Option<Oid>,
    /// The first line of `base`'s message.
    pub base_subject: String,
    pub head: Oid,
    /// Oldest first.
    pub commits: Vec<RebaseCommit>,
    /// Merge commits that aren't replayed, because the rest goes onto `base` as one line, as
    /// `git rebase` does it.
    pub merges_left_out: usize,
    /// `rebase.updateRefs`, or `None` where git is too old to move other branches along.
    pub update_refs: Option<bool>,
    /// `rebase.autoStash`: git stashes uncommitted changes whatever the plan says.
    pub autostash: bool,
}

/// One commit an interactive rebase replays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseCommit {
    pub summary: CommitSummary,
    /// The whole message, without the line break at its end.
    pub message: String,
    /// Commits with the same number stand in one line, without a merge or a fork between them.
    /// Only they can change places or be melded into each other.
    pub stretch: usize,
    /// It is on a remote already, so rewriting it means replacing it there.
    pub pushed: bool,
    /// The branch it goes onto has a commit with the same changes. `git rebase` leaves those out.
    pub already_there: bool,
    /// The other branches that point at it and can move along.
    pub branches: Vec<RefName>,
}

impl RebaseCommit {
    pub fn is_merge(&self) -> bool {
        self.summary.parents.len() > 1
    }
}

pub(crate) fn read(
    path: &Path,
    job: &JobContext,
    from: &RebaseFrom,
) -> Result<RebaseRange, String> {
    let ask = |args: &[&str]| fallback::run_raw(path, job.cli_stop(), args);
    let range = Range::from(&ask, from)?;
    let mut only_here = vec!["rev-list", "HEAD"];
    let not_base = range.base.as_ref().map(|base| format!("^{base}"));
    only_here.extend(not_base.as_deref());
    only_here.extend(["--not", "--remotes"]);
    let both_sides = range.base.as_ref().map(|base| format!("{base}...HEAD"));
    std::thread::scope(|scope| {
        let unpushed = scope.spawn(|| lines(&ask, &only_here));
        let same = scope.spawn(|| match &both_sides {
            Some(both) if range.flattened => lines(
                &ask,
                &[
                    "rev-list",
                    "--cherry-mark",
                    "--right-only",
                    "--no-merges",
                    both,
                ],
            ),
            _ => Ok(Vec::new()),
        });
        let base_subject = scope.spawn(|| match &range.base {
            Some(base) => {
                let args = ["show", "--no-patch", "--no-show-signature", "--format=%s"];
                said(
                    &ask,
                    &[&args[..], &["--encoding=UTF-8", base.as_str()]].concat(),
                )
            }
            None => Ok(String::new()),
        });
        let update_refs = scope.spawn(|| flag(&ask, "rebase.updateRefs"));
        let autostash = scope.spawn(|| flag(&ask, "rebase.autoStash"));
        let mut branches = branches(&ask)?;
        let done = "reading for a rebase doesn't panic";
        let unpushed: HashSet<String> = unpushed.join().expect(done)?.into_iter().collect();
        let same: HashSet<String> = same.join().expect(done)?.into_iter().collect();
        let update_refs = update_refs.join().expect(done)?;
        Ok(RebaseRange {
            from: from.clone(),
            base: range.base.clone(),
            base_subject: base_subject.join().expect(done)?,
            head: range.head.clone(),
            merges_left_out: range.merges_left_out,
            update_refs: can_update_refs().then_some(update_refs),
            autostash: autostash.join().expect(done)?,
            commits: range
                .commits
                .iter()
                .map(|commit| {
                    let id = &commit.summary.id;
                    RebaseCommit {
                        summary: commit.summary.clone(),
                        message: commit.message.clone(),
                        stretch: commit.stretch,
                        pushed: !unpushed.contains(id.as_str()),
                        already_there: same.contains(&format!("={id}")),
                        branches: branches.remove(id).unwrap_or_default(),
                    }
                })
                .collect(),
        })
    })
}

/// Whether git can move other branches along with the commits they are at.
pub(crate) fn can_update_refs() -> bool {
    Git::shared().is_ok_and(|git| git.version() >= UPDATE_REFS)
}

/// The commits git would replay, and the lines they stand in.
pub(crate) struct Range {
    pub(crate) base: Option<Oid>,
    pub(crate) head: Oid,
    /// Oldest first.
    pub(crate) commits: Vec<InRange>,
    /// They go onto a commit HEAD doesn't have, in one line and without the merges.
    pub(crate) flattened: bool,
    merges_left_out: usize,
}

pub(crate) struct InRange {
    pub(crate) summary: CommitSummary,
    pub(crate) message: String,
    pub(crate) stretch: usize,
}

impl InRange {
    pub(crate) fn is_merge(&self) -> bool {
        self.summary.parents.len() > 1
    }
}

impl Range {
    fn from(ask: Ask, from: &RebaseFrom) -> Result<Self, String> {
        match from {
            RebaseFrom::Commit(commit) | RebaseFrom::Parent(commit) => {
                let mut base = parent(ask, commit)?;
                if let (RebaseFrom::Parent(_), Some(first)) = (from, &base) {
                    base = parent(ask, first)?;
                }
                let range = Self::after(ask, base)?;
                if !range.commits.iter().any(|c| c.summary.id == *commit) {
                    return Err(format!(
                        "{} isn't in the history of HEAD, so a rebase can't start there.",
                        commit.short(10)
                    ));
                }
                Ok(range)
            }
            RebaseFrom::Onto(onto) => {
                let commit = format!("{onto}^{{commit}}");
                let base = said(ask, &["rev-parse", "--verify", &commit])?;
                Self::after(ask, Some(Oid::from_hex(base)))
            }
            RebaseFrom::Unpushed => {
                let upstream = ask(&["rev-parse", "--verify", "--quiet", "@{upstream}^{commit}"])?;
                if !upstream.status.success() {
                    return Err(
                        "There is no upstream to tell which commits are new. Choose the \
                                commit to start from in the graph."
                            .to_owned(),
                    );
                }
                let base = said(ask, &["merge-base", "HEAD", &text(&upstream)])?;
                Self::after(ask, Some(Oid::from_hex(base)))
            }
        }
    }

    /// What `git rebase -i` replays onto `base`. Where HEAD is built on it, every commit from
    /// there on with its merges, and otherwise those `base` doesn't have, without any.
    pub(crate) fn after(ask: Ask, base: Option<Oid>) -> Result<Self, String> {
        let head = ask(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
        if !head.status.success() {
            return Err("There is no commit to rebase yet.".to_owned());
        }
        let head = Oid::from_hex(text(&head));
        let flattened = match &base {
            None => false,
            Some(base) => {
                let args = ["merge-base", "--is-ancestor", base.as_str(), head.as_str()];
                !ask(&args)?.status.success()
            }
        };
        let most = format!("--max-count={}", MOST + 1);
        let revisions = match &base {
            None => head.to_string(),
            Some(base) => format!("{base}..{head}"),
        };
        let mut args = vec![
            "log",
            "--topo-order",
            "--no-show-signature",
            "--no-patch",
            "--encoding=UTF-8",
            "--date=raw",
            "-z",
            "--format=%H%n%P%n%an%n%ae%n%ad%n%cn%n%ce%n%cd%n%s%n%B",
            &most,
        ];
        if flattened {
            args.push("--no-merges");
        } else if base.is_some() {
            // What another line brought in through a merge stays as it is.
            args.push("--ancestry-path");
        }
        args.push(&revisions);
        let out = ask(&args)?.success().map_err(|e| e.to_string())?;
        let mut commits = out.records().map(parse).collect::<Result<Vec<_>, _>>()?;
        if commits.len() > MOST {
            return Err(format!(
                "More than {MOST} commits would be replayed. Start from a later one."
            ));
        }
        commits.reverse();
        let merges_left_out = if flattened {
            let count = said(ask, &["rev-list", "--count", "--merges", &revisions])?;
            count.parse().unwrap_or(0)
        } else {
            number_stretches(&mut commits);
            0
        };
        Ok(Self {
            base,
            head,
            commits,
            flattened,
            merges_left_out,
        })
    }

    /// How many commits of the range are children of each one.
    pub(crate) fn children(&self) -> HashMap<&Oid, usize> {
        children(&self.commits)
    }
}

fn children(commits: &[InRange]) -> HashMap<&Oid, usize> {
    let mut children = HashMap::new();
    for parent in commits.iter().flat_map(|commit| &commit.summary.parents) {
        *children.entry(parent).or_insert(0) += 1;
    }
    children
}

/// A commit goes on in the stretch of the one before it if that is its only parent and it is
/// that one's only child. A merge is a stretch of its own.
fn number_stretches(commits: &mut [InRange]) {
    let children = children(commits);
    let mut stretch = 0;
    let numbers: Vec<usize> = (0..commits.len())
        .map(|at| {
            let goes_on = at.checked_sub(1).is_some_and(|before| {
                let (before, commit) = (&commits[before], &commits[at]);
                !before.is_merge()
                    && commit.summary.parents == [before.summary.id.clone()]
                    && children[&before.summary.id] == 1
            });
            stretch += usize::from(at > 0 && !goes_on);
            stretch
        })
        .collect();
    for (commit, number) in commits.iter_mut().zip(numbers) {
        commit.stretch = number;
    }
}

fn parse(record: &[u8]) -> Result<InRange, String> {
    let record = String::from_utf8_lossy(record);
    let fields: Vec<&str> = record.splitn(10, '\n').collect();
    let [id, parents, an, ae, ad, cn, ce, cd, subject, message] = fields[..] else {
        return Err(format!("unexpected git log output: {record:?}"));
    };
    Ok(InRange {
        summary: CommitSummary {
            id: Oid::from_hex(id),
            parents: parents.split_whitespace().map(Oid::from_hex).collect(),
            author: signature(an, ae, ad),
            committer: signature(cn, ce, cd),
            subject: subject.to_owned(),
        },
        message: message.trim_end().to_owned(),
        stretch: 0,
    })
}

pub(crate) fn parent(ask: Ask, commit: &Oid) -> Result<Option<Oid>, String> {
    let parent = ask(&["rev-parse", "--verify", "--quiet", &format!("{commit}^1")])?;
    let exists = parent.status.success();
    Ok(exists.then(|| Oid::from_hex(text(&parent))))
}

/// The local branches at each commit, but for those checked out in a worktree, HEAD's own among
/// them: git doesn't move those along.
pub(crate) fn branches(ask: Ask) -> Result<HashMap<Oid, Vec<RefName>>, String> {
    let format = "--format=%(objectname) %(refname) %(worktreepath)";
    let mut at: HashMap<Oid, Vec<RefName>> = HashMap::new();
    for line in lines(ask, &["for-each-ref", format, "refs/heads"])? {
        let mut fields = line.splitn(3, ' ');
        if let (Some(id), Some(name), Some("") | None) =
            (fields.next(), fields.next(), fields.next())
        {
            let branches = at.entry(Oid::from_hex(id)).or_default();
            branches.push(RefName::new(name));
        }
    }
    Ok(at)
}

/// Whether every rebase moves other branches along, as `rebase.updateRefs` says.
pub(crate) fn moves_branches(ask: Ask) -> Result<bool, String> {
    Ok(can_update_refs() && flag(ask, "rebase.updateRefs")?)
}

fn flag(ask: Ask, key: &str) -> Result<bool, String> {
    let out = ask(&["config", "--type=bool", "--get", key])?;
    Ok(text(&out) == "true")
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// What git prints, without the line break at its end, or its error.
pub(crate) fn said(ask: Ask, args: &[&str]) -> Result<String, String> {
    let out = ask(args)?.success().map_err(|e| e.to_string())?;
    Ok(text(&out))
}

fn lines(ask: Ask, args: &[&str]) -> Result<Vec<String>, String> {
    let out = ask(args)?.success().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().map(str::to_owned).collect())
}
