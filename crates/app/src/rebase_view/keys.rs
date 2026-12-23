//! What the keyboard does in the plan. Each action has the letter git's own todo list has for it.

use std::rc::Rc;

use gpui::{
    App, Context, Div, InteractiveElement as _, KeyBinding, KeyBindingContextPredicate, Stateful,
    Window, actions,
};

use super::RebaseView;
use super::plan::Action;
use crate::actions::Commit;

actions!(
    rebase,
    [
        PickCommit,
        RewordCommit,
        EditCommit,
        SquashCommit,
        FixupCommit,
        DropCommit,
        /// The next action after the one it has.
        NextAction,
        MoveUp,
        MoveDown,
        Up,
        Down,
        PageUp,
        PageDown,
        First,
        Last,
        ExtendUp,
        ExtendDown,
        SelectAll,
        EditMessage,
        /// Goes back to the list with the message as it is.
        LeaveMessage,
        UndoChange,
        RedoChange,
        StartRebase,
        CancelRebase,
    ]
);

/// The list has the keyboard.
pub(super) const LIST: &str = "RebaseList";
/// A message is being written, and letters are letters.
pub(super) const MESSAGE: &str = "RebaseMessage";

/// A command of the plan, for a list of shortcuts, and its default keys.
pub struct Command {
    pub title: &'static str,
    /// `secondary` is Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static [&'static str],
    pub action: fn() -> Box<dyn gpui::Action>,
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
    command!(PickCommit, "Pick: keep as it is", ["p"]),
    command!(RewordCommit, "Reword", ["r"]),
    command!(EditCommit, "Edit: stop at it", ["e"]),
    command!(SquashCommit, "Squash into the one below", ["s"]),
    command!(FixupCommit, "Fixup: squash, without its message", ["f"]),
    command!(DropCommit, "Drop", ["d", "delete", "backspace"]),
    command!(NextAction, "Next action", ["space"]),
    command!(EditMessage, "Write the message", ["enter", "f2"]),
    command!(MoveUp, "Move up", ["alt-up"]),
    command!(MoveDown, "Move down", ["alt-down"]),
    command!(Up, "Previous commit", ["up", "k"]),
    command!(Down, "Next commit", ["down", "j"]),
    command!(ExtendUp, "Select up", ["shift-up", "shift-k"]),
    command!(ExtendDown, "Select down", ["shift-down", "shift-j"]),
    command!(SelectAll, "Select all", ["secondary-a"]),
    command!(PageUp, "Page up", ["pageup"]),
    command!(PageDown, "Page down", ["pagedown"]),
    command!(First, "First", ["home"]),
    command!(Last, "Last", ["end"]),
    command!(UndoChange, "Undo", ["secondary-z"]),
    command!(RedoChange, "Redo", ["secondary-shift-z", "secondary-y"]),
    command!(StartRebase, "Start the rebase", ["secondary-enter"]),
    command!(CancelRebase, "Cancel", ["escape"]),
];

pub fn bind_keys(cx: &mut App) {
    let context = |name| Rc::new(KeyBindingContextPredicate::parse(name).expect("a valid context"));
    let (list, message) = (context(LIST), context(MESSAGE));
    let mut bindings = Vec::new();
    let mut bind =
        |keys: &str, action: Box<dyn gpui::Action>, context: &Rc<KeyBindingContextPredicate>| {
            let binding = KeyBinding::load(keys, action, Some(context.clone()), false, None, cx);
            bindings.push(binding.expect("a valid key"));
        };
    for command in COMMANDS {
        for keys in command.keys {
            bind(keys, (command.action)(), &list);
        }
    }
    bind("escape", Box::new(LeaveMessage), &message);
    cx.bind_keys(bindings);
}

/// The key that sets an action, as the list's hints show it.
pub(super) fn letter(action: Action) -> &'static str {
    match action {
        Action::Pick => "P",
        Action::Reword => "R",
        Action::Edit => "E",
        Action::Squash => "S",
        Action::Fixup => "F",
        Action::Drop => "D",
    }
}

impl RebaseView {
    /// Makes `list` the element these keys work in.
    pub(super) fn on_keys(
        &self,
        list: Stateful<Div>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // A letter is bound in every context around the focused field too, so the list isn't one
        // while a message is being written in it.
        let writing = !self.focus.is_focused(window);
        list.key_context(if writing { MESSAGE } else { LIST })
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &PickCommit, window, cx| {
                view.set_action(Action::Pick, window, cx);
            }))
            .on_action(cx.listener(|view, _: &RewordCommit, window, cx| {
                view.set_action(Action::Reword, window, cx);
            }))
            .on_action(cx.listener(|view, _: &EditCommit, window, cx| {
                view.set_action(Action::Edit, window, cx);
            }))
            .on_action(cx.listener(|view, _: &SquashCommit, window, cx| {
                view.set_action(Action::Squash, window, cx);
            }))
            .on_action(cx.listener(|view, _: &FixupCommit, window, cx| {
                view.set_action(Action::Fixup, window, cx);
            }))
            .on_action(cx.listener(|view, _: &DropCommit, window, cx| {
                view.set_action(Action::Drop, window, cx);
            }))
            .on_action(cx.listener(|view, _: &NextAction, _, cx| view.next_action(cx)))
            .on_action(cx.listener(|view, _: &MoveUp, _, cx| view.shift(true, cx)))
            .on_action(cx.listener(|view, _: &MoveDown, _, cx| view.shift(false, cx)))
            .on_action(cx.listener(|view, _: &Up, _, cx| view.go_by(-1, false, cx)))
            .on_action(cx.listener(|view, _: &Down, _, cx| view.go_by(1, false, cx)))
            .on_action(cx.listener(|view, _: &PageUp, _, cx| view.go_by(-10, false, cx)))
            .on_action(cx.listener(|view, _: &PageDown, _, cx| view.go_by(10, false, cx)))
            .on_action(cx.listener(|view, _: &First, _, cx| view.go_by(isize::MIN, false, cx)))
            .on_action(cx.listener(|view, _: &Last, _, cx| view.go_by(isize::MAX, false, cx)))
            .on_action(cx.listener(|view, _: &ExtendUp, _, cx| view.go_by(-1, true, cx)))
            .on_action(cx.listener(|view, _: &ExtendDown, _, cx| view.go_by(1, true, cx)))
            .on_action(cx.listener(|view, _: &SelectAll, _, cx| view.select_all(cx)))
            .on_action(cx.listener(|view, _: &EditMessage, window, cx| {
                view.write_message(window, cx);
            }))
            .on_action(cx.listener(|view, _: &LeaveMessage, window, cx| {
                view.leave_message(window, cx);
            }))
            // Commit's keys are the window's, which in a field come before those of the list.
            .on_action(cx.listener(|view, _: &Commit, window, cx| {
                view.leave_message(window, cx);
            }))
            .on_action(cx.listener(|view, _: &UndoChange, window, cx| view.undo(window, cx)))
            .on_action(cx.listener(|view, _: &RedoChange, window, cx| view.redo(window, cx)))
            .on_action(cx.listener(|view, _: &StartRebase, _, cx| view.start(cx)))
            .on_action(cx.listener(|view, _: &CancelRebase, window, cx| view.cancel(window, cx)))
    }
}
