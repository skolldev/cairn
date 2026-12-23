//! One file in conflict: what each side has, what git made of it, and what the sides are called.
//!
//! Everything is as a checkout writes it, line endings and filters included, because the user
//! resolves the file on disk: what they see is what is there, and what they save is what git's
//! own `git add` then reads.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cairn_diff::merge::{Lines, MARKER_SIZE, Marker, Merge, marker, marker_label};
use cairn_write::{Git, Invocation, JobClass, Output};

use crate::diff::os_path;
use crate::scheduler::JobContext;
use crate::state::Reading;
use crate::{Head, InProgress, Oid, Refs, RepoPath, Side, fallback};

/// A file bigger than this is taken whole from one side.
const MAX_CONTENT: u64 = 16 * 1024 * 1024;

const SYMLINK: &str = "120000";
const SUBMODULE: &str = "160000";

/// The answer to [`Intent::ShowConflict`](crate::Intent::ShowConflict).
#[derive(Clone, Debug)]
pub struct ConflictAnswer {
    pub path: RepoPath,
    /// `None` once the file is no longer in conflict.
    pub conflict: Option<Arc<Conflict>>,
}

/// A file in conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub path: RepoPath,
    pub ours: SideName,
    pub theirs: SideName,
    pub kind: ConflictKind,
    /// Whether the merged file can be run. `None` when each side says something else, or when it
    /// is no regular file.
    pub executable: Option<bool>,
    /// What a resolution is based on, for the write to check.
    pub seen: ConflictSeen,
}

/// What the index and the working tree had when a conflict was read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictSeen {
    pub base: Option<Stage>,
    pub ours: Option<Stage>,
    pub theirs: Option<Stage>,
    /// The file on disk. `None` when there is none, and for a [`ConflictKind`] other than
    /// [`Text`](ConflictKind::Text).
    pub worktree: Option<Arc<[u8]>>,
}

/// One version of a conflicted file in the index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    /// As git prints it, such as `100644`.
    pub mode: String,
    pub id: Oid,
}

/// What a side of a conflict is to the user. git's "ours" and "theirs" say little, and in a
/// rebase the opposite of what one expects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideName {
    pub role: SideRole,
    /// The branch or tag it is known by.
    pub branch: Option<String>,
    /// Its commit, and that commit's subject. For [`SideRole::BeforeReverted`] the commit that
    /// is being reverted.
    pub commit: Option<(Oid, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideRole {
    /// Where HEAD is.
    Here,
    /// What is being merged into it.
    Merged,
    /// What a rebase goes onto, with the commits it has moved there so far.
    Onto,
    /// The commit a rebase is moving.
    Moved,
    Picked,
    /// The state before the commit that is being reverted.
    BeforeReverted,
    Stashed,
    /// A mailed patch.
    Patch,
    /// Anything else.
    Incoming,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both sides have text to resolve line by line.
    Text {
        merge: Arc<Merge>,
        /// The file as git merges it, to start over from. `None` when git couldn't.
        fresh: Option<Arc<[u8]>>,
    },
    /// Both sides have the file, and it can only be taken whole. Sizes in bytes.
    Whole {
        why: Whole,
        ours: Option<u64>,
        theirs: Option<u64>,
    },
    /// Where each side's symbolic link leads.
    Symlink { ours: String, theirs: String },
    /// The commit each side has the submodule at, with its subject where it is known.
    Submodule {
        ours: Option<(Oid, Option<String>)>,
        theirs: Option<(Oid, Option<String>)>,
    },
    /// One side deleted the file, and the other changed it.
    Deleted {
        by: Side,
        /// The file before, and as the side that kept it has it. `None` when it isn't text.
        change: Option<(Lines, Lines)>,
        /// The file on disk is something else by now.
        edited: bool,
    },
    /// Each side gave the file another name. The three paths are in conflict together.
    Renamed {
        from: RepoPath,
        ours: RepoPath,
        theirs: RepoPath,
    },
    /// Only this side has a file here, as when the other put a directory in its place.
    OnlyOn(Side),
    /// Neither side has a file here any more.
    Gone,
}

/// Why a file can't be merged line by line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whole {
    Binary,
    TooLarge,
    /// Its content is kept in Git LFS.
    Lfs,
    /// One side has a file and the other a link, a submodule or the like.
    Types,
}

