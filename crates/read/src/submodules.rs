//! The submodules `.gitmodules` names.

use cairn_core::RepoPath;

use crate::{ReadError, err};

/// One submodule, as `.gitmodules` and the config describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleConfig {
    /// What `submodule.<name>.*` calls it, which needn't be its path.
    pub name: String,
    pub path: RepoPath,
    /// Whether `submodule.<name>.ignore` is set, there or here.
    pub ignore_is_set: bool,
}

/// In the order of the file. One without a path is left out, as git leaves it out.
pub(crate) fn read(repo: &gix::Repository) -> Result<Vec<ModuleConfig>, ReadError> {
    let Some(submodules) = repo.submodules().map_err(err)? else {
        return Ok(Vec::new());
    };
    Ok(submodules
        .filter_map(|submodule| {
            Some(ModuleConfig {
                name: submodule.name().to_string(),
                path: RepoPath::new(Vec::from(submodule.path().ok()?)),
                ignore_is_set: !matches!(submodule.ignore(), Ok(None)),
            })
        })
        .collect())
}
