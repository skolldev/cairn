//! The sidebar's rows: the Refs Snapshot as a tree of sections, remote groups and folders,
//! flattened through the collapse state and the filter into the rows a list draws.

use std::collections::HashSet;
use std::ops::Range;

use cairn_repo::{Head, Oid, RefEntry, RefName, Refs, StashRef, Submodule, Upstream, Worktree};

use crate::recent::repo_name;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Local,
    Remotes,
    Tags,
    Stashes,
    /// Shown while there is more than one.
    Worktrees,
    /// Shown while there are any.
    Submodules,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Local => "Local",
            Section::Remotes => "Remotes",
            Section::Tags => "Tags",
            Section::Stashes => "Stashes",
            Section::Worktrees => "Worktrees",
            Section::Submodules => "Submodules",
        }
    }

    /// Whether it is left out with nothing in it: most repositories never have one.
    fn is_rare(self) -> bool {
        matches!(self, Section::Worktrees | Section::Submodules)
    }

    pub fn id(self) -> String {
        format!("section:{}", self.title())
    }
}

/// One row of the sidebar. Its [`Row::id`] is what later actions hang on.
#[derive(Clone, Debug)]
pub enum Row {
    Section {
        section: Section,
        /// Refs in the section, or while filtering, refs that match.
        count: usize,
        open: bool,
    },
    /// A remote's group or a folder made by a `/` in names.
    Folder {
        /// The ref name prefix it stands for, ending in `/`: `refs/heads/feature/`.
        prefix: String,
        label: String,
        depth: usize,
        open: bool,
        /// How many refs are in it, or while filtering, how many match.
        count: usize,
    },
    Ref {
        name: RefName,
        label: String,
        depth: usize,
        current: bool,
        /// What the ref points at.
        target: Oid,
        /// The commit it leads to: the target, or the commit under a tag object.
        commit: Oid,
        /// A local branch's upstream.
        upstream: Option<Upstream>,
    },
    Stash {
        index: usize,
        message: String,
        target: Oid,
    },
    Worktree(Worktree),
    Submodule(Submodule),
}

impl Row {
    /// The full ref name for a ref, its prefix for a folder, `stash@{n}` for a stash,
    /// `section:<title>` for a section header, and `worktree:` or `submodule:` before a path.
    pub fn id(&self) -> String {
        match self {
            Row::Section { section, .. } => section.id(),
            Row::Folder { prefix, .. } => prefix.clone(),
            Row::Ref { name, .. } => name.as_str().to_owned(),
            Row::Stash { index, .. } => stash_name(*index),
            Row::Worktree(worktree) => format!("worktree:{}", worktree.path.display()),
            Row::Submodule(submodule) => format!("submodule:{}", submodule.path),
        }
    }

    /// The commit it leads to, if it leads to one.
    pub fn commit(&self) -> Option<&Oid> {
        match self {
            Row::Ref { commit, .. } => Some(commit),
            Row::Stash { target, .. } => Some(target),
            Row::Worktree(worktree) => worktree.head.as_ref(),
            Row::Section { .. } | Row::Folder { .. } | Row::Submodule(_) => None,
        }
    }

    /// The full name of the ref it stands for, if it is one.
    pub fn name(&self) -> Option<&RefName> {
        match self {
            Row::Ref { name, .. } => Some(name),
            _ => None,
        }
    }

    /// The name of the remote whose group it is, if it is one. A folder in a remote's branches
    /// looks the same, so only a configured name says which it is.
    pub fn remote_prefix(&self) -> Option<&str> {
        match self {
            Row::Folder { prefix, .. } => prefix.strip_prefix("refs/remotes/")?.strip_suffix('/'),
            _ => None,
        }
    }

    pub fn stash(&self) -> Option<StashRef> {
        match self {
            Row::Stash { index, target, .. } => Some(StashRef {
                index: *index,
                target: target.clone(),
            }),
            _ => None,
        }
    }