/// One entry of the index in conflict, with its stage: 1 for the base, 2 for ours, 3 for theirs.
#[derive(Debug)]
pub(crate) struct Unmerged {
    pub(crate) path: Vec<u8>,
    pub(crate) number: u8,
    pub(crate) stage: Stage,
}

/// Parses `git ls-files --unmerged -z`.
pub(crate) fn unmerged(out: &Output) -> Result<Vec<Unmerged>, String> {
    let entry = |record: &[u8]| {
        let tab = record.iter().position(|&b| b == b'\t')?;
        let fields = String::from_utf8_lossy(&record[..tab]);
        let [mode, id, number] = fields.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        Some(Unmerged {
            path: record[tab + 1..].to_vec(),
            number: number.parse().ok()?,
            stage: Stage {
                mode: mode.to_owned(),
                id: Oid::from_hex(id),
            },
        })
    };
    out.records()
        .map(|record| {
            entry(record).ok_or_else(|| "git ls-files wrote an invalid record".to_owned())
        })
        .collect()
}

pub(crate) const LIST_UNMERGED: [&str; 3] = ["ls-files", "--unmerged", "-z"];

/// The stages of `path` among all that are unmerged.
pub(crate) fn stages(entries: &[Unmerged], path: &RepoPath) -> ConflictSeen {
    let stage = |number: u8| {
        let mut own = entries.iter().filter(|e| e.path == path.as_bytes());
        own.find(|e| e.number == number).map(|e| e.stage.clone())
    };
    ConflictSeen {
        base: stage(1),
        ours: stage(2),
        theirs: stage(3),
        worktree: None,
    }
}

impl ConflictSeen {
    pub(crate) fn is_conflict(&self) -> bool {
        self.base.is_some() || self.ours.is_some() || self.theirs.is_some()
    }

    pub(crate) fn has_same_stages(&self, other: &Self) -> bool {
        (&self.base, &self.ours, &self.theirs) == (&other.base, &other.ours, &other.theirs)
    }

    /// The mode git merges the file to: what one side changed it to, or what both have.
    pub(crate) fn executable(&self) -> Option<bool> {
        let (ours, theirs) = (self.ours.as_ref()?, self.theirs.as_ref()?);
        let base = self.base.as_ref().map(|stage| &stage.mode);
        let mode = if ours.mode == theirs.mode || base == Some(&theirs.mode) {
            &ours.mode
        } else if base == Some(&ours.mode) {
            &theirs.mode
        } else {
            return None;
        };
        match mode.as_str() {
            "100755" => Some(true),
            "100644" => Some(false),
            _ => None,
        }
    }
}

