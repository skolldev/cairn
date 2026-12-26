//! What stands in place of lines when there are none to show, and why.

use crate::icons::IconName;
use crate::jobs::signs;
use crate::open_file;
use cairn_repo::{DiffBody, DiffSource, FileDiff, LineKind, LocalWrite, TextDiff};
use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::*,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::label::Label;
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme as _, Sizable as _, WindowExt as _};

use super::{Body, CONTEXTS, DiffView};
use crate::theme::ActivePalette;

/// The mode git gives a submodule.
const SUBMODULE: &str = "160000";

const ONLY_DIRTY: &str = "Submodule has changes of its own";

struct State {
    icon: IconName,
    title: SharedString,
    text: SharedString,
    /// Set in the diff's font: git's own words, or names it uses.
    exact: Option<SharedString>,
    buttons: Vec<AnyElement>,
}

impl State {
    fn new(icon: IconName, title: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            text: text.into(),
            exact: None,
            buttons: Vec::new(),
        }
    }
}

impl DiffView {
    /// What to show in place of the lines, if there are none.
    pub(super) fn state(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.open.as_ref()?;
        if !self.is_current() {
            // The last file stays for a moment, so that a quick answer doesn't flash.
            return match &self.shown {
                Some(_) if !self.slow => None,
                _ if !self.slow => Some(div().into_any_element()),
                _ => Some(self.reading(cx)),
            };
        }
        let shown = self.shown.as_ref()?;
        let state = match &shown.body {
            Body::Rows(_) => return None,
            Body::Failed(error) => {
                let mut state = State::new(
                    IconName::CircleAlert,
                    "This diff couldn't be read",
                    "What git said:",
                );
                state.exact = Some(error.clone());
                state
            }
            Body::State if self.pictures.is_some() => return self.pictures(window, cx),
            Body::State if self.decoding.is_some() => {
                return Some(if self.slow {
                    self.reading(cx)
                } else {
                    div().into_any_element()
                });
            }
            Body::State => match &shown.diff {
                None => self.nothing_left(&open.source, shown.request.ignore_whitespace, cx),
                Some(diff) => self.no_lines(diff, cx),
            },
        };
        Some(self.message(state, cx))
    }

