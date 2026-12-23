//! What a file list draws, row by row: the files as they come, or under their folders.

use std::collections::HashSet;
use std::ops::Range;

use cairn_repo::RepoPath;

use super::FileItem;

#[derive(Clone, Debug)]
pub(super) enum Row {
    /// A file, by its place among the items.
    File { item: usize, depth: usize },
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
}

/// A row that stays itself when the rows around it change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Key {
    File(RepoPath),
    Folder(RepoPath),
}

impl Row {
    pub(super) fn key(&self, items: &[FileItem]) -> Key {
        match self {
            Row::File { item, .. } => Key::File(items[*item].path.clone()),
            Row::Folder { path, .. } => Key::Folder(path.clone()),
        }
    }

    pub(super) fn is(&self, key: &Key, items: &[FileItem]) -> bool {
        match (self, key) {
            (Row::File { item, .. }, Key::File(path)) => items[*item].path == *path,
            (Row::Folder { path, .. }, Key::Folder(key)) => path == key,
            _ => false,
        }
    }

    pub(super) fn depth(&self) -> usize {
        match self {
            Row::File { depth, .. } | Row::Folder { depth, .. } => *depth,
        }
    }

    /// The items it stands for: a file, or all of a folder's.
    pub(super) fn items(&self) -> Range<usize> {
        match self {
            Row::File { item, .. } => *item..item + 1,
            Row::Folder { items, .. } => items.clone(),
        }
    }
}

pub(super) fn flat(items: &[FileItem]) -> Vec<Row> {
    (0..items.len())
        .map(|item| Row::File { item, depth: 0 })
        .collect()
}

/// `items` under their folders, each folder before the files beside it. They come sorted by
/// path, so what is in one folder is always together.
pub(super) fn tree(items: &[FileItem], closed: &HashSet<RepoPath>) -> Vec<Row> {
    let mut rows = Vec::with_capacity(items.len());
    level(items, 0..items.len(), 0, 0, closed, &mut rows);
    rows
}

/// The rows of `range`, whose paths all start with the same `prefix` bytes.
fn level(
    items: &[FileItem],
    range: Range<usize>,
    prefix: usize,
    depth: usize,
    closed: &HashSet<RepoPath>,
    rows: &mut Vec<Row>,
) {
    let mut files = Vec::new();
    let mut at = range.start;
    while at < range.end {
        let Some(mut end) = folder_end(&items[at], prefix) else {
            files.push(at);
            at += 1;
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
        let open = !closed.contains(&path);
        rows.push(Row::Folder {
            path,
            label: String::from_utf8_lossy(&bytes[prefix..end - 1]).into_owned(),
            items: start..at,
            depth,
            open,
        });
        if open {
            level(items, start..at, end, depth + 1, closed, rows);
        }
    }
    rows.extend(files.into_iter().map(|item| Row::File { item, depth }));
}

/// Where the next folder's name in the item's path ends, after its `/`. An untracked directory
/// ends in `/` itself, and is an item, not a folder.
fn folder_end(item: &FileItem, prefix: usize) -> Option<usize> {
    let bytes = item.path.as_bytes();
    let slash = bytes[prefix..].iter().position(|b| *b == b'/')?;
    let end = prefix + slash + 1;
    (end < bytes.len()).then_some(end)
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