    /// How deep it is under its section, and `None` for the section itself.
    pub fn depth(&self) -> Option<usize> {
        match self {
            Row::Section { .. } => None,
            Row::Folder { depth, .. } | Row::Ref { depth, .. } => Some(*depth),
            Row::Stash { .. } | Row::Worktree(_) | Row::Submodule(_) => Some(0),
        }
    }

    /// The short name of the local branch it stands for, if it is one.
    pub fn local_branch(&self) -> Option<String> {
        match self {
            Row::Ref { name, .. } if name.is_local_branch() => Some(name.short().to_owned()),
            _ => None,
        }
    }

    /// The full name of the remote-tracking branch it stands for, if it is one.
    pub fn remote_branch(&self) -> Option<RefName> {
        match self {
            Row::Ref { name, .. } if name.is_remote_branch() => Some(name.clone()),
            _ => None,
        }
    }

    /// Whether clicking it opens or closes something.
    pub fn toggles(&self) -> bool {
        matches!(self, Row::Section { .. } | Row::Folder { .. })
    }
}

/// The part of `label` that the filter `needle` found. `label` is the end of `whole`, the name that
/// the filter looks in, but for the `/` after a folder's: a match can lie outside it, or only
/// partly in it.
pub fn matched(label: &str, whole: &str, needle: &str) -> Option<Range<usize>> {
    if needle.is_empty() {
        return None;
    }
    let (lower, needle) = (whole.to_lowercase(), needle.to_lowercase());
    // Some letters are longer in lowercase, and then the places are no longer the same.
    if lower.len() != whole.len() {
        return None;
    }
    let end = whole.strip_suffix('/').unwrap_or(whole).len();
    let start = end.checked_sub(label.len())?;
    let found = lower
        .match_indices(&needle)
        .map(|(at, _)| at.max(start)..(at + needle.len()).min(end))
        .find(|found| found.start < found.end)?;
    let found = found.start - start..found.end - start;
    label.get(found.clone()).map(|_| found)
}

fn stash_name(index: usize) -> String {
    format!("stash@{{{index}}}")
}

enum Node {
    Folder {
        prefix: String,
        label: String,
        children: Vec<Node>,
    },
    Ref {
        name: RefName,
        label: String,
        /// The short name, lowercased, that the filter matches against.
        haystack: String,
        target: Oid,
        commit: Oid,
        upstream: Option<Upstream>,
    },
    Stash {
        index: usize,
        message: String,
        target: Oid,
        haystack: String,
    },
    Worktree {
        worktree: Worktree,
        haystack: String,
    },
    Submodule {
        submodule: Submodule,
        haystack: String,
    },
}

impl Node {
    /// How many refs are in it.
    fn count(&self) -> usize {
        match self {
            Node::Folder { children, .. } => children.iter().map(Node::count).sum(),
            _ => 1,
        }
    }
}

/// The refs as a tree, built once per Snapshot.
pub struct Tree {
    sections: [(Section, Vec<Node>, usize); 6],
    current: Option<RefName>,
}