    fn reading(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "diff-reading".to_owned())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .text_color(cx.palette().muted)
            .child(signs::running(px(14.), cx.palette().accent))
            .child(format!("Reading {}…", self.name()))
            .into_any_element()
    }

    /// The two sides are the same.
    fn nothing_left(&self, source: &DiffSource, ignoring: bool, cx: &mut Context<Self>) -> State {
        let name = self.name();
        if ignoring {
            let mut state = State::new(
                IconName::Pilcrow,
                "Only whitespace changed",
                format!("Whitespace changes are hidden, and {name} has no others."),
            );
            state.buttons.push(
                Button::new("show-whitespace")
                    .debug_selector(|| "show-whitespace".to_owned())
                    .small()
                    .label("Show whitespace changes")
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_whitespace(cx)))
                    .into_any_element(),
            );
            return state;
        }
        let (title, text) = match source {
            DiffSource::Unstaged | DiffSource::Untracked => (
                "Nothing left to stage",
                format!("{name} has no unstaged changes."),
            ),
            DiffSource::Staged => ("Nothing staged", format!("{name} has no staged changes.")),
            _ => (
                "No difference",
                format!("{name} is the same on both sides."),
            ),
        };
        State::new(IconName::Check, title, text)
    }

    /// The file differs, but not by lines.
    fn no_lines(&self, diff: &FileDiff, cx: &mut Context<Self>) -> State {
        let (old, new) = (&diff.old_mode, &diff.new_mode);
        let mut state = match &diff.body {
            DiffBody::Combined { .. } => {
                let mut state = State::new(
                    IconName::GitMerge,
                    "This file has conflicts",
                    "Choose a side in the panel, or resolve it in your merge tool.",
                );
                state.buttons.push(self.mergetool(cx));
                return state;
            }
            DiffBody::Binary { old_size, new_size } => {
                let text = match (old_size, new_size) {
                    (Some(old), Some(new)) => format!("{} \u{2192} {}", bytes(*old), bytes(*new)),
                    (None, Some(new)) => bytes(*new),
                    (Some(old), None) => format!("It was {}.", bytes(*old)),
                    (None, None) => "Its content can't be shown as lines.".to_owned(),
                };
                State::new(IconName::FileDigit, "Binary file", text)
            }
            DiffBody::TooLarge { lines } => {
                let long = match lines {
                    0 => "This file is very large".to_owned(),
                    lines => format!("This diff has {} lines", super::body::thousands(*lines)),
                };
                let stages = self.whole_file(cx).is_some();
                let text = if stages {
                    format!("{long}. You can still stage or unstage all of it.")
                } else {
                    format!("{long}.")
                };
                let mut state = State::new(IconName::FileText, "Too large to show", text);

                if *lines > 0 && self.open.as_ref().is_some_and(|open| !open.unlimited) {
                    state.buttons.push(
                        Button::new("show-anyway")
                            .debug_selector(|| "show-anyway".to_owned())
                            .small()
                            .label("Show anyway")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.unlimited = true;
                                view.ask(cx);
                            }))
                            .into_any_element(),
                    );
                }
                if self.context > CONTEXTS[0] || !self.revealed.is_empty() {
                    state.buttons.push(
                        Button::new("less-context")
                            .small()
                            .label("Show less context")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.context = CONTEXTS[0];
                                view.revealed.clear();
                                view.ask(cx);
                            }))
                            .into_any_element(),
                    );
                }
                state
            }
            DiffBody::Text(text) => submodule(text),
            _ => match (&diff.old_path, &diff.new_path) {
                (None, Some(_)) => State::new(
                    IconName::File,
                    "Empty file",
                    "It is new, with nothing in it.",
                ),
                (Some(_), None) => State::new(
                    IconName::File,
                    "Empty file",
                    "It was deleted, with nothing in it.",
                ),
                (Some(old), Some(new)) if old != new => {
                    let mut state =
                        State::new(IconName::FileSymlink, "Renamed", "Its content is the same.");
                    state.exact = Some(format!("{old}\n{new}").into());
                    state
                }
                _ => State::new(
                    IconName::File,
                    "No lines changed",
                    "Its content is the same.",
                ),
            },
        };
        if let (Some(old), Some(new)) = (old, new)
            && old != new
        {
            let (title, text) = match (old.as_str(), new.as_str()) {
                ("100644", "100755") => ("Now executable", "Its content is the same."),
                ("100755", "100644") => ("No longer executable", "Its content is the same."),
                _ => ("Mode changed", "Its content is the same."),
            };
            if diff.body == DiffBody::Empty && diff.old_path == diff.new_path {
                (state.title, state.text) = (title.into(), text.into());
            }
            let mode = format!("mode {old} \u{2192} {new}");
            state.exact = Some(match state.exact {
                Some(exact) => format!("{exact}\n{mode}").into(),
                None => mode.into(),
            });
        }
        // `git add` takes a submodule's commit, and nothing that isn't in one.
        if state.title != ONLY_DIRTY {
            state.buttons.extend(self.whole_file(cx));
        }
        state
    }

    /// Stages or unstages the file, where there are no lines to do it by.
    pub(super) fn whole_file(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let label = match self.open.as_ref()?.source {
            DiffSource::Unstaged | DiffSource::Untracked => "Stage file",
            DiffSource::Staged => "Unstage file",
            _ => return None,
        };
        let button = Button::new("whole-file")
            .debug_selector(|| "whole-file".to_owned())
            .small()
            .primary()
            .label(label)
            .on_click(cx.listener(|view, _, _, _| view.move_whole_file()));
        Some(button.into_any_element())
    }

    /// Does what the button for the whole file does.
    pub(super) fn move_whole_file(&self) {
        let Some(open) = &self.open else {
            return;
        };
        let mut paths = vec![open.path.clone()];
        paths.extend(open.from.clone());
        match open.source {
            DiffSource::Staged => self.operations.write(LocalWrite::Unstage(paths)),
            DiffSource::Unstaged | DiffSource::Untracked => {
                self.operations.write(LocalWrite::Stage(paths));
            }
            _ => {}
        }
    }

    /// Above the lines of a conflicted file: they can be read here, and resolved elsewhere.
    pub(super) fn conflict(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let conflicted = self.open.as_ref()?.source == DiffSource::Unstaged;
        if !(self.is_current() && self.is_combined() && conflicted) {
            return None;
        }
        let palette = cx.palette().clone();
        let strip = div()
            .debug_selector(|| "diff-conflict".to_owned())
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(palette.border)
            .bg(palette.conflicted.opacity(0.12))
            .child(
                gpui_component::Icon::new(IconName::GitMerge)
                    .small()
                    .text_color(palette.conflicted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child("This file has conflicts. Take one side in the panel, or merge them."),
            )
            .child(self.mergetool(cx));
        Some(strip.into_any_element())
    }

    fn mergetool(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("open-mergetool")
            .debug_selector(|| "open-mergetool".to_owned())
            .xsmall()
            .label("Open merge tool")
            .on_click(cx.listener(|view, _, _, _| {
                if let Some(open) = &view.open {
                    let path = open.path.clone();
                    view.operations.write(LocalWrite::OpenMergetool(path));
                }
            }))
            .into_any_element()
    }

    fn message(&self, state: State, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let mono = cx.theme().mono_font_family.clone();
        div()
            .id("diff-state")
            .debug_selector(|| format!("diff-state:{}", state.title))
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_6()
            .child(
                gpui_component::Icon::new(state.icon)
                    .size(px(28.))
                    .text_color(palette.muted.opacity(0.7)),
            )
            .child(div().text_size(px(15.)).child(state.title))
            .child(
                div()
                    .max_w(px(420.))
                    .text_center()
                    .text_color(palette.muted)
                    .child(state.text),
            )
            .children(self.no_comments().map(|why| {
                div()
                    .debug_selector(|| "diff-no-comments".to_owned())
                    .max_w(px(420.))
                    .text_center()
                    .text_color(palette.muted)
                    .child(why)
            }))
            .children(state.exact.map(|exact| {
                div()
                    .max_w(px(640.))
                    .px_3()
                    .py_2()
                    .rounded(px(4.))
                    .bg(palette.panel)
                    .border_1()
                    .border_color(palette.border)
                    .font_family(mono)
                    .text_size(px(12.))
                    .child(Label::new(exact).selectable(true))
            }))
            .when(!state.buttons.is_empty(), |this| {
                this.child(div().pt_2().flex().gap_2().children(state.buttons))
            })
            .into_any_element()
    }

    /// Opens the file in the program the system has for it, if it is sure to be text.
    pub(super) fn open_in_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_off_disk(cx) {
            let other = "The file on disk is another version. Check out the pull request first.";
            window.push_notification(Notification::info(other), cx);
            return;
        }
        let (Some(open), Some(workdir)) = (&self.open, self.operations.repo().read(cx).workdir())
        else {
            return;
        };
        let name = self.name();
        let Some(path) = crate::file_list::full_path(workdir, &open.path) else {
            return;
        };
        let there = path.clone();
        let there = cx.background_spawn(async move { there.is_file() });
        cx.spawn_in(window, async move |_, cx| {
            let there = there.await;
            let _ = cx.update(|window, cx| {
                if !there {
                    let gone = format!("{name} isn't in the working tree.");
                    window.push_notification(Notification::info(gone), cx);
                } else {
                    open_file::open(&path, cx);
                }
            });
        })
        .detach();
    }
}

