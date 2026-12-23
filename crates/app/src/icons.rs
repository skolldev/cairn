//! The icons Cairn draws: gpui-component's own, and the ones a git client needs beside them.
//! Only the icons named here are built into the binary.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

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
        GitPullRequestCreateArrow,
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
