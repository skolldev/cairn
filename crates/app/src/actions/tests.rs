//! The list of commands itself: what a slip in it would break for every list made from it.

use std::collections::HashMap;

use gpui::{MenuItem, OsAction, TestAppContext};

use super::{COMMANDS, Command, menus};
use crate::shortcuts;

#[gpui::test]
fn every_command_is_listed_once_and_no_two_share_a_key(cx: &mut TestAppContext) {
    cx.update(crate::init);
    cx.update(|cx| {
        let mut keys: HashMap<String, &str> = HashMap::new();
        for command in COMMANDS {
            let found = Command::of(command.action().as_ref()).unwrap();
            assert_eq!(found.title, command.title, "listed twice");
            for key in command.keys {
                let written = shortcuts::written(key, cx).expect("a key that parses");
                if let Some(other) = keys.insert(written.to_string(), command.title) {
                    panic!("{written} is both {other} and {}", command.title);
                }
            }
        }
    });
}

#[test]
fn the_mac_menu_bar_has_every_command_and_the_edit_items_a_text_field_needs() {
    let menus = menus();
    let items: Vec<_> = menus
        .iter()
        .flat_map(|menu| &menu.items)
        .filter_map(|item| match item {
            MenuItem::Action {
                name, os_action, ..
            } => Some((name.to_string(), *os_action)),
            _ => None,
        })
        .collect();
    for command in COMMANDS {
        assert!(
            items.iter().any(|(name, _)| name == command.title),
            "{} is in no menu",
            command.title
        );
    }
    // Compared by what macOS calls them, which is what puts them in reach of a text field.
    for (name, wanted) in [("Copy", OsAction::Copy), ("Paste", OsAction::Paste)] {
        let found = items.iter().find(|(item, _)| item == name).unwrap().1;
        assert!(found.is_some_and(|found| {
            std::mem::discriminant(&found) == std::mem::discriminant(&wanted)
        }));
    }
}
