//! The working tree's panel: the files in conflict, Unstaged with the untracked files among them,
//! Staged, and the box that commits.

mod commit_box;
mod identity;
mod ignore;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod untracked_tests;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_repo::{
    ChangeKind, ChangesSnapshot, CommitSnapshot, DiffBody, DiffRequest, DiffSource, Head,
    InProgress, Intent, JobKind, JobSnapshot, JobState, LocalWrite, PatchTarget, RepoPath, Side,
    UntrackedDirectory, UntrackedInSnapshot, UntrackedSnapshot,
};
use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::label::Label;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{
    Disableable, IconName, Sizable, h_flex, resizable_panel, v_flex, v_resizable,
};

use crate::actions;
use crate::file_list::{self, FileItem, FileList, FileListEvent};
use crate::icons::CAIRN;
use crate::operations::Operations;
use crate::repo_model::RepoModel;
use crate::selection::{SaveFile, Selected, Selection, WorkOnFile};
use crate::theme;
use crate::theme::ActivePalette;
use commit_box::{CommitBox, Counts};

/// The panel's lists, from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    Conflicts,
    Unstaged,
    Staged,
}

pub struct CommitPanel {
    operations: Operations,
    selection: Entity<Selection>,
    staged: Option<Arc<ChangesSnapshot>>,
    unstaged: Option<Arc<ChangesSnapshot>>,
    untracked: Option<Arc<UntrackedSnapshot>>,
    /// The files in the untracked directories that are open.
    untracked_in: Option<Arc<UntrackedInSnapshot>>,
    /// The directories the user opened. One can be gone for now, as while all of it is staged.
    expanded: BTreeSet<RepoPath>,
    /// Those whose files were last asked for.
    asked: Vec<RepoPath>,
    conflicts_list: Entity<FileList>,
    unstaged_list: Entity<FileList>,
    staged_list: Entity<FileList>,
    commit_box: Entity<CommitBox>,
    /// The repository shown, while it isn't being replaced by another.
    workdir: Option<PathBuf>,
    /// The files a Job is moving between the lists, and whether it has ended: the next read
    /// after that says where they went.
    moving: HashMap<RepoPath, bool>,
    /// An untracked file some lines of which are being staged. It can be in neither list for a
    /// moment: gone from the untracked ones, and not yet read among the Unstaged.
    part_staged: Option<RepoPath>,
    /// The list the open file was last in.
    open_in: Option<List>,
    _subscriptions: Vec<Subscription>,
}

