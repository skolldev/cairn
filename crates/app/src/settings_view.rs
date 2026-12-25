//! The settings, in place of the repository: its sections on the left, and one of them. A change
//! holds at once and is saved. There is nothing to confirm.

pub mod accounts;
#[cfg(test)]
mod tests;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, FontWeight, IntoElement,
    ParentElement, Render, ScrollHandle, SharedString, Styled, Window, div, point, prelude::*, px,
    rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Disableable, Icon, Selectable, Sizable};

use crate::actions::CloseFile;
use crate::icons::IconName;
use crate::settings::{self, DiffLayout, FONT_SIZES, MotionChoice, Settings, ThemeChoice};
use crate::shortcuts;
use crate::theme::ActivePalette;
use crate::toolbar::PULL_MODES;
use crate::workspace::Workspace;
use accounts::AccountsPage;

/// A section of the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Diffs,
    Graph,
    Git,
    Accounts,
    Keyboard,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::General,
        Page::Diffs,
        Page::Graph,
        Page::Git,
        Page::Accounts,
        Page::Keyboard,
    ];

    fn title(self) -> &'static str {
        match self {
            Page::General => "Appearance",
            Page::Diffs => "Diffs",
            Page::Graph => "Graph",
            Page::Git => "Fetch and pull",
            Page::Accounts => "Accounts",
            Page::Keyboard => "Keyboard shortcuts",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Page::General => IconName::SunMoon,
            Page::Diffs => IconName::FileDiff,
            Page::Graph => IconName::GitBranch,
            Page::Git => IconName::CloudDownload,
            Page::Accounts => IconName::KeyRound,
            Page::Keyboard => IconName::Keyboard,
        }
    }
}

/// The monospace families offered, of those installed.
const MONO_FONTS: &[&str] = &[
    "Berkeley Mono",
    "Cascadia Code",
    "Cascadia Mono",
    "Consolas",
    "Courier New",
    "DejaVu Sans Mono",
    "Fira Code",
    "Hack",
    "IBM Plex Mono",
    "Inconsolata",
    "Iosevka",
    "JetBrains Mono",
    "JetBrainsMono Nerd Font",
    "Liberation Mono",
    "Menlo",
    "Monaco",
    "Noto Sans Mono",
    "SF Mono",
    "Source Code Pro",
    "Ubuntu Mono",
];

/// The auto-fetch intervals offered, in minutes.
const INTERVALS: [Option<u32>; 6] = [None, Some(1), Some(5), Some(10), Some(30), Some(60)];

