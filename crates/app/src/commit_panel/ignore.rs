//! What the menu of an untracked file offers to have git ignore, and for whom.

use cairn_repo::{IgnoreFile, IgnoreRule, LocalWrite, RepoPath};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use crate::file_list::{FileItem, files};
use crate::operations::Operations;

/// The rules offered for these files, each with its name.
fn offers(selected: &[FileItem]) -> Vec<(String, Vec<IgnoreRule>)> {
    let paths = || {
        let paths = selected.iter().map(|item| item.path.clone());
        paths.map(IgnoreRule::Path).collect()
    };
    let mut offers = Vec::new();
    match selected {
        [] => return offers,
        [one] if one.is_directory() => {
            offers.push((format!("Ignore folder {}", one.path), paths()));
        }
        [_] => offers.push(("Ignore file".to_owned(), paths())),
        many => offers.push((format!("Ignore {}", files(many.len())), paths())),
    }
    if let Some(ending) = same_ending(selected) {
        let pattern = format!("*.{ending}");
        offers.push((
            format!("Ignore all {pattern}"),
            vec![IgnoreRule::Pattern(pattern)],
        ));
    }
    if let [one] = selected
        && !one.is_directory()
        && let Some(slash) = one.path.as_bytes().iter().rposition(|b| *b == b'/')
    {
        let folder = RepoPath::new(&one.path.as_bytes()[..=slash]);
        offers.push((
            format!("Ignore folder {folder}"),
            vec![IgnoreRule::Path(folder)],
        ));
    }
    offers
}

/// The ending of all these files' names, when they have the same one and it is plain enough to
/// stand in a pattern as it is.
fn same_ending(selected: &[FileItem]) -> Option<String> {
    let mut endings = selected.iter().map(|item| {
        let path = std::str::from_utf8(item.path.as_bytes()).ok()?;
        let (stem, ending) = path.rsplit('/').next()?.rsplit_once('.')?;
        let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '+' | '~');
        // `.env` is a name, and not a file that ends in `env`.
        (!stem.is_empty() && !ending.is_empty() && ending.chars().all(plain))
            .then(|| ending.to_owned())
    });
    let first = endings.next()??;
    endings
        .all(|ending| ending.as_ref() == Some(&first))
        .then_some(first)
}

/// Adds the offers twice: for everyone, and for the user alone.
pub(super) fn menu(menu: PopupMenu, selected: &[FileItem], operations: &Operations) -> PopupMenu {
    let offers = offers(selected);
    let add = |menu: PopupMenu, into: IgnoreFile| {
        offers.iter().fold(menu, |menu, (label, rules)| {
            let (operations, rules) = (operations.clone(), rules.clone());
            menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, _| {
                operations.write(LocalWrite::Ignore {
                    rules: rules.clone(),
                    into,
                });
            }))
        })
    };
    let menu = add(
        menu.label("For everyone, in .gitignore"),
        IgnoreFile::Nearest,
    );
    add(
        menu.separator().label("Only for me, in .git/info/exclude"),
        IgnoreFile::Exclude,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(paths: &[&str]) -> Vec<String> {
        let items: Vec<FileItem> = paths
            .iter()
            .map(|path| FileItem::untracked(RepoPath::new(*path)))
            .collect();
        offers(&items).into_iter().map(|(label, _)| label).collect()
    }

    #[test]
    fn only_what_makes_sense_for_the_files_is_offered() {
        assert_eq!(
            named(&["logs/a.log"]),
            ["Ignore file", "Ignore all *.log", "Ignore folder logs/"]
        );
        assert_eq!(
            named(&["a.log", "b/c.log"]),
            ["Ignore 2 files", "Ignore all *.log"]
        );
        assert_eq!(named(&["a.log", "b.txt"]), ["Ignore 2 files"]);
        assert_eq!(named(&["out/"]), ["Ignore folder out/"]);
        assert_eq!(named(&[".env"]), ["Ignore file"]);
        // As a pattern, this ending would match other names than its own.
        assert_eq!(named(&["a.b[c]"]), ["Ignore file"]);
    }
}
