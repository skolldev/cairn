//! What the repository is in the middle of, and the config the UI shows.
//!
//! git keeps this in files of the worktree's own git dir, so it is read from those rather than
//! through a process: it is read again after every write, and at every step of a rebase.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use cairn_write::Output;

use crate::credentials::without_credentials;
use crate::scheduler::JobContext;
use crate::{CommitTemplate, InProgress, Oid, Remote, RepoState, fallback, lfs, worktrees};

/// Asks git something, taking any exit status for an answer.
pub(crate) type Ask<'a> = &'a dyn Fn(&[&str]) -> Result<Output, String>;

pub(crate) fn read(path: &Path, job: &JobContext) -> Result<RepoState, String> {
    let ask = |args: &[&str]| fallback::run_raw(path, job.cli_stop(), args);
    let Reading {
        common_dir,
        mut state,
        ..
    } = Reading::take(path, &ask)?;
    // One that is being made or removed just now can have git fail, and its end is read again.
    state.worktrees = worktrees::read(path, &common_dir, &ask)
        .inspect_err(|error| tracing::warn!(%error, "couldn't list the worktrees"))
        .unwrap_or_default();
    if lfs::is_used(path, &common_dir) {
        state.lfs = Some(lfs::read(&ask)?);
    }
    Ok(state)
}

/// The state, and where git keeps it, for a Local write Job that needs both.
pub(crate) struct Reading {
    /// The worktree's own git dir.
    pub(crate) git_dir: PathBuf,
    /// What every worktree shares.
    common_dir: PathBuf,
    /// Without the worktrees and LFS, which only the Read Job looks at.
    pub(crate) state: RepoState,
}

impl Reading {
    pub(crate) fn take(path: &Path, ask: Ask) -> Result<Self, String> {
        // As the other reads do, git answers where gix can't open the repository or, because
        // someone else owns it, leaves out its config.
        let repo = cairn_read::Repo::open(path)
            .inspect_err(|e| tracing::warn!(error = %e, "gix read failed; retrying with git"))
            .ok()
            .filter(|repo| !repo.reduced_trust());
        let (files, common_dir, config) = match repo {
            Some(repo) => {
                let files = Files {
                    dir: repo.git_dir(),
                    ask,
                    refs_are_files: repo
                        .config("extensions.refStorage")
                        .is_none_or(|storage| storage == "files"),
                };
                (files, repo.common_dir(), Config::from_gix(&repo))
            }
            None => {
                let files = Files {
                    dir: ask_line(ask, &["rev-parse", "--absolute-git-dir"])?.into(),
                    ask,
                    refs_are_files: false,
                };
                let common = ask_line(ask, &["rev-parse", "--git-common-dir"])?;
                (files, path.join(common), Config::from_git(ask)?)
            }
        };
        let in_progress = files.in_progress()?;
        let editing = files.editing()?;
        let prepared_message = files.prepared_message(&config)?;
        Ok(Self {
            git_dir: files.dir,
            common_dir,
            state: RepoState {
                in_progress,
                editing,
                prepared_message,
                commit_template: config.template(path),
                comment_prefix: config.comment_prefix().to_owned(),
                has_identity: config.has_identity(),
                signs_commits: config.signs_commits,
                user_name: config.user_name,
                user_email: config.user_email,
                remotes: config.remotes,
                worktrees: Vec::new(),
                lfs: None,
            },
        })
    }
}

/// The first line git prints, or its error.
fn ask_line(ask: Ask, args: &[&str]) -> Result<String, String> {
    let out = ask(args)?.success().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().next().unwrap_or_default().to_owned())
}

/// The files of a worktree's own git dir.
struct Files<'a> {
    dir: PathBuf,
    ask: Ask<'a>,
    /// `CHERRY_PICK_HEAD` and `REVERT_HEAD` are refs, which a repository may keep in a reftable
    /// instead. Then git is asked for them, as it is when gix can't tell.
    refs_are_files: bool,
}

