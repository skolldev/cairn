//! What the keyboard does in a file's blame, beside moving through its text, which the diff's
//! keys do.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

use crate::actions::{CloseFile, FileHistory, GoBack, ToggleWhitespace};

actions!(
    file_blame,
    [
        /// Shows the file as it was before the current line's commit.
        BlameBefore,
        ShowCommit,
        NextOfCommit,
        PreviousOfCommit,
    ]
);

pub const CONTEXT: &str = "Blame";

/// A command of the blame, for a list of shortcuts, and its default keys.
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
    command!(ShowCommit, "Show the line's commit", ["enter", "space"]),
    command!(BlameBefore, "Blame before this change", ["b"]),
    command!(GoBack, "Back to the later version", ["backspace"]),
    command!(NextOfCommit, "Next lines of the same commit", ["n", "secondary-down"]),
    command!(PreviousOfCommit, "Previous lines of the same commit", ["p", "secondary-up"]),
    command!(FileHistory, "File history", ["h"]),
    command!(ToggleWhitespace, "Ignore whitespace changes", ["w"]),
    command!(CloseFile, "Close", []),
];

/// Binds the keys, for the blame alone.
pub fn bind(cx: &mut App) {
    let context = KeyBindingContextPredicate::parse(CONTEXT).expect("a valid context");
    let context = Some(Rc::new(context));
    let mut bindings = Vec::new();
    for command in COMMANDS {
        for keys in command.keys {
            let action = (command.action)();
            let binding = KeyBinding::load(keys, action, context.clone(), false, None, cx);
            bindings.push(binding.expect("a valid key"));
        }
    }
    cx.bind_keys(bindings);
}
