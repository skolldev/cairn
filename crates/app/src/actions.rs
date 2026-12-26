//! Every command the keyboard, a menu or the command palette can give: [`COMMANDS`] lists them,
//! with their names and default keys. The key bindings, the palette, the shortcuts page, macOS'
//! menu bar and the tooltips are all made from it, so none can say something else.

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};
#[cfg(any(target_os = "macos", test))]
use gpui::{Menu, MenuItem, OsAction};
#[cfg(any(target_os = "macos", test))]
use gpui_component::input;

actions!(
    cairn,
    [
        OpenRepository,
        CloneRepository,
        NewRepository,
        SwitchRepository,
        RevealRepository,
        NewTab,
        CloseTab,
        NextTab,
        PreviousTab,
        CloseFile,
        FileHistory,
        BlameFile,
        CompareWithHead,
        GoBack,
        GoForward,
        CommandPalette,
        OpenSettings,
        ShowShortcuts,
        Fetch,
        Pull,
        Push,
        Commit,
        StageAll,
        UnstageAll,
        CreateBranch,
        InteractiveRebase,
        StashChanges,
        PopStash,
        UndoLast,
        RedoLast,
        RecentActions,
        AddWorktree,
        PruneWorktrees,
        UpdateSubmodules,
        SyncSubmodules,
        PullRequests,
        CreatePullRequest,
        ContinueOperation,
        SkipStep,
        AbortOperation,
        FindCommit,
        FilterRefs,
        ShowWorkingTree,
        GoToHead,
        FocusCommitMessage,
        SelectNext,
        SelectPrevious,
        ToggleDiffLayout,
        ToggleWhitespace,
        ToggleGitLog,
        DismissFailure,
        Quit,
    ]
);

/// Where a command is listed: a heading in the palette and on the shortcuts page, and a menu on
/// macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Cairn,
    File,
    View,
    Changes,
    Branch,
    Remote,
}

impl Section {
    pub const ALL: [Section; 6] = [
        Section::Cairn,
        Section::File,
        Section::View,
        Section::Changes,
        Section::Branch,
        Section::Remote,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::Cairn => "Cairn",
            Section::File => "File",
            Section::View => "View",
            Section::Changes => "Changes",
            Section::Branch => "Branch",
            Section::Remote => "Remote",
        }
    }
}

/// What must be there for a command to do something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    Nothing,
    /// An open repository.
    Repository,
    /// HEAD on a branch.
    Branch,
    Stash,
    /// An open file: its diff, its history or its blame.
    File,
    /// A commit selected in the graph.
    Commit,
    /// A place to go back to, or forward again.
    Back,
    Forward,
    /// A merge, rebase, cherry-pick or revert that git stopped in.
    InProgress,
    /// Something that can be undone.
    Undo,
    /// Something undone that can be done again.
    Redo,
    /// More than one worktree.
    Worktrees,
    Submodules,
}

/// A command as the user meets it.
pub struct Command {
    pub title: &'static str,
    pub section: Section,
    /// Its default keys, the ones shown first. `secondary` is Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static [&'static str],
    pub needs: Needs,
    /// Other words the palette finds it by.
    pub words: &'static str,
    make: fn() -> Box<dyn Action>,
}

impl Command {
    pub fn action(&self) -> Box<dyn Action> {
        (self.make)()
    }

    /// The command `action` gives.
    pub fn of(action: &dyn Action) -> Option<&'static Command> {
        COMMANDS
            .iter()
            .find(|command| command.action().partial_eq(action))
    }
}

macro_rules! command {
    ($section:ident, $action:ident, $title:literal, [$($key:literal),*], $needs:ident, $words:literal) => {
        Command {
            title: $title,
            section: Section::$section,
            keys: &[$($key),*],
            needs: Needs::$needs,
            words: $words,
            make: || Box::new($action),
        }
    };
}

