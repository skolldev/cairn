//! What the keyboard does while a conflict is open, and the default keys. Those without a
//! modifier work over the two sides, and the others in the result too, where a letter is text.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

actions!(
    conflict,
    [
        TakeLeft,
        TakeRight,
        /// Both, ours first, or theirs first when they are taken that way already.
        TakeBoth,
        TakeNeither,
        /// Puts git's markers back.
        LeaveOpen,
        ToggleBase,
        NextConflict,
        PreviousConflict,
        LineDown,
        LineUp,
        SideLeft,
        SideRight,
        ToggleLine,
        CopyLines,
        PageDown,
        PageUp,
        EditResult,
        UndoChoice,
        RedoChoice,
        Save,
        MarkResolved,
    ]
);

/// The key context of the whole view.
pub const VIEW: &str = "Conflict";
/// The key context of the two sides.
pub const SIDES: &str = "ConflictSides";

/// The editor in the view.
const RESULT: &str = "Conflict > Input";

pub struct Command {
    pub title: &'static str,
    /// `secondary` is Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static [&'static str],
    /// Works while typing in the result too.
    pub anywhere: &'static [&'static str],
    pub action: fn() -> Box<dyn Action>,
}

macro_rules! command {
    ($action:ident, $title:literal, [$($key:literal),*], [$($everywhere:literal),*]) => {
        Command {
            title: $title,
            keys: &[$($key),*],
            anywhere: &[$($everywhere),*],
            action: || Box::new($action),
        }
    };
}

#[rustfmt::skip]
pub const COMMANDS: &[Command] = &[
    command!(TakeLeft, "Take the left side", ["1"], ["alt-1"]),
    command!(TakeRight, "Take the right side", ["2"], ["alt-2"]),
    command!(TakeBoth, "Take both sides", ["3"], ["alt-3"]),
    command!(TakeNeither, "Take neither side", ["0"], ["alt-0"]),
    command!(LeaveOpen, "Back to unresolved", ["backspace", "delete"], []),
    command!(ToggleBase, "Show the base", ["b"], ["alt-b"]),
    command!(NextConflict, "Next conflict", ["n", "secondary-down"], ["alt-down", "f7"]),
    command!(PreviousConflict, "Previous conflict", ["p", "secondary-up"], ["alt-up", "shift-f7"]),
    command!(LineDown, "Next line", ["j", "down"], []),
    command!(LineUp, "Previous line", ["k", "up"], []),
    command!(SideLeft, "Left side", ["h", "left"], []),
    command!(SideRight, "Right side", ["l", "right"], []),
    command!(ToggleLine, "Take this line", ["space"], []),
    command!(CopyLines, "Copy the line", ["secondary-c"], []),
    command!(PageDown, "Page down", ["pagedown"], []),
    command!(PageUp, "Page up", ["pageup"], []),
    command!(EditResult, "Edit the result", ["enter", "e"], []),
    command!(UndoChoice, "Undo", ["secondary-z", "u"], []),
    command!(RedoChoice, "Redo", ["secondary-shift-z", "secondary-y"], []),
    command!(Save, "Save without resolving", [], ["secondary-s"]),
    command!(MarkResolved, "Mark as resolved", [], ["secondary-enter"]),
];

/// What a command is called.
pub fn title(action: &dyn Action) -> &'static str {
    let command = COMMANDS
        .iter()
        .find(|command| (command.action)().partial_eq(action));
    command.map_or("", |command| command.title)
}

pub fn bind(cx: &mut App) {
    let mut bindings = Vec::new();
    for command in COMMANDS {
        // The window's own keys have no context, which counts as the innermost one. So these name
        // the two places that can have the focus rather than the view around them.
        let places = [
            (SIDES, command.keys),
            (SIDES, command.anywhere),
            (RESULT, command.anywhere),
        ];
        for (context, keys) in places {
            let context = KeyBindingContextPredicate::parse(context).expect("a valid context");
            let context = Some(Rc::new(context));
            for keys in keys {
                let action = (command.action)();
                let binding = KeyBinding::load(keys, action, context.clone(), false, None, cx);
                bindings.push(binding.expect("a valid key"));
            }
        }
    }
    // Looks in the result, where the window's own would leave the file to look for a commit.
    let result = KeyBindingContextPredicate::parse(RESULT).expect("a valid context");
    let find = KeyBinding::load(
        "secondary-f",
        Box::new(gpui_component::input::Search),
        Some(Rc::new(result)),
        false,
        None,
        cx,
    );
    bindings.push(find.expect("a valid key"));
    cx.bind_keys(bindings);
}
