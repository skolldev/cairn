//! Says that a repository keeps files in Git LFS and git can't get at them here: once for each
//! repository, and not again at the next launch.

use std::collections::HashSet;
use std::path::PathBuf;

use cairn_repo::Lfs;
use gpui::{App, ClipboardItem, Global, ParentElement as _, Styled as _, Window, prelude::*};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::{Sizable as _, WindowExt as _, h_flex};

use crate::app_data;

const SITE: &str = "https://git-lfs.com";
const SET_UP: &str = "git lfs install";

/// The repositories it was said of. `file` keeps them, a path a line.
#[derive(Default)]
struct Told {
    file: Option<PathBuf>,
    repositories: HashSet<PathBuf>,
}

impl Global for Told {}

/// `file` is `None` where nothing is to be remembered.
pub fn init(file: Option<PathBuf>, cx: &mut App) {
    cx.set_global(Told {
        file,
        repositories: HashSet::new(),
    });
}

pub fn tell(lfs: Lfs, workdir: PathBuf, window: &mut Window, cx: &mut App) {
    let (title, message) = match lfs {
        Lfs::Ready => return,
        Lfs::Missing => (
            "This repository uses Git LFS, and it isn't installed",
            "Its large files show as small text files until you install it.",
        ),
        Lfs::NotSetUp => (
            "This repository uses Git LFS, and git isn't set up for it",
            "Its large files show as small text files until you run git lfs install.",
        ),
    };
    let installed = lfs == Lfs::NotSetUp;
    let told = cx.default_global::<Told>();
    if !told.repositories.insert(workdir.clone()) {
        return;
    }
    let file = told.file.clone();
    // The disk is asked in the background, and only for a repository that needs it.
    let before = cx.background_executor().spawn(async move {
        let Some((file, line)) = file.zip(workdir.to_str().map(str::to_owned)) else {
            return false;
        };
        let mut text = app_data::read(&file).unwrap_or_default();
        if text.lines().any(|told| told == line) {
            return true;
        }
        text.push_str(&line);
        text.push('\n');
        app_data::write(&file, text);
        false
    });
    window
        .spawn(cx, async move |cx| {
            if before.await {
                return;
            }
            let _ = cx.update(|window, cx| show(title, message, installed, window, cx));
        })
        .detach();
}

struct LfsNotice;

fn show(
    title: &'static str,
    message: &'static str,
    installed: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let note = Notification::warning(message)
        .title(title)
        .id::<LfsNotice>()
        .autohide(false)
        .content(move |_, _, _| {
            let way_on = if installed {
                Button::new("copy-lfs-install")
                    .label(format!("Copy “{SET_UP}”"))
                    .on_click(|_, window, cx| {
                        window.remove_notification::<LfsNotice>(cx);
                        cx.write_to_clipboard(ClipboardItem::new_string(SET_UP.to_owned()));
                    })
            } else {
                Button::new("get-lfs")
                    .label("Open git-lfs.com")
                    .on_click(|_, window, cx| {
                        window.remove_notification::<LfsNotice>(cx);
                        cx.open_url(SITE);
                    })
            };
            h_flex()
                .debug_selector(|| "lfs".to_owned())
                .pt_2()
                .gap_2()
                .child(way_on.small())
                .child(
                    Button::new("dismiss-lfs")
                        .debug_selector(|| "lfs:dismiss".to_owned())
                        .ghost()
                        .small()
                        .label("Dismiss")
                        .on_click(|_, window, cx| window.remove_notification::<LfsNotice>(cx)),
                )
                .into_any_element()
        });
    window.push_notification(note, cx);
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::testing::{hermetic, open, repo_with_commit};

    #[gpui::test]
    fn a_repository_with_lfs_files_says_so_once(cx: &mut TestAppContext) {
        hermetic();
        let dir = tempfile::tempdir().unwrap();
        let (plain, large) = (
            repo_with_commit(dir.path(), "plain"),
            repo_with_commit(dir.path(), "large"),
        );
        std::fs::write(large.join(".gitattributes"), "*.psd filter=lfs\n").unwrap();
        let mut app = open(cx, Some(&plain));
        app.wait_for("sidebar:refs/heads/main");
        app.wait_for("commit:message");
        assert!(!app.shown("lfs"));

        // The tests' git config sets no LFS up, whether or not this machine has it.
        app.open_in_window(&large);
        app.wait_for("lfs");
        app.click("lfs:dismiss");
        app.until("it has gone", |app| {
            app.draw();
            !app.shown("lfs")
        });
        // Its state is read again after every change, and that is no news.
        std::fs::write(large.join("file.txt"), "two\n").unwrap();
        crate::testing::git(&large, &["commit", "--quiet", "-am", "two"]);
        app.wait_for("status:?:.gitattributes");
        app.until("the commit is seen", |app| {
            app.workspace.read_with(app.cx, |workspace, cx| {
                workspace.repo.read(cx).head_moves().len() == 2
            })
        });
        app.draw();
        assert!(!app.shown("lfs"));
    }
}