/// In the order each list shows them.
#[rustfmt::skip]
pub const COMMANDS: &[Command] = &[
    command!(Cairn, CommandPalette, "Command palette", ["secondary-shift-p", "secondary-k"], Nothing, "run search"),
    command!(Cairn, OpenSettings, "Settings", ["secondary-,"], Nothing, "preferences options theme font accounts tokens"),
    command!(Cairn, ShowShortcuts, "Keyboard shortcuts", ["secondary-/"], Nothing, "keys help"),
    command!(Cairn, Quit, "Quit Cairn", [], Nothing, "exit close"),

    command!(File, OpenRepository, "Open repository…", ["secondary-o"], Nothing, "folder"),
    command!(File, SwitchRepository, "Switch repository…", ["secondary-r"], Nothing, "recent"),
    command!(File, CloneRepository, "Clone repository…", ["secondary-shift-o"], Nothing, "download url"),
    command!(File, NewRepository, "Create repository…", ["secondary-shift-n"], Nothing, "new init"),
    command!(File, RevealRepository, "Show repository folder", [], Repository, "explorer finder files reveal"),
    command!(File, NewTab, "New tab", ["secondary-t"], Nothing, "repository"),
    command!(File, CloseTab, "Close tab", ["secondary-w"], Nothing, "repository"),
    command!(File, NextTab, "Next tab", ["ctrl-tab"], Nothing, "repository switch"),
    command!(File, PreviousTab, "Previous tab", ["ctrl-shift-tab"], Nothing, "repository switch"),

    command!(View, ShowWorkingTree, "Show working tree", ["secondary-0"], Repository, "changes status wip"),
    command!(View, GoToHead, "Go to HEAD", ["secondary-shift-h"], Repository, "current commit"),
    command!(View, FindCommit, "Find commit", ["secondary-f"], Repository, "search message author sha"),
    command!(View, FilterRefs, "Filter branches and tags", ["secondary-alt-f"], Repository, "search sidebar"),
    command!(View, SelectNext, "Select next commit", [], Repository, "down"),
    command!(View, SelectPrevious, "Select previous commit", [], Repository, "up"),
    command!(View, CloseFile, "Close diff", ["escape"], Repository, "back graph"),
    command!(View, GoBack, "Go back", ["alt-left", "secondary-["], Back, "previous navigate"),
    command!(View, GoForward, "Go forward", ["alt-right", "secondary-]"], Forward, "next navigate"),
    command!(View, FileHistory, "File history", ["secondary-alt-h"], File, "log versions"),
    command!(View, BlameFile, "Blame", ["secondary-alt-b"], File, "annotate who changed"),
    command!(View, CompareWithHead, "Compare selected commit with HEAD", [], Commit, "diff branches"),
    command!(View, ToggleDiffLayout, "Toggle side-by-side diff", [], Nothing, "unified split"),
    command!(View, ToggleWhitespace, "Toggle whitespace changes in diffs", [], Nothing, "ignore spaces"),
    command!(View, ToggleGitLog, "Toggle git log", ["secondary-j"], Repository, "jobs output history commands console"),
    command!(View, DismissFailure, "Dismiss error", [], Repository, "failure close"),

    command!(Changes, UndoLast, "Undo", ["secondary-z"], Undo, "last action take back commit switch delete reset discard"),
    command!(Changes, RedoLast, "Redo", ["secondary-shift-z"], Redo, "again"),
    command!(Changes, RecentActions, "Recent actions…", ["secondary-shift-y"], Repository, "history reflog undo go back head"),
    command!(Changes, FocusCommitMessage, "Write commit message", ["secondary-shift-m"], Repository, "focus"),
    command!(Changes, Commit, "Commit", ["secondary-enter"], Repository, "save"),
    command!(Changes, StageAll, "Stage all changes", ["secondary-shift-a"], Repository, "add"),
    command!(Changes, UnstageAll, "Unstage all changes", [], Repository, "reset restore"),
    command!(Changes, StashChanges, "Stash changes…", ["secondary-shift-s"], Repository, "save shelve"),
    command!(Changes, PopStash, "Pop latest stash", [], Stash, "apply unshelve"),

    command!(Branch, CreateBranch, "Create branch…", ["secondary-b"], Repository, "new switch checkout"),
    command!(Branch, InteractiveRebase, "Interactive rebase…", ["secondary-shift-i"], Repository, "reword squash fixup drop reorder edit history"),
    command!(Branch, AddWorktree, "Add worktree…", [], Repository, "new folder checkout branch"),
    command!(Branch, PruneWorktrees, "Forget missing worktrees…", [], Worktrees, "prune clean"),
    command!(Branch, ContinueOperation, "Continue merge or rebase", [], InProgress, "cherry-pick revert"),
    command!(Branch, SkipStep, "Skip this step", [], InProgress, "rebase cherry-pick revert"),
    command!(Branch, AbortOperation, "Abort merge or rebase", [], InProgress, "cherry-pick revert stop undo"),

    command!(Remote, Fetch, "Fetch", ["secondary-shift-f"], Repository, "download update sync"),
    command!(Remote, Pull, "Pull", ["secondary-shift-l"], Branch, "download merge rebase sync"),
    command!(Remote, Push, "Push", ["secondary-shift-u"], Branch, "upload publish sync"),
    command!(Remote, PullRequests, "Pull requests", ["secondary-shift-r"], Nothing, "pr dashboard review inbox merge github azure devops forgejo"),
    command!(Remote, CreatePullRequest, "Create pull request…", ["secondary-shift-e"], Branch, "pr open new github azure devops forgejo"),
    command!(Remote, UpdateSubmodules, "Update submodules…", [], Submodules, "init clone checkout"),
    command!(Remote, SyncSubmodules, "Sync submodule URLs", [], Submodules, "gitmodules remote"),
];