impl CommitPanel {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let this = cx.weak_entity();
        let menu = |list: List| {
            let operations = operations.clone();
            let this = this.clone();
            move |menu: PopupMenu,
                  files: &[FileItem],
                  window: &mut Window,
                  cx: &mut Context<PopupMenu>| {
                file_menu(menu, list, files, &operations, &this, window, cx)
            }
        };
        let conflicts_list = cx.new(|cx| {
            let operations = operations.clone();
            let selection = selection.clone();
            FileList::new("conflicts", cx)
                .menu(menu(List::Conflicts))
                .below(px(50.), move |file, width, _, cx| {
                    resolve_buttons(file, width, &operations, &selection, cx)
                })
        });
        let unstaged_list = cx.new(|cx| {
            FileList::new("unstaged", cx)
                .button(IconName::Plus, "Stage (Space)")
                .menu(menu(List::Unstaged))
                .expands()
                .takes_drops()
        });
        let staged_list = cx.new(|cx| {
            FileList::new("staged", cx)
                .button(IconName::Minus, "Unstage (Space)")
                .menu(menu(List::Staged))
                .takes_drops()
        });
        let subscriptions = vec![
            cx.subscribe(&conflicts_list, |this, _, event, cx| {
                this.on_list(List::Conflicts, event, cx);
            }),
            cx.subscribe(&unstaged_list, |this, _, event, cx| {
                this.on_list(List::Unstaged, event, cx);
            }),
            cx.subscribe(&staged_list, |this, _, event, cx| {
                this.on_list(List::Staged, event, cx);
            }),
            cx.observe(&selection, |this, selection, cx| {
                if *selection.read(cx).selected() == Selected::WorkingTree {
                    this.commit_box.read(cx).shown_again();
                }
                this.mark_open(cx);
            }),
            cx.observe(operations.repo(), |this, repo, cx| {
                this.repo_changed(&repo, cx);
            }),
        ];
        Self {
            commit_box: cx.new(|cx| CommitBox::new(operations.clone(), window, cx)),
            operations,
            selection,
            staged: None,
            unstaged: None,
            untracked: None,
            untracked_in: None,
            expanded: BTreeSet::new(),
            asked: Vec::new(),
            conflicts_list,
            unstaged_list,
            staged_list,
            workdir: None,
            moving: HashMap::new(),
            part_staged: None,
            open_in: None,
            _subscriptions: subscriptions,
        }
    }

    /// Writes the message down as it is, before the tab goes.
    pub fn save_draft(&self, cx: &mut Context<Self>) {
        self.commit_box
            .update(cx, |commit_box, cx| commit_box.save_draft(cx));
    }

    pub fn set_staged(&mut self, snapshot: Arc<ChangesSnapshot>, cx: &mut Context<Self>) {
        self.staged = Some(snapshot);
        self.commit_box
            .update(cx, |commit_box, _| commit_box.staged_read());
        self.lists_read(cx);
    }

    pub fn set_unstaged(&mut self, snapshot: Arc<ChangesSnapshot>, cx: &mut Context<Self>) {
        self.unstaged = Some(snapshot);
        self.lists_read(cx);
    }

    pub fn set_untracked(&mut self, snapshot: Arc<UntrackedSnapshot>, cx: &mut Context<Self>) {
        self.untracked = Some(snapshot);
        self.ask_for_directories();
        self.lists_read(cx);
    }

    pub fn set_untracked_in(&mut self, snapshot: Arc<UntrackedInSnapshot>, cx: &mut Context<Self>) {
        self.untracked_in = Some(snapshot);
        self.fill_lists(cx);
        self.follow_open_file(cx);
        cx.notify();
    }

    fn listed_untracked(&self) -> &[RepoPath] {
        let untracked = self.untracked.as_deref().map(|list| &list.result);
        match untracked {
            Some(Ok(paths)) => paths,
            _ => &[],
        }
    }

    /// Asks for the files of the open directories, when those aren't the ones asked for already.
    fn ask_for_directories(&mut self) {
        // Once one of its files is staged git lists the others by themselves, and the directories
        // left in it: those were open too.
        let inner: Vec<RepoPath> = (self.listed_untracked().iter())
            .filter(|path| {
                let path = path.as_bytes();
                let within = |open: &RepoPath| {
                    path.len() > open.as_bytes().len() && path.starts_with(open.as_bytes())
                };
                path.ends_with(b"/") && self.expanded.iter().any(within)
            })
            .cloned()
            .collect();
        self.expanded.extend(inner);
        let open: Vec<RepoPath> = (self.listed_untracked().iter())
            .filter(|path| self.expanded.contains(path))
            .cloned()
            .collect();
        if open != self.asked {
            self.asked = open.clone();
            self.operations.send(Intent::ShowUntrackedIn(open));
        }
    }

    fn expand(&mut self, directory: &RepoPath, open: bool, cx: &mut Context<Self>) {
        if open {
            self.expanded.insert(directory.clone());
        } else {
            self.expanded.remove(directory);
        }
        self.ask_for_directories();
        self.fill_lists(cx);
        self.mark_open(cx);
    }

    /// The files read of an open directory. `None` until they are.
    fn files_in(&self, directory: &RepoPath) -> Option<Result<&UntrackedDirectory, &str>> {
        match &self.untracked_in.as_ref()?.result {
            Ok(directories) => (directories.iter())
                .find(|read| read.path == *directory)
                .map(Ok),
            Err(error) => Some(Err(error)),
        }
    }

    /// The commit an amend asked for, when it is that one.
    pub fn set_commit(&mut self, commit: &CommitSnapshot, cx: &mut Context<Self>) {
        self.commit_box
            .update(cx, |commit_box, cx| commit_box.commit_read(commit, cx));
    }

    /// Hears of a Job before the lists that came with it are shown.
    pub fn expect_moves(&mut self, job: &JobSnapshot, cx: &App) {
        if let JobKind::Write(write) = &job.kind {
            self.note_part_staged(write, &job.state, cx);
        }
    }

    fn note_part_staged(&mut self, write: &LocalWrite, state: &JobState, cx: &App) {
        let LocalWrite::ApplyPart {
            request,
            saw,
            part,
            to: PatchTarget::Stage,
        } = write
        else {
            return;
        };
        let whole = match (part, &saw.body) {
            (cairn_diff::Selection::Hunks(hunks), DiffBody::Text(text)) => {
                hunks.len() == text.hunks.len()
            }
            (cairn_diff::Selection::Lines(_), _) => false,
            _ => true,
        };
        if request.source == DiffSource::Untracked && !whole {
            let failed = matches!(state, JobState::Done(Err(_)) | JobState::Stopped);
            // The lists can be ahead of the Job's last word.
            let item = self.unstaged_list.read(cx).item(&request.path);
            let arrived =
                item.is_some_and(|item| source(List::Unstaged, item) == DiffSource::Unstaged);
            self.part_staged = (!failed && !arrived).then(|| request.path.clone());
        }
    }

    /// Returns whether the Job failed and the panel, on screen now, says so.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) -> bool {
        let said = self
            .commit_box
            .update(cx, |commit_box, cx| commit_box.record_job(job, cx));
        // Again, now that the lists that came with it are shown.
        self.expect_moves(job, cx);
        if let (JobKind::Write(write), JobState::Done(result)) = (&job.kind, &job.state)
            && self.workdir.as_ref() == Some(&job.workdir)
        {
            self.moved(write, result.is_ok(), cx);
        }
        said && *self.selection.read(cx).selected() == Selected::WorkingTree
    }

    /// Commits what is staged with the message in the box, or says there why it can't.
    pub fn commit(&mut self, cx: &mut Context<Self>) {
        self.commit_box
            .update(cx, |commit_box, cx| commit_box.commit(cx));
    }

    /// Turns on Amend, for the user to change HEAD's commit.
    pub fn amend(&mut self, cx: &mut Context<Self>) {
        self.commit_box
            .update(cx, |commit_box, cx| commit_box.set_amend(true, cx));
    }

    /// The message in the box, as it stands.
    #[cfg(test)]
    pub fn message(&self, cx: &App) -> String {
        self.commit_box.read(cx).message(cx)
    }

    pub fn focus_message(&self, window: &mut Window, cx: &mut App) {
        self.commit_box
            .clone()
            .update(cx, |commit_box, cx| commit_box.focus(window, cx));
    }

    /// Stages everything but the files in conflict, which staging would mark as resolved.
    pub fn stage_all(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths(List::Unstaged, cx);
        if paths.is_empty() {
            return;
        }
        let write = if self.conflicts_list.read(cx).items().is_empty() {
            LocalWrite::StageAll
        } else {
            LocalWrite::Stage(paths.clone())
        };
        self.move_files(List::Unstaged, paths, write, cx);
    }

    pub fn unstage_all(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths(List::Staged, cx);
        if !paths.is_empty() {
            self.move_files(List::Staged, paths, LocalWrite::UnstageAll, cx);
        }
    }

    /// Tells the Budget harness what this view shows.
    #[cfg(feature = "measure")]
    pub fn report_to(&self, frame: &mut cairn_budget::probe::Frame) {
        if let Some(staged) = &self.staged {
            frame.staged = staged.generation.get();
        }
        if let Some(unstaged) = &self.unstaged {
            frame.unstaged = unstaged.generation.get();
            if let Ok(changes) = &unstaged.result {
                frame.unstaged_paths = changes.iter().map(|c| c.path.to_string()).collect();
            }
        }
        if let Some(untracked) = &self.untracked {
            frame.untracked = untracked.generation.get();
            if let Ok(paths) = &untracked.result {
                frame.untracked_paths = paths.iter().map(ToString::to_string).collect();
            }
        }
    }

    fn list(&self, list: List) -> &Entity<FileList> {
        match list {
            List::Conflicts => &self.conflicts_list,
            List::Unstaged => &self.unstaged_list,
            List::Staged => &self.staged_list,
        }
    }

    fn paths(&self, list: List, cx: &App) -> Vec<RepoPath> {
        let items = self.list(list).read(cx).items();
        let items = file_list::outermost(items);
        items.map(|item| item.path.clone()).collect()
    }

    /// Another repository's files must not stay on screen while it opens.
    fn repo_changed(&mut self, repo: &Entity<RepoModel>, cx: &mut Context<Self>) {
        let workdir = repo.read(cx).workdir().map(Path::to_owned);
        if workdir.is_none() && self.workdir.is_some() {
            self.staged = None;
            self.unstaged = None;
            self.untracked = None;
            self.untracked_in = None;
            self.expanded.clear();
            self.asked.clear();
            self.moving.clear();
            for list in [&self.unstaged_list, &self.staged_list] {
                list.update(cx, |list, _| list.forget());
            }
            self.open_in = None;
            self.fill_lists(cx);
        }
        self.workdir = workdir;
        cx.notify();
    }

    /// A list was read: shows it, and lets go of the files whose Jobs had ended before.
    fn lists_read(&mut self, cx: &mut Context<Self>) {
        self.moving.retain(|_, ended| !*ended);
        self.fill_lists(cx);
        let moving = &self.moving;
        for list in [&self.unstaged_list, &self.staged_list, &self.conflicts_list] {
            list.update(cx, |list, cx| {
                list.stay(|path| !moving.contains_key(path), cx);
            });
        }
        self.follow_open_file(cx);
        cx.notify();
    }

    fn fill_lists(&mut self, cx: &mut Context<Self>) {
        let changes = |snapshot: &Option<Arc<ChangesSnapshot>>| {
            let changes = snapshot.as_ref().and_then(|s| s.result.as_ref().ok());
            changes.map(Vec::as_slice).unwrap_or_default().to_vec()
        };
        let (conflicts, unstaged): (Vec<_>, Vec<_>) = changes(&self.unstaged)
            .into_iter()
            .partition(|change| change.kind == ChangeKind::Unmerged);
        let mut untracked = Vec::new();
        let mut directories = HashMap::new();
        for path in self.listed_untracked() {
            untracked.push(path.clone());
            if !self.expanded.contains(path) {
                continue;
            }
            let read = self.files_in(path);
            if let Some(Ok(directory)) = read {
                untracked.extend(directory.files.iter().cloned());
            }
            directories.insert(path.clone(), note(read));
        }
        let mut unstaged: Vec<FileItem> = unstaged.iter().map(FileItem::from).collect();
        unstaged.extend(untracked.into_iter().map(FileItem::untracked));
        unstaged.sort_by(|a, b| a.path.cmp(&b.path));
        let staged: Vec<FileItem> = changes(&self.staged)
            .iter()
            // A path in conflict is in both lists, and only the section on top can settle it.
            .filter(|change| change.kind != ChangeKind::Unmerged)
            .map(FileItem::from)
            .collect();
        let conflicts: Vec<FileItem> = conflicts.iter().map(FileItem::from).collect();
        let unstaged_list = self.unstaged_list.clone();
        unstaged_list.update(cx, |list, cx| {
            list.set_directories(directories, cx);
            list.set_items(std::mem::take(&mut unstaged), cx);
        });
        let counts = Counts {
            staged: staged.len(),
            unstaged: unstaged_list.read(cx).count(),
            conflicts: conflicts.len(),
            // Untracked files take longest to find, and a commit of what is staged can go ahead.
            known: self.staged.is_some()
                && self.unstaged.is_some()
                && (self.untracked.is_some() || !staged.is_empty()),
        };
        for (list, items) in [(List::Conflicts, conflicts), (List::Staged, staged)] {
            self.list(list)
                .clone()
                .update(cx, |list, cx| list.set_items(items, cx));
        }
        self.commit_box
            .update(cx, |commit_box, cx| commit_box.set_counts(counts, cx));
    }

    /// The list the open file belongs to, while the working tree is what is selected.
    fn open_file(&self, cx: &App) -> Option<(Option<List>, DiffRequest)> {
        let selection = self.selection.read(cx);
        let file = selection.file()?;
        let has = |list: List| self.list(list).read(cx).contains(&file.path);
        let lists: &[List] = match &file.source {
            DiffSource::Staged => &[List::Staged],
            DiffSource::Unstaged | DiffSource::Untracked => &[List::Conflicts, List::Unstaged],
            _ => return None,
        };
        let list = lists.iter().copied().find(|list| has(*list));
        Some((list, file.clone()))
    }

    /// Marks the row whose diff is open.
    fn mark_open(&mut self, cx: &mut Context<Self>) {
        let open = self.open_file(cx);
        if let Some((Some(list), _)) = &open {
            self.open_in = Some(*list);
        }
        for list in [List::Conflicts, List::Unstaged, List::Staged] {
            let path = match &open {
                Some((Some(at), file)) if *at == list => Some(file.path.clone()),
                _ => None,
            };
            self.list(list)
                .clone()
                .update(cx, |list, cx| list.set_open(path, cx));
        }
        cx.notify();
    }

    /// Goes on to the next file when the open one has left its list, as after its last change
    /// was staged, and closes it when none is left.
    fn follow_open_file(&mut self, cx: &mut Context<Self>) {
        let Some((list, file)) = self.open_file(cx) else {
            return;
        };
        match list {
            Some(list) => {
                // Git may have started or stopped tracking it.
                let source = self
                    .list(list)
                    .read(cx)
                    .item(&file.path)
                    .map(|item| source(list, item));
                if source == Some(DiffSource::Unstaged) {
                    self.part_staged = None;
                }
                if let Some(source) = source
                    && source != file.source
                {
                    let selection = self.selection.clone();
                    selection.update(cx, |selection, cx| {
                        selection.open_file(source, file.path, file.from, cx);
                    });
                }
                self.mark_open(cx);
            }
            None if self.part_staged.as_ref() == Some(&file.path) => {}
            None if self.answered(&file.source) => self.open_current(cx),
            None => {}
        }
    }

    /// Whether the lists that could hold a file from `source` were read without an error.
    fn answered(&self, source: &DiffSource) -> bool {
        let read = |list: &Option<Arc<ChangesSnapshot>>| {
            list.as_ref().is_some_and(|list| list.result.is_ok())
        };
        match source {
            DiffSource::Staged => read(&self.staged),
            _ => {
                read(&self.unstaged)
                    && self
                        .untracked
                        .as_ref()
                        .is_some_and(|list| list.result.is_ok())
            }
        }
    }

    /// Opens the file under the cursor of the list the last one was in, or none.
    fn open_current(&mut self, cx: &mut Context<Self>) {
        let next = self.open_in.and_then(|list| {
            let item = self.list(list).read(cx).current()?.clone();
            Some((list, item))
        });
        match next {
            Some((list, item)) => self.show(list, &item, cx),
            None => self
                .selection
                .update(cx, |selection, cx| selection.close_file(cx)),
        }
    }

    fn show(&mut self, list: List, item: &FileItem, cx: &mut Context<Self>) {
        self.open_in = Some(list);
        self.selection.update(cx, |selection, cx| {
            if item.is_directory() {
                // There is no diff of a directory, and the last file's would be the wrong one.
                selection.close_file(cx);
            } else {
                selection.open_file(source(list, item), item.path.clone(), item.from.clone(), cx);
            }
        });
    }

    fn on_list(&mut self, list: List, event: &FileListEvent, cx: &mut Context<Self>) {
        match event {
            FileListEvent::Show(item) => {
                self.clear_others(list, cx);
                self.show(list, item, cx);
            }
            FileListEvent::Selected => self.clear_others(list, cx),
            FileListEvent::Act(paths) => self.act(list, paths.clone(), cx),
            FileListEvent::Dropped(paths) => match list {
                List::Staged => self.act(List::Unstaged, paths.clone(), cx),
                List::Unstaged => self.act(List::Staged, paths.clone(), cx),
                List::Conflicts => {}
            },
            FileListEvent::Expand { directory, open } => self.expand(directory, *open, cx),
        }
    }

    /// Only one list has a selection, so that it is clear what a key acts on.
    fn clear_others(&mut self, but: List, cx: &mut Context<Self>) {
        for list in [List::Conflicts, List::Unstaged, List::Staged] {
            if list != but {
                self.list(list)
                    .clone()
                    .update(cx, |list, cx| list.clear_selection(cx));
            }
        }
    }

    /// Moves files out of `list` into the other one.
    fn act(&mut self, list: List, paths: Vec<RepoPath>, cx: &mut Context<Self>) {
        let write = match list {
            List::Unstaged => LocalWrite::Stage(paths.clone()),
            List::Staged => LocalWrite::Unstage(self.staged_list.read(cx).with_origins(&paths)),
            // Resolving a conflict is never a stray key press, so the key goes to its view.
            List::Conflicts => {
                self.selection.update(cx, |_, cx| cx.emit(WorkOnFile));
                return;
            }
        };
        self.move_files(list, paths, write, cx);
    }

    /// Sends `write`, and goes on to the next file at once: the lists follow when git is done,
    /// but the keyboard doesn't wait for it.
    fn move_files(
        &mut self,
        list: List,
        paths: Vec<RepoPath>,
        write: LocalWrite,
        cx: &mut Context<Self>,
    ) {
        self.moving
            .extend(paths.iter().cloned().map(|path| (path, false)));
        let to = match list {
            List::Staged => &self.unstaged_list,
            _ => &self.staged_list,
        };
        // Taken back, a rename is two files again.
        let come = self.list(list).read(cx).with_origins(&paths);
        to.update(cx, |to, cx| to.expect(come, cx));
        let open = self.open_file(cx).map(|(_, file)| file);
        let leaves = open
            .as_ref()
            .filter(|file| self.open_in == Some(list) && paths.contains(&file.path));
        let next = self.list(list).clone().update(cx, |from, cx| {
            // A row's button can move the open file while the cursor is on another.
            if let Some(file) = leaves
                && from
                    .current()
                    .is_none_or(|item| !paths.contains(&item.path))
            {
                from.select(&file.path, cx);
            }
            from.leave(&paths, cx)
        });
        if next && open.is_some() {
            self.open_in = Some(list);
            self.open_current(cx);
        }
        self.operations.write(write);
        cx.notify();
    }

    /// The Job that made `write` has ended.
    fn moved(&mut self, write: &LocalWrite, well: bool, cx: &mut Context<Self>) {
        let touched = |path: &RepoPath| match write {
            LocalWrite::Stage(paths) | LocalWrite::Unstage(paths) => paths.contains(path),
            LocalWrite::StageAll | LocalWrite::UnstageAll => true,
            _ => false,
        };
        if well {
            for (path, ended) in &mut self.moving {
                *ended |= touched(path);
            }
            // A file staged in part was there all along, so no new row says where the rest went.
            for list in [&self.unstaged_list, &self.staged_list] {
                list.update(cx, |list, cx| list.land(cx));
            }
            return;
        }
        self.moving.retain(|path, _| !touched(path));
        for list in [&self.unstaged_list, &self.staged_list] {
            list.update(cx, |list, cx| {
                list.stay(touched, cx);
                list.forget();
            });
        }
    }
}

