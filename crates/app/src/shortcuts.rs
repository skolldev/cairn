//! The keys that give a command, as a person reads them: on the shortcuts page and beside a
//! command wherever one is listed.

use gpui::{App, IntoElement, Keystroke, ParentElement, SharedString, Styled, div, prelude::*, px};
use gpui_component::kbd::Kbd;

use crate::actions::{COMMANDS, Command, Section};
use crate::diff_view::keys;
use crate::pulls::review_view;
use crate::rebase_view;
use crate::settings_view::group;
use crate::theme::ActivePalette;
use crate::{blame_view, conflict_view};

/// `keys` as the platform writes them, such as `Ctrl+Shift+P` or `⇧⌘P`.
pub fn written(keys: &str, cx: &App) -> Option<SharedString> {
    let stroke = Keystroke::parse_with_os(keys, cx.platform_info().os).ok()?;
    Some(Kbd::format(&stroke).into())
}

/// Each key of `stroke` as the platform writes it, those that are held down first, in its order.
fn caps(stroke: &Keystroke) -> Vec<String> {
    let held = &stroke.modifiers;
    [
        (held.control, "ctrl"),
        (held.alt, "alt"),
        (held.shift, "shift"),
        (held.platform, "cmd"),
    ]
    .into_iter()
    .filter_map(|(held, key)| held.then_some(key))
    .chain([stroke.key.as_str()])
    .map(cap)
    .collect()
}

/// One key as the platform writes it.
fn cap(key: &str) -> String {
    Kbd::format(&Keystroke {
        key: key.to_owned(),
        ..Keystroke::default()
    })
}

/// `keys` as a row of small keycaps, one for each key that is held or pressed.
pub fn keycaps(keys: &str, cx: &App) -> Option<impl IntoElement + use<>> {
    let stroke = Keystroke::parse_with_os(keys, cx.platform_info().os).ok()?;
    Some(row_of(caps(&stroke), cx))
}

/// The same for keys that are no single stroke, such as either of two arrows.
pub fn keycaps_of(keys: &[&str], cx: &App) -> impl IntoElement + use<> {
    row_of(keys.iter().map(|key| cap(key)).collect(), cx)
}

/// The one way Cairn draws keys.
fn row_of(caps: Vec<String>, cx: &App) -> impl IntoElement + use<> {
    let palette = cx.palette();
    let text = palette.quiet();
    let (cap, edge) = (palette.text.opacity(0.05), palette.text.opacity(0.1));
    div()
        .flex()
        .flex_none()
        .gap(px(3.))
        .children(caps.into_iter().map(move |key| {
            div()
                .flex()
                .items_center()
                .justify_center()
                .h(px(18.))
                .min_w(px(18.))
                .px(px(4.))
                .rounded(px(4.))
                .border_1()
                .border_color(edge)
                .bg(cap)
                .text_size(px(11.))
                .text_color(text)
                .child(key)
        }))
}

/// The keys shown for a command, if it has any.
pub fn keys_of(command: &Command, cx: &App) -> Option<impl IntoElement + use<>> {
    keycaps(command.keys.first()?, cx)
}