/// Binds the default keys, app-wide: the window handles each command wherever focus is.
pub fn bind_keys(cx: &mut App) {
    let mut bindings = Vec::new();
    for command in COMMANDS {
        let context = match command.keys {
            // Escape belongs to whatever is open on top of the window first.
            ["escape"] => Some("Cairn"),
            // A text field has an undo of its own. When there is nothing left in it to undo, the
            // key does nothing, rather than undo a commit.
            _ if matches!(command.needs, Needs::Undo | Needs::Redo) => Some("Cairn && !Input"),
            _ => None,
        }
        .map(|context| {
            Rc::new(KeyBindingContextPredicate::parse(context).expect("a valid context"))
        });
        for keys in command.keys {
            bindings.push(
                KeyBinding::load(keys, command.action(), context.clone(), false, None, cx)
                    .expect("a valid key"),
            );
        }
    }
    // Windows and Linux close the window with their own keys.
    #[cfg(target_os = "macos")]
    bindings.push(KeyBinding::new("cmd-q", Quit, None));
    cx.bind_keys(bindings);
}

/// macOS' menu bar. The Edit menu is what makes Copy and Paste reach a text field there.
#[cfg(any(target_os = "macos", test))]
pub fn menus() -> Vec<Menu> {
    let mut menus: Vec<Menu> = Section::ALL
        .into_iter()
        .map(|section| {
            let mut items = Vec::new();
            for command in COMMANDS.iter().filter(|c| c.section == section) {
                if command.action().partial_eq(&Quit) {
                    items.push(MenuItem::separator());
                }
                items.push(MenuItem::Action {
                    name: command.title.into(),
                    action: command.action(),
                    os_action: None,
                    checked: false,
                    disabled: false,
                });
            }
            Menu::new(section.title()).items(items)
        })
        .collect();
    menus.insert(
        2,
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", input::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", input::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", input::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", input::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", input::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", input::SelectAll, OsAction::SelectAll),
        ]),
    );
    menus
}
