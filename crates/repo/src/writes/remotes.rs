//! Remotes.

use super::Write;

pub(super) fn add(write: &mut Write, name: &str, url: &str) -> Result<(), String> {
    let _ = (write, name, url);
    Err("not built yet".to_owned())
}

pub(super) fn rename(write: &mut Write, from: &str, to: &str) -> Result<(), String> {
    let _ = (write, from, to);
    Err("not built yet".to_owned())
}

pub(super) fn set_url(write: &mut Write, name: &str, url: &str) -> Result<(), String> {
    let _ = (write, name, url);
    Err("not built yet".to_owned())
}

pub(super) fn remove(write: &mut Write, name: &str) -> Result<(), String> {
    let _ = (write, name);
    Err("not built yet".to_owned())
}
