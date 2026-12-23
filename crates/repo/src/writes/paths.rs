//! Naming paths to git: thousands at once, and each only itself, whatever is in its name.

use std::path::{Path, PathBuf};

use cairn_write::Output;

use super::Write;
use crate::status::os;

/// How many bytes of paths one command line holds. Windows allows 32,767 characters in all.
const MOST_ARGUMENTS: usize = 16 * 1024;

impl Write<'_> {
    /// Runs a git command on `paths`, for the commands that read them from stdin. Never call it
    /// with none: git would take that for everything.
    pub(super) fn git_on<'p>(
        &mut self,
        args: &[&str],
        paths: impl IntoIterator<Item = &'p [u8]>,
    ) -> Result<Output, String> {
        let mut stdin = Vec::new();
        for path in paths {
            stdin.extend_from_slice(path);
            stdin.push(0);
        }
        debug_assert!(!stdin.is_empty());
        self.git_with_stdin(
            ["--literal-pathspecs"]
                .iter()
                .chain(args)
                .chain(&["--pathspec-from-file=-", "--pathspec-file-nul"]),
            stdin,
        )
    }

    /// Runs a git command on `paths` as arguments, as often as it takes, for the commands that
    /// can't read them from stdin.
    pub(super) fn git_on_each_batch(
        &mut self,
        args: &[&str],
        paths: &[&[u8]],
    ) -> Result<(), String> {
        let mut rest = paths;
        while !rest.is_empty() {
            let mut bytes = 0;
            let fit = rest
                .iter()
                .take_while(|path| {
                    bytes += path.len() + 3;
                    bytes <= MOST_ARGUMENTS
                })
                .count()
                .max(1);
            let (batch, after) = rest.split_at(fit);
            self.git(with_pathspecs(args, batch).ok_or("a path isn't valid UTF-8")?)?;
            rest = after;
        }
        Ok(())
    }

    /// The `-z` records git lists for `paths`. It may list more than was named, such as what is
    /// inside a directory, and lists everything when there are too many paths for a command line.
    pub(super) fn list(&self, args: &[&str], paths: &[&[u8]]) -> Result<Vec<Vec<u8>>, String> {
        let short = paths.iter().map(|p| p.len() + 3).sum::<usize>() <= MOST_ARGUMENTS;
        let args = short
            .then(|| with_pathspecs(args, paths))
            .flatten()
            .unwrap_or_else(|| args.iter().map(Into::into).collect());
        let out = self.ask(args)?.success().map_err(|e| e.to_string())?;
        Ok(out.records().map(<[u8]>::to_vec).collect())
    }
}

fn with_pathspecs(args: &[&str], paths: &[&[u8]]) -> Option<Vec<std::ffi::OsString>> {
    let mut all = vec!["--literal-pathspecs".into()];
    all.extend(args.iter().map(std::ffi::OsString::from));
    all.push("--".into());
    for path in paths {
        all.push(os(path.to_vec())?);
    }
    Some(all)
}

/// Where a path git names is on disk. `None` for one that can't be there, or that would leave
/// the worktree.
pub(super) fn on_disk(workdir: &Path, path: &[u8]) -> Option<PathBuf> {
    let path = PathBuf::from(os(path.to_vec())?);
    path.components()
        .all(|part| {
            matches!(part, std::path::Component::Normal(name)
                if !name.eq_ignore_ascii_case(".git"))
        })
        .then(|| workdir.join(path))
}

/// The directories above `path`, topmost first, each without its `/`.
pub(super) fn above(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter()
        .enumerate()
        .filter(|&(i, &b)| b == b'/' && i + 1 < path.len())
        .map(|(i, _)| &path[..i])
}

/// What would be lost if git wrote the file `path`: something that isn't a directory where a
/// directory above it belongs, or a directory with files in it where the file does. git removes
/// either to write the file.
pub(super) fn in_the_way(workdir: &Path, path: &[u8]) -> Option<Vec<u8>> {
    let is_dir = |path: &[u8]| {
        let meta = std::fs::symlink_metadata(on_disk(workdir, path)?).ok()?;
        Some(meta.is_dir())
    };
    for dir in above(path) {
        match is_dir(dir) {
            Some(true) => {}
            Some(false) => return Some(dir.to_vec()),
            None => return None,
        }
    }
    on_disk(workdir, path)
        .is_some_and(|at| holds_files(&at))
        .then(|| [path, b"/"].concat())
}

/// Whether `dir` is a directory with anything but empty directories in it, or one that can't be
/// read to tell.
fn holds_files(dir: &Path) -> bool {
    if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    entries.into_iter().any(|entry| {
        entry.map_or(true, |entry| {
            !entry.file_type().is_ok_and(|kind| kind.is_dir()) || holds_files(&entry.path())
        })
    })
}

/// More paths than anyone would read.
pub(super) const MOST_NAMED: usize = 20;

/// Paths as lines for the user, up to that many.
pub(super) fn lines<'p>(paths: impl IntoIterator<Item = &'p [u8]>) -> String {
    let mut paths = paths.into_iter();
    let mut text = String::new();
    for path in paths.by_ref().take(MOST_NAMED) {
        text += &format!("  {}\n", String::from_utf8_lossy(path));
    }
    match paths.count() {
        0 => {}
        more => text += &format!("  and {more} more\n"),
    }
    text
}