impl Tree {
    /// `remotes` are the configured ones: one without a remote-tracking branch, such as one
    /// that was only just added, has a group too.
    pub fn new(
        refs: &Refs,
        configured: &[String],
        worktrees: &[Worktree],
        submodules: &[Submodule],
    ) -> Self {
        let mut local = Vec::new();
        for entry in &refs.local {
            insert(&mut local, "refs/heads/", entry);
        }
        let mut remotes = Vec::new();
        let mut remote_count = 0;
        // A remote's symbolic HEAD names its default branch, and isn't a branch itself.
        for entry in refs.remote.iter().filter(|entry| entry.symref.is_none()) {
            let Some(rest) = entry.name.as_str().strip_prefix("refs/remotes/") else {
                continue;
            };
            let Some((remote, _)) = rest.split_once('/') else {
                continue;
            };
            let prefix = format!("refs/remotes/{remote}/");
            let group = folder(&mut remotes, &prefix, remote);
            insert(group, &prefix, entry);
            remote_count += 1;
        }
        for remote in configured {
            let prefix = format!("refs/remotes/{remote}/");
            let shown = |node: &Node| match node {
                Node::Folder { prefix: other, .. } => prefix.starts_with(other.as_str()),
                _ => false,
            };
            if !remotes.iter().any(shown) {
                remotes.push(Node::Folder {
                    prefix: prefix.clone(),
                    label: remote.clone(),
                    children: Vec::new(),
                });
            }
        }
        let mut tags = Vec::new();
        for entry in &refs.tags {
            insert(&mut tags, "refs/tags/", entry);
        }
        let stashes = refs
            .stashes
            .iter()
            .enumerate()
            .map(|(index, stash)| Node::Stash {
                index,
                message: stash.message.clone(),
                target: stash.target.clone(),
                haystack: format!("{} {}", stash_name(index), stash.message.to_lowercase()),
            })
            .collect();
        let worktree_nodes = worktrees
            .iter()
            .map(|worktree| Node::Worktree {
                haystack: format!(
                    "{} {}",
                    repo_name(&worktree.path),
                    worktree.branch.as_ref().map_or("", RefName::short)
                )
                .to_lowercase(),
                worktree: worktree.clone(),
            })
            .collect();
        let submodule_nodes = submodules
            .iter()
            .map(|submodule| Node::Submodule {
                haystack: submodule.path.to_str_lossy().to_lowercase(),
                submodule: submodule.clone(),
            })
            .collect();
        let current = match &refs.head {
            Head::Branch { name, .. } => Some(name.clone()),
            Head::Detached { .. } => None,
        };
        Self {
            sections: [
                (Section::Local, local, refs.local.len()),
                (Section::Remotes, remotes, remote_count),
                (Section::Tags, tags, refs.tags.len()),
                (Section::Stashes, stashes, refs.stashes.len()),
                (Section::Worktrees, worktree_nodes, worktrees.len()),
                (Section::Submodules, submodule_nodes, submodules.len()),
            ],
            current,
        }
    }

    /// The branch HEAD is on, if it is on one.
    pub fn current(&self) -> Option<&RefName> {
        self.current.as_ref()
    }

    /// The rows to draw. `closed` holds the ids of closed sections and folders, and is
    /// ignored while `filter` is set: then every row leading to a match is open, and a section
    /// without one is left out.
    pub fn rows(&self, closed: &HashSet<String>, filter: &str) -> Vec<Row> {
        let needle = filter.to_lowercase();
        let mut rows = Vec::new();
        for (section, nodes, count) in &self.sections {
            if section.is_rare() && nodes.is_empty() {
                continue;
            }
            if needle.is_empty() {
                let open = !closed.contains(&section.id());
                rows.push(Row::Section {
                    section: *section,
                    count: *count,
                    open,
                });
                if open {
                    self.push_all(&mut rows, nodes, 0, closed);
                }
            } else {
                let header = rows.len();
                rows.push(Row::Section {
                    section: *section,
                    count: 0,
                    open: true,
                });
                let matches = self.push_matches(&mut rows, nodes, 0, &needle);
                if matches == 0 {
                    rows.truncate(header);
                } else if let Row::Section { count, .. } = &mut rows[header] {
                    *count = matches;
                }
            }
        }
        rows
    }

    fn push_all(
        &self,
        rows: &mut Vec<Row>,
        nodes: &[Node],
        depth: usize,
        closed: &HashSet<String>,
    ) {
        for node in nodes {
            match node {
                Node::Folder {
                    prefix,
                    label,
                    children,
                } => {
                    let open = !closed.contains(prefix);
                    rows.push(Row::Folder {
                        prefix: prefix.clone(),
                        label: label.clone(),
                        depth,
                        open,
                        count: node.count(),
                    });
                    if open {
                        self.push_all(rows, children, depth + 1, closed);
                    }
                }
                _ => rows.push(self.leaf(node, depth)),
            }
        }
    }