/// What to say under the files of an open directory, when they aren't all there is to know.
fn note(read: Option<Result<&UntrackedDirectory, &str>>) -> Option<SharedString> {
    match read {
        None => Some("Reading…".into()),
        Some(Err(error)) => Some(format!("Couldn't be read: {}", error.trim()).into()),
        Some(Ok(directory)) if directory.is_repository => {
            Some("A git repository of its own, whose files aren't this one's".into())
        }
        Some(Ok(directory)) if directory.more => {
            Some(format!("Only the first {} files are listed", directory.files.len()).into())
        }
        Some(Ok(_)) => None,
    }
}

/// The two sides a file of `list` is compared between.
fn source(list: List, item: &FileItem) -> DiffSource {
    match list {
        List::Staged => DiffSource::Staged,
        _ if item.is_untracked() => DiffSource::Untracked,
        _ => DiffSource::Unstaged,
    }
}

/// Runs a command that takes files as they are on disk, once what is resolved in the open one is
/// there.
fn settle(operations: &Operations, selection: &Entity<Selection>, write: LocalWrite, cx: &mut App) {
    selection.update(cx, |_, cx| cx.emit(SaveFile));
    let operations = operations.clone();
    // After the event, so that the save is the first of the two Jobs.
    cx.defer(move |_| operations.write(write));
}