/// Reads the conflict at `path`, giving `publish` everything but what takes another git first.
pub(crate) fn read(
    workdir: &Path,
    job: &JobContext,
    path: &RepoPath,
    publish: &mut dyn FnMut(ConflictAnswer),
) -> Result<ConflictAnswer, String> {
    let answer = |conflict: Option<Conflict>| ConflictAnswer {
        path: path.clone(),
        conflict: conflict.map(Arc::new),
    };
    let read = Read { workdir, job, path };
    let entries = unmerged(&fallback::run(workdir, job.cli_stop(), &LIST_UNMERGED)?)?;
    let seen = stages(&entries, path);
    if !seen.is_conflict() {
        return Ok(answer(None));
    }
    let worktree = read.worktree()?;
    let (names, kind) = std::thread::scope(|scope| {
        let names = scope.spawn(|| Names::read(workdir, job, worktree.as_deref()));
        let kind = read.kind(&entries, &seen, worktree.clone());
        (names.join().expect("reading names doesn't panic"), kind)
    });
    let Names { ours, theirs } = names;
    let mut conflict = Conflict {
        path: path.clone(),
        kind: kind?,
        executable: seen.executable(),
        seen,
        ours,
        theirs,
    };
    let ConflictKind::Text { merge, .. } = &conflict.kind else {
        return Ok(answer(Some(conflict)));
    };
    conflict.seen.worktree = worktree;
    let had_file = conflict.seen.worktree.is_some();
    if had_file {
        publish(answer(Some(conflict.clone())));
    }
    let merged = read.merge_file(merge, &conflict.theirs);
    let merged = merged.inspect_err(|error| tracing::warn!(%error, "git merge-file failed"));
    let merge = match &merged {
        // The user has deleted the file, so what they resolve is git's.
        Ok(fresh) if !had_file => Arc::new(Merge::new(
            merge.base.clone(),
            merge.ours.clone(),
            merge.theirs.clone(),
            Lines::new(fresh.clone()),
            merge.marker_size(),
        )),
        _ => merge.clone(),
    };
    conflict.kind = ConflictKind::Text {
        merge,
        fresh: merged.ok(),
    };
    Ok(answer(Some(conflict)))
}

struct Read<'a> {
    workdir: &'a Path,
    job: &'a JobContext,
    path: &'a RepoPath,
}

