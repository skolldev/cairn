//! The icons Cairn draws: gpui-component's own, and the ones a git client needs beside them.
//! Only the icons named here are built into the binary.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

use crate::actions::Command;

/// Every icon's name. One that is in neither gpui-component's set nor the list below draws
/// nothing, so add it here first.
pub use gpui_kit_assets::IconName;

gpui_kit_assets::icon_assets!(
    GitIcons,
    [
        Archive,
        ArchiveRestore,
        ArrowDownToLine,
        ArrowLeftRight,
        ArrowUpFromLine,
        ArrowUpToLine,
        CircleDashed,
        CircleDot,
        CircleStop,
        Clock,
        Cloud,
        CloudDownload,
        CloudOff,
        Columns2,
        Command,
        FileClock,
        FileDiff,
        FileDigit,
        FileSymlink,
        FoldVertical,
        FolderGit2,
        FolderPlus,
        FolderTree,
        GitBranch,
        GitBranchPlus,
        GitCommitHorizontal,
        GitCompareArrows,
        GitMerge,
        GitPullRequest,
        GitPullRequestClosed,
        GitPullRequestCreateArrow,
        GitPullRequestDraft,
        MessageSquare,
        MessageSquarePlus,
        MessageSquareCheck,
        CircleCheck,
        CircleX,
        CircleSlash,
        Eye,
        EyeOff,
        CheckCheck,
        Lightbulb,
        KeyRound,
        Keyboard,
        CircleAlert,
        CornerLeftDown,
        ListFilter,
        ListOrdered,
        Locate,
        Lock,
        LockOpen,
        Package,
        Pencil,
        Pilcrow,
        Server,
        SquarePen,
        SkipForward,
        SquarePen,
        SunMoon,
        Tag,
        TextWrap,
        Trash,
        UnfoldVertical,
        Unlink,
        UserSearch,
        X
    ]
);

/// The icon a command is listed with: what it does, or what it does it to.
pub fn of_command(command: &Command) -> IconName {
    let action = command.action();
    // The part after the namespace.
    let name = action.name().rsplit("::").next().unwrap_or_default();
    match name {
        "OpenSettings" => IconName::Settings,
        "ShowShortcuts" => IconName::Keyboard,
        "Quit" => IconName::X,
        "OpenRepository" | "RevealRepository" => IconName::FolderOpen,
        "SwitchRepository" => IconName::FolderGit2,
        "CloneRepository" => IconName::CloudDownload,
        "NewRepository" => IconName::FolderPlus,
        "NewTab" => IconName::Plus,
        "CloseTab" | "CloseFile" | "DismissFailure" => IconName::Close,
        "NextTab" | "GoForward" => IconName::ArrowRight,
        "PreviousTab" | "GoBack" => IconName::ArrowLeft,
        "ShowWorkingTree" => IconName::CircleDashed,
        "GoToHead" => IconName::CircleDot,
        "FindCommit" => IconName::Search,
        "FilterRefs" => IconName::ListFilter,
        "SelectNext" => IconName::ArrowDown,
        "SelectPrevious" => IconName::ArrowUp,
        "FileHistory" => IconName::FileClock,
        "BlameFile" => IconName::UserSearch,
        "CompareWithHead" => IconName::FileDiff,
        "ToggleDiffLayout" => IconName::Columns2,
        "ToggleWhitespace" => IconName::Pilcrow,
        "ToggleGitLog" => IconName::SquareTerminal,
        "UndoLast" => IconName::Undo2,
        "RedoLast" => IconName::Redo2,
        "RecentActions" => IconName::Clock,
        "FocusCommitMessage" => IconName::Pencil,
        "Commit" => IconName::GitCommitHorizontal,
        "StageAll" => IconName::Plus,
        "UnstageAll" => IconName::Minus,
        "StashChanges" => IconName::Archive,
        "PopStash" => IconName::ArchiveRestore,
        "CreateBranch" => IconName::GitBranchPlus,
        "InteractiveRebase" => IconName::ListOrdered,
        "AddWorktree" | "PruneWorktrees" => IconName::FolderTree,
        "ContinueOperation" => IconName::Check,
        "SkipStep" => IconName::SkipForward,
        "AbortOperation" => IconName::CircleStop,
        "Fetch" => IconName::RefreshCw,
        "Pull" => IconName::ArrowDownToLine,
        "Push" => IconName::ArrowUpFromLine,
        "PullRequests" => IconName::GitPullRequest,
        "CreatePullRequest" => IconName::GitPullRequestCreateArrow,
        "UpdateSubmodules" | "SyncSubmodules" => IconName::Package,
        _ => IconName::Command,
    }
}

/// Cairn's own mark: four stones, one on the other.
pub const CAIRN: &str = "icons/cairn.svg";
const CAIRN_SVG: &[u8] = include_bytes!("icons/cairn.svg");

/// Where GPUI finds an icon by its path.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        if path == CAIRN {
            return Ok(Some(Cow::Borrowed(CAIRN_SVG)));
        }
        match GitIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(GitIcons.list(path)?);
        paths.push(CAIRN.into());
        Ok(paths)
    }
}
