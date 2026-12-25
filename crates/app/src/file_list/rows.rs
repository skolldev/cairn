//! What a file list draws, row by row: the files as they come, or under their folders.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use cairn_repo::RepoPath;

use gpui::SharedString;

use super::FileItem;

/// The untracked directories that are open, each with what is to be said under its files.
pub(super) type Directories = HashMap<RepoPath, Option<SharedString>>;

#[derive(Clone, Debug)]
pub(super) enum Row {
    /// A file, by its place among the items.
    File {
        item: usize,
        depth: usize,
        /// The item that is the open directory it is listed under.
        under: Option<usize>,
    },
    Folder {
        /// Its path, ending in `/`.
        path: RepoPath,
        /// What follows its parent's name: more than one folder when each holds only the next.
        label: String,
        /// The items in it, whether or not it is open.
        items: Range<usize>,
        depth: usize,
        open: bool,
    },
    /// What there is to say of an open directory, by its place among the items.
    Note {
        directory: usize,
        depth: usize,
        text: SharedString,
    },
}

/// A row that stays itself when the rows around it change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Key {
    File(RepoPath),
    Folder(RepoPath),
    Note(RepoPath),
}

impl Row {
    pub(super) fn key(&self, items: &[FileItem]) -> Key {
        match self {
            Row::File { item, .. } => Key::File(items[*item].path.clone()),
            Row::Folder { path, .. } => Key::Folder(path.clone()),
            Row::Note { directory, .. } => Key::Note(items[*directory].path.clone()),
        }
    }

    pub(super) fn is(&self, key: &Key, items: &[FileItem]) -> bool {
        match (self, key) {
            (Row::File { item, .. }, Key::File(path)) => items[*item].path == *path,
            (Row::Folder { path, .. }, Key::Folder(key)) => path == key,
            (Row::Note { directory, .. }, Key::Note(path)) => items[*directory].path == *path,
            _ => false,
        }
    }

    pub(super) fn depth(&self) -> usize {
        match self {
            Row::File { depth, .. } | Row::Folder { depth, .. } | Row::Note { depth, .. } => *depth,
        }
    }

    /// The items it stands for: a file, or all of a folder's. A note stands for none, and an
    /// untracked directory for itself alone, which is all that is in it to git.
    pub(super) fn items(&self) -> Range<usize> {
        match self {
            Row::File { item, .. } => *item..item + 1,
            Row::Folder { items, .. } => items.clone(),
            Row::Note { .. } => 0..0,
        }
    }
}

pub(super) fn flat(items: &[FileItem], open: &Directories) -> Vec<Row> {
    let mut rows = Vec::with_capacity(items.len());
    let mut at = 0;
    while at < items.len() {
        let directory = at;
        let inside = inside(items, at, open);
        rows.push(Row::File {
            item: at,
            depth: 0,
            under: None,
        });
        rows.extend(inside.clone().map(|item| Row::File {
            item,
            depth: 1,
            under: Some(directory),
        }));
        rows.extend(note(items, directory, 1, open));
        at = inside.end;
    }
    rows
}

/// The items after the one at `at` that are listed because it is an open directory.
fn inside(items: &[FileItem], at: usize, open: &Directories) -> Range<usize> {
    let path = &items[at].path;
    let count = if open.contains_key(path) {
        let rest = items[at + 1..].iter();
        rest.take_while(|item| item.path.as_bytes().starts_with(path.as_bytes()))
            .count()
    } else {
        0
    };
    at + 1..at + 1 + count
}

fn note(items: &[FileItem], directory: usize, depth: usize, open: &Directories) -> Option<Row> {
    let text = open.get(&items[directory].path)?.clone()?;
    Some(Row::Note {
        directory,
        depth,
        text,
    })
}

/// `items` under their folders, each folder before the files beside it. They come sorted by
/// path, so what is in one folder is always together.
pub(super) fn tree(items: &[FileItem], closed: &HashSet<RepoPath>, open: &Directories) -> Vec<Row> {
    let mut tree = Tree {
        items,
        closed,
        open,
        rows: Vec::with_capacity(items.len()),
    };
    tree.level(0..items.len(), 0, 0, None);
    tree.rows
}

