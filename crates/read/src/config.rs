//! Config values, as `git config` finds them.

use std::collections::BTreeMap;

pub(crate) fn value(repo: &gix::Repository, key: &str) -> Option<String> {
    let config = repo.config_snapshot();
    config.string(key).map(|value| value.to_string())
}

/// Set to true, as git reads a boolean. Anything git can't read as one counts as false.
pub(crate) fn is_true(repo: &gix::Repository, key: &str) -> bool {
    repo.config_snapshot().boolean(key) == Some(true)
}

/// The path at this key, with a `~` in it resolved as git resolves it.
pub(crate) fn path(repo: &gix::Repository, key: &str) -> Option<std::path::PathBuf> {
    repo.config_snapshot().trusted_path(key).ok().flatten()
}

pub(crate) fn remotes(repo: &gix::Repository) -> Vec<(String, String)> {
    let config = repo.config_snapshot();
    let sections = config.plumbing().sections_by_name("remote");
    let mut remotes = BTreeMap::new();
    // In the order git reads them, and git fetches from the first URL set.
    for section in sections.into_iter().flatten() {
        let Some(name) = section.header().subsection_name() else {
            continue;
        };
        let Some(url) = section.values("url").into_iter().next() else {
            continue;
        };
        remotes
            .entry(name.to_string())
            .or_insert_with(|| url.to_string());
    }
    remotes.into_iter().collect()
}
