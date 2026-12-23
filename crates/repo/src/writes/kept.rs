//! Copies of what was discarded, which git itself has no way back to.
//!
//! A copy is a commit no ref names, holding the files exactly as they were on disk, with no
//! line-ending or filter conversion. Nothing that walks refs shows it (the graph, `git log
//! --all`), and no push sends it, `--mirror` included, which matters because discarded files may
//! hold secrets. git keeps it as long as it keeps a dropped stash: until a `git gc` two weeks
//! later or more, by default. So nothing here ever needs clearing up. The Job's output names it,
//! and `git fsck --no-reflogs --lost-found` finds it if that is lost.
//!
//! Bringing a file back must not overwrite a later edit. A file whose changes were all discarded
//! is as the index has it until it is edited. One that lost a part still has the rest, so its
//! copy is two commits: the file as it was, and on top of that, as the discard left it.

use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cairn_write::{Git, Invocation, JobClass};

use super::Write;
use super::paths::{MOST_NAMED, in_the_way, lines, on_disk};
use crate::Oid;
use crate::status::c_quote;

/// More than this isn't kept: the copy is built in memory, and the user waits for it.
const MOST_IN_A_FILE: u64 = 32 << 20;
const MOST_IN_ALL: u64 = 128 << 20;
const MOST_FILES: usize = 10_000;

/// Starts the line of a Job's output that names the copy.
const KEPT: &str = "Kept a copy of what was discarded: ";

const EXECUTABLE: &str = "100755";
const SYMLINK: &str = "120000";

/// The copy that a Job with this `output` kept.
pub(crate) fn kept(output: &str) -> Option<Oid> {
    let id = output.lines().rev().find_map(|l| l.strip_prefix(KEPT))?;
    Some(Oid::from_hex(id.trim()))
}

/// Keeps a copy of these files as they are now, and says so in the Job's output. An error means
/// that nothing was kept, so nothing may be discarded.
pub(super) fn keep(write: &mut Write, files: &[&[u8]]) -> Result<(), String> {
    if let Some(id) = copy(write, files, None)? {
        offer(write, &id);
    }
    Ok(())
}

/// [`keep`] for files in conflict, each with the ids of its sides. One that is too large is as git
/// or a merge tool left it when it is no other than one of those, and nothing is lost with it.
pub(super) fn keep_conflicted(
    write: &mut Write,
    files: &[(&[u8], [Option<String>; 2])],
) -> Result<(), String> {
    let all: Vec<&[u8]> = files.iter().map(|(path, _)| *path).collect();
    let (small, large) = by_size(write.workdir, &all)?;
    let small: Vec<&[u8]> = small.iter().map(|found| found.path).collect();
    if !large.is_empty() {
        let mut stdin = Vec::new();
        for path in &large {
            c_quote(path, &mut stdin);
            stdin.push(b'\n');
        }
        let hash = Invocation::new(JobClass::Read, write.workdir)
            .args(["hash-object", "--stdin-paths"])
            .stdin(stdin)
            .through(write.gate);
        let out = Git::shared()
            .map_err(|e| e.to_string())?
            .run(&hash)
            .and_then(|out| out.success())
            .map_err(|e| e.to_string())?;
        let ids = String::from_utf8_lossy(&out.stdout);
        let mut ids = ids.lines();
        let mut edited = large;
        edited.retain(|path| {
            let id = ids.next();
            let sides = files.iter().find(|(file, _)| file == path);
            id.is_none() || sides.is_none_or(|(_, sides)| !sides.contains(&id.map(str::to_owned)))
        });
        if !edited.is_empty() {
            return Err(format!(
                "Nothing was changed, because these files are neither side's version, and too \
                 large to keep a copy of. Move them out of the way first:\n{}",
                lines(edited)
            ));
        }
    }
    keep(write, &small)
}

