//! What the keyboard does on the page of a pull request, so that a whole change can be read with one
//! hand on it. The list has these keys, and the open diff has its own beside them: it gives up only
//! Space, which selects a line for staging and has nothing to do in a review.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, actions};

use crate::diff_view::keys::{NOTE, NextChange, PreviousChange};

actions!(
    pull_review,
    [
        /// Marks the open file as viewed, and goes to the next one that isn't.
        ViewedAndOn,
        NotViewed,
        NextFile,
        PreviousFile,
        /// Down the list, whose first row is the overview. The keyboard stays there.
        ListDown,
        ListUp,
        /// From the list into the open diff.
        ReadFile,
        ShowOverview,
        ToggleScope,
        FinishReview,
        /// Out of the panel that finishes a review.
        LeaveFinish,
    ]
);

/// The page of a pull request.
pub const CONTEXT: &str = "PullReview";
/// The panel that finishes a review, where letters are letters.
pub const FINISH: &str = "FinishReview";

/// A command of the page, for a list of shortcuts, and its default keys.
pub struct Command {
    pub title: &'static str,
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
    command!(ViewedAndOn, "Mark as viewed, and on to the next", ["space"]),
    command!(NotViewed, "Mark as not viewed", ["shift-space"]),
    command!(NextFile, "Next file", ["]"]),
    command!(PreviousFile, "Previous file", ["["]),
    command!(ListDown, "Down the list of files", ["j", "down"]),
    command!(ListUp, "Up the list of files", ["k", "up"]),
    command!(ReadFile, "Read the file", ["enter"]),
    command!(ShowOverview, "Overview", ["o"]),
    command!(ToggleScope, "Only what is new since your last look", ["l"]),
    command!(FinishReview, "Finish the review", ["r"]),
];

/// Those that work from inside the diff too. The others mean something there already.
const IN_THE_DIFF: &[&str] = &["Mark as viewed, and on to the next", "Mark as not viewed"];

/// Binds the keys. A later binding wins, so this comes after the diff's.
pub fn bind(cx: &mut App) {
    let context = |name: &str| {
        let context = KeyBindingContextPredicate::parse(name).expect("a valid context");
        Some(Rc::new(context))
    };
    // Nowhere anything is being written.
    let page = context(&format!("{CONTEXT} && !Input && !{FINISH} && !{NOTE}"));
    // Without the brackets `!Input` would see no further than the diff, and not a field inside it.
    let diff = context(&format!("({CONTEXT} > Diff) && !Input && !{NOTE}"));
    let finish = context(FINISH);
    let mut bindings = Vec::new();
    let mut bind = |keys: &str, action: Box<dyn Action>, context: &Option<_>| {
        let binding = KeyBinding::load(keys, action, context.clone(), false, None, cx);
        bindings.push(binding.expect("a valid key"));
    };
    for command in COMMANDS {
        for keys in command.keys {
            bind(keys, (command.action)(), &page);
            if IN_THE_DIFF.contains(&command.title) {
                bind(keys, (command.action)(), &diff);
            }
        }
    }
    // The open diff's own, from the list too.
    bind("n", Box::new(NextChange), &page);
    bind("p", Box::new(PreviousChange), &page);
    bind("escape", Box::new(LeaveFinish), &finish);
    cx.bind_keys(bindings);
}