/// Under a file in conflict: the ways to settle it.
fn resolve_buttons(
    file: &FileItem,
    width: gpui::Pixels,
    operations: &Operations,
    selection: &Entity<Selection>,
    cx: &mut App,
) -> AnyElement {
    // The whole words need a little over 300 pixels, and no button may fall off the edge.
    let label = |whole, short| if width < px(320.) { short } else { whole };
    let (ours, theirs) = sides(operations.repo().read(cx));
    let button = |name: &'static str, label: &'static str, tooltip: String, write: LocalWrite| {
        let (operations, selection) = (operations.clone(), selection.clone());
        let path = file.path.to_string();
        Button::new(SharedString::from(format!("{name}:{path}")))
            .debug_selector(move || format!("{name}:{path}"))
            .xsmall()
            .label(label)
            .tooltip(tooltip)
            .tab_stop(false)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                settle(&operations, &selection, write.clone(), cx);
            })
    };
    let paths = vec![file.path.clone()];
    let take = |side| LocalWrite::TakeSide {
        paths: paths.clone(),
        side,
    };
    h_flex()
        .pl(px(30.))
        .gap_1()
        .overflow_hidden()
        .child(button(
            "take-ours",
            label("Take ours", "Ours"),
            format!("Replaces the file with {ours}"),
            take(Side::Ours),
        ))
        .child(button(
            "take-theirs",
            label("Take theirs", "Theirs"),
            format!("Replaces the file with {theirs}"),
            take(Side::Theirs),
        ))
        .child(button(
            "mergetool",
            "Mergetool",
            "Opens the file in your git mergetool".to_owned(),
            LocalWrite::OpenMergetool(file.path.clone()),
        ))
        .child(button(
            "resolved",
            label("Mark resolved", "Resolved"),
            "Stages the file as it is now".to_owned(),
            LocalWrite::MarkResolved(paths.clone()),
        ))
        .into_any_element()
}