/// Runs `discard`, which discards a part of `file`, with a copy kept from before it.
pub(super) fn keep_around(
    write: &mut Write,
    file: &[u8],
    discard: impl FnOnce(&mut Write) -> Result<(), String>,
) -> Result<(), String> {
    let before = copy(write, &[file], None)?;
    discard(write)?;
    if let Some(before) = before {
        // Without what it left, the copy still comes back if nothing else is unstaged.
        let left = copy(write, &[file], Some(&before)).ok().flatten();
        offer(write, &left.unwrap_or(before));
    }
    Ok(())
}

fn offer(write: &mut Write, id: &str) {
    (write.output)(format!("{KEPT}{id}\n").as_bytes());
}

/// Starts the error of a Job that did nothing because no copy can be kept of the files it names.
const TOO_LARGE: &str = "Nothing was changed. No copy can be kept of files this large, so they \
                         would be gone for good:\n";

/// The files a [`TOO_LARGE`] error names, and how many more there are.
pub(crate) fn too_large(error: &str) -> Option<(Vec<String>, usize)> {
    let named = error.strip_prefix(TOO_LARGE)?.lines();
    let mut files: Vec<String> = named
        .filter_map(|line| Some(line.strip_prefix("  ")?.to_owned()))
        .collect();
    let more = |line: &String| {
        line.strip_prefix("and ")?
            .strip_suffix(" more")?
            .parse()
            .ok()
    };
    let more = files.get(MOST_NAMED).and_then(more).unwrap_or(0);
    files.truncate(MOST_NAMED);
    Some((files, more))
}

/// Commits these files as they are now, on top of `parent`, and returns the commit. Files that
/// are gone are left out. One that is too large is an error, unless the user agreed to lose those,
/// and then the output names it.
fn copy(
    write: &mut Write,
    files: &[&[u8]],
    parent: Option<&str>,
) -> Result<Option<String>, String> {
    let (small, large) = by_size(write.workdir, files)?;
    if !large.is_empty() {
        let named = lines(large);
        if !write.without_copy {
            return Err(format!("{TOO_LARGE}{named}"));
        }
        let gone = format!("Too large to keep a copy of, and gone for good:\n{named}");
        (write.output)(gone.as_bytes());
    }
    if small.is_empty() && parent.is_none() {
        return Ok(None);
    }
    let mut stream = Vec::new();
    for Found { path, at, meta } in small {
        let failed = |e| unreadable(path, &e);
        let (mode, content) = if meta.is_symlink() {
            let target = std::fs::read_link(&at).map_err(failed)?;
            (SYMLINK, target.into_os_string().into_encoded_bytes())
        } else {
            let mode = if is_executable(&meta) {
                EXECUTABLE
            } else {
                "100644"
            };
            (mode, std::fs::read(&at).map_err(failed)?)
        };
        stream.extend_from_slice(format!("M {mode} inline ").as_bytes());
        c_quote(path, &mut stream);
        stream.extend_from_slice(format!("\ndata {}\n", content.len()).as_bytes());
        stream.extend_from_slice(&content);
        stream.push(b'\n');
    }
    commit(write, &stream, parent)
        .map(Some)
        .map_err(|e| format!("Nothing was changed, because a copy couldn't be kept: {e}"))
}

struct Found<'p> {
    path: &'p [u8],
    at: PathBuf,
    meta: Metadata,
}

/// Those of `files` that hold something to keep, and those that are too large for that.
fn by_size<'p>(
    workdir: &Path,
    files: &[&'p [u8]],
) -> Result<(Vec<Found<'p>>, Vec<&'p [u8]>), String> {
    let (mut small, mut large) = (Vec::new(), Vec::new());
    let mut total = 0;
    for &path in files {
        let Some(at) = on_disk(workdir, path) else {
            continue;
        };
        let meta = match at.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(e) => return Err(unreadable(path, &e)),
        };
        // A pipe or a socket in the file's place holds nothing, and reading one waits for good.
        if !meta.is_file() && !meta.is_symlink() {
            continue;
        }
        let too_many = small.len() == MOST_FILES || total + meta.len() > MOST_IN_ALL;
        if meta.len() > MOST_IN_A_FILE || too_many {
            large.push(path);
            continue;
        }
        total += meta.len();
        small.push(Found { path, at, meta });
    }
    Ok((small, large))
}

