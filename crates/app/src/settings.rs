//! The user's preferences. Any view reads them with [`Settings::get`] and changes them with
//! [`Settings::update`], which redraws every window.

use cairn_repo::{GraphOptions, PullMode};
use gpui::{App, Global};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub diff_layout: DiffLayout,
    pub ignore_whitespace: bool,
    pub wrap_lines: bool,
    pub pull_mode: PullMode,
    pub graph: GraphOptions,
    /// Fetch this often while a repository is open, in minutes, or never.
    pub auto_fetch_minutes: Option<u32>,
    pub sidebar_width: f32,
    pub details_width: f32,
    /// Lists of changed files show their folders.
    pub files_as_tree: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffLayout {
    #[default]
    Unified,
    SideBySide,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            diff_layout: DiffLayout::default(),
            ignore_whitespace: false,
            wrap_lines: false,
            pull_mode: PullMode::default(),
            graph: GraphOptions::default(),
            auto_fetch_minutes: None,
            sidebar_width: 260.,
            details_width: 380.,
            files_as_tree: false,
        }
    }
}

impl Global for Settings {}

impl Settings {
    pub fn get(cx: &App) -> &Settings {
        cx.global::<Settings>()
    }

    pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
        change(cx.global_mut::<Settings>());
        cx.refresh_windows();
    }
}

/// Reads the settings, before the first window opens.
pub fn init(cx: &mut App) {
    cx.set_global(Settings::default());
}
