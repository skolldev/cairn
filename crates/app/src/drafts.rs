//! The commit messages nobody has committed yet, kept in Cairn's own folder so that quitting, a
//! crash or a closed tab loses none. A file for each repository, gone once its message has been
//! committed.

use std::hash::Hasher as _;
use std::path::{Path, PathBuf};

use cairn_repo::Oid;
use gpui::{App, Global};

use crate::app_data;

/// The first line of each file. A file without it isn't one of ours.
const HEADER: &str = "Cairn draft 1";

/// More than anybody writes. Of a longer message, what it was before stays in the file.
const LONGEST: usize = 1 << 20;

/// How many repositories a message is kept for.
const MOST: usize = 100;

struct Folder(PathBuf);

impl Global for Folder {}

/// Keeps drafts in this folder. Without it, as in most tests, they live as long as the window.
pub fn keep_in(folder: PathBuf, cx: &mut App) {
    cx.set_global(Folder(folder));
}

pub fn folder(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Folder>().map(|folder| folder.0.clone())
}

/// How many half-resolved files are kept.
const RESOLUTIONS: usize = 50;

/// Where a copy of the half-resolved file at `path` is kept: beside the drafts, under its own
/// name, so that the user can find it and open it.
pub fn resolution(workdir: &Path, path: &Path, cx: &App) -> Option<PathBuf> {
    let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
    hash.write(workdir.join(path).as_os_str().as_encoded_bytes());
    let name = path.file_name()?.to_string_lossy().into_owned();
    let folder = folder(cx)?.with_file_name("half-resolved");
    Some(folder.join(format!("{:016x}-{name}", hash.finish())))
}

/// Keeps that copy, soon.
pub fn keep_resolution(file: &Path, content: &[u8]) {
    app_data::write(file, String::from_utf8_lossy(content).into_owned());
    if let Some(folder) = file.parent() {
        app_data::keep_newest(folder, RESOLUTIONS);
    }
}

/// A message, and the commit it was going to replace, if it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub message: String,
    pub amends: Option<Oid>,
}

/// Where one repository's draft is kept, and what is there.
#[derive(Debug)]
pub struct DraftFile {
    file: PathBuf,
    repository: String,
    saved: Option<Saved>,
}

impl DraftFile {
    /// Reads the draft of the repository at `workdir`. This waits for the disk, so never on the
    /// UI thread.
    pub fn open(folder: &Path, workdir: &Path) -> Self {
        // The same folder can be named in many ways, and on Windows in upper and lower case.
        let workdir = workdir
            .canonicalize()
            .unwrap_or_else(|_| workdir.to_owned());
        let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
        hash.write(workdir.as_os_str().as_encoded_bytes());
        let file = folder.join(format!("{:016x}.txt", hash.finish()));
        let repository = workdir.to_string_lossy().replace(['\n', '\r'], " ");
        let saved = app_data::read(&file).and_then(|text| parse(&text, &repository));
        Self {
            file,
            repository,
            saved,
        }
    }

    pub fn saved(&self) -> Option<&Saved> {
        self.saved.as_ref()
    }

    /// Keeps this, soon, or nothing any more.
    pub fn save(&mut self, saved: Option<Saved>) {
        if self.saved == saved {
            return;
        }
        match &saved {
            None => app_data::remove(&self.file),
            Some(saved) if saved.message.len() > LONGEST => return,
            Some(saved) => {
                app_data::write(&self.file, print(saved, &self.repository));
                if self.saved.is_none()
                    && let Some(folder) = self.file.parent()
                {
                    app_data::keep_newest(folder, MOST);
                }
            }
        }
        self.saved = saved;
    }
}

fn print(saved: &Saved, repository: &str) -> String {
    let amends = saved.amends.as_ref().map_or("", |id| id.as_str());
    let message = &saved.message;
    format!("{HEADER}\n{repository}\namends {amends}\n\n{message}")
}

fn parse(text: &str, repository: &str) -> Option<Saved> {
    let (header, rest) = text.split_once('\n')?;
    let (of, rest) = rest.split_once('\n')?;
    let (amends, message) = rest.split_once("\n\n")?;
    let amends = amends.strip_prefix("amends ")?;
    let ours = header == HEADER && of == repository && !message.trim().is_empty();
    ours.then(|| Saved {
        message: message.to_owned(),
        amends: (!amends.is_empty()).then(|| Oid::from_hex(amends)),
    })
}

/// A file name's worth of `bytes`, the same in every Cairn.
pub fn hashed(bytes: &[u8]) -> u64 {
    let mut hash = Fnv(0xcbf2_9ce4_8422_2325);
    hash.write(bytes);
    hash.finish()
}

/// FNV-1a: a name must be the same in the next Cairn too, which the standard library's hashes
/// don't promise.
struct Fnv(u64);

impl std::hash::Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}