fn unreadable(path: &[u8], e: &std::io::Error) -> String {
    format!(
        "Nothing was changed, because {} can't be read to keep a copy: {e}",
        String::from_utf8_lossy(path)
    )
}

/// Makes a commit of the files in `stream`, in the terms of `git fast-import`, which needs a
/// branch to put it on. The reset takes the commit off it again, so the branch is never written.
fn commit(write: &mut Write, stream: &[u8], parent: Option<&str>) -> Result<String, String> {
    const BRANCH: &str = "refs/cairn/discarded";
    const MESSAGE: &str = "Discarded in Cairn\n";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let input = [
        format!(
            "commit {BRANCH}\nmark :1\ncommitter Cairn <cairn@localhost> {now} +0000\n\
             data {}\n{MESSAGE}",
            MESSAGE.len()
        )
        .as_bytes(),
        parent
            .map(|parent| format!("from {parent}\ndeleteall\n"))
            .unwrap_or_default()
            .as_bytes(),
        stream,
        format!("get-mark :1\nreset {BRANCH}\n\ndone\n").as_bytes(),
    ]
    .concat();
    let out = write.git_with_stdin(["fast-import", "--quiet", "--done"], input)?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    match id.is_empty() {
        true => Err("git named no commit".to_owned()),
        false => Ok(id),
    }
}

/// Writes the files of the copy `id` back as they were. A file that has changed since, or that
/// something is in the way of, stops all of it before anything is written.
pub(super) fn restore(write: &mut Write, id: &Oid) -> Result<(), String> {
    let before = write.ask(["rev-parse", "--verify", "--quiet", &format!("{id}^")])?;
    let (mut files, left) = if before.status.success() {
        let before = String::from_utf8_lossy(&before.stdout).trim().to_owned();
        (read(write, &before)?, read(write, id.as_str())?)
    } else {
        (read(write, id.as_str())?, Vec::new())
    };
    let mut in_place = Vec::new();
    let mut changed = Vec::new();
    files.retain(|file| {
        let Some(at) = on_disk(write.workdir, &file.path) else {
            changed.push(file.path.clone());
            return false;
        };
        if in_the_way(write.workdir, &file.path).is_some() {
            changed.push(file.path.clone());
            return false;
        }
        match at.symlink_metadata() {
            Err(_) => true,
            Ok(meta) if file.is_at(&at, &meta) => false,
            Ok(meta)
                if left
                    .iter()
                    .any(|left| left.path == file.path && left.is_at(&at, &meta)) =>
            {
                true
            }
            Ok(_) => {
                in_place.push(file.path.clone());
                true
            }
        }
    });
    if !in_place.is_empty() {
        let paths: Vec<&[u8]> = in_place.iter().map(Vec::as_slice).collect();
        let status = write.list(
            &[
                "status",
                "--porcelain",
                "-z",
                "--no-renames",
                "--untracked-files=all",
                "--ignored=matching",
            ],
            &paths,
        )?;
        // `XY <path>`, where Y is a space if the file is as the index has it.
        let differ: Vec<&[u8]> = status
            .iter()
            .filter(|record| record.get(1) != Some(&b' '))
            .filter_map(|record| record.get(3..))
            .collect();
        changed.extend(in_place.into_iter().filter(|path| {
            differ
                .iter()
                .any(|d| d == path || d.ends_with(b"/") && path.starts_with(d))
        }));
    }
    if !changed.is_empty() {
        changed.sort();
        return Err(format!(
            "Nothing was brought back, because these files have changed since:\n{}",
            lines(changed.iter().map(Vec::as_slice))
        ));
    }
    for file in files {
        file.write(write.workdir)
            .map_err(|e| format!("{}: {e}", String::from_utf8_lossy(&file.path)))?;
    }
    Ok(())
}

/// Writes the files of the copy `id` whatever is in their places, and names them. The caller has
/// made sure that nothing there would be lost.
pub(super) fn put_back(write: &Write, id: &Oid) -> Result<Vec<Vec<u8>>, String> {
    let files = read(write, id.as_str())?;
    for file in &files {
        file.write(write.workdir)
            .map_err(|e| format!("{}: {e}", String::from_utf8_lossy(&file.path)))?;
    }
    Ok(files.into_iter().map(|file| file.path).collect())
}

