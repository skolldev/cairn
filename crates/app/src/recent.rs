//! The recent repositories: the ones that opened, newest first, kept in a small text file in
//! the user's app-data folder so the list survives a restart. A repository joins the list
//! once its Open succeeds, never when it is chosen, and leaves only when the user removes it.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cairn_repo::{RefsSnapshot, repository_around};
use gpui::{
    Context, EventEmitter, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{IconName, Sizable};

use crate::app_data;
use crate::quit::TabId;
use crate::theme::ActivePalette;

/// How many repositories the list keeps.
pub const KEPT: usize = 20;

/// The file's first line. A file without it isn't one of ours, and reads as an empty list.
const HEADER: &str = "# Cairn recent repositories, newest first. One path per line.";

/// A repository that opened, by its worktree root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    pub path: PathBuf,
    /// When it last opened. Unknown in a list from a Cairn that didn't record it.
    pub opened: Option<SystemTime>,
}

/// The list, and the file it is kept in. Without a file it lives only as long as the window.
pub struct RecentRepos {
    file: Option<PathBuf>,
    entries: Vec<Recent>,
}

impl RecentRepos {
    /// Reads the list from `file`. A missing, unreadable or corrupt file is an empty list,
    /// never a failed launch.
    pub fn load(file: Option<PathBuf>) -> Self {
        let entries = file.as_deref().map(read).unwrap_or_default();
        Self { file, entries }
    }

    /// Where the list is kept, in the app-data folder.
    pub fn default_file() -> Option<PathBuf> {
        Some(app_data::dir()?.join("recent-repos.txt"))
    }

    pub fn entries(&self) -> &[Recent] {
        &self.entries
    }

    /// Puts the repository at `root` at the top.
    pub fn record(&mut self, root: PathBuf) {
        self.entries.retain(|entry| entry.path != root);
        self.entries.insert(
            0,
            Recent {
                path: root,
                opened: Some(SystemTime::now()),
            },
        );
        self.entries.truncate(KEPT);
        self.save();
    }

    pub fn remove(&mut self, path: &Path) {
        self.entries.retain(|entry| entry.path != path);
        self.save();
    }

    fn save(&self) {
        if let Some(file) = &self.file {
            app_data::write(file, print(&self.entries));
        }
    }
}

fn read(file: &Path) -> Vec<Recent> {
    let Some(text) = app_data::read(file) else {
        return Vec::new();
    };
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        tracing::warn!(file = %file.display(), "recent repositories file not recognised; starting empty");
        return Vec::new();
    }
    let mut entries: Vec<Recent> = Vec::new();
    for line in lines {
        // The time is seconds since 1970, then a tab. A line without one is an older Cairn's.
        let timed = line
            .split_once('\t')
            .and_then(|(seconds, path)| Some((seconds.parse::<u64>().ok()?, path)));
        let (opened, path) = match timed {
            Some((seconds, path)) => (UNIX_EPOCH.checked_add(Duration::from_secs(seconds)), path),
            None => (None, line),
        };
        let path = PathBuf::from(path);
        let listed = entries.iter().any(|entry| entry.path == path);
        if path.is_absolute() && !listed && entries.len() < KEPT {
            entries.push(Recent { path, opened });
        }
    }
    entries
}

fn print(entries: &[Recent]) -> String {
    let mut text = format!("{HEADER}\n");
    for entry in entries {
        // A path that isn't UTF-8, or has a line break in it, can't be written as a line of
        // text. Such a repository just isn't remembered.
        let Some(path) = entry
            .path
            .to_str()
            .filter(|path| !path.contains(['\n', '\r']))
        else {
            continue;
        };
        if let Some(since) = entry
            .opened
            .and_then(|opened| opened.duration_since(UNIX_EPOCH).ok())
        {
            text.push_str(&format!("{}\t", since.as_secs()));
        }
        text.push_str(path);
        text.push('\n');
    }
    text
}