impl Read<'_> {
    fn git<I>(&self, args: I) -> Result<Output, String>
    where
        I: IntoIterator,
        I::Item: Into<std::ffi::OsString>,
    {
        let invocation = Invocation::new(JobClass::Read, self.workdir)
            .args(args)
            .stop_on(self.job.cli_stop());
        Git::shared()
            .map_err(|e| e.to_string())?
            .run(&invocation)
            .map_err(|e| e.to_string())
    }

    /// The regular file on disk, if there is one of a size to show.
    fn worktree(&self) -> Result<Option<Arc<[u8]>>, String> {
        let file = self.workdir.join(os_path(self.path));
        match std::fs::symlink_metadata(&file) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_CONTENT => std::fs::read(&file)
                .map(|content| Some(content.into()))
                .map_err(|e| format!("couldn't read {}: {e}", self.path)),
            _ => Ok(None),
        }
    }

    fn kind(
        &self,
        entries: &[Unmerged],
        seen: &ConflictSeen,
        worktree: Option<Arc<[u8]>>,
    ) -> Result<ConflictKind, String> {
        if let Some(renamed) = renamed(entries, self.path) {
            return Ok(renamed);
        }
        let present = [&seen.base, &seen.ours, &seen.theirs].into_iter().flatten();
        let modes: Vec<&str> = present.map(|stage| stage.mode.as_str()).collect();
        if modes.contains(&SUBMODULE) {
            let commit = |stage: &Option<Stage>| {
                let stage = stage.as_ref().filter(|stage| stage.mode == SUBMODULE)?;
                Some((stage.id.clone(), self.subject_in_submodule(&stage.id)))
            };
            return Ok(ConflictKind::Submodule {
                ours: commit(&seen.ours),
                theirs: commit(&seen.theirs),
            });
        }
        let (ours, theirs) = match (&seen.ours, &seen.theirs) {
            (Some(ours), Some(theirs)) => (ours, theirs),
            (None, None) => return Ok(ConflictKind::Gone),
            (kept, theirs) => {
                let side = if theirs.is_none() {
                    Side::Ours
                } else {
                    Side::Theirs
                };
                let Some(base) = &seen.base else {
                    return Ok(ConflictKind::OnlyOn(side));
                };
                let kept = kept.as_ref().or(theirs.as_ref()).expect("one is there");
                return self.deleted(base, kept, side, worktree);
            }
        };
        if ours.mode == SYMLINK && theirs.mode == SYMLINK {
            let target = |stage: &Stage| -> Result<String, String> {
                let out = self.git(["cat-file", "blob", stage.id.as_str()])?;
                let out = out.success().map_err(|e| e.to_string())?;
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            };
            return Ok(ConflictKind::Symlink {
                ours: target(ours)?,
                theirs: target(theirs)?,
            });
        }
        let (attributes, sizes) = std::thread::scope(|scope| {
            let sizes = scope.spawn(|| self.sizes([Some(ours), Some(theirs), seen.base.as_ref()]));
            let attributes = self.attributes();
            (
                attributes,
                sizes.join().expect("reading sizes doesn't panic"),
            )
        });
        let (attributes, sizes) = (attributes?, sizes?);
        let whole = |why, sizes: [Option<u64>; 2]| {
            let [ours, theirs] = sizes;
            Ok(ConflictKind::Whole { why, ours, theirs })
        };
        if ours.mode == SYMLINK || theirs.mode == SYMLINK {
            return whole(Whole::Types, [None, None]);
        }
        if attributes.lfs {
            // Smudging would fetch both, and a pointer isn't what the user made.
            let size = |stage: &Stage| {
                let out = self.git(["cat-file", "blob", stage.id.as_str()]).ok()?;
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .find_map(|line| line.strip_prefix("size ")?.parse().ok())
            };
            return whole(Whole::Lfs, [size(ours), size(theirs)]);
        }
        let own = [sizes[0], sizes[1]];
        if sizes.iter().flatten().any(|size| *size > MAX_CONTENT) {
            return whole(Whole::TooLarge, own);
        }
        let [base, ours, theirs] = self.contents([seen.base.as_ref(), Some(ours), Some(theirs)])?;
        let file = worktree.unwrap_or_else(|| ours.clone());
        if [&base, &ours, &theirs, &file].into_iter().any(is_binary) {
            return whole(Whole::Binary, own);
        }
        let merge = Merge::new(
            Lines::new(base),
            Lines::new(ours),
            Lines::new(theirs),
            Lines::new(file),
            attributes.marker_size,
        );
        Ok(ConflictKind::Text {
            merge: Arc::new(merge),
            fresh: None,
        })
    }

    fn deleted(
        &self,
        base: &Stage,
        kept: &Stage,
        side: Side,
        worktree: Option<Arc<[u8]>>,
    ) -> Result<ConflictKind, String> {
        let regular = |stage: &Stage| stage.mode.starts_with("100");
        let mut change = None;
        let mut edited = false;
        if regular(base) && regular(kept) && !self.attributes()?.lfs {
            let [before, after] = self.contents([Some(base), Some(kept)])?;
            edited = worktree.is_some_and(|content| content != after);
            let shown = |content| !is_binary(content) && content.len() as u64 <= MAX_CONTENT;
            if shown(&before) && shown(&after) {
                change = Some((Lines::new(before), Lines::new(after)));
            }
        }
        Ok(ConflictKind::Deleted {
            by: match side {
                Side::Ours => Side::Theirs,
                Side::Theirs => Side::Ours,
            },
            change,
            edited,
        })
    }

    /// These versions as a checkout writes them, each through a git of its own, all at once.
    fn contents<const N: usize>(
        &self,
        stages: [Option<&Stage>; N],
    ) -> Result<[Arc<[u8]>; N], String> {
        let path = {
            let mut argument = std::ffi::OsString::from("--path=");
            argument.push(os_path(self.path));
            argument
        };
        let one = |stage: Option<&Stage>| -> Result<Arc<[u8]>, String> {
            let Some(stage) = stage else {
                return Ok(Arc::default());
            };
            let args = [
                "cat-file".into(),
                "--filters".into(),
                path.clone(),
                stage.id.as_str().into(),
            ];
            let out = self.git::<[std::ffi::OsString; 4]>(args)?;
            let out = out.success().map_err(|e| e.to_string())?;
            Ok(out.stdout.into())
        };
        let mut read = std::thread::scope(|scope| {
            let running = stages.map(|stage| scope.spawn(move || one(stage)));
            running.map(|read| read.join().expect("reading a version doesn't panic"))
        });
        let mut contents = std::array::from_fn(|_| Arc::default());
        for (content, read) in contents.iter_mut().zip(&mut read) {
            *content = std::mem::replace(read, Ok(Arc::default()))?;
        }
        Ok(contents)
    }

    /// How long these versions are in the object database.
    fn sizes(&self, stages: [Option<&Stage>; 3]) -> Result<[Option<u64>; 3], String> {
        let mut ids = String::new();
        for stage in stages.into_iter().flatten() {
            ids += stage.id.as_str();
            ids.push('\n');
        }
        let invocation = Invocation::new(JobClass::Read, self.workdir)
            .args(["cat-file", "--batch-check=%(objectsize)"])
            .stdin(ids)
            .stop_on(self.job.cli_stop());
        let out = Git::shared()
            .map_err(|e| e.to_string())?
            .run(&invocation)
            .and_then(|out| out.success())
            .map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut sizes = text.lines().map(|line| line.trim().parse().ok());
        Ok(stages.map(|stage| stage.and_then(|_| sizes.next().flatten())))
    }

    fn attributes(&self) -> Result<Attributes, String> {
        let mut args: Vec<std::ffi::OsString> =
            ["check-attr", "-z", "conflict-marker-size", "filter", "--"]
                .map(Into::into)
                .into();
        args.push(os_path(self.path));
        let out = self.git(args)?.success().map_err(|e| e.to_string())?;
        // `<path> NUL <attribute> NUL <value> NUL`
        let records: Vec<_> = out.records().collect();
        let value = |name: &[u8]| {
            let found = records
                .chunks(3)
                .find(|record| record.get(1) == Some(&name));
            found.and_then(|record| record.get(2).copied())
        };
        let size = value(b"conflict-marker-size")
            .and_then(|value| std::str::from_utf8(value).ok()?.parse().ok())
            .filter(|size| *size > 0);
        Ok(Attributes {
            marker_size: size.unwrap_or(MARKER_SIZE),
            lfs: value(b"filter") == Some(b"lfs"),
        })
    }

    fn subject_in_submodule(&self, id: &Oid) -> Option<String> {
        let repo = cairn_read::Repo::open(&self.workdir.join(os_path(self.path))).ok()?;
        subject(&repo, id, self.job)
    }

    /// `git merge-file` of the three versions, in the style the user's config names, and with the
    /// labels git used if they are still there.
    fn merge_file(&self, merge: &Merge, theirs: &SideName) -> Result<Arc<[u8]>, String> {
        let dir = Scratch::new().map_err(|e| format!("couldn't make a directory: {e}"))?;
        let mut args: Vec<std::ffi::OsString> = ["merge-file", "-p", "-q"].map(Into::into).into();
        args.push(format!("--marker-size={}", merge.marker_size()).into());
        let version = Git::shared().map_err(|e| e.to_string())?.version();
        if (version.major, version.minor) >= (2, 44) {
            // As `git merge` compares, so that the conflicts are the same ones.
            args.push("--diff-algorithm=histogram".into());
        }
        let label = |wanted| label(merge.file.content(), wanted, merge.marker_size());
        for label in [
            label(Marker::Start).unwrap_or_else(|| "HEAD".to_owned()),
            label(Marker::Base).unwrap_or_else(|| "base".to_owned()),
            label(Marker::End).unwrap_or_else(|| theirs.label()),
        ] {
            args.extend(["-L".into(), label.into()]);
        }
        let versions = [
            ("ours", &merge.ours),
            ("base", &merge.base),
            ("theirs", &merge.theirs),
        ];
        for (name, lines) in versions {
            let file = dir.0.join(name);
            std::fs::write(&file, lines.content())
                .map_err(|e| format!("couldn't write {}: {e}", file.display()))?;
            args.push(file.into());
        }
        let out = self.git(args)?;
        // Its status is how many conflicts there are, up to 127, and more is an error.
        match out.status.code() {
            Some(0..=127) => Ok(out.stdout.into()),
            _ => Err(out.stderr_text().into_owned()),
        }
    }
}