struct File {
    path: Vec<u8>,
    mode: String,
    content: Vec<u8>,
}

impl File {
    /// Whether what is at `at` is this file already.
    fn is_at(&self, at: &Path, meta: &std::fs::Metadata) -> bool {
        if meta.is_symlink() || self.mode == SYMLINK {
            return meta.is_symlink()
                && self.mode == SYMLINK
                && std::fs::read_link(at)
                    .is_ok_and(|to| to.as_os_str().as_encoded_bytes() == self.content);
        }
        meta.is_file()
            && is_executable(meta) == (cfg!(unix) && self.mode == EXECUTABLE)
            && meta.len() == self.content.len() as u64
            && std::fs::read(at).is_ok_and(|content| content == self.content)
    }

    fn write(&self, workdir: &Path) -> std::io::Result<()> {
        let at = on_disk(workdir, &self.path).ok_or(ErrorKind::InvalidFilename)?;
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Never through a symlink, to wherever it leads.
        let is_symlink = at.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        if is_symlink || self.mode == SYMLINK {
            match std::fs::remove_file(&at) {
                Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        if self.mode == SYMLINK {
            let to = crate::status::os(self.content.clone()).ok_or(ErrorKind::InvalidFilename)?;
            #[cfg(unix)]
            return std::os::unix::fs::symlink(to, &at);
            #[cfg(windows)]
            return std::os::windows::fs::symlink_file(to, &at);
        }
        std::fs::write(&at, &self.content)?;
        set_executable(&at, self.mode == EXECUTABLE)
    }
}

/// The files of the copy `id`.
fn read(write: &Write, id: &str) -> Result<Vec<File>, String> {
    let out = write
        .ask(["ls-tree", "-r", "-z", id])?
        .success()
        .map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut ids = Vec::new();
    for record in out.records() {
        // `<mode> <type> <id>\t<path>`
        let malformed = || format!("unexpected git ls-tree output: {record:?}");
        let tab = record.iter().position(|&b| b == b'\t');
        let (fields, path) = record.split_at(tab.ok_or_else(malformed)?);
        let fields = String::from_utf8_lossy(fields);
        let [mode, "blob", blob] = fields.split(' ').collect::<Vec<_>>()[..] else {
            return Err(malformed());
        };
        ids.extend_from_slice(blob.as_bytes());
        ids.push(b'\n');
        files.push(File {
            path: path[1..].to_vec(),
            mode: mode.to_owned(),
            content: Vec::new(),
        });
    }
    let out = Git::shared()
        .map_err(|e| e.to_string())?
        .run(
            &Invocation::new(JobClass::Read, write.workdir)
                .args(["cat-file", "--batch"])
                .stdin(ids)
                .through(write.gate),
        )
        .and_then(|out| out.success())
        .map_err(|e| e.to_string())?;
    let mut rest = out.stdout.as_slice();
    for file in &mut files {
        // `<id> blob <size>\n<content>\n`
        let cut = || {
            let end = rest.iter().position(|&b| b == b'\n')?;
            let header = std::str::from_utf8(&rest[..end]).ok()?;
            let size: usize = header.rsplit(' ').next()?.parse().ok()?;
            let content = rest.get(end + 1..end + 1 + size)?;
            Some((content, rest.get(end + 2 + size..)?))
        };
        let (content, after) = cut().ok_or("git no longer has all of that copy")?;
        file.content = content.to_vec();
        rest = after;
    }
    Ok(files)
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    meta.permissions().mode() & 0o100 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn set_executable(at: &Path, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let old = at.metadata()?.permissions().mode();
    // Whoever can read it can run it, as git writes files.
    let new = match executable {
        true => old | (old & 0o444) >> 2,
        false => old & !0o111,
    };
    if new != old {
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(new))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_: &Path, _: bool) -> std::io::Result<()> {
    Ok(())
}
