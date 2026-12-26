//! What differs between two commits.

use std::path::Path;

use cairn_write::Stop;

use crate::scheduler::JobContext;
use crate::{CommitFile, Comparison, Oid, commits, fallback};

/// Which files differ between two commits, and the question it answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compared {
    pub comparison: Comparison,
    /// The older side: [`Comparison::from`], or the merge base when that was asked for. One
    /// file's diff is [`DiffSource::Between`](crate::DiffSource::Between) this and
    /// [`Comparison::to`].
    pub base: Oid,
    /// The files that differ, with renames detected. Sorted by path.
    pub files: Vec<CommitFile>,
    /// The blob each of `files` is at in [`Comparison::to`], in the same order. All zeroes for a
    /// deleted file, and the commit for a submodule. A file whose blob is the same as before reads
    /// the same.
    pub versions: Vec<Oid>,
}

pub(crate) fn read(
    path: &Path,
    job: &JobContext,
    comparison: &Comparison,
) -> Result<Compared, String> {
    let Comparison {
        from,
        to,
        merge_base,
    } = comparison;
    let base = if *merge_base {
        common_ancestor(path, job.cli_stop(), from, to)?
    } else {
        from.clone()
    };
    let (files, versions) = commits::changed_versions(path, job.cli_stop(), &[], &[&base, to])?;
    Ok(Compared {
        comparison: comparison.clone(),
        base,
        files,
        versions,
    })
}

/// The best common ancestor, the one `git diff <from>...<to>` takes when there are several.
fn common_ancestor(path: &Path, stop: &Stop, from: &Oid, to: &Oid) -> Result<Oid, String> {
    let args = ["merge-base", from.as_str(), to.as_str()];
    let found = fallback::ask(path, stop, &args)?.ok_or_else(|| {
        format!("{from} and {to} have no commit in common, so there is no merge base")
    })?;
    Ok(Oid::from_hex(
        String::from_utf8_lossy(&found.stdout).trim().to_owned(),
    ))
}
