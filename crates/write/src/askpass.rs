//! Where the runner finds `cairn-askpass`, the helper every git run gets as `SSH_ASKPASS`
//! (ADR 0008).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const HELPER: &str = "cairn-askpass";

/// The helper's path: beside the running program, as the app and the helper are built and
/// shipped, or in cargo's profile directory if the program is a test binary. Found once per run.
/// If it isn't there, the path beside the program is still named: `ssh` then fails to start it
/// and stops with its own error, so a Prompt still never waits.
pub(crate) fn helper() -> &'static Path {
    static HELPER_PATH: OnceLock<PathBuf> = OnceLock::new();
    HELPER_PATH.get_or_init(|| find(&std::env::current_exe().unwrap_or_default()))
}

/// Beside the program that `exe` leads to first, where the two were installed together: a package
/// manager links only `cairn` into its `bin`. Linux names that program itself, and macOS and
/// Windows the link it was started through.
fn find(exe: &Path) -> PathBuf {
    let name = format!("{HELPER}{}", std::env::consts::EXE_SUFFIX);
    let real = exe.canonicalize().map(plain).ok();
    let programs = [real.as_deref(), Some(exe)];
    let beside = programs.into_iter().flatten().filter_map(Path::parent);
    let built = beside.clone().filter_map(cargo_profile_dir);
    beside
        .clone()
        .chain(built)
        .map(|dir| dir.join(&name))
        .find(|path| path.is_file())
        .or_else(|| beside.clone().next().map(|dir| dir.join(&name)))
        .unwrap_or_else(|| PathBuf::from(&name))
}

/// Without the `\\?\` that Windows puts before a resolved path, which other programs may not take.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path,
    }
}

/// `target/<profile>`, if `dir` is where cargo 1.100 and later put a test binary under it:
/// `build/<package>/<hash>/out`. Only that shape, because a shipped app must never run a helper
/// someone else left in a directory above it. Cargo may change it: `docs/pins.md`.
fn cargo_profile_dir(dir: &Path) -> Option<&Path> {
    let build = dir.ancestors().nth(3)?;
    if !dir.ends_with("out") || !build.ends_with("build") {
        return None;
    }
    build.parent()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(to: &Path, at: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(to, at);
    }

    #[test]
    fn a_linked_program_finds_the_helper_it_was_installed_with() {
        let dir = tempfile::tempdir().unwrap();
        let root = plain(dir.path().canonicalize().unwrap());
        let (installed, bin) = (root.join("installed"), root.join("bin"));
        std::fs::create_dir(&installed).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let name = format!("{HELPER}{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(installed.join("cairn"), "").unwrap();
        // Before the helper is there, its place is named all the same.
        assert_eq!(find(&installed.join("cairn")), installed.join(&name));
        std::fs::write(installed.join(&name), "").unwrap();
        assert_eq!(find(&installed.join("cairn")), installed.join(&name));

        // Windows lets only some users make one.
        if cfg!(windows) && link(&installed.join("cairn"), &bin.join("cairn")).is_err() {
            return;
        }
        #[cfg(unix)]
        link(&installed.join("cairn"), &bin.join("cairn")).unwrap();
        assert_eq!(find(&bin.join("cairn")), installed.join(&name));
        // One left beside the link is not the one it was installed with.
        std::fs::write(bin.join(&name), "").unwrap();
        assert_eq!(find(&bin.join("cairn")), installed.join(&name));
    }
}
