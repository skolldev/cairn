//! The user's preferences. Any view reads them with [`Settings::get`] and changes them with
//! [`Settings::update`], which redraws every window and saves them.
//!
//! They are kept in `settings.toml` in the app-data folder, one `key = value` a line, for the
//! user to read and edit too. A value that makes no sense falls back to its default, alone.

pub mod file;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use cairn_repo::{GraphOptions, PullMode};
use gpui::{App, Global, SharedString};

use crate::{app_data, motion, theme};
use file::{Lines, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub motion: MotionChoice,
    /// The size of Cairn's text, in logical pixels.
    pub font_size: f32,
    /// The family diffs and git's own words are set in, or `None` for the platform's. Views take
    /// it from `cx.theme().mono_font_family`.
    pub mono_font: Option<SharedString>,
    pub diff_layout: DiffLayout,
    pub ignore_whitespace: bool,
    pub wrap_lines: bool,
    pub pull_mode: PullMode,
    pub graph: GraphOptions,
    /// Fetch this often while a repository is open, in minutes, or never.
    pub auto_fetch_minutes: Option<u32>,
    pub sidebar_width: f32,
    pub details_width: f32,
    /// How wide the list of files is in a pull request's review.
    pub review_width: f32,
    /// The widest the graph's lanes get, or `None` for as wide as suits the window.
    pub lanes_width: Option<f32>,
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

/// How much Cairn moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionChoice {
    #[default]
    System,
    Full,
    Reduced,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffLayout {
    #[default]
    Unified,
    SideBySide,
}

/// The font sizes a row of the window has room for.
pub const FONT_SIZES: std::ops::RangeInclusive<u32> = 11..=16;

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            motion: MotionChoice::default(),
            font_size: 13.,
            mono_font: None,
            diff_layout: DiffLayout::default(),
            ignore_whitespace: false,
            wrap_lines: false,
            pull_mode: PullMode::default(),
            graph: GraphOptions::default(),
            auto_fetch_minutes: None,
            sidebar_width: 260.,
            details_width: 380.,
            review_width: 288.,
            lanes_width: None,
            files_as_tree: false,
        }
    }
}

impl Global for Settings {}

/// The file as it was read, so that a save keeps what this Cairn doesn't know.
#[derive(Default)]
struct Saved {
    file: Option<PathBuf>,
    lines: Lines,
}

impl Global for Saved {}

/// A setting with a few named values.
trait Named: Copy + PartialEq + 'static {
    const NAMES: &'static [(Self, &'static str)];

    fn name(self) -> Value {
        let named = Self::NAMES.iter().find(|(value, _)| *value == self);
        Value::Text(named.map_or("", |(_, name)| name).to_owned())
    }

    fn named(value: &Value) -> Option<Self> {
        let text = value.text()?;
        let named = Self::NAMES.iter().find(|(_, name)| *name == text)?;
        Some(named.0)
    }
}

impl Named for ThemeChoice {
    const NAMES: &'static [(Self, &'static str)] = &[
        (ThemeChoice::System, "system"),
        (ThemeChoice::Dark, "dark"),
        (ThemeChoice::Light, "light"),
    ];
}

impl Named for MotionChoice {
    const NAMES: &'static [(Self, &'static str)] = &[
        (MotionChoice::System, "system"),
        (MotionChoice::Full, "full"),
        (MotionChoice::Reduced, "reduced"),
    ];
}

impl Named for DiffLayout {
    const NAMES: &'static [(Self, &'static str)] = &[
        (DiffLayout::Unified, "unified"),
        (DiffLayout::SideBySide, "side-by-side"),
    ];
}

/// Named as git's own `pull.ff` and `pull.rebase` would have it.
impl Named for PullMode {
    const NAMES: &'static [(Self, &'static str)] = &[
        (PullMode::FastForwardOnly, "ff-only"),
        (PullMode::Merge, "merge"),
        (PullMode::Rebase, "rebase"),
    ];
}

impl Settings {
    pub fn get(cx: &App) -> &Settings {
        cx.global::<Settings>()
    }

