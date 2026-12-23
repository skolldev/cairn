//! What the window looked like when Cairn exited, for the next launch: its place on the screen
//! and its tabs. Kept in `session.toml` in the app-data folder, apart from the settings, because
//! the user never edits it and it changes all the time.

use std::path::PathBuf;

use gpui::{App, Bounds, Pixels, WindowBounds, point, px, size};

use crate::app_data;
use crate::settings::file::{Lines, Value};

/// The smallest window that still has room for its panels.
pub const LEAST_WIDTH: f32 = 640.;
pub const LEAST_HEIGHT: f32 = 420.;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub window: Option<Place>,
    /// The repositories open, by worktree root, in the order of their tabs.
    pub tabs: Vec<PathBuf>,
    pub active: usize,
}

/// Where the window was, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

/// The session file, and what it last held.
pub struct SessionFile {
    file: Option<PathBuf>,
    pub last: Session,
}

impl SessionFile {
    /// Reads the last session. Whatever is wrong with the file, the launch goes on without it.
    pub fn load(file: Option<PathBuf>) -> Self {
        let text = file.as_deref().and_then(app_data::read);
        Self {
            last: text.map(|text| Session::parse(&text)).unwrap_or_default(),
            file,
        }
    }

    pub fn default_file() -> Option<PathBuf> {
        Some(app_data::dir()?.join("session.toml"))
    }

    pub fn save(&mut self, session: Session) {
        if session != self.last {
            self.last = session;
            if let Some(file) = &self.file {
                app_data::write(file, self.last.print());
            }
        }
    }
}

impl Session {
    fn parse(text: &str) -> Self {
        let mut lines = Lines::parse(text);
        let mut number = |key: &str| lines.read(key, |value| value.number(-32_768., 32_768.));
        let mut place = || {
            Some(Place {
                x: number("window.x")?,
                y: number("window.y")?,
                width: number("window.width").filter(|w| *w >= LEAST_WIDTH)?,
                height: number("window.height").filter(|h| *h >= LEAST_HEIGHT)?,
                maximized: false,
            })
        };
        let window = place();
        let maximized = lines.read("window.maximized", Value::bool) == Some(true);
        let tabs: Vec<PathBuf> = lines
            .read("tabs", |value| Some(value.list()?.to_vec()))
            .unwrap_or_default()
            .into_iter()
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .collect();
        let active = lines
            .read("active_tab", |value| value.number(0., 1000.))
            .unwrap_or_default() as usize;
        Self {
            window: window.map(|place| Place { maximized, ..place }),
            active: active.min(tabs.len().saturating_sub(1)),
            tabs,
        }
    }

    fn print(&self) -> String {
        let mut lines = Lines::parse("# Cairn's window as it was last open.");
        if let Some(place) = self.window {
            for (key, value) in [
                ("window.x", place.x),
                ("window.y", place.y),
                ("window.width", place.width),
                ("window.height", place.height),
            ] {
                lines.set(key, Some(Value::Number(f64::from(value.round()))));
            }
            lines.set("window.maximized", Some(Value::Bool(place.maximized)));
        }
        // A path that isn't UTF-8 can't be written here, so its tab isn't restored.
        let tabs = self.tabs.iter().filter_map(|path| path.to_str());
        lines.set("tabs", Some(Value::List(tabs.map(str::to_owned).collect())));
        lines.set("active_tab", Some(Value::Number(self.active as f64)));
        lines.print()
    }
}

impl Place {
    pub fn of(bounds: WindowBounds) -> Self {
        let place = bounds.get_bounds();
        Self {
            x: place.origin.x.into(),
            y: place.origin.y.into(),
            width: place.size.width.into(),
            height: place.size.height.into(),
            maximized: matches!(bounds, WindowBounds::Maximized(_)),
        }
    }

    /// The same place now, unless its title bar would be on no screen: the monitor it was on may
    /// be gone.
    pub fn restore(self, cx: &App) -> Option<WindowBounds> {
        let bounds = Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        );
        let grip = Bounds::new(
            point(bounds.origin.x + px(80.), bounds.origin.y + px(8.)),
            size(bounds.size.width - px(240.), px(16.)),
        );
        let reachable = cx.displays().iter().any(|display| {
            let seen: Bounds<Pixels> = display.bounds().intersect(&grip);
            seen.size.width > px(60.) && seen.size.height > px(8.)
        });
        reachable.then_some(if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        })
    }
}