struct Attributes {
    marker_size: usize,
    lfs: bool,
}

/// A directory of its own, gone with this value.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("cairn-conflict-{}-{next}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// As git decides it, by a NUL in the first 8000 bytes.
fn is_binary(content: &Arc<[u8]>) -> bool {
    content[..content.len().min(8000)].contains(&0)
}

/// A file both sides renamed is three paths in conflict: its old name, with the base alone, and
/// each new one. git merges the content first and gives both new names the same.
fn renamed(entries: &[Unmerged], path: &RepoPath) -> Option<ConflictKind> {
    let alone = |number: u8| {
        entries.iter().filter(move |entry| {
            entry.number == number
                && entries
                    .iter()
                    .filter(|other| other.path == entry.path)
                    .count()
                    == 1
        })
    };
    let own = entries.iter().find(|entry| entry.path == path.as_bytes())?;
    let pairs: Vec<(&Unmerged, &Unmerged)> = alone(2)
        .flat_map(|ours| {
            let same = move |theirs: &&Unmerged| theirs.stage == ours.stage;
            alone(3).filter(same).map(move |theirs| (ours, theirs))
        })
        .collect();
    let old: Vec<&Unmerged> = alone(1).collect();
    let name = |entry: &Unmerged| RepoPath::new(entry.path.clone());
    // Which old name goes with which pair shows only by its place, where there are several.
    if pairs.len() != old.len() {
        return None;
    }
    pairs
        .into_iter()
        .zip(old)
        .find(|((ours, theirs), old)| {
            [ours, theirs, old]
                .iter()
                .any(|entry| entry.path == own.path)
        })
        .map(|((ours, theirs), old)| ConflictKind::Renamed {
            from: name(old),
            ours: name(ours),
            theirs: name(theirs),
        })
}

