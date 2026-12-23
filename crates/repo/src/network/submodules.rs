//! Checking out submodules.

use std::ffi::OsString;

use super::{Ended, Transfer};
use crate::RepoPath;
use crate::status::os;

/// `git submodule update --init`, of these submodules or of all. Each is cloned if it isn't there,
/// fetched if it lacks the commit recorded, and has that commit checked out.
pub(crate) fn update_submodules(
    transfer: &mut Transfer,
    paths: &[RepoPath],
    recursive: bool,
) -> Result<(), Ended> {
    let mut args: Vec<OsString> = ["submodule", "update", "--init", "--progress"]
        .map(Into::into)
        .into();
    args.extend(recursive.then(|| "--recursive".into()));
    args.push("--".into());
    for path in paths {
        let path = path.as_bytes().to_vec();
        args.push(os(path).ok_or(Ended::Failed("a path isn't valid UTF-8".to_owned()))?);
    }
    transfer.git(args)
}