    /// Pushes the matching refs under `nodes` with the folders that lead to them, and
    /// returns how many refs matched.
    fn push_matches(
        &self,
        rows: &mut Vec<Row>,
        nodes: &[Node],
        depth: usize,
        needle: &str,
    ) -> usize {
        let mut matches = 0;
        for node in nodes {
            match node {
                Node::Folder {
                    prefix,
                    label,
                    children,
                } => {
                    let at = rows.len();
                    rows.push(Row::Folder {
                        prefix: prefix.clone(),
                        label: label.clone(),
                        depth,
                        open: true,
                        count: 0,
                    });
                    let inside = self.push_matches(rows, children, depth + 1, needle);
                    if inside == 0 {
                        rows.truncate(at);
                    } else if let Row::Folder { count, .. } = &mut rows[at] {
                        *count = inside;
                    }
                    matches += inside;
                }
                Node::Ref { haystack, .. }
                | Node::Stash { haystack, .. }
                | Node::Worktree { haystack, .. }
                | Node::Submodule { haystack, .. } => {
                    if haystack.contains(needle) {
                        rows.push(self.leaf(node, depth));
                        matches += 1;
                    }
                }
            }
        }
        matches
    }

    fn leaf(&self, node: &Node, depth: usize) -> Row {
        match node {
            Node::Ref {
                name,
                label,
                target,
                commit,
                upstream,
                ..
            } => Row::Ref {
                name: name.clone(),
                label: label.clone(),
                depth,
                current: self.current.as_ref() == Some(name),
                target: target.clone(),
                commit: commit.clone(),
                upstream: upstream.clone(),
            },
            Node::Stash {
                index,
                message,
                target,
                ..
            } => Row::Stash {
                index: *index,
                message: message.clone(),
                target: target.clone(),
            },
            Node::Worktree { worktree, .. } => Row::Worktree(worktree.clone()),
            Node::Submodule { submodule, .. } => Row::Submodule(submodule.clone()),
            Node::Folder { .. } => unreachable!("a folder isn't a leaf"),
        }
    }
}

/// Inserts `entry` under `nodes`, which stand for the names starting with `prefix`. Each
/// `/` after the prefix opens a folder.
fn insert(nodes: &mut Vec<Node>, prefix: &str, entry: &RefEntry) {
    let name = entry.name.as_str();
    let Some(rest) = name.strip_prefix(prefix) else {
        return;
    };
    let mut nodes = nodes;
    let mut folder_prefix = prefix.to_owned();
    let mut segments = rest.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segments.peek().is_none() {
            nodes.push(Node::Ref {
                name: entry.name.clone(),
                label: segment.to_owned(),
                haystack: entry.name.short().to_lowercase(),
                target: entry.target.clone(),
                commit: entry.peeled.as_ref().unwrap_or(&entry.target).clone(),
                upstream: entry.upstream.clone(),
            });
            return;
        }
        folder_prefix.push_str(segment);
        folder_prefix.push('/');
        nodes = folder(nodes, &folder_prefix, segment);
    }
}

/// The children of the folder for `prefix`, made last in `nodes` if it isn't already.
/// Git sorts refs by name, so the names under one prefix arrive together, and only the
/// last node can be that folder.
fn folder<'a>(nodes: &'a mut Vec<Node>, prefix: &str, label: &str) -> &'a mut Vec<Node> {
    let is_last = matches!(nodes.last(), Some(Node::Folder { prefix: last, .. }) if last == prefix);
    if !is_last {
        nodes.push(Node::Folder {
            prefix: prefix.to_owned(),
            label: label.to_owned(),
            children: Vec::new(),
        });
    }
    match nodes.last_mut() {
        Some(Node::Folder { children, .. }) => children,
        _ => unreachable!("the folder was just made"),
    }
}
