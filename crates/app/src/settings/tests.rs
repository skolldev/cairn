//! The settings file, through what a launch reads from it and what a change leaves in it.

use std::path::Path;

use cairn_repo::PullMode;
use gpui::{App, TestAppContext};

use super::{DiffLayout, MotionChoice, Settings, ThemeChoice};
use crate::app_data;

/// Reads `text` as a launch would, runs `then`, and returns the file as it is afterwards.
fn launch(cx: &mut TestAppContext, file: &Path, text: Option<&str>, then: impl FnOnce(&mut App)) {
    if let Some(text) = text {
        std::fs::write(file, text).unwrap();
    }
    cx.update(|cx| {
        crate::init_with(Some(file.to_owned()), cx);
        then(cx);
    });
    app_data::flush();
}

fn file() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.toml");
    (dir, file)
}

#[gpui::test]
fn what_the_user_changes_is_there_at_the_next_launch(cx: &mut TestAppContext) {
    let (_dir, file) = file();
    let mut changed = None;
    launch(cx, &file, None, |cx| {
        assert_eq!(*Settings::get(cx), Settings::default());
        Settings::update(cx, |settings| {
            settings.theme = ThemeChoice::Light;
            settings.motion = MotionChoice::Reduced;
            settings.font_size = 15.;
            settings.mono_font = Some("Fira \"Code\"".into());
            settings.diff_layout = DiffLayout::SideBySide;
            settings.ignore_whitespace = true;
            settings.wrap_lines = true;
            settings.files_as_tree = true;
            settings.pull_mode = PullMode::Rebase;
            settings.graph.tags = false;
            settings.auto_fetch_minutes = Some(5);
            settings.lanes_width = Some(140.);
            settings.sidebar_width = 312.;
            settings.details_width = 420.;
            settings.review_width = 333.;
        });
        changed = Some(Settings::get(cx).clone());
    });
    launch(cx, &file, None, |cx| {
        // Seen red: `print_into` leaving a setting out.
        assert_eq!(Some(Settings::get(cx)), changed.as_ref());
    });
}

#[gpui::test]
fn a_change_keeps_comments_and_keys_from_a_newer_cairn(cx: &mut TestAppContext) {
    let (_dir, file) = file();
    let text = "# mine\r\ntheme = \"dark\" # at night\n\n[future]\nfuture.thing = 7\n";
    launch(cx, &file, Some(text), |cx| {
        Settings::update(cx, |settings| settings.wrap_lines = true);
    });
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# mine\ntheme = \"dark\" # at night\n\n[future]\nfuture.thing = 7\ndiff.wrap_lines = true\n"
    );
    assert!(!app_data::aside(&file).exists(), "nothing was damaged");
}

#[gpui::test]
fn a_damaged_line_costs_only_itself_and_the_file_is_kept_aside(cx: &mut TestAppContext) {
    let (_dir, file) = file();
    let text =
        "theme = \"mauve\"\npull.mode = \"rebase\"\nfont.size = 400\n%$!\ndiff.wrap_lines = true\n";
    launch(cx, &file, Some(text), |cx| {
        let settings = Settings::get(cx);
        assert_eq!(settings.theme, ThemeChoice::System);
        assert_eq!(settings.font_size, 13.);
        // Seen red: a parser that gives up at the first line it can't read.
        assert_eq!(settings.pull_mode, PullMode::Rebase);
        assert!(settings.wrap_lines);
        Settings::update(cx, |settings| settings.wrap_lines = false);
    });
    assert_eq!(
        std::fs::read_to_string(app_data::aside(&file)).unwrap(),
        text
    );
}

#[gpui::test]
fn a_file_of_junk_or_a_folder_in_its_place_never_stops_a_launch(cx: &mut TestAppContext) {
    let (_dir, file) = file();
    std::fs::write(&file, b"\xff\xfe\x00\x01theme\x00=").unwrap();
    launch(cx, &file, None, |cx| {
        assert_eq!(*Settings::get(cx), Settings::default());
    });
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    launch(cx, &file, None, |cx| {
        Settings::update(cx, |settings| settings.wrap_lines = true);
        assert!(Settings::get(cx).wrap_lines, "the change holds until exit");
    });
}

#[gpui::test]
fn a_theme_the_user_picks_colours_the_window_at_once(cx: &mut TestAppContext) {
    use crate::theme::ActivePalette;
    let (_dir, file) = file();
    launch(cx, &file, Some("theme = \"dark\""), |cx| {
        assert!(cx.palette().dark);
        Settings::update(cx, |settings| settings.theme = ThemeChoice::Light);
        assert!(!cx.palette().dark);
    });
}