type Listed = (&'static str, &'static [&'static str]);

/// The keys of a list, which each list handles itself: what they do, by where.
const LISTS: &[(&str, &[Listed])] = &[
    (
        "In the sidebar",
        &[
            ("Switch to the branch", &["enter"]),
            ("Rename", &["f2"]),
            ("Delete", &["delete"]),
            ("Select several", &["shift-up", "shift-down"]),
            ("Filter", &["/"]),
        ],
    ),
    ("In the graph", &[("Open the commit's menu", &["enter"])]),
    (
        "In a list of changed files",
        &[
            ("Stage or unstage", &["enter", "space"]),
            ("Select several", &["shift-up", "shift-down"]),
            ("Select all", &["secondary-a"]),
        ],
    ),
];

type Entry = (&'static str, Vec<&'static str>);

/// Every command and its keys, by section: those that work everywhere, and then those of the diff
/// and the lists.
fn sections() -> Vec<(&'static str, Vec<Entry>)> {
    let everywhere = Section::ALL.into_iter().map(|section| {
        let commands = COMMANDS.iter().filter(|c| c.section == section);
        let entries = commands.map(|command| (command.title, command.keys.to_vec()));
        (section.title(), entries.collect::<Vec<_>>())
    });
    let diff = keys::COMMANDS
        .iter()
        .map(|c| (c.title, c.keys.to_vec()))
        .collect();
    let lists = LISTS.iter().map(|(name, entries)| {
        let entries = entries.iter().map(|(title, keys)| (*title, keys.to_vec()));
        (*name, entries.collect())
    });
    let mut sections: Vec<_> = everywhere.collect();
    sections.push(("In a diff", diff));
    let review = keys::IN_REVIEW.iter().map(|c| (c.title, c.keys.to_vec()));
    sections.push(("In a diff under review", review.collect()));
    let plan = rebase_view::COMMANDS
        .iter()
        .map(|c| (c.title, c.keys.to_vec()));
    sections.push(("In an interactive rebase", plan.collect()));
    let blame = blame_view::keys::COMMANDS.iter();
    let blame = blame.map(|c| (c.title, c.keys.to_vec())).collect();
    sections.push(("In a file's blame", blame));
    let review = review_view::keys::COMMANDS.iter();
    let review = review.map(|c| (c.title, c.keys.to_vec())).collect();
    sections.push(("In a pull request's review", review));
    let conflicts = conflict_view::keys::COMMANDS.iter();
    let conflicts = conflicts.map(|c| (c.title, [c.keys, c.anywhere].concat()));
    sections.push(("While resolving a conflict", conflicts.collect()));
    sections.extend(lists);
    for (_, entries) in &mut sections {
        entries.retain(|(_, keys)| !keys.is_empty());
    }
    sections
}

/// The same as a page.
pub fn list(cx: &App) -> impl IntoElement + use<> {
    let sections = sections().into_iter().map(|(name, entries)| {
        let rows = entries.into_iter().map(|(title, keys)| {
            div()
                .debug_selector(move || format!("shortcut:{name}:{title}"))
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .h(px(32.))
                .child(div().min_w_0().truncate().child(title))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        // Farther apart than the keys of one shortcut, which are pressed together.
                        .gap_3()
                        .children(keys.iter().filter_map(|keys| keycaps(keys, cx))),
                )
                .into_any_element()
        });
        group(Some(name), rows, cx)
    });
    div()
        .flex()
        .flex_col()
        .gap_6()
        .children(sections.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use gpui::OperatingSystem;

    use super::*;

    /// `keys` in words, as a README has them for a platform that isn't the one it is read on.
    fn in_words(keys: &str, mac: bool) -> String {
        let (modifiers, key) = match keys.rsplit_once('-') {
            Some((modifiers, key)) if !key.is_empty() => (modifiers, key),
            // The minus key itself.
            _ => ("", keys),
        };
        let names = modifiers.split('-').filter(|part| !part.is_empty());
        let names = names.map(|modifier| match modifier {
            "secondary" if mac => "Cmd".to_owned(),
            "secondary" => "Ctrl".to_owned(),
            "alt" if mac => "Option".to_owned(),
            other => capital(other),
        });
        let key = match key {
            "pagedown" => "Page Down".to_owned(),
            "pageup" => "Page Up".to_owned(),
            "escape" => "Esc".to_owned(),
            other => capital(other),
        };
        names.chain([key]).collect::<Vec<_>>().join("+")
    }

    fn capital(word: &str) -> String {
        let mut letters = word.chars();
        letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect())
            .unwrap_or_default()
    }

    fn table() -> String {
        let mut table = "| | Windows and Linux | macOS |\n| --- | --- | --- |\n".to_owned();
        for (name, entries) in sections() {
            table += &format!("| **{name}** | | |\n");
            for (title, keys) in entries {
                let all = |mac| {
                    let keys = keys.iter().map(|keys| format!("`{}`", in_words(keys, mac)));
                    keys.collect::<Vec<_>>().join(" ")
                };
                table += &format!("| {title} | {} | {} |\n", all(false), all(true));
            }
        }
        table
    }

    #[test]
    fn each_key_of_a_shortcut_has_a_cap_of_its_own() {
        let os = if cfg!(target_os = "macos") {
            OperatingSystem::Mac
        } else {
            OperatingSystem::Windows
        };
        let caps = |keys| caps(&Keystroke::parse_with_os(keys, os).unwrap());
        let (chord, plus, enter): (&[&str], &[&str], &[&str]) = if cfg!(target_os = "macos") {
            (&["⇧", "⌘", "P"], &["⌘", "+"], &["⏎"])
        } else {
            (&["Ctrl", "Shift", "P"], &["Ctrl", "+"], &["Enter"])
        };
        // Seen red: `caps` splitting what `written` gives at each `+`.
        assert_eq!(caps("secondary-shift-p"), chord);
        assert_eq!(caps("secondary-+"), plus);
        assert_eq!(caps("enter"), enter);
    }

    /// Seen red: with no table in the README yet. When this fails after a key changed, paste the
    /// table it prints.
    #[test]
    fn the_readme_lists_the_shortcuts_there_are() {
        let readme = include_str!("../../../README.md").replace("\r\n", "\n");
        let table = table();
        assert!(readme.contains(&table), "README.md should have:\n\n{table}");
    }
}