pub struct SettingsView {
    page: Page,
    accounts: Entity<AccountsPage>,
    /// Those of [`MONO_FONTS`] this machine has, once it has said.
    fonts: Vec<SharedString>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl SettingsView {
    pub fn new(
        page: Page,
        workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Listing every font takes a good part of a second.
        let text = cx.text_system().clone();
        let names = cx
            .background_executor()
            .spawn(async move { text.all_font_names() });
        cx.spawn(async move |this, cx| {
            let names = names.await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.fonts = MONO_FONTS
                    .iter()
                    .filter(|font| names.iter().any(|name| name == *font))
                    .map(|font| SharedString::from(*font))
                    .collect();
                cx.notify();
            });
        })
        .detach();
        Self {
            page,
            accounts: cx.new(|cx| AccountsPage::new(workspace, window, cx)),
            fonts: Vec::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        if page != self.page {
            // Every page starts at its top, wherever the one before was scrolled to.
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.page = page;
        cx.notify();
    }

    pub fn ask_for_token(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.accounts
            .update(cx, |accounts, cx| accounts.ask_for(url, window, cx));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    fn general(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let settings = Settings::get(cx);
        let size = settings.font_size as u32;
        let sizes = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new("smaller")
                    .debug_selector(|| "settings:smaller".to_owned())
                    .small()
                    .icon(IconName::Minus)
                    .tooltip("Smaller")
                    .disabled(size <= *FONT_SIZES.start())
                    .on_click(move |_, _, cx| {
                        Settings::update(cx, |settings| settings.font_size -= 1.);
                    }),
            )
            .child(
                div()
                    .w(px(48.))
                    .flex()
                    .justify_center()
                    .child(format!("{size} px")),
            )
            .child(
                Button::new("larger")
                    .debug_selector(|| "settings:larger".to_owned())
                    .small()
                    .icon(IconName::Plus)
                    .tooltip("Larger")
                    .disabled(size >= *FONT_SIZES.end())
                    .on_click(move |_, _, cx| {
                        Settings::update(cx, |settings| settings.font_size += 1.);
                    }),
            );
        let fonts = self.fonts.clone();
        let chosen = settings.mono_font.clone();
        let family = Button::new("mono-font")
            .debug_selector(|| "settings:mono-font".to_owned())
            .small()
            .label(
                chosen
                    .clone()
                    .unwrap_or_else(|| format!("Default ({})", cx.theme().mono_font_family).into()),
            )
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let choices = std::iter::once(None).chain(fonts.iter().cloned().map(Some));
                choices.fold(menu.max_h(px(320.)).scrollable(true), |menu, choice| {
                    let label = choice.clone().unwrap_or("Default".into());
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(choice == chosen)
                            .on_click(move |_, _, cx| {
                                let choice = choice.clone();
                                Settings::update(cx, |settings| settings.mono_font = choice);
                            }),
                    )
                })
            });
        vec![
            row(
                "Theme",
                "System follows the OS as it turns dark or light.",
                choices(
                    "theme",
                    &[
                        (ThemeChoice::System, "System"),
                        (ThemeChoice::Dark, "Dark"),
                        (ThemeChoice::Light, "Light"),
                    ],
                    settings.theme,
                    |settings, theme| settings.theme = theme,
                    cx,
                ),
                cx,
            ),
            row(
                "Motion",
                "System follows the OS's own setting. Reduced keeps everything still.",
                choices(
                    "motion",
                    &[
                        (MotionChoice::System, "System"),
                        (MotionChoice::Full, "Full"),
                        (MotionChoice::Reduced, "Reduced"),
                    ],
                    settings.motion,
                    |settings, motion| settings.motion = motion,
                    cx,
                ),
                cx,
            ),
            row("Text size", "", sizes, cx),
            row(
                "Monospace font",
                "For diffs, commit ids and what git says.",
                family,
                cx,
            ),
        ]
    }

    fn diffs(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let settings = Settings::get(cx);
        vec![
            row(
                "Layout",
                "",
                choices(
                    "diff-layout",
                    &[
                        (DiffLayout::Unified, "Unified"),
                        (DiffLayout::SideBySide, "Side by side"),
                    ],
                    settings.diff_layout,
                    |settings, layout| settings.diff_layout = layout,
                    cx,
                ),
                cx,
            ),
            row(
                "Ignore whitespace",
                "Leave out lines whose only change is spaces, tabs or line endings.",
                switch(
                    "ignore-whitespace",
                    settings.ignore_whitespace,
                    |settings, on| settings.ignore_whitespace = on,
                ),
                cx,
            ),
            row(
                "Wrap long lines",
                "",
                switch("wrap-lines", settings.wrap_lines, |settings, on| {
                    settings.wrap_lines = on;
                }),
                cx,
            ),
        ]
    }

    fn graph(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let graph = &Settings::get(cx).graph;
        vec![
            row(
                "Remote branches",
                "Show the commits only a remote branch has.",
                switch("graph-remotes", graph.remotes, |settings, on| {
                    settings.graph.remotes = on;
                }),
                cx,
            ),
            row(
                "Tags",
                "Show the commits only a tag has.",
                switch("graph-tags", graph.tags, |settings, on| {
                    settings.graph.tags = on;
                }),
                cx,
            ),
            row(
                "Stashes",
                "",
                switch("graph-stashes", graph.stashes, |settings, on| {
                    settings.graph.stashes = on;
                }),
                cx,
            ),
        ]
    }

    fn git(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let settings = Settings::get(cx);
        let every = settings.auto_fetch_minutes;
        let interval = Button::new("auto-fetch")
            .debug_selector(|| "settings:auto-fetch".to_owned())
            .small()
            .label(every_shown(every))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                INTERVALS.into_iter().fold(menu, |menu, minutes| {
                    menu.item(
                        PopupMenuItem::new(every_shown(minutes))
                            .checked(minutes == every)
                            .on_click(move |_, _, cx| {
                                Settings::update(cx, |settings| {
                                    settings.auto_fetch_minutes = minutes;
                                });
                            }),
                    )
                })
            });
        vec![
            row(
                "Pull",
                "What the Pull button does when your branch and its upstream have both moved on. \
                 Fast-forward only stops and changes nothing.",
                choices(
                    "pull-mode",
                    &PULL_MODES,
                    settings.pull_mode,
                    |settings, mode| settings.pull_mode = mode,
                    cx,
                ),
                cx,
            ),
            row(
                "Fetch in the background",
                "Every repository you have looked at since Cairn started. A failure shows only in the \
                 git log.",
                interval,
                cx,
            ),
        ]
    }
}

fn every_shown(minutes: Option<u32>) -> SharedString {
    match minutes {
        None => "Never".into(),
        Some(1) => "Every minute".into(),
        Some(60) => "Every hour".into(),
        Some(minutes) => format!("Every {minutes} minutes").into(),
    }
}