/// The worktree root of a repository that opened from `opened`: absolute, with symlinks
/// resolved, and the worktree rather than its `.git` folder, so one repository is one entry
/// however it was named. Asks the disk, so not for the UI thread.
pub fn worktree_root(opened: &Path) -> PathBuf {
    let path = std::fs::canonicalize(opened)
        .map(without_verbatim_prefix)
        .or_else(|_| std::path::absolute(opened))
        .unwrap_or_else(|_| opened.to_path_buf());
    match path.parent() {
        Some(worktree) if path.file_name().is_some_and(|name| name == ".git") => {
            worktree.to_path_buf()
        }
        _ => path,
    }
}

/// `path` without the `\\?\` that Windows' `canonicalize` puts before a drive path, which
/// git can't use and nobody wants to read. A path that needs it, such as a UNC one, keeps it.
fn without_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next()
            && let Prefix::VerbatimDisk(_) = prefix.kind()
            && let Some(plain) = path.to_str().and_then(|p| p.strip_prefix(r"\\?\"))
        {
            return PathBuf::from(plain);
        }
    }
    path
}

/// The folder's own name, as the user calls the repository.
pub fn repo_name(path: &Path) -> SharedString {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned().into(),
        None => path.display().to_string().into(),
    }
}

/// The folder it is in, with the user's home folder as `~`.
pub fn parent_shown(path: &Path) -> SharedString {
    let Some(parent) = path.parent() else {
        return SharedString::default();
    };
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    match home
        .map(PathBuf::from)
        .and_then(|home| parent.strip_prefix(home).ok().map(Path::to_owned))
    {
        Some(below) if below.as_os_str().is_empty() => "~".into(),
        Some(below) => format!("~{}{}", std::path::MAIN_SEPARATOR, below.display()).into(),
        None => parent.display().to_string().into(),
    }
}

