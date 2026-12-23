//! What git accepts as a name, asked on every keystroke of a dialog, so without spawning git:
//! the rules of `git check-ref-format`, and the clash between a name and those that exist.

/// Why git refuses this name for a branch, or `None` when it takes it.
pub fn branch_problem(name: &str) -> Option<String> {
    // Each names HEAD to `git branch`, whatever `check-ref-format` says of it as a ref.
    if name == "HEAD" || name == "@" {
        return Some(format!("“{name}” is git's name for the current commit"));
    }
    problem(name)
}

/// The same for a tag.
pub fn tag_problem(name: &str) -> Option<String> {
    if name == "HEAD" {
        return Some("“HEAD” is git's name for the current commit".to_owned());
    }
    problem(name)
}

/// The same for a remote, whose name is a folder of refs.
pub fn remote_problem(name: &str) -> Option<String> {
    problem(name)
}

fn problem(name: &str) -> Option<String> {
    if name.starts_with('-') {
        return Some("A name can't start with a dash".to_owned());
    }
    for c in name.chars() {
        match c {
            ' ' => return Some("A name can't have a space in it".to_owned()),
            '~' | '^' | ':' | '?' | '*' | '[' | '\\' => {
                return Some(format!("A name can't have “{c}” in it"));
            }
            c if c.is_ascii_control() => {
                return Some("A name can't have a control character in it".to_owned());
            }
            _ => {}
        }
    }
    if name.contains("..") {
        return Some("A name can't have two dots in a row".to_owned());
    }
    if name.contains("@{") {
        return Some("A name can't have “@{” in it".to_owned());
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return Some("A slash needs a name on both sides".to_owned());
    }
    if name.ends_with('.') {
        return Some("A name can't end with a dot".to_owned());
    }
    for part in name.split('/') {
        if part.starts_with('.') {
            return Some(format!("“{part}” can't start with a dot"));
        }
        if part.ends_with(".lock") {
            return Some(format!("“{part}” can't end with .lock"));
        }
    }
    None
}

/// Whether names that differ only in case are one file, as refs are on the disks these
/// platforms use by default.
const CASE_FOLDS: bool = cfg!(any(windows, target_os = "macos"));

/// Why `name` can't join `existing`, the short names already there: git keeps each ref as a
/// file, so `feature` and `feature/login` can't both exist either.
pub fn clash<'a>(name: &str, existing: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let folded = |name: &str| {
        if CASE_FOLDS {
            name.to_lowercase()
        } else {
            name.to_owned()
        }
    };
    let new = folded(name);
    let inside = |outer: &str, inner: &str| {
        inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
    };
    existing.into_iter().find_map(|taken| {
        let old = folded(taken);
        if taken == name {
            Some(format!("{taken} already exists"))
        } else if old == new {
            Some(format!("{taken} already exists, and differs only in case"))
        } else if inside(&old, &new) {
            Some(format!("{taken} exists, so nothing can be named {taken}/…"))
        } else if inside(&new, &old) {
            Some(format!("{taken} exists, so {name} can only be a folder"))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::hermetic;
    use cairn_write::{Git, Invocation, JobClass};

    /// Whether git itself takes `name` for a branch.
    fn git_takes(name: &str) -> bool {
        hermetic();
        let out = Git::shared()
            .unwrap()
            .run(
                &Invocation::new(JobClass::Read, std::env::temp_dir()).args([
                    "check-ref-format",
                    "--branch",
                    name,
                ]),
            )
            .unwrap();
        out.status.success()
    }

    #[test]
    fn a_branch_name_is_refused_exactly_when_git_refuses_it() {
        for name in [
            "main",
            "feature/login",
            "a",
            "a.b",
            "a.lockx",
            "x@y",
            "@x",
            "a@",
            "a{b}",
            "über/straße",
            "日本",
            "a-b",
            "a,b;c'd\"e",
            "-a",
            "a b",
            " a",
            "a~1",
            "a^",
            "a:b",
            "a?",
            "a*",
            "a[b",
            "a]b",
            "a\\b",
            "a\tb",
            "a\u{7f}b",
            "a..b",
            "a@{b",
            "/a",
            "a/",
            "a//b",
            "a.",
            "a./b",
            ".a",
            "a/.b",
            "a.lock",
            "a.lock/b",
            "HEAD",
            "@",
            "heads/HEAD",
        ] {
            let problem = branch_problem(name);
            // Seen red: without the `@{` rule, git refuses `a@{b` and this took it.
            assert_eq!(
                problem.is_none(),
                git_takes(name),
                "{name:?} got {problem:?}, and git disagrees"
            );
        }
    }

    #[test]
    fn a_name_clashes_with_itself_and_with_a_folder_of_the_same_name() {
        let existing = ["main", "feature/login", "release"];
        let clash = |name: &str| clash(name, existing).is_some();
        assert!(clash("main"));
        assert!(clash("release/1.0"));
        assert!(clash("feature"));
        assert!(!clash("feature/log"));
        assert!(!clash("feature/logins"));
        assert!(!clash("releases"));
        // Refs are files: these disks keep one name for both.
        assert_eq!(clash("Main"), cfg!(any(windows, target_os = "macos")));
    }
}
