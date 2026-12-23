//! Tags.

use super::Write;
use crate::Oid;

pub(super) fn create(
    write: &mut Write,
    name: &str,
    at: Option<&Oid>,
    message: Option<&str>,
) -> Result<(), String> {
    let _ = (write, name, at, message);
    Err("not built yet".to_owned())
}

pub(super) fn delete(write: &mut Write, name: &str) -> Result<(), String> {
    let _ = (write, name);
    Err("not built yet".to_owned())
}