impl Files<'_> {
    fn exists(&self, name: &str) -> bool {
        self.dir.join(name).exists()
    }

    /// A file's text, or `None` when there is none.
    fn read(&self, name: &str) -> Result<Option<String>, String> {
        let path = self.dir.join(name);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                Ok(None)
            }
            // Windows refuses to open a file whose deletion is under way, which happens as a
            // rebase ends. The deletion has its own event, and so its own read.
            Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied => Ok(None),
            Err(e) => Err(format!("couldn't read {}: {e}", path.display())),
        }
    }

    fn line(&self, name: &str) -> Result<Option<String>, String> {
        let text = self.read(name)?;
        Ok(text
            .map(|text| text.trim().to_owned())
            .filter(|line| !line.is_empty()))
    }

    fn number(&self, name: &str) -> Result<usize, String> {
        Ok(self
            .line(name)?
            .and_then(|line| line.parse().ok())
            .unwrap_or(0))
    }

    /// In the order `git status` looks. A rebase comes before the merge or cherry-pick that one
    /// of its steps stopped in, because the rebase is what continues or aborts.
    fn in_progress(&self) -> Result<Option<InProgress>, String> {
        Ok(Some(if self.exists("rebase-apply") {
            if self.exists("rebase-apply/applying") {
                InProgress::ApplyMailbox
            } else {
                self.rebase("rebase-apply", "next", "last")?
            }
        } else if self.exists("rebase-merge") {
            self.rebase("rebase-merge", "msgnum", "end")?
        } else if self.exists("MERGE_HEAD") {
            InProgress::Merge
        } else if let Some(commit) = self.stopped_at("CHERRY_PICK_HEAD")? {
            InProgress::CherryPick { commit }
        } else if let Some(commit) = self.stopped_at("REVERT_HEAD")? {
            InProgress::Revert { commit }
        } else if let Some(between) = self.between_picks()? {
            between
        } else if self.exists("BISECT_LOG") {
            InProgress::Bisect
        } else {
            return Ok(None);
        }))
    }

    fn rebase(&self, dir: &str, step: &str, total: &str) -> Result<InProgress, String> {
        let at = |name: &str| format!("{dir}/{name}");
        // `detached HEAD` when there was no branch.
        let head_name = self.line(&at("head-name"))?;
        Ok(InProgress::Rebase {
            branch: head_name.and_then(|name| name.strip_prefix("refs/heads/").map(str::to_owned)),
            onto: self.line(&at("onto"))?.map(Oid::from_hex),
            step: self.number(&at(step))?,
            total: self.number(&at(total))?,
        })
    }

    /// The commit an `edit` step made and left for the user. git writes `amend` once it has made
    /// it, and `done` ends with the step it is at.
    fn editing(&self) -> Result<Option<Oid>, String> {
        let done = self.read("rebase-merge/done")?.unwrap_or_default();
        let step = done.lines().next_back().unwrap_or_default();
        if !matches!(step.split(' ').next(), Some("edit" | "e")) {
            return Ok(None);
        }
        Ok(self.line("rebase-merge/amend")?.map(Oid::from_hex))
    }

    /// The commit this ref names, while git is stopped at it.
    fn stopped_at(&self, name: &str) -> Result<Option<Oid>, String> {
        if self.refs_are_files {
            return Ok(self.line(name)?.map(Oid::from_hex));
        }
        let out = (self.ask)(&["rev-parse", "--quiet", "--verify", name])?;
        let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        Ok((out.status.success() && !id.is_empty()).then(|| Oid::from_hex(id)))
    }

    /// A cherry-pick or revert of several commits whose stopped step the user committed or
    /// reset in the terminal: no ref names it any more, but the todo list still starts with it.
    fn between_picks(&self) -> Result<Option<InProgress>, String> {
        let Some(todo) = self.read("sequencer/todo")? else {
            return Ok(None);
        };
        let mut words = todo
            .lines()
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .unwrap_or_default()
            .split(' ');
        let (Some(command), Some(id)) = (words.next(), words.next()) else {
            return Ok(None);
        };
        // The list abbreviates the id.
        let full = ask_line(self.ask, &["rev-parse", "--quiet", "--verify", id]);
        let commit = Oid::from_hex(full.unwrap_or_else(|_| id.to_owned()));
        Ok(match command {
            "pick" | "p" => Some(InProgress::CherryPick { commit }),
            "revert" => Some(InProgress::Revert { commit }),
            _ => None,
        })
    }

    /// The message `git commit` would open its editor with, as it would be committed.
    fn prepared_message(&self, config: &Config) -> Result<Option<String>, String> {
        // `merge --squash` writes SQUASH_MSG, and MERGE_MSG beside it when it hit a conflict.
        let mut text = self.read("SQUASH_MSG")?.unwrap_or_default();
        text += &self.read("MERGE_MSG")?.unwrap_or_default();
        if text.is_empty() {
            // `git am`, and a rebase that runs on it, keep the patch's message here.
            text = self.read("rebase-apply/final-commit")?.unwrap_or_default();
        }
        Ok(Some(config.clean_up(&text)).filter(|text| !text.is_empty()))
    }
}