/// Whether the file is a submodule, whose diff is of the commit it points at.
pub(super) fn is_submodule(diff: &FileDiff) -> bool {
    let modes = [&diff.old_mode, &diff.new_mode];
    modes.into_iter().flatten().any(|mode| mode == SUBMODULE)
}

/// What a submodule's diff says, which git prints as a line for each side's commit.
fn submodule(text: &TextDiff) -> State {
    let commit = |kind| {
        let mut lines = text.hunks.iter().flat_map(|hunk| &hunk.lines);
        let line = lines.find(|line| line.kind == kind)?;
        let line = String::from_utf8_lossy(&line.content).trim_end().to_owned();
        Some(line.strip_prefix("Subproject commit ")?.to_owned())
    };
    let short = |commit: &str| {
        let (id, dirty) = commit.split_at(commit.find('-').unwrap_or(commit.len()));
        let dirty = if dirty.is_empty() {
            ""
        } else {
            " with changes of its own"
        };
        format!("{}{dirty}", id.get(..10).unwrap_or(id))
    };
    let (title, exact) = match (commit(LineKind::Removed), commit(LineKind::Added)) {
        (Some(old), Some(new)) => {
            let title = if new.strip_suffix("-dirty") == Some(&old) {
                ONLY_DIRTY
            } else {
                "Submodule points at another commit"
            };
            (title, format!("{} \u{2192} {}", short(&old), short(&new)))
        }
        (None, Some(new)) => ("Submodule added", short(&new)),
        (Some(old), None) => ("Submodule removed", short(&old)),
        (None, None) => ("Submodule", String::new()),
    };
    let mut state = State::new(
        IconName::FolderGit2,
        title,
        "Its files have a history of their own. Open it as a repository to see them.",
    );
    state.exact = (!exact.is_empty()).then(|| exact.into());
    state
}

/// A size as people read it.
pub fn bytes(size: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if size < 1024 {
        return format!("{size} bytes");
    }
    let mut size = size as f64 / 1024.;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}
