//! What the repository is in the middle of, and the config the UI shows.

use std::path::Path;

use crate::RepoState;
use crate::scheduler::JobContext;

pub(crate) fn read(path: &Path, job: &JobContext) -> Result<RepoState, String> {
    let _ = (path, job);
    Ok(RepoState::default())
}