/// The keys that name an author or a committer before `user.*` does.
const IDENTITIES: [&str; 4] = [
    "author.name",
    "author.email",
    "committer.name",
    "committer.email",
];

/// The config the state shows or needs.
#[derive(Default)]
struct Config {
    remotes: Vec<Remote>,
    user_name: Option<String>,
    user_email: Option<String>,
    /// `author.name`, `committer.email` and so on, by key, of those that are set.
    other_names: Vec<&'static str>,
    signs_commits: bool,
    template: Option<PathBuf>,
    comment_char: Option<String>,
    comment_string: Option<String>,
    cleanup: Option<String>,
}

impl Config {
    fn from_gix(repo: &cairn_read::Repo) -> Self {
        Self {
            remotes: repo
                .remotes()
                .into_iter()
                .map(|(name, url)| remote(name, &url))
                .collect(),
            user_name: repo.config("user.name"),
            user_email: repo.config("user.email"),
            other_names: IDENTITIES
                .into_iter()
                .filter(|key| repo.config(key).is_some_and(|value| !value.is_empty()))
                .collect(),
            signs_commits: repo.config_is_true("commit.gpgSign"),
            template: repo.config_path("commit.template"),
            comment_char: repo.config("core.commentChar"),
            comment_string: repo.config("core.commentString"),
            cleanup: repo.config("commit.cleanup"),
        }
    }

    fn from_git(ask: Ask) -> Result<Self, String> {
        let out = ask(&[
            "config",
            "--null",
            "--get-regexp",
            r"^(remote\..*\.url|(user|author|committer)\.(name|email)|core\.comment(char|string)|commit\.cleanup)$",
        ])?;
        // Exit 1 is no such key. Any other failure is git's.
        if !out.status.success() && out.status.code() != Some(1) {
            return Err(out.stderr_text().into_owned());
        }
        let mut config = Self::default();
        for record in out.records() {
            let record = String::from_utf8_lossy(record);
            // A key with no value has no newline.
            let (key, value) = record.split_once('\n').unwrap_or((&record, ""));
            let value = value.to_owned();
            match key {
                "user.name" => config.user_name = Some(value),
                "user.email" => config.user_email = Some(value),
                "author.name" | "author.email" | "committer.name" | "committer.email" => {
                    let known = IDENTITIES.into_iter().find(|known| *known == key);
                    config
                        .other_names
                        .extend(known.filter(|_| !value.is_empty()));
                }
                "core.commentchar" => config.comment_char = Some(value),
                "core.commentstring" => config.comment_string = Some(value),
                "commit.cleanup" => config.cleanup = Some(value),
                _ => {
                    let name = key
                        .strip_prefix("remote.")
                        .and_then(|key| key.strip_suffix(".url"));
                    // git fetches from the first URL set.
                    if let Some(name) = name
                        && !config.remotes.iter().any(|remote| remote.name == name)
                    {
                        config.remotes.push(remote(name.to_owned(), &value));
                    }
                }
            }
        }
        let get = |kind: &str, key: &str| -> Result<Option<String>, String> {
            let out = ask(&["config", kind, "--get", key])?;
            let value = String::from_utf8_lossy(&out.stdout);
            let value = value.trim_end_matches(['\r', '\n']).to_owned();
            Ok((out.status.success() && !value.is_empty()).then_some(value))
        };
        config.signs_commits = get("--type=bool", "commit.gpgSign")?.as_deref() == Some("true");
        config.template = get("--type=path", "commit.template")?.map(PathBuf::from);
        config.remotes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(config)
    }