/// What belongs together, on a surface of its own with a line between its rows.
pub fn group(
    name: Option<&'static str>,
    rows: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> gpui::Div {
    let palette = cx.palette().clone();
    let rows = rows.into_iter().enumerate().map(|(ix, row)| {
        div()
            .when(ix > 0, |row| {
                row.border_t_1().border_color(palette.border.opacity(0.7))
            })
            .child(row)
    });
    div()
        .children(name.map(|name| {
            div()
                .px_4()
                .pb_2()
                .text_color(palette.muted)
                .font_weight(FontWeight::MEDIUM)
                .child(name)
        }))
        .child(
            div()
                .px_4()
                .rounded(px(10.))
                .bg(palette.panel)
                .children(rows),
        )
}

/// One setting: its name, what it means where the name doesn't say, and its control.
fn row(
    name: &'static str,
    detail: &'static str,
    control: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let palette = cx.palette();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_6()
        .min_h(px(52.))
        .py(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(name)
                .children((!detail.is_empty()).then(|| {
                    div()
                        .pt(px(2.))
                        .text_size(rems(0.8))
                        .text_color(palette.muted)
                        .child(detail)
                })),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// A few values side by side, one of them chosen.
fn choices<T: Copy + PartialEq + 'static>(
    id: &'static str,
    values: &[(T, &'static str)],
    chosen: T,
    set: fn(&mut Settings, T),
    cx: &App,
) -> impl IntoElement + use<T> {
    let palette = cx.palette();
    // The one chosen is a step above the others, which lie in a groove.
    let (groove, raised) = if palette.dark {
        (palette.background, palette.button_hover)
    } else {
        (palette.button, palette.raised)
    };
    let muted = palette.muted;
    div()
        .id(id)
        .flex()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(groove)
        .children(values.iter().map(|(value, label)| {
            let (value, label) = (*value, *label);
            let is_chosen = value == chosen;
            Button::new(label)
                .debug_selector(move || format!("settings:{id}:{label}"))
                .ghost()
                .small()
                .px(px(10.))
                .label(label)
                .selected(is_chosen)
                .toggled(is_chosen)
                .map(|button| {
                    if is_chosen {
                        button.bg(raised)
                    } else {
                        button.text_color(muted)
                    }
                })
                .on_click(move |_, _, cx| {
                    Settings::update(cx, |settings| set(settings, value));
                })
        }))
}

fn switch(id: &'static str, on: bool, set: fn(&mut Settings, bool)) -> impl IntoElement {
    div()
        .debug_selector(move || format!("settings:{id}"))
        .child(Switch::new(id).small().checked(on).on_change(
            move |on: &bool, _: &mut Window, cx: &mut App| {
                let on = *on;
                Settings::update(cx, |settings| set(settings, on));
            },
        ))
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let pages = Page::ALL.into_iter().map(|page| {
            let title = page.title();
            div()
                .id(title)
                .debug_selector(move || format!("settings:page:{title}"))
                .tab_index(0)
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .map(|item| {
                    if page == self.page {
                        item.bg(palette.row_selected)
                    } else {
                        item.hover(|style| style.bg(palette.row_hover))
                            .active(|style| style.bg(palette.row_selected))
                    }
                })
                .focus_visible(|style| style.border_color(palette.accent))
                .on_click(cx.listener(move |this, _, _, cx| this.show(page, cx)))
                .child(
                    Icon::new(page.icon())
                        .size(px(14.))
                        .text_color(if page == self.page {
                            palette.accent
                        } else {
                            palette.muted
                        }),
                )
                .child(title)
        });
        let nav = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(200.))
            .p_2()
            .gap(px(2.))
            .bg(palette.panel)
            .border_r_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl_2()
                    .pb_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                    .child(
                        Button::new("close-settings")
                            .debug_selector(|| "settings:close".to_owned())
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip_with_action("Close settings", &CloseFile, Some("Cairn"))
                            .on_click({
                                let focus = self.focus.clone();
                                move |_, window, cx| focus.dispatch_action(&CloseFile, window, cx)
                            }),
                    ),
            )
            .children(pages);
        let content: AnyElement = match self.page {
            Page::General => group(None, self.general(cx), cx).into_any_element(),
            Page::Diffs => group(None, self.diffs(cx), cx).into_any_element(),
            Page::Graph => group(None, self.graph(cx), cx).into_any_element(),
            Page::Git => group(None, self.git(cx), cx).into_any_element(),
            Page::Accounts => self.accounts.clone().into_any_element(),
            Page::Keyboard => shortcuts::list(cx).into_any_element(),
        };
        let in_file = !matches!(self.page, Page::Accounts | Page::Keyboard);
        let file = settings::saved_in(cx).filter(|_| in_file).map(|file| {
            div()
                .px_4()
                .pt_3()
                .text_size(rems(0.8))
                .text_color(palette.muted)
                .child(format!("Saved in {}", file.display()))
        });
        div()
            .key_context("Cairn")
            .track_focus(&self.focus)
            .debug_selector(|| "settings".to_owned())
            .size_full()
            .flex()
            .child(nav)
            .child(
                div()
                    .id("settings-page")
                    .flex_1()
                    .min_w_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .max_w(px(720.))
                            .px_6()
                            .pt_5()
                            .pb_8()
                            .child(
                                div()
                                    .px_4()
                                    .pb_4()
                                    .text_size(rems(1.15))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.page.title()),
                            )
                            .child(content)
                            .children(file),
                    ),
            )
    }
}
