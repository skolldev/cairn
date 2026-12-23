//! The refs at each commit, as the badges its row shows.

use std::collections::HashMap;

use cairn_repo::{Head, Oid, RefEntry, RefName, Refs, StashRef};
use gpui::SharedString;

use super::commits::Key;

/// In the order a row shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The branch HEAD is on, or HEAD itself when it is detached.
    Current,
    Local,
    Remote,
    Tag,
    Stash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Badge {
    pub kind: Kind,
    pub label: SharedString,
    /// The ref it stands for. `None` for a detached HEAD and a stash.
    pub name: Option<RefName>,
    /// The remote-tracking branches a local branch is level with, shown in its badge instead of
    /// in their own.
    pub level_with: Vec<RefName>,
    pub stash: Option<StashRef>,
}

impl Badge {
    fn new(kind: Kind, name: &RefName) -> Self {
        Self {
            kind,
            label: name.short().to_owned().into(),
            name: Some(name.clone()),
            level_with: Vec::new(),
            stash: None,
        }
    }

    /// What the badge says when there is room to say it all.
    pub fn description(&self) -> String {
        let label = &self.label;
        let mut text = match self.kind {
            Kind::Current if self.name.is_none() => "HEAD, detached from any branch".to_owned(),
            Kind::Current => format!("{label}, the current branch"),
            Kind::Local => format!("{label}, a local branch"),
            Kind::Remote => format!("{label}, a remote branch"),
            Kind::Tag => format!("{label}, a tag"),
            Kind::Stash => format!("{label}, a stash"),
        };
        if !self.level_with.is_empty() {
            let names: Vec<&str> = self.level_with.iter().map(RefName::short).collect();
            text.push_str(&format!("\nLevel with {}", names.join(", ")));
        }
        text
    }
}

/// The badges of every commit a ref points at.
#[derive(Default)]
pub struct Badges(HashMap<Key, Vec<Badge>>);

impl Badges {
    pub fn new(refs: &Refs) -> Self {
        let mut all = Self::default();
        let current = match &refs.head {
            Head::Branch { name, .. } => Some(name),
            Head::Detached { target } => {
                all.at(target).push(Badge {
                    kind: Kind::Current,
                    label: "HEAD".into(),
                    name: None,
                    level_with: Vec::new(),
                    stash: None,
                });
                None
            }
        };
        for entry in &refs.local {
            let kind = if current == Some(&entry.name) {
                Kind::Current
            } else {
                Kind::Local
            };
            all.at(commit(entry)).push(Badge::new(kind, &entry.name));
        }
        for entry in &refs.remote {
            // `origin/HEAD` only names another branch that has a badge of its own.
            if entry.symref.is_some() {
                continue;
            }
            let badges = all.at(commit(entry));
            match badges.iter_mut().find(|b| belongs(entry, b, refs)) {
                Some(local) => local.level_with.push(entry.name.clone()),
                None => badges.push(Badge::new(Kind::Remote, &entry.name)),
            }
        }
        for entry in &refs.tags {
            all.at(commit(entry))
                .push(Badge::new(Kind::Tag, &entry.name));
        }
        for (index, stash) in refs.stashes.iter().enumerate() {
            all.at(&stash.target).push(Badge {
                kind: Kind::Stash,
                label: format!("stash@{{{index}}}").into(),
                name: None,
                level_with: Vec::new(),
                stash: Some(StashRef {
                    index,
                    target: stash.target.clone(),
                }),
            });
        }
        for badges in all.0.values_mut() {
            badges.sort_by_key(|badge| badge.kind);
        }
        all
    }

    fn at(&mut self, commit: &Oid) -> &mut Vec<Badge> {
        self.0.entry(Key::of(commit)).or_default()
    }

    pub fn get(&self, commit: &Key) -> &[Badge] {
        self.0.get(commit).map_or(&[], Vec::as_slice)
    }
}

/// The commit a ref leads to.
fn commit(entry: &RefEntry) -> &Oid {
    entry.peeled.as_ref().unwrap_or(&entry.target)
}

/// Whether the badge of a local branch stands for this remote-tracking branch too: it is the
/// branch's upstream, or has the same name on its remote.
fn belongs(remote: &RefEntry, badge: &Badge, refs: &Refs) -> bool {
    if !matches!(badge.kind, Kind::Current | Kind::Local) {
        return false;
    }
    let Some(name) = &badge.name else {
        return false;
    };
    let on_remote = remote.name.short().split_once('/').map(|(_, name)| name);
    on_remote == Some(name.short())
        || refs
            .local
            .iter()
            .find(|entry| entry.name == *name)
            .and_then(|entry| entry.upstream.as_ref())
            .is_some_and(|upstream| upstream.name == remote.name)
}

