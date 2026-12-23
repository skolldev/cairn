//! Remotes.

use super::Write;

pub(super) fn add(write: &mut Write, name: &str, url: &str) -> Result<(), String> {
    write.git(["remote", "add", "--", name, url]).map(drop)
}

pub(super) fn rename(write: &mut Write, from: &str, to: &str) -> Result<(), String> {
    write.git(["remote", "rename", "--", from, to]).map(drop)
}

pub(super) fn set_url(write: &mut Write, name: &str, url: &str) -> Result<(), String> {
    write.git(["remote", "set-url", "--", name, url]).map(drop)
}

pub(super) fn remove(write: &mut Write, name: &str) -> Result<(), String> {
    // Only for a name that needs it: git 2.37 takes `--` itself for the remote's name.
    let mut args = vec!["remote", "remove"];
    args.extend(name.starts_with('-').then_some("--"));
    args.push(name);
    write.git(args).map(drop)
}