/// What git means by ours and theirs. A rebase turns them round, because it replays the user's
/// own commits onto the other branch.
fn sides(repo: &RepoModel) -> (String, String) {
    let here = match repo.branch() {
        Some(branch) => format!("the version on {branch}"),
        None => "the version at HEAD".to_owned(),
    };
    match repo.state().and_then(|state| state.in_progress.as_ref()) {
        Some(InProgress::Rebase { .. }) => (
            "the version from the branch you are rebasing onto".to_owned(),
            "the version from your commit".to_owned(),
        ),
        Some(InProgress::Merge) => (here, "the version being merged in".to_owned()),
        Some(InProgress::CherryPick { .. }) => {
            (here, "the version from the commit being picked".to_owned())
        }
        Some(InProgress::Revert { .. }) => (
            here,
            "the version from before the commit being reverted".to_owned(),
        ),
        _ => (here, "the incoming version".to_owned()),
    }
}

fn file_menu(
    menu: PopupMenu,
    list: List,
    selected: &[FileItem],
    operations: &Operations,
    panel: &WeakEntity<CommitPanel>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let paths: Vec<RepoPath> = selected.iter().map(|item| item.path.clone()).collect();
    let several = match selected.len() {
        1 => String::new(),
        n => format!(" {n} files"),
    };
    let write = |label: String, write: LocalWrite| {
        let panel = panel.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = panel.update(cx, |panel, cx| {
                settle(&panel.operations, &panel.selection, write.clone(), cx);
            });
        })
    };
    let act = |label: String| {
        let panel = panel.clone();
        let paths = paths.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            let _ = panel.update(cx, |panel, cx| panel.act(list, paths.clone(), cx));
        })
    };
    let stash = write(
        format!("Stash{several}"),
        LocalWrite::StashPush {
            message: None,
            untracked: selected.iter().any(FileItem::is_untracked),
            paths: file_list::with_origins(selected),
        },
    );
    let menu = match list {
        List::Conflicts => {
            let take = |side| LocalWrite::TakeSide {
                paths: paths.clone(),
                side,
            };
            let menu = menu
                .item(write("Take ours".to_owned(), take(Side::Ours)))
                .item(write("Take theirs".to_owned(), take(Side::Theirs)));
            let menu = match paths.as_slice() {
                [path] => menu.item(write(
                    "Open mergetool".to_owned(),
                    LocalWrite::OpenMergetool(path.clone()),
                )),
                _ => menu,
            };
            menu.item(write(
                "Mark resolved".to_owned(),
                LocalWrite::MarkResolved(paths.clone()),
            ))
        }
        List::Unstaged => menu
            .item(act(format!("Stage{several}")))
            .item(stash)
            .when(selected.iter().all(FileItem::is_untracked), |menu| {
                let (files, operations) = (selected.to_vec(), operations.clone());
                menu.submenu("Ignore", window, cx, move |menu, _, _| {
                    ignore::menu(menu, &files, &operations)
                })
            })
            .separator()
            .item(
                PopupMenuItem::new(format!("Discard{several}…"))
                    .danger()
                    .on_click({
                        let operations = operations.clone();
                        let paths = paths.clone();
                        move |_, window, cx| operations.discard(paths.clone(), window, cx)
                    }),
            ),
        List::Staged => menu.item(act(format!("Unstage{several}"))).item(stash),
    };
    file_list::path_menu(
        operations.file_items(menu.separator(), selected, None),
        operations.repo().read(cx).workdir(),
        selected,
    )
}