    fn template(&self, workdir: &Path) -> Option<CommitTemplate> {
        // git reads a relative one from the top of the worktree.
        let at = workdir.join(self.template.as_ref()?);
        let whole = std::fs::read(&at)
            .inspect_err(|e| tracing::debug!(path = %at.display(), error = %e, "no template"))
            .ok()?;
        let whole = String::from_utf8_lossy(&whole).into_owned();
        Some(CommitTemplate {
            message: self.clean_up(&whole),
            whole,
        })
    }

    /// git takes each of these for the author and for the committer, and the first that is set.
    fn has_identity(&self) -> bool {
        let env = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        let set = |value: &Option<String>| value.as_ref().is_some_and(|value| !value.is_empty());
        let named = |who: &str| {
            let upper = who.to_uppercase();
            let other = |what: &str| {
                let key = format!("{who}.{what}");
                self.other_names.iter().any(|known| *known == key)
            };
            (env(&format!("GIT_{upper}_NAME")) || other("name") || set(&self.user_name))
                && (env(&format!("GIT_{upper}_EMAIL"))
                    || other("email")
                    || set(&self.user_email)
                    || env("EMAIL"))
        };
        named("author") && named("committer")
    }

    /// What starts a comment line.
    fn comment_prefix(&self) -> &str {
        self.comment_string
            .as_deref()
            .or(self.comment_char.as_deref())
            // `auto` picks another character only for a message that has lines starting with `#`,
            // and what git prepared it wrote with `#`.
            .filter(|prefix| !prefix.is_empty() && *prefix != "auto")
            .unwrap_or("#")
    }

    /// What `git commit` keeps of a message after its editor closes: by default no comment
    /// lines, the list of conflicts among them, no blank lines at either end or in a row, and
    /// no space at the end of a line.
    fn clean_up(&self, text: &str) -> String {
        let comment = self.comment_prefix();
        let mut strip_comments = false;
        let mut text = text;
        match self.cleanup.as_deref() {
            Some("verbatim") => return text.to_owned(),
            Some("whitespace") => {}
            Some("scissors") => {
                let scissors = format!("{comment} ------------------------ >8 ---");
                if let Some(at) = line_starting(text, &scissors) {
                    text = &text[..at];
                }
            }
            _ => strip_comments = true,
        }
        let mut lines: Vec<&str> = Vec::new();
        for line in text.lines() {
            if strip_comments && line.starts_with(comment) {
                continue;
            }
            let line = line.trim_end();
            if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
                lines.push(line);
            }
        }
        lines.join("\n").trim_end().to_owned()
    }
}

/// Where the first line of `text` that starts with `prefix` begins.
fn line_starting(text: &str, prefix: &str) -> Option<usize> {
    if text.starts_with(prefix) {
        return Some(0);
    }
    text.find(&format!("\n{prefix}")).map(|at| at + 1)
}

fn remote(name: String, url: &str) -> Remote {
    let shown = without_credentials(url);
    Remote {
        name,
        hides_sign_in: shown != url,
        url: shown,
    }
}