impl SideName {
    /// The shortest name that says which side it is, as git writes one behind its markers.
    pub fn label(&self) -> String {
        let commit = |(id, subject): &(Oid, String)| format!("{} ({subject})", id.short(7));
        let named = match self.role {
            SideRole::Moved | SideRole::Picked => self.commit.as_ref().map(commit),
            SideRole::BeforeReverted => self
                .commit
                .as_ref()
                .map(|named| format!("before {}", commit(named))),
            SideRole::Stashed => Some("Stashed changes".to_owned()),
            _ => None,
        };
        named
            .or_else(|| self.branch.clone())
            .or_else(|| self.commit.as_ref().map(commit))
            .unwrap_or_else(|| "incoming".to_owned())
    }
}

struct Names {
    ours: SideName,
    theirs: SideName,
}

impl Names {
    /// What the two sides are called. Whatever can't be read is left out: a name is never a
    /// reason not to show the conflict.
    fn read(workdir: &Path, job: &JobContext, worktree: Option<&[u8]>) -> Self {
        let repo = cairn_read::Repo::open(workdir).ok();
        let refs = repo.as_ref().and_then(|repo| repo.refs().ok());
        let ask = |args: &[&str]| fallback::run_raw(workdir, job.cli_stop(), args);
        let state = Reading::take(workdir, &ask).ok();
        let commit = |id: Oid| {
            let subject = repo.as_ref().and_then(|repo| subject(repo, &id, job));
            (id, subject.unwrap_or_default())
        };
        let file = |name: &str| {
            let text = std::fs::read_to_string(state.as_ref()?.git_dir.join(name)).ok()?;
            let line = text.lines().next()?.trim().to_owned();
            (!line.is_empty()).then_some(line)
        };
        let (mut branch, mut head) = (None, None);
        match refs.as_ref().map(|refs| &refs.head) {
            Some(Head::Branch { name, target }) => {
                branch = Some(name.short().to_owned());
                head = target.clone();
            }
            Some(Head::Detached { target }) => head = Some(target.clone()),
            None => {}
        }
        let here = SideName {
            role: SideRole::Here,
            branch: branch.or_else(|| Some("HEAD".to_owned())),
            commit: head.map(commit),
        };
        let theirs = |role, branch, id: Option<Oid>| SideName {
            role,
            branch,
            commit: id.map(commit),
        };
        let at = |id: &Oid, but: Option<&str>| refs.as_ref().and_then(|refs| named(refs, id, but));
        let label = worktree.and_then(|content| label(content, Marker::End, MARKER_SIZE));
        match state.as_ref().and_then(|s| s.state.in_progress.clone()) {
            Some(InProgress::Merge) => {
                let id = file("MERGE_HEAD").map(Oid::from_hex);
                // `Merge branch 'topic' into main`
                let said = file("MERGE_MSG").and_then(|line| {
                    let name = line.split('\'').nth(1)?;
                    let is_commit = line.starts_with("Merge commit ");
                    (!is_commit && !name.is_empty()).then(|| name.to_owned())
                });
                let name = said.or_else(|| at(id.as_ref()?, None));
                Self {
                    ours: here,
                    theirs: theirs(SideRole::Merged, name, id),
                }
            }
            Some(InProgress::Rebase { branch, onto, .. }) => Self {
                ours: SideName {
                    role: SideRole::Onto,
                    branch: onto.and_then(|onto| at(&onto, branch.as_deref())),
                    commit: here.commit,
                },
                theirs: theirs(
                    SideRole::Moved,
                    branch,
                    file("REBASE_HEAD").map(Oid::from_hex),
                ),
            },
            Some(InProgress::CherryPick { commit }) => Self {
                ours: here,
                theirs: theirs(SideRole::Picked, None, Some(commit)),
            },
            Some(InProgress::Revert { commit }) => Self {
                ours: here,
                theirs: theirs(SideRole::BeforeReverted, None, Some(commit)),
            },
            Some(InProgress::ApplyMailbox) => Self {
                ours: here,
                theirs: theirs(SideRole::Patch, label, None),
            },
            Some(InProgress::Bisect) | None => {
                let role = match label.as_deref() {
                    Some("Stashed changes") => SideRole::Stashed,
                    // What `merge --squash` leaves.
                    _ if file("SQUASH_MSG").is_some() => SideRole::Merged,
                    _ => SideRole::Incoming,
                };
                let name = label.filter(|_| role != SideRole::Stashed);
                Self {
                    ours: here,
                    theirs: theirs(role, name, None),
                }
            }
        }
    }
}

fn subject(repo: &cairn_read::Repo, id: &Oid, job: &JobContext) -> Option<String> {
    let found = repo.commits(std::slice::from_ref(id), job.gix_interrupt());
    found.ok()?.pop().flatten().map(|commit| commit.subject)
}

/// The branch or tag that points at this commit, but not `but`, the branch being rebased.
fn named(refs: &Refs, id: &Oid, but: Option<&str>) -> Option<String> {
    [&refs.local, &refs.remote, &refs.tags]
        .into_iter()
        .flatten()
        .filter(|entry| entry.symref.is_none() && Some(entry.name.short()) != but)
        .find(|entry| entry.peeled.as_ref().unwrap_or(&entry.target) == id)
        .map(|entry| entry.name.short().to_owned())
}

/// What git wrote behind the first marker of this kind.
fn label(content: &[u8], wanted: Marker, size: usize) -> Option<String> {
    content
        .split_inclusive(|&b| b == b'\n')
        .find(|line| marker(line, size) == Some(wanted))
        .and_then(|line| marker_label(line, size))
        .map(|label| String::from_utf8_lossy(label).into_owned())
}
