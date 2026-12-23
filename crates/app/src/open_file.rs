//! Opening a repository's file outside Cairn. A repository can hold anything, and the system runs
//! a script or a program as readily as it opens a text, so only a file that is sure to be text is
//! opened. The rest is shown in its folder, for the user to decide.

use std::path::Path;

use gpui::App;

pub fn open(path: &Path, cx: &App) {
    if is_text(path) {
        cx.open_with_system(path);
    } else {
        cx.reveal_path(path);
    }
}

/// Whether the system can only open such a file, and never run it. `js`, `py`, `sh` and project
/// files such as `csproj` are left out on purpose.
fn is_text(path: &Path) -> bool {
    const TEXT: &[&str] = &[
        "adoc", "c", "cc", "conf", "cpp", "cs", "css", "csv", "cxx", "dart", "go", "gradle", "h",
        "hpp", "ini", "java", "json", "jsonc", "jsx", "kt", "less", "lock", "log", "markdown",
        "md", "mm", "proto", "rs", "rst", "sass", "scala", "scss", "sql", "svelte", "swift",
        "toml", "ts", "tsx", "txt", "vue", "yaml", "yml", "zig",
    ];
    let extension = path.extension().and_then(|extension| extension.to_str());
    extension.is_some_and(|extension| TEXT.contains(&extension.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_the_system_could_run_is_opened() {
        for name in [
            "a.js",
            "a.vbs",
            "a.bat",
            "a.cmd",
            "a.ps1",
            "a.exe",
            "a.lnk",
            "a.py",
            "a.sh",
            "a.hta",
            "a.html",
            "a.csproj",
            "a.command",
            "a.md.exe",
            "Makefile",
            "run",
            ".bat",
            "a.reg",
        ] {
            assert!(!is_text(Path::new(name)), "{name}");
        }
        for name in ["README.md", "src/Main.RS", "a.test.ts", "Cargo.lock"] {
            assert!(is_text(Path::new(name)), "{name}");
        }
    }
}