/// A list's heading, with what can be done to all of it.
fn heading(title: &'static str, count: Option<usize>, cx: &App) -> gpui::Div {
    let palette = cx.palette();
    h_flex()
        .flex_none()
        .h(px(28.))
        .pl_3()
        // A button's text ends where the rows do.
        .pr_2()
        .gap_2()
        .text_xs()
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .children(count.map(|count| {
            div()
                .debug_selector(move || format!("count:{title}:{count}"))
                .font_features(theme::figures())
                .text_color(palette.muted)
                .child(count.to_string())
        }))
        .child(div().flex_1())
}

/// What couldn't be read, in git's words.
fn unread(what: &'static str, error: &str, cx: &App) -> AnyElement {
    let palette = cx.palette();
    v_flex()
        .debug_selector(move || format!("unread:{what}"))
        .flex_none()
        .px_3()
        .py_1()
        .gap_1()
        .child(
            div()
                .text_color(palette.danger)
                .child(format!("Couldn't read the {what} files")),
        )
        .child(
            Label::new(SharedString::from(error.trim().to_owned()))
                .selectable(true)
                .text_xs(),
        )
        .into_any_element()
}

/// Where a list hasn't been read yet.
fn reading(cx: &App) -> AnyElement {
    div()
        .px_3()
        .py_1()
        .text_color(cx.palette().muted)
        .child("Reading…")
        .into_any_element()
}

