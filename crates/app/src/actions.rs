//! Every command the keyboard, a menu or the command palette can give, and its default keys.

use gpui::{App, KeyBinding, actions};

actions!(
    cairn,
    [
        OpenRepository,
        CloneRepository,
        CloseFile,
        CommandPalette,
        OpenSettings,
        Fetch,
        Pull,
        Push,
        Commit,
        StageAll,
        UnstageAll,
        CreateBranch,
        StashChanges,
        PopStash,
        FindCommit,
        FilterRefs,
        ShowWorkingTree,
        GoToHead,
        FocusCommitMessage,
        SelectNext,
        SelectPrevious,
        ToggleDiffLayout,
        ToggleWhitespace,
        Quit,
    ]
);

/// The keys pressed with the platform's command key: Cmd on macOS, Ctrl elsewhere.
macro_rules! key {
    ($keys:literal, $action:expr) => {
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                concat!("cmd-", $keys)
            } else {
                concat!("ctrl-", $keys)
            },
            $action,
            None,
        )
    };
}

/// Binds the default keys, app-wide: the window handles each command wherever focus is.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        key!("o", OpenRepository),
        key!("shift-p", CommandPalette),
        key!("k", CommandPalette),
        key!(",", OpenSettings),
        key!("shift-f", Fetch),
        key!("shift-l", Pull),
        key!("shift-u", Push),
        key!("enter", Commit),
        key!("shift-a", StageAll),
        key!("b", CreateBranch),
        key!("shift-s", StashChanges),
        key!("f", FindCommit),
        key!("alt-f", FilterRefs),
        key!("0", ShowWorkingTree),
        key!("shift-h", GoToHead),
        key!("shift-m", FocusCommitMessage),
        KeyBinding::new("escape", CloseFile, Some("Cairn")),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
}