/// How many badges of these widths fit into `room`, when the ones left out leave a `more` badge
/// in their place. The first always counts: it is cut short rather than left out.
pub fn fit(widths: &[f32], more: f32, room: f32) -> usize {
    let mut used = 0.;
    for (at, width) in widths.iter().enumerate() {
        let is_last = at + 1 == widths.len();
        let rest = if is_last { 0. } else { more };
        if at > 0 && used + width + rest > room {
            return at;
        }
        used += width;
    }
    widths.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_repo::{Stash, Upstream};

    fn oid(digit: char) -> Oid {
        Oid::from_hex(digit.to_string().repeat(40))
    }

    fn entry(name: &str, target: char) -> RefEntry {
        RefEntry {
            name: RefName::new(name),
            target: oid(target),
            peeled: None,
            symref: None,
            upstream: None,
        }
    }

    fn refs(head: Head) -> Refs {
        Refs {
            head,
            local: Vec::new(),
            remote: Vec::new(),
            tags: Vec::new(),
            stashes: Vec::new(),
        }
    }

    /// What the row of the commit `digit` shows.
    fn shown(refs: &Refs, digit: char) -> Vec<(Kind, String, Vec<String>)> {
        Badges::new(refs)
            .get(&Key::of(&oid(digit)))
            .iter()
            .map(|b| {
                let level = b.level_with.iter().map(|n| n.short().to_owned()).collect();
                (b.kind, b.label.to_string(), level)
            })
            .collect()
    }

    #[test]
    fn a_branch_level_with_its_remote_is_one_badge() {
        let mut refs = refs(Head::Branch {
            name: RefName::new("refs/heads/main"),
            target: Some(oid('a')),
        });
        let mut topic = entry("refs/heads/topic", 'a');
        topic.upstream = Some(Upstream {
            name: RefName::new("refs/remotes/fork/other-name"),
            target: Some(oid('a')),
        });
        refs.local = vec![entry("refs/heads/main", 'a'), topic];
        let mut origin_head = entry("refs/remotes/origin/HEAD", 'a');
        origin_head.symref = Some(RefName::new("refs/remotes/origin/main"));
        refs.remote = vec![
            entry("refs/remotes/fork/other-name", 'a'),
            origin_head,
            entry("refs/remotes/origin/main", 'a'),
            entry("refs/remotes/origin/topic", 'b'),
            entry("refs/remotes/origin/unrelated", 'a'),
        ];
        assert_eq!(
            shown(&refs, 'a'),
            [
                (Kind::Current, "main".into(), vec!["origin/main".to_owned()]),
                (
                    Kind::Local,
                    "topic".into(),
                    vec!["fork/other-name".to_owned()]
                ),
                (Kind::Remote, "origin/unrelated".into(), vec![]),
            ]
        );
        assert_eq!(
            shown(&refs, 'b'),
            [(Kind::Remote, "origin/topic".into(), vec![])],
            "a remote branch elsewhere keeps its own badge"
        );
    }

    #[test]
    fn a_tag_is_at_the_commit_it_leads_to_and_a_detached_head_comes_first() {
        let mut refs = refs(Head::Detached { target: oid('a') });
        refs.local = vec![entry("refs/heads/main", 'a')];
        let mut tag = entry("refs/tags/v1.0", 'f');
        tag.peeled = Some(oid('a'));
        refs.tags = vec![tag];
        refs.stashes = vec![Stash {
            target: oid('b'),
            message: "WIP on main".into(),
        }];
        let labels: Vec<_> = shown(&refs, 'a').into_iter().map(|b| b.1).collect();
        assert_eq!(labels, ["HEAD", "main", "v1.0"]);
        assert!(shown(&refs, 'f').is_empty());
        assert_eq!(shown(&refs, 'b')[0].1, "stash@{0}");
    }

    #[test]
    fn badges_that_do_not_fit_give_way_to_a_count() {
        assert_eq!(fit(&[50., 50., 50.], 20., 150.), 3, "no count, so all fit");
        assert_eq!(fit(&[50., 50., 50.], 20., 149.), 2);
        assert_eq!(fit(&[50., 50., 50.], 20., 119.), 1);
        assert_eq!(fit(&[500., 50.], 20., 100.), 1, "the first is cut short");
        assert_eq!(fit(&[], 20., 100.), 0);
    }
}
