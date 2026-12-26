//! What the keyboard does while the diff has focus, and the default keys. None of them needs a
//! modifier, so they are bound here and not app-wide.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

use crate::actions::{BlameFile, CloseFile, FileHistory, ToggleDiffLayout, ToggleWhitespace};
use crate::blame_view;

actions!(
    file_diff,
    [
        LineDown,
        LineUp,
        SelectDown,
        SelectUp,
        ToggleLine,
        NextChange,
        PreviousChange,
        PageDown,
        PageUp,
        FirstLine,
        LastLine,
        ScrollLeft,
        ScrollRight,
        /// Stages what is selected, or else the hunk the current line is in.
        StageSelection,
        UnstageSelection,
        /// Stages or unstages, whichever the open diff is for.
        MoveSelection,
        DiscardSelection,
        CopySelection,
        SelectAllText,
        MoreContext,
        LessContext,
        ToggleWrap,
        OpenInEditor,
        /// Writes a comment on the current line, or on those that are chosen.
        Comment,
        NextThread,
        PreviousThread,
        ResolveThread,
        LeaveNote,
    ]
);

/// The key context of the diff.
pub const CONTEXT: &str = "Diff";

/// A command of the diff, for a list of shortcuts, and its default keys.
pub struct Command {
    pub title: &'static str,
    /// `secondary` is Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static [&'static str],
    pub action: fn() -> Box<dyn Action>,
}

macro_rules! command {
    ($action:ident, $title:literal, [$($key:literal),*]) => {
        Command {
            title: $title,
            keys: &[$($key),*],
            action: || Box::new($action),
        }
    };
}

#[rustfmt::skip]
pub const COMMANDS: &[Command] = &[
    command!(NextChange, "Next change", ["n", "secondary-down"]),
    command!(PreviousChange, "Previous change", ["p", "secondary-up"]),
    command!(LineDown, "Next line", ["j", "down"]),
    command!(LineUp, "Previous line", ["k", "up"]),
    command!(SelectDown, "Select down", ["shift-j", "shift-down"]),
    command!(SelectUp, "Select up", ["shift-k", "shift-up"]),
    command!(ToggleLine, "Select this line", ["space"]),
    command!(MoveSelection, "Stage or unstage", ["enter"]),
    command!(StageSelection, "Stage lines or hunk", ["s"]),
    command!(UnstageSelection, "Unstage lines or hunk", ["u"]),
    command!(DiscardSelection, "Discard lines or hunk", ["backspace", "delete"]),
    command!(CopySelection, "Copy", ["secondary-c"]),
    command!(SelectAllText, "Select all", ["secondary-a"]),
    command!(PageDown, "Page down", ["pagedown"]),
    command!(PageUp, "Page up", ["pageup"]),
    command!(FirstLine, "First line", ["home", "g"]),
    command!(LastLine, "Last line", ["end", "shift-g"]),
    command!(ScrollLeft, "Scroll left", ["left"]),
    command!(ScrollRight, "Scroll right", ["right"]),
    command!(MoreContext, "More context", ["=", "+"]),
    command!(LessContext, "Less context", ["-"]),
    command!(ToggleDiffLayout, "Side by side", ["v"]),
    command!(ToggleWhitespace, "Ignore whitespace changes", ["w"]),
    command!(ToggleWrap, "Wrap long lines", ["z", "alt-z"]),
    command!(OpenInEditor, "Open in editor", ["e"]),
    command!(FileHistory, "File history", ["h"]),
    command!(BlameFile, "Blame", ["b"]),
    command!(CloseFile, "Close", []),
];

/// What the diff can besides while it is part of a review.
#[rustfmt::skip]
pub const IN_REVIEW: &[Command] = &[
    command!(Comment, "Comment on the line, or the selected ones", ["c"]),
    command!(NextThread, "Next thread", ["t"]),
    command!(PreviousThread, "Previous thread", ["shift-t"]),
    // The diff's own key, which has nothing to stage there.
    command!(MoveSelection, "Reply to the thread", ["enter"]),
    command!(ResolveThread, "Resolve or reopen the thread", ["x"]),
];

/// Around the field a comment is written in.
pub const NOTE: &str = "DiffNote";

/// Those that move through text and copy it, which work the same in a file's blame.
const IN_ANY_TEXT: &[&str] = &[
    "Next line",
    "Previous line",
    "Select down",
    "Select up",
    "Copy",
    "Select all",
    "Page down",
    "Page up",
    "First line",
    "Last line",
    "Scroll left",
    "Scroll right",
    "Wrap long lines",
];

/// What a command is called.
pub fn title(action: &dyn Action) -> &'static str {
    let command = COMMANDS
        .iter()
        .chain(IN_REVIEW)
        .find(|command| (command.action)().partial_eq(action));
    command.map_or("", |command| command.title)
}

/// Binds the keys, for the diff alone or for any view of text.
pub fn bind(cx: &mut App) {
    let context = |context: &str| {
        let context = KeyBindingContextPredicate::parse(context).expect("a valid context");
        Some(Rc::new(context))
    };
    // A letter is one while a comment is being written, and Enter presses the button beside it.
    let diff = context(&format!("{CONTEXT} && !Input && !{NOTE}"));
    let text = context(&format!(
        "({CONTEXT} || {}) && !Input && !{NOTE}",
        blame_view::keys::CONTEXT
    ));
    let mut bindings = Vec::new();
    for command in COMMANDS.iter().chain(IN_REVIEW) {
        let context = match IN_ANY_TEXT.contains(&command.title) {
            true => &text,
            false => &diff,
        };
        for keys in command.keys {
            let action = (command.action)();
            let binding = KeyBinding::load(keys, action, context.clone(), false, None, cx);
            bindings.push(binding.expect("a valid key"));
        }
    }
    let note = context(NOTE);
    let binding = KeyBinding::load("escape", Box::new(LeaveNote), note, false, None, cx);
    bindings.push(binding.expect("a valid key"));
    cx.bind_keys(bindings);
}
