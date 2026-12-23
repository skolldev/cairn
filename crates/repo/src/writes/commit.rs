//! Committing.

use super::Write;
use crate::CommitRequest;

pub(super) fn commit(write: &mut Write, request: &CommitRequest) -> Result<(), String> {
    let _ = (write, request);
    Err("not built yet".to_owned())
}
