//! What commits say: the rows on screen, one commit's details, and message search.

use std::path::Path;

use crate::scheduler::JobContext;
use crate::{CommitDetails, CommitSummary, Oid, SearchQuery, SearchResults};

/// The summaries of `ids` that exist, in that order.
pub(crate) fn summaries(
    path: &Path,
    job: &JobContext,
    ids: &[Oid],
) -> Result<Vec<CommitSummary>, String> {
    let _ = (path, job, ids);
    Err("reading commits isn't built yet".to_owned())
}

/// One commit's message, and the files it changed against its first parent.
pub(crate) fn details(path: &Path, job: &JobContext, id: &Oid) -> Result<CommitDetails, String> {
    let _ = (path, job, id);
    Err("reading a commit isn't built yet".to_owned())
}

/// Searches the open repository's history, handing `publish` the hits so far now and then.
/// The last answer is returned, not published.
pub(crate) fn search(
    path: &Path,
    job: &JobContext,
    query: &SearchQuery,
    publish: &mut dyn FnMut(SearchResults),
) -> Result<SearchResults, String> {
    let _ = (path, job, publish);
    Ok(SearchResults {
        query: query.clone(),
        hits: Vec::new(),
        complete: true,
    })
}