/// How long ago, in the one unit that says it best.
pub fn ago(then: SystemTime, now: SystemTime) -> String {
    let minutes = now.duration_since(then).unwrap_or_default().as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "just now".to_owned(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        1440..43_200 => (minutes / 1440, "day"),
        43_200..525_600 => (minutes / 43_200, "month"),
        _ => (minutes / 525_600, "year"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

/// The user chose this recent repository to open.
pub struct OpenRecent(pub PathBuf);

/// A tab's Open succeeded, for the repository with this worktree root.
pub struct Opened {
    pub tab: TabId,
    pub root: PathBuf,
}

/// A tab opened a folder inside the repository with this worktree root. git can read one from
/// there, but its paths and its watcher belong to the root, so that is what to open.
pub struct OpenedInside {
    pub tab: TabId,
    pub root: PathBuf,
}

/// The list as the user sees it: on the welcome page, and under the repository's name.
pub struct RecentView {
    repos: RecentRepos,
    /// The path each tab's newest Open named, until its Refs Snapshot is shown. Only that
    /// Snapshot, if Ok, records it: a refresh of the repository open before can't.
    awaiting: BTreeMap<TabId, PathBuf>,
    /// The entries whose folder isn't there, as of the last look.
    missing: HashSet<PathBuf>,
    menu_open: bool,
}

/// Where a list is drawn. Each place has its own selectors, since both can show at once.
#[derive(Clone, Copy)]
pub enum Place {
    Empty,
    Menu,
}

impl Place {
    fn prefix(self) -> &'static str {
        match self {
            Place::Empty => "recent:empty",
            Place::Menu => "recent:menu",
        }
    }
}

impl RecentView {
    pub fn new(repos: RecentRepos) -> Self {
        Self {
            repos,
            awaiting: BTreeMap::new(),
            missing: HashSet::new(),
            menu_open: false,
        }
    }

    pub fn entries(&self) -> &[Recent] {
        self.repos.entries()
    }

    /// A tab is sending an Open of `path`.
    pub fn opening(&mut self, tab: TabId, path: PathBuf) {
        self.awaiting.insert(tab, path);
    }

    /// The tab's sidebar now shows `refs`. If it answers the Open being awaited, that Open has
    /// succeeded or failed, and only success records it.
    pub fn refs_shown(&mut self, tab: TabId, refs: &RefsSnapshot, cx: &mut Context<Self>) {
        if self.awaiting.get(&tab) != Some(&refs.workdir) {
            return;
        }
        self.awaiting.remove(&tab);
        if refs.result.is_ok() {
            let opened = refs.workdir.clone();
            let found = cx.background_executor().spawn(async move {
                let at = worktree_root(&opened);
                let root = repository_around(&at).map_or(at.clone(), |root| worktree_root(&root));
                (at == root, root)
            });
            cx.spawn(async move |this, cx| {
                let (at_root, root) = found.await;
                let _ = this.update(cx, |this, cx| {
                    if at_root {
                        this.repos.record(root.clone());
                        cx.emit(Opened { tab, root });
                        cx.notify();
                    } else {
                        cx.emit(OpenedInside { tab, root });
                    }
                });
            })
            .detach();
        }
    }

    pub fn set_menu_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.menu_open = open;
        if open {
            self.look_for_missing(cx);
        }
        cx.notify();
    }

    pub fn menu_open(&self) -> bool {
        self.menu_open
    }

    /// Finds out which entries' folders are gone, to say so before the user picks one.
    pub fn look_for_missing(&self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.entries().iter().map(|e| e.path.clone()).collect();
        let missing = cx.background_executor().spawn(async move {
            paths
                .into_iter()
                .filter(|path| matches!(path.try_exists(), Ok(false)))
                .collect::<HashSet<_>>()
        });
        cx.spawn(async move |this, cx| {
            let missing = missing.await;
            let _ = this.update(cx, |this, cx| {
                if this.missing != missing {
                    this.missing = missing;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn choose(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.menu_open = false;
        cx.emit(OpenRecent(path));
        cx.notify();
    }

    fn remove(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.repos.remove(path);
        cx.notify();
    }

    /// The list, drawn at `place`.
    pub fn list(&self, place: Place, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let prefix = place.prefix();
        let palette = cx.palette().clone();
        let now = SystemTime::now();
        let mut list = div().flex().flex_col();
        if self.repos.entries().is_empty() {
            return list.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(palette.muted)
                    .child("No recent repositories yet."),
            );
        }
        for (ix, entry) in self.repos.entries().iter().enumerate() {
            let path = entry.path.display().to_string();
            let missing = self.missing.contains(&entry.path);
            let detail: SharedString = if missing {
                "Folder not found".into()
            } else {
                let opened = entry.opened.map(|opened| ago(opened, now));
                opened.unwrap_or_default().into()
            };
            let open = entry.path.clone();
            let remove = entry.path.clone();
            let group = SharedString::from(format!("{prefix}:{ix}"));
            list = list.child(
                div()
                    .group(group.clone())
                    .relative()
                    .child(
                        div()
                            .id(SharedString::from(format!("{prefix}:open:{path}")))
                            .debug_selector(|| format!("{prefix}:open:{path}"))
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .pl_2()
                            .pr(px(30.))
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(|style| style.bg(palette.row_hover))
                            .focus_visible(|style| style.bg(palette.row_selected))
                            .active(|style| style.bg(palette.row_selected))
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.choose(open.clone(), cx)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .max_w(px(260.))
                                    .truncate()
                                    .when(missing, |this| this.text_color(palette.muted))
                                    .child(repo_name(&entry.path)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(palette.muted)
                                    .child(parent_shown(&entry.path)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(if missing {
                                        palette.warning
                                    } else {
                                        palette.muted
                                    })
                                    .child(detail),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(3.))
                            .right(px(4.))
                            .opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                            .child(
                                Button::new(SharedString::from(format!("{prefix}:remove:{path}")))
                                    .debug_selector(|| format!("{prefix}:remove:{path}"))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip("Remove from this list")
                                    .on_click(
                                        cx.listener(move |view, _, _, cx| view.remove(&remove, cx)),
                                    ),
                            ),
                    ),
            );
        }
        list
    }
}

impl EventEmitter<OpenRecent> for RecentView {}
impl EventEmitter<Opened> for RecentView {}
impl EventEmitter<OpenedInside> for RecentView {}
