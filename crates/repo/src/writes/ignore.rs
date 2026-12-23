//! Telling git to ignore files, by adding lines to its ignore files.

use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use super::Write;
use super::paths::{above, lines, on_disk};
use crate::{IgnoreFile, IgnoreRule, RepoPath};

/// Everything is looked at before anything is written, and what is there is only added to.
pub(super) fn ignore(
    write: &mut Write,
    rules: &[IgnoreRule],
    into: IgnoreFile,
) -> Result<(), String> {
    let mut files: Vec<(PathBuf, Vec<Vec<u8>>)> = Vec::new();
    for rule in rules {
        let (file, line) = match rule {
            IgnoreRule::Path(path) => {
                let within = match into {
                    IgnoreFile::Nearest => nearest(write.workdir, path),
                    IgnoreFile::Root | IgnoreFile::Exclude => &[],
                };
                let relative = &path.as_bytes()[within.len()..];
                (file(write, within, into)?, pattern(path, relative)?)
            }
            IgnoreRule::Pattern(text) => {
                if text.trim().is_empty() || text.contains(['\n', '\r']) {
                    return Err("A pattern is one line of text.".to_owned());
                }
                (file(write, &[], into)?, text.clone().into_bytes())
            }
        };
        match files.iter_mut().find(|(known, _)| *known == file) {
            Some((_, lines)) => lines.push(line),
            None => files.push((file, vec![line])),
        }
    }
    let mut additions = Vec::new();
    for (file, lines) in files {
        let old = read(&file)?;
        additions.push((addition(old.as_deref(), lines), file));
    }
    for (addition, file) in additions {
        append(&file, &addition).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    tell_of_tracked(write, rules)
}

/// The directory of the closest `.gitignore` above `path`, with its `/`, or the top one. Never one
/// that a junction leads to, which is another project's.
fn nearest<'p>(workdir: &Path, path: &'p RepoPath) -> &'p [u8] {
    let path = path.as_bytes();
    let is_own = |dir: &&[u8]| {
        let meta = on_disk(workdir, dir).and_then(|dir| dir.symlink_metadata().ok());
        meta.is_some_and(|meta| meta.is_dir())
    };
    let holds_one = |dir: &&[u8]| {
        on_disk(workdir, dir).is_some_and(|dir| dir.join(".gitignore").symlink_metadata().is_ok())
    };
    let deepest = above(path).take_while(is_own).filter(holds_one).last();
    deepest.map_or(&[], |dir| &path[..=dir.len()])
}

fn file(write: &Write, within: &[u8], into: IgnoreFile) -> Result<PathBuf, String> {
    if into != IgnoreFile::Exclude {
        let dir = on_disk(write.workdir, within).unwrap_or_else(|| write.workdir.to_owned());
        return Ok(dir.join(".gitignore"));
    }
    // Every worktree shares it.
    let out = write
        .ask(["rev-parse", "--git-path", "info/exclude"])?
        .success()
        .map_err(|e| e.to_string())?;
    let path = String::from_utf8_lossy(&out.stdout);
    Ok(write.workdir.join(path.trim_end_matches(['\r', '\n'])))
}

/// The pattern that means `relative` and nothing else, from the directory its file is in.
fn pattern(path: &RepoPath, relative: &[u8]) -> Result<Vec<u8>, String> {
    if relative.is_empty() || relative.iter().any(|b| b"\n\r".contains(b)) {
        return Err(format!(
            "git has no way to write the name {path:?} in an ignore file."
        ));
    }
    // Anchored, so that a file of the same name elsewhere isn't meant, and no `#` or `!` is first.
    let mut pattern = vec![b'/'];
    for &b in relative {
        if b"\\*?[".contains(&b) {
            pattern.push(b'\\');
        }
        pattern.push(b);
    }
    // git drops spaces at the end of a line.
    if pattern.ends_with(b" ") {
        pattern.insert(pattern.len() - 1, b'\\');
    }
    Ok(pattern)
}

fn read(file: &Path) -> Result<Option<Vec<u8>>, String> {
    match file.symlink_metadata() {
        // git follows none that is in the worktree.
        Ok(meta) if meta.is_symlink() && file.ends_with(".gitignore") => Err(format!(
            "{} is a symlink, which git doesn't read. Nothing was ignored.",
            file.display()
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        _ => std::fs::read(file)
            .map(Some)
            .map_err(|e| format!("{}: {e}", file.display())),
    }
}

/// What to add to a file holding `old` for these lines, in its own line endings, and with a line
/// ending at its end only if it has one there. Lines it has already are left out.
fn addition(old: Option<&[u8]>, lines: Vec<Vec<u8>>) -> Vec<u8> {
    let old = old.unwrap_or_default();
    let crlf = old.windows(2).filter(|pair| pair == b"\r\n").count();
    let all = old.iter().filter(|&&b| b == b'\n').count();
    let ending: &[u8] = if crlf * 2 > all { b"\r\n" } else { b"\n" };
    let mut there: Vec<&[u8]> = old
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .collect();
    let mut new: Vec<&[u8]> = Vec::new();
    for line in &lines {
        if !there.contains(&line.as_slice()) {
            there.push(line);
            new.push(line);
        }
    }
    if new.is_empty() {
        return Vec::new();
    }
    let added = new.join(ending);
    if old.is_empty() || old.ends_with(b"\n") {
        [&added, ending].concat()
    } else {
        [ending, &added].concat()
    }
}

fn append(file: &Path, addition: &[u8]) -> std::io::Result<()> {
    if addition.is_empty() {
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    file.write_all(addition)
}

/// Ignoring a tracked file changes nothing, which the output says.
fn tell_of_tracked(write: &mut Write, rules: &[IgnoreRule]) -> Result<(), String> {
    let paths: Vec<&[u8]> = rules
        .iter()
        .filter_map(|rule| match rule {
            IgnoreRule::Path(path) => Some(path.as_bytes()),
            IgnoreRule::Pattern(_) => None,
        })
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    let mut tracked = write.list(&["ls-files", "-z"], &paths)?;
    // The list is of everything where the paths don't fit a command line.
    tracked.retain(|file| {
        paths
            .iter()
            .any(|path| file == path || path.ends_with(b"/") && file.starts_with(path))
    });
    tracked.dedup();
    if !tracked.is_empty() {
        let said = format!(
            "git goes on tracking these files until they are removed from the index:\n{}",
            lines(tracked.iter().map(Vec::as_slice))
        );
        (write.output)(said.as_bytes());
    }
    Ok(())
}