    /// Changes the settings, everywhere at once, and saves them.
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Settings)) {
        let before = Settings::get(cx).clone();
        change(cx.global_mut::<Settings>());
        let settings = Settings::get(cx).clone();
        if settings == before {
            return;
        }
        let looks = |s: &Settings| (s.theme, s.font_size.to_bits(), s.mono_font.clone());
        if looks(&settings) != looks(&before) {
            theme::follow_settings(cx);
        }
        if settings.motion != before.motion {
            motion::follow_settings(cx);
        }
        let saved = cx.global_mut::<Saved>();
        settings.print_into(&mut saved.lines);
        if let Some(file) = &saved.file {
            app_data::write(file, saved.lines.print());
        }
        cx.refresh_windows();
    }

    fn read_from(lines: &mut Lines) -> Self {
        let default = Self::default();
        let sizes = (*FONT_SIZES.start() as f32, *FONT_SIZES.end() as f32);
        let mut on = |key: &str, default: bool| lines.read(key, Value::bool).unwrap_or(default);
        let graph = GraphOptions {
            remotes: on("graph.remotes", default.graph.remotes),
            tags: on("graph.tags", default.graph.tags),
            stashes: on("graph.stashes", default.graph.stashes),
            only: Vec::new(),
        };
        let ignore_whitespace = on("diff.ignore_whitespace", default.ignore_whitespace);
        let wrap_lines = on("diff.wrap_lines", default.wrap_lines);
        let files_as_tree = on("files.as_tree", default.files_as_tree);
        Self {
            theme: lines.read("theme", Named::named).unwrap_or(default.theme),
            motion: lines.read("motion", Named::named).unwrap_or(default.motion),
            font_size: lines
                .read("font.size", |value| value.number(sizes.0, sizes.1))
                .unwrap_or(default.font_size),
            mono_font: lines.read("font.monospace", |value| {
                let family = value.text()?.trim();
                (!family.is_empty()).then(|| SharedString::from(family.to_owned()))
            }),
            diff_layout: lines
                .read("diff.layout", Named::named)
                .unwrap_or(default.diff_layout),
            ignore_whitespace,
            wrap_lines,
            pull_mode: lines
                .read("pull.mode", Named::named)
                .unwrap_or(default.pull_mode),
            graph,
            auto_fetch_minutes: lines
                .read("fetch.every_minutes", |value| value.number(0., 1440.))
                .map(|minutes| minutes as u32)
                .filter(|minutes| *minutes > 0),
            sidebar_width: lines
                .read("window.sidebar_width", |value| value.number(160., 600.))
                .unwrap_or(default.sidebar_width),
            details_width: lines
                .read("window.details_width", |value| value.number(240., 800.))
                .unwrap_or(default.details_width),
            review_width: lines
                .read("window.review_width", |value| value.number(220., 560.))
                .unwrap_or(default.review_width),
            lanes_width: lines.read("graph.lanes_width", |value| value.number(1., 4000.)),
            files_as_tree,
        }
    }

    /// Writes every setting that isn't at its default, and takes the others out, so that a later
    /// Cairn's better default reaches a user who never chose. `graph.only` belongs to the
    /// repository it was picked in, and isn't kept.
    fn print_into(&self, lines: &mut Lines) {
        let default = Self::default();
        let mut set = |key: &str, value: Value, default: Value| {
            lines.set(key, (value != default).then_some(value));
        };
        let number = |number: f32| Value::Number(f64::from(number.round()));
        set("theme", self.theme.name(), default.theme.name());
        set("motion", self.motion.name(), default.motion.name());
        set(
            "font.size",
            number(self.font_size),
            number(default.font_size),
        );
        set(
            "font.monospace",
            Value::Text(self.mono_font.clone().unwrap_or_default().to_string()),
            Value::Text(String::new()),
        );
        set(
            "diff.layout",
            self.diff_layout.name(),
            default.diff_layout.name(),
        );
        for (key, value, default) in [
            (
                "diff.ignore_whitespace",
                self.ignore_whitespace,
                default.ignore_whitespace,
            ),
            ("diff.wrap_lines", self.wrap_lines, default.wrap_lines),
            ("files.as_tree", self.files_as_tree, default.files_as_tree),
            ("graph.remotes", self.graph.remotes, default.graph.remotes),
            ("graph.tags", self.graph.tags, default.graph.tags),
            ("graph.stashes", self.graph.stashes, default.graph.stashes),
        ] {
            set(key, Value::Bool(value), Value::Bool(default));
        }
        set("pull.mode", self.pull_mode.name(), default.pull_mode.name());
        set(
            "fetch.every_minutes",
            number(self.auto_fetch_minutes.unwrap_or(0) as f32),
            number(0.),
        );
        set(
            "graph.lanes_width",
            number(self.lanes_width.unwrap_or(0.)),
            number(0.),
        );
        set(
            "window.sidebar_width",
            number(self.sidebar_width),
            number(default.sidebar_width),
        );
        set(
            "window.details_width",
            number(self.details_width),
            number(default.details_width),
        );
        set(
            "window.review_width",
            number(self.review_width),
            number(default.review_width),
        );
    }
}

/// Where the settings are kept, once they are kept anywhere.
pub fn saved_in(cx: &App) -> Option<&PathBuf> {
    cx.global::<Saved>().file.as_ref()
}

/// Reads the settings from `file`, before the first window opens, or takes the defaults and saves
/// nothing if there is none.
pub fn init(file: Option<PathBuf>, cx: &mut App) {
    let text = file.as_deref().and_then(app_data::read);
    let mut lines = match text {
        Some(text) => Lines::parse(&text),
        None => {
            Lines::parse("# Cairn's settings. Cairn keeps lines it doesn't know, comments too.")
        }
    };
    let settings = Settings::read_from(&mut lines);
    if lines.damaged()
        && let Some(file) = &file
    {
        tracing::warn!(file = %file.display(), "settings partly unreadable; a copy is kept");
        app_data::keep_aside(file);
    }
    cx.set_global(settings);
    cx.set_global(Saved { file, lines });
}
