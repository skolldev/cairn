//! The submodules, as `git status` sees each: an answer that runs git in every one of them, so it
//! is read only while the UI shows it.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use cairn_write::{Git, Invocation, JobClass, Output, Stop};

use crate::credentials::without_credentials;
use crate::scheduler::JobContext;
use crate::status::os;
use crate::{Oid, RepoPath};

/// More bytes of paths than this don't go on a command line, which then names none.
const MOST_ARGUMENTS: usize = 16 * 1024;

/// A repository checked out inside this one, at a commit this one records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submodule {
    /// What `.gitmodules` calls it, which needn't be its path.
    pub name: String,
    pub path: RepoPath,
    /// From `.gitmodules`, without credentials. It can be relative to this repository's remote.
    pub url: Option<String>,
    /// The commit the index records. `None` while a merge left it in conflict.
    pub recorded: Option<Oid>,
    /// `None` until it is initialised: its directory is empty, and an update fills it.
    pub checkout: Option<Checkout>,
}

/// What is checked out in a submodule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    /// The commit its HEAD is at, or `None` before its first. An update goes back to the
    /// [recorded](Submodule::recorded) one, and leaves behind any commit no branch there holds.
    pub at: Option<Oid>,
    /// It has changed files.
    pub changed: bool,
    pub untracked: bool,
}

impl Submodule {
    /// Another commit is checked out than the one recorded.
    pub fn has_moved(&self) -> bool {
        self.checkout
            .as_ref()
            .is_some_and(|checkout| checkout.at != self.recorded)
    }
}

pub(crate) fn read(path: &Path, job: &JobContext) -> Result<Vec<Submodule>, String> {
    let stop = job.cli_stop();
    // Nothing else says what a submodule's name and URL are, and git can't update one without.
    if !path.join(".gitmodules").exists() {
        return Ok(Vec::new());
    }
    let described = described(path, stop)?;
    if described.is_empty() {
        return Ok(Vec::new());
    }
    let paths: Vec<&[u8]> = described.keys().map(Vec::as_slice).collect();
    let mut recorded: BTreeMap<Vec<u8>, Option<Oid>> = BTreeMap::new();
    for record in run(path, stop, &["ls-files", "--stage", "-z"], &paths)?.records() {
        // `160000 <id> <stage>\t<path>`
        let Some(tab) = record.iter().position(|&b| b == b'\t') else {
            continue;
        };
        let entry = String::from_utf8_lossy(&record[..tab]);
        if let ["160000", id, stage] = entry.split(' ').collect::<Vec<_>>()[..] {
            let id = (stage == "0").then(|| Oid::from_hex(id));
            recorded.insert(record[tab + 1..].to_vec(), id);
        }
    }
    let mut changes = changes(path, stop, &paths)?;
    let mut submodules = Vec::new();
    for (at, (name, url)) in described {
        // One that `.gitmodules` names and the index doesn't have isn't there yet, or any more.
        let Some(recorded) = recorded.remove(&at) else {
            continue;
        };
        let inside = os(at.clone()).map(|at| path.join(at));
        let inside = inside.filter(|inside| inside.join(".git").exists());
        let checkout = match inside {
            None => None,
            Some(inside) => {
                let change = changes.remove(&at).unwrap_or_default();
                Some(Checkout {
                    at: if change.moved || recorded.is_none() {
                        head_of(&inside, stop)?
                    } else {
                        recorded.clone()
                    },
                    changed: change.changed,
                    untracked: change.untracked,
                })
            }
        };
        submodules.push(Submodule {
            name,
            path: RepoPath::new(at),
            url,
            recorded,
            checkout,
        });
    }
    Ok(submodules)
}

/// Each submodule's name and URL, by path.
type Described = BTreeMap<Vec<u8>, (String, Option<String>)>;

/// What `.gitmodules` says.
fn described(path: &Path, stop: &Stop) -> Result<Described, String> {
    let get = [
        "config",
        "--file=.gitmodules",
        "--null",
        "--get-regexp",
        r"^submodule\..*\.(path|url)$",
    ];
    let out = crate::fallback::run_raw(path, stop, &get)?;
    // Exit 1 is no such key.
    if !out.status.success() && out.status.code() != Some(1) {
        return Err(out.stderr_text().into_owned());
    }
    let mut by_name: BTreeMap<String, (Option<Vec<u8>>, Option<String>)> = BTreeMap::new();
    for record in out.records() {
        let Some(end) = record.iter().position(|&b| b == b'\n') else {
            continue;
        };
        let (key, value) = (String::from_utf8_lossy(&record[..end]), &record[end + 1..]);
        let Some((name, variable)) = key["submodule.".len()..].rsplit_once('.') else {
            continue;
        };
        let entry = by_name.entry(name.to_owned()).or_default();
        if variable == "path" {
            entry.0 = Some(value.strip_suffix(b"/").unwrap_or(value).to_vec());
        } else {
            entry.1 = Some(without_credentials(&String::from_utf8_lossy(value)));
        }
    }
    Ok(by_name
        .into_iter()
        .filter_map(|(name, (path, url))| Some((path?, (name, url))))
        .collect())
}

/// How a submodule differs from what the index records.
#[derive(Default)]
struct Change {
    moved: bool,
    changed: bool,
    untracked: bool,
}

fn changes(path: &Path, stop: &Stop, paths: &[&[u8]]) -> Result<BTreeMap<Vec<u8>, Change>, String> {
    let args = [
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=no",
        // Whatever the user's config leaves out of the status itself.
        "--ignore-submodules=none",
    ];
    let mut changes = BTreeMap::new();
    for record in run(path, stop, &args, paths)?.records() {
        // `1 XY S<c><m><u> <mH> <mI> <mW> <hH> <hI> <path>`, and for a conflict
        // `u XY S<c><m><u> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>`
        let fields = match record.first() {
            Some(b'1') => 9,
            Some(b'u') => 11,
            _ => continue,
        };
        let fields: Vec<&[u8]> = record.splitn(fields, |&b| b == b' ').collect();
        if let (Some([b'S', moved, changed, untracked]), Some(path)) =
            (fields.get(2), fields.last())
        {
            changes.insert(
                path.to_vec(),
                Change {
                    moved: *moved == b'C',
                    changed: *changed == b'M',
                    untracked: *untracked == b'U',
                },
            );
        }
    }
    Ok(changes)
}

fn head_of(submodule: &Path, stop: &Stop) -> Result<Option<Oid>, String> {
    let out = crate::fallback::run_raw(
        submodule,
        stop,
        &["rev-parse", "--quiet", "--verify", "HEAD"],
    )?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.status.success() && !id.is_empty()).then(|| Oid::from_hex(id)))
}

fn run(path: &Path, stop: &Stop, args: &[&str], paths: &[&[u8]]) -> Result<Output, String> {
    let mut all: Vec<OsString> = vec!["--literal-pathspecs".into()];
    all.extend(args.iter().map(OsString::from));
    if paths.iter().map(|path| path.len() + 3).sum::<usize>() <= MOST_ARGUMENTS {
        all.push("--".into());
        for path in paths {
            all.push(os(path.to_vec()).ok_or("a submodule's path isn't valid UTF-8")?);
        }
    }
    Git::shared()
        .map_err(|e| e.to_string())?
        .run(
            &Invocation::new(JobClass::Read, path)
                .args(all)
                .stop_on(stop),
        )
        .and_then(Output::success)
        .map_err(|e| e.to_string())
}