/// Over a list that has nothing in it, which still takes drops and keeps the focus: why, and what
/// to do about it.
fn nothing(why: &'static str, what_to_do: Option<&'static str>, cx: &App) -> AnyElement {
    let palette = cx.palette();
    v_flex()
        .absolute()
        .inset_0()
        // The eye takes the middle to be a little higher than it is.
        .pb(px(20.))
        .px_3()
        .gap_1()
        .items_center()
        .justify_center()
        .text_center()
        .text_color(palette.muted)
        .child(why)
        .children(what_to_do.map(|hint| div().text_xs().child(hint)))
        .into_any_element()
}

impl CommitPanel {
    fn unstaged_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.unstaged_list.read(cx).count();
        let error = |error: Option<&String>, what| error.map(|error| unread(what, error, cx));
        let errors = [
            error(
                self.unstaged.as_ref().and_then(|s| s.result.as_ref().err()),
                "unstaged",
            ),
            error(
                self.untracked
                    .as_ref()
                    .and_then(|s| s.result.as_ref().err()),
                "untracked",
            ),
        ];
        let read = self.unstaged.is_some() && self.untracked.is_some();
        let conflicts = !self.conflicts_list.read(cx).items().is_empty();
        let why = match (self.staged_list.read(cx).items().is_empty(), conflicts) {
            (false, false) => "Everything is staged",
            (false, true) => "Everything else is staged",
            (true, true) => "Nothing else has changed",
            (true, false) => "Nothing has changed",
        };
        let failed = errors.iter().any(Option::is_some);
        v_flex()
            .size_full()
            .child(
                heading("Unstaged", read.then_some(count), cx)
                    .child(file_list::tree_button("tree", cx))
                    .child(
                        Button::new("stage-all")
                            .debug_selector(|| "stage-all".to_owned())
                            .ghost()
                            .xsmall()
                            .label("Stage all")
                            .disabled(count == 0)
                            .tooltip_with_action("Stage every file", &actions::StageAll, None)
                            .on_click(cx.listener(|this, _, _, cx| this.stage_all(cx))),
                    ),
            )
            .children(errors.into_iter().flatten())
            .child(if count > 0 {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.unstaged_list.clone())
                    .into_any_element()
            } else if !read {
                reading(cx)
            } else if failed {
                div().into_any_element()
            } else {
                // Still there, so that files can be dropped on it and it keeps the focus.
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.unstaged_list.clone())
                    .child(nothing(why, None, cx))
                    .into_any_element()
            })
    }

    fn staged_section(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.staged_list.read(cx).items().len();
        let error = self.staged.as_ref().and_then(|s| s.result.as_ref().err());
        let failed = error.is_some();
        let read = self.staged.is_some();
        v_flex()
            .size_full()
            .child(
                heading("Staged", read.then_some(count), cx).child(
                    Button::new("unstage-all")
                        .debug_selector(|| "unstage-all".to_owned())
                        .ghost()
                        .xsmall()
                        .label("Unstage all")
                        .disabled(count == 0)
                        .tooltip_with_action("Unstage every file", &actions::UnstageAll, None)
                        .on_click(cx.listener(|this, _, _, cx| this.unstage_all(cx))),
                ),
            )
            .children(error.map(|error| unread("staged", error, cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.staged_list.clone())
                    .when(count == 0 && !read, |list| {
                        list.child(div().absolute().top_0().child(reading(cx)))
                    })
                    .when(count == 0 && read && !failed, |list| {
                        let files = self.unstaged_list.read(cx).count() > 0;
                        list.child(nothing(
                            "Nothing is staged",
                            files.then_some("Space stages a file, or drop it here."),
                            cx,
                        ))
                    }),
            )
    }

    fn conflicts_section(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let list = self.conflicts_list.read(cx);
        let count = list.items().len();
        let rows = list.row_height() * count as f32;
        (count > 0).then(|| {
            v_flex()
                .debug_selector(|| "conflicts-section".to_owned())
                .flex_none()
                .max_h(gpui::relative(0.45))
                .border_b_1()
                .border_color(cx.palette().border)
                .child(heading("Conflicts", Some(count), cx).text_color(cx.palette().conflicted))
                .child(
                    div()
                        .h(rows)
                        .min_h_0()
                        .flex_shrink_1()
                        .child(self.conflicts_list.clone()),
                )
        })
    }

    /// Nothing differs from HEAD, as far as the lists that were read say.
    fn is_clean(&self, cx: &App) -> bool {
        let read = |list: &Option<Arc<ChangesSnapshot>>| {
            list.as_ref()
                .is_some_and(|list| list.result.as_ref().is_ok_and(Vec::is_empty))
        };
        read(&self.staged)
            && read(&self.unstaged)
            && self
                .untracked
                .as_ref()
                .is_some_and(|list| list.result.as_ref().is_ok_and(Vec::is_empty))
            && self.conflicts_list.read(cx).items().is_empty()
    }
}

