//! Local branches, and a detached HEAD.

use super::Write;
use crate::{Oid, RefName};

pub(super) fn switch_detached(write: &mut Write, id: &Oid) -> Result<(), String> {
    let _ = (write, id);
    Err("not built yet".to_owned())
}

pub(super) fn create(
    write: &mut Write,
    name: &str,
    at: Option<&str>,
    switch: bool,
) -> Result<(), String> {
    let _ = (write, name, at, switch);
    Err("not built yet".to_owned())
}

pub(super) fn rename(write: &mut Write, from: &str, to: &str) -> Result<(), String> {
    let _ = (write, from, to);
    Err("not built yet".to_owned())
}

pub(super) fn delete(write: &mut Write, name: &str, force: bool) -> Result<(), String> {
    let _ = (write, name, force);
    Err("not built yet".to_owned())
}

pub(super) fn set_upstream(
    write: &mut Write,
    branch: &str,
    upstream: Option<&RefName>,
) -> Result<(), String> {
    let _ = (write, branch, upstream);
    Err("not built yet".to_owned())
}