struct Tree<'t> {
    items: &'t [FileItem],
    closed: &'t HashSet<RepoPath>,
    open: &'t Directories,
    rows: Vec<Row>,
}

impl Tree<'_> {
    /// The rows of `range`, whose paths all start with the same `prefix` bytes.
    fn level(&mut self, range: Range<usize>, prefix: usize, depth: usize, under: Option<usize>) {
        let items = self.items;
        let mut files = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let Some(mut end) = folder_end(&items[at], prefix) else {
                if items[at].is_directory() {
                    // Among the folders, where it stays when it opens.
                    let item = at;
                    let inside = inside(items, at, self.open);
                    at = inside.end;
                    self.rows.push(Row::File { item, depth, under });
                    let prefix = items[item].path.as_bytes().len();
                    self.level(inside, prefix, depth + 1, Some(item));
                    self.rows.extend(note(items, item, depth + 1, self.open));
                } else {
                    files.push(at);
                    at += 1;
                }
                continue;
            };
            let start = at;
            let folder = &items[start].path.as_bytes()[..end];
            while at < range.end && items[at].path.as_bytes().starts_with(folder) {
                at += 1;
            }
            // A folder that holds one folder and nothing else shares its row.
            while let Some(deeper) = folder_end(&items[start], end)
                && items[at - 1]
                    .path
                    .as_bytes()
                    .starts_with(&items[start].path.as_bytes()[..deeper])
            {
                end = deeper;
            }
            let bytes = items[start].path.as_bytes();
            let path = RepoPath::new(&bytes[..end]);
            let open = !self.closed.contains(&path);
            self.rows.push(Row::Folder {
                path,
                label: String::from_utf8_lossy(&bytes[prefix..end - 1]).into_owned(),
                items: start..at,
                depth,
                open,
            });
            if open {
                self.level(start..at, end, depth + 1, under);
            }
        }
        let files = files.into_iter();
        self.rows
            .extend(files.map(|item| Row::File { item, depth, under }));
    }
}

/// Where the next folder's name in the item's path ends, after its `/`. An untracked directory
/// ends in `/` itself, and is an item, not a folder.
fn folder_end(item: &FileItem, prefix: usize) -> Option<usize> {
    let bytes = item.path.as_bytes();
    let slash = bytes[prefix..].iter().position(|b| *b == b'/')?;
    let end = prefix + slash + 1;
    (end < bytes.len()).then_some(end)
}

/// Where `path` is among `items`, which are sorted: the file itself, all that is in it if it is a
/// directory, or the untracked directory it is in.
pub(super) fn places(items: &[FileItem], path: &RepoPath) -> Range<usize> {
    let bytes = path.as_bytes();
    let from = |path: &[u8]| items.partition_point(|item| item.path.as_bytes() < path);
    let start = from(bytes);
    let own = |item: &&FileItem| {
        item.path == *path || bytes.ends_with(b"/") && item.path.as_bytes().starts_with(bytes)
    };
    let count = items[start..].iter().take_while(own).count();
    if count > 0 {
        return start..start + count;
    }
    let slashes = (0..bytes.len()).filter(|at| bytes[*at] == b'/');
    slashes
        .map(|slash| &bytes[..=slash])
        .find_map(|directory| {
            let at = from(directory);
            let found = items.get(at)?.path.as_bytes() == directory;
            found.then_some(at..at + 1)
        })
        .unwrap_or(start..start)
}

/// A path's folder, without its last `/`, and the name in it.
pub(super) fn split(path: &RepoPath) -> (String, String) {
    let bytes = path.as_bytes();
    let body = bytes.strip_suffix(b"/").unwrap_or(bytes);
    match body.iter().rposition(|b| *b == b'/') {
        Some(slash) => (
            String::from_utf8_lossy(&bytes[..slash]).into_owned(),
            String::from_utf8_lossy(&bytes[slash + 1..]).into_owned(),
        ),
        None => (String::new(), path.to_string()),
    }
}