impl CommitPanel {
    /// Nothing is left to do here, which is good news.
    fn clean(&self, cx: &App) -> AnyElement {
        let palette = cx.palette();
        let repo = self.operations.repo().read(cx);
        let head = repo.refs().map(|refs| &refs.head);
        let (title, more) = if matches!(repo.in_progress(), Some(InProgress::Merge)) {
            // git makes this commit even so: it says that the other branch is merged.
            (
                "The merge is ready to commit",
                "It leaves the files as in the last commit.",
            )
        } else if matches!(head, Some(Head::Branch { target: None, .. })) {
            ("Nothing to commit", "There are no files here yet.")
        } else {
            ("Nothing to commit", "The files are as in the last commit.")
        };
        v_flex()
            .debug_selector(|| "status:clean".to_owned())
            .flex_1()
            .min_h_0()
            .px_3()
            .items_center()
            .justify_center()
            .text_center()
            .child(
                gpui::svg()
                    .path(CAIRN)
                    .size(px(36.))
                    .mb_3()
                    .text_color(palette.muted.opacity(0.55)),
            )
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child(title))
            .child(div().mt_1().text_xs().text_color(palette.muted).child(more))
            .into_any_element()
    }
}

impl Render for CommitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let lists = if self.is_clean(cx) {
            self.clean(cx)
        } else {
            v_flex()
                .flex_1()
                .min_h_0()
                .children(self.conflicts_section(cx))
                .child(
                    div().flex_1().min_h_0().child(
                        v_resizable("file-lists")
                            .child(
                                resizable_panel()
                                    .size_range(px(80.)..gpui::Pixels::MAX)
                                    .child(self.unstaged_section(cx)),
                            )
                            .child(
                                resizable_panel()
                                    .size_range(px(80.)..gpui::Pixels::MAX)
                                    .child(self.staged_section(cx)),
                            ),
                    ),
                )
                .into_any_element()
        };
        v_flex()
            .id("status")
            .debug_selector(|| "commit-panel".to_owned())
            .size_full()
            .bg(palette.panel)
            .child(lists)
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(self.commit_box.clone()),
            )
    }
}
