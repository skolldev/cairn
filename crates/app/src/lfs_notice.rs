//! Says that a repository keeps files in Git LFS and git can't get at them here: once for each
//! repository, and not again at the next launch.

use std::collections::HashSet;
use std::path::PathBuf;

use cairn_repo::Lfs;
use gpui::{App, Global, ParentElement as _, Styled as _, Window, prelude::*};
use gpui_component::button::Button;
use gpui_component::notification::Notification;
use gpui_component::{Sizable as _, WindowExt as _, h_flex};

use crate::app_data;

const SITE: &str = "https://git-lfs.com";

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
            let _ = cx.update(|window, cx| show(title, message, window, cx));
        })
        .detach();
}

struct LfsNotice;

fn show(title: &'static str, message: &'static str, window: &mut Window, cx: &mut App) {
    let note = Notification::warning(message)
        .title(title)
        .id::<LfsNotice>()
        .autohide(false)
        .content(|_, _, _| {
            h_flex()
                .pt_2()
                .child(
                    Button::new("get-lfs")
                        .debug_selector(|| "lfs:get".to_owned())
                        .small()
                        .label("Open git-lfs.com")
                        .on_click(|_, window, cx| {
                            window.remove_notification::<LfsNotice>(cx);
                            cx.open_url(SITE);
                        }),
                )
                .into_any_element()
        });
    window.push_notification(note, cx);
}
