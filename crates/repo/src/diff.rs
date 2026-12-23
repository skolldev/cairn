//! One file's diff, as `git diff` prints it (ADR 0010).

use std::path::Path;

use crate::scheduler::JobContext;
use crate::{DiffAnswer, DiffRequest};

/// Reads the diff `request` names. It may hand `publish` the diff before its colours are ready;
/// the last answer is returned, not published.
pub(crate) fn read(
    path: &Path,
    job: &JobContext,
    request: &DiffRequest,
    publish: &mut dyn FnMut(DiffAnswer),
) -> Result<DiffAnswer, String> {
    let _ = (path, job, request, publish);
    Err("reading a diff isn't built yet".to_owned())
}
