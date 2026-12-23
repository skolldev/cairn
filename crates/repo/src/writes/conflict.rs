//! Resolving a conflicted file with text the user put together, and going back on it.

use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::Write;
use super::integrate::mark_resolved;
use super::paths::{in_the_way, on_disk};
use crate::conflict::{LIST_UNMERGED, Stage, stages, unmerged};
use crate::{Oid, ReopenConflict, RepoPath, ResolveConflict};

/// Writes the resolution and, once it is whole, stages it with the mode the two sides merge to.
pub(super) fn resolve(write: &mut Write, request: &ResolveConflict) -> Result<(), String> {
    let ResolveConflict {
        path,
        saw,
        content,
        executable,
        stage,
    } = request;
    let entries = unmerged(&list(write)?)?;
    let now = stages(&entries, path);
    if !now.is_conflict() {
        return Err(format!(
            "{path} is no longer in conflict, so nothing was written."
        ));
    }
    if !now.has_same_stages(saw) {
        return Err(changed(path));
    }
    replace(write.workdir, path, saw.worktree.as_deref(), content)?;
    if !stage {
        return Ok(());
    }
    mark_resolved(write, std::slice::from_ref(path))?;
    // Where the file system has no such mode, `git add` keeps ours, though theirs may have
    // changed it.
    if let Some(executable) = executable.or(saw.executable()) {
        let staged = write.list(&["ls-files", "-s", "-z"], &[path.as_bytes()])?;
        let mode: &[u8] = if executable { b"100755" } else { b"100644" };
        let same = staged.iter().any(|entry| entry.starts_with(mode));
        if !same {
            let mode = if executable {
                "--chmod=+x"
            } else {
                "--chmod=-x"
            };
            write.git_on_each_batch(&["update-index", mode], &[path.as_bytes()])?;
            #[cfg(unix)]
            set_executable(write.workdir, path, executable)?;
        }
    }
    Ok(())
}

/// Puts the conflict back as it was before the Job that resolved it, as long as nothing else has
/// happened to the file or to HEAD.
pub(super) fn reopen(write: &mut Write, request: &ReopenConflict) -> Result<(), String> {
    let ReopenConflict {
        path,
        saw,
        content,
        head,
    } = request;
    let too_late = |why: &str| Err(format!("{path} can't be reopened, because {why}."));
    if self::head(write)? != *head {
        return too_late("the merge has gone on since");
    }
    if stages(&unmerged(&list(write)?)?, path).is_conflict() {
        return too_late("it is in conflict already");
    }
    // What a user who had deleted the file sees again is git's markers.
    if let Some(worktree) = &saw.worktree {
        replace(write.workdir, path, Some(content), worktree)?;
    }
    let digits = [&saw.base, &saw.ours, &saw.theirs]
        .into_iter()
        .flatten()
        .map(|stage| stage.id.as_str().len())
        .max();
    let mut index = format!("0 {}\t", "0".repeat(digits.unwrap_or(40))).into_bytes();
    index.extend_from_slice(path.as_bytes());
    index.push(0);
    for (stage, number) in [(&saw.base, 1), (&saw.ours, 2), (&saw.theirs, 3)] {
        if let Some(Stage { mode, id }) = stage {
            index.extend_from_slice(format!("{mode} {id} {number}\t").as_bytes());
            index.extend_from_slice(path.as_bytes());
            index.push(0);
        }
    }
    write.git_with_stdin(["update-index", "-z", "--index-info"], index)?;
    Ok(())
}

fn list(write: &Write) -> Result<cairn_write::Output, String> {
    write
        .ask(LIST_UNMERGED)?
        .success()
        .map_err(|e| e.to_string())
}

fn head(write: &Write) -> Result<Option<Oid>, String> {
    let out = write.ask(["rev-parse", "--quiet", "--verify", "HEAD"])?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && !id.is_empty()).then(|| Oid::from_hex(id)))
}

fn changed(path: &RepoPath) -> String {
    format!("{path} has changed since you opened it, so nothing was written. Look at it again.")
}

/// Puts `content` in the file's place if it still holds `saw`. Never half of it: whatever goes
/// wrong, the old file or the new one is there.
fn replace(
    workdir: &Path,
    path: &RepoPath,
    saw: Option<&[u8]>,
    content: &[u8],
) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{path} couldn't be written: {e}");
    let file = on_disk(workdir, path.as_bytes())
        .ok_or_else(|| format!("{path} is no name for a file here."))?;
    if let Some(other) = in_the_way(workdir, path.as_bytes()) {
        return Err(format!(
            "{} is in the way of {path}, so nothing was written.",
            String::from_utf8_lossy(&other)
        ));
    }
    let meta = file.symlink_metadata().ok();
    let regular = meta.as_ref().is_some_and(|meta| meta.is_file());
    let now = regular
        .then(|| std::fs::read(&file))
        .transpose()
        .map_err(failed)?;
    if now.as_deref() != saw || (meta.is_some() && !regular) {
        return Err(changed(path));
    }
    if now.as_deref() == Some(content) {
        return Ok(());
    }
    let dir = file.parent().unwrap_or(workdir);
    std::fs::create_dir_all(dir).map_err(failed)?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let temporary = dir.join(format!(".cairn-{}-{next}.tmp", std::process::id()));
    let written = (|| {
        let mut new = std::fs::File::options()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        new.write_all(content)?;
        if let Some(meta) = &meta {
            new.set_permissions(meta.permissions())?;
        }
        // Closed first: Windows moves no open file.
        drop(new);
        std::fs::rename(&temporary, &file)
    })();
    written.map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        failed(e)
    })
}

#[cfg(unix)]
fn set_executable(workdir: &Path, path: &RepoPath, executable: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let Some(file) = on_disk(workdir, path.as_bytes()) else {
        return Ok(());
    };
    let set = || -> std::io::Result<()> {
        let old = file.metadata()?.permissions().mode();
        // Whoever can read it can run it, as git writes files.
        let new = match executable {
            true => old | (old & 0o444) >> 2,
            false => old & !0o111,
        };
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(new))
    };
    set().map_err(|e| format!("{path} couldn't be made a program: {e}"))
}
