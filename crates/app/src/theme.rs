//! Cairn's colours, dark and light. Every view takes its colours from [`Palette`], never from a
//! literal, and gpui-component's own widgets are given the same ones.

use cairn_repo::Token;
use gpui::{App, Global, Hsla, WindowAppearance, px, rgb, rgba};
use gpui_component::{Theme, ThemeColor, ThemeMode};

use crate::settings::{Settings, ThemeChoice};

/// The colours of the theme in use: `cx.palette()`.
#[derive(Clone, Debug)]
pub struct Palette {
    pub dark: bool,
    /// Behind everything.
    pub background: Hsla,
    /// Side panels and the toolbar.
    pub panel: Hsla,
    /// Menus, dialogs and anything else floating above the window.
    pub raised: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    /// Text that supports other text: dates, counts, hints.
    pub muted: Hsla,
    /// The colour of what is current or focused, and of links.
    pub accent: Hsla,
    /// Text on an accent-coloured button.
    pub on_accent: Hsla,
    pub button: Hsla,
    pub button_hover: Hsla,
    /// Behind a row under the pointer, and a selected one.
    pub row_hover: Hsla,
    pub row_selected: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    /// A changed file's letter and lines.
    pub added: Hsla,
    pub removed: Hsla,
    pub modified: Hsla,
    pub renamed: Hsla,
    pub conflicted: Hsla,
    /// Behind an added or removed line of a diff, and behind the words that differ in it.
    pub added_line: Hsla,
    pub removed_line: Hsla,
    pub added_word: Hsla,
    pub removed_word: Hsla,
    /// The two sides of a conflict.
    pub ours: Hsla,
    pub theirs: Hsla,
    /// The graph's branch lines, by `RowLanes::color` modulo their number.
    pub lanes: Vec<Hsla>,
    syntax: Syntax,
}

#[derive(Clone, Debug)]
struct Syntax {
    comment: Hsla,
    keyword: Hsla,
    string: Hsla,
    number: Hsla,
    function: Hsla,
    kind: Hsla,
    property: Hsla,
    punctuation: Hsla,
    tag: Hsla,
}

impl Global for Palette {}

/// Reads the theme's colours from any context.
pub trait ActivePalette {
    fn palette(&self) -> &Palette;
}

impl ActivePalette for App {
    fn palette(&self) -> &Palette {
        self.global::<Palette>()
    }
}

fn hex(color: u32) -> Hsla {
    rgb(color).into()
}

fn hexa(color: u32) -> Hsla {
    rgba(color).into()
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            background: hex(0x14161a),
            panel: hex(0x191c21),
            raised: hex(0x20242b),
            border: hex(0x2a2f37),
            text: hex(0xe6edf3),
            muted: hex(0x8b949e),
            accent: hex(0x58a6ff),
            on_accent: hex(0x0b1220),
            button: hex(0x2a2f37),
            button_hover: hex(0x363c46),
            row_hover: hexa(0xffffff0a),
            row_selected: hexa(0x58a6ff2e),
            danger: hex(0xff7a90),
            warning: hex(0xe3b341),
            success: hex(0x56d364),
            added: hex(0x56d364),
            removed: hex(0xff7a90),
            modified: hex(0xe3b341),
            renamed: hex(0x79c0ff),
            conflicted: hex(0xf0883e),
            added_line: hexa(0x2ea04326),
            removed_line: hexa(0xf8514926),
            added_word: hexa(0x2ea04366),
            removed_word: hexa(0xf8514966),
            ours: hex(0x39c5cf),
            theirs: hex(0xbc8cff),
            lanes: [
                0x58a6ff, 0x56d364, 0xe3b341, 0xf778ba, 0xbc8cff, 0x39c5cf, 0xf0883e, 0xff7b72,
                0xa5d6ff, 0x9ece6a,
            ]
            .map(hex)
            .to_vec(),
            syntax: Syntax {
                comment: hex(0x8b949e),
                keyword: hex(0xff7b72),
                string: hex(0xa5d6ff),
                number: hex(0x79c0ff),
                function: hex(0xd2a8ff),
                kind: hex(0xffa657),
                property: hex(0x79c0ff),
                punctuation: hex(0xb1bac4),
                tag: hex(0x7ee787),
            },
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            background: hex(0xffffff),
            panel: hex(0xf6f8fa),
            raised: hex(0xffffff),
            border: hex(0xd0d7de),
            text: hex(0x1f2328),
            muted: hex(0x59636e),
            accent: hex(0x0969da),
            on_accent: hex(0xffffff),
            button: hex(0xe9edf1),
            button_hover: hex(0xdde3e9),
            row_hover: hexa(0x0000000a),
            row_selected: hexa(0x0969da24),
            danger: hex(0xcf222e),
            warning: hex(0x9a6700),
            success: hex(0x1a7f37),
            added: hex(0x1a7f37),
            removed: hex(0xcf222e),
            modified: hex(0x9a6700),
            renamed: hex(0x0969da),
            conflicted: hex(0xbc4c00),
            added_line: hexa(0xaceebb59),
            removed_line: hexa(0xffcecb66),
            added_word: hexa(0x4ac26b73),
            removed_word: hexa(0xff818273),
            ours: hex(0x1b7c83),
            theirs: hex(0x8250df),
            lanes: [
                0x0969da, 0x1a7f37, 0x9a6700, 0xbf3989, 0x8250df, 0x1b7c83, 0xbc4c00, 0xcf222e,
                0x218bff, 0x4d7c0f,
            ]
            .map(hex)
            .to_vec(),
            syntax: Syntax {
                comment: hex(0x59636e),
                keyword: hex(0xcf222e),
                string: hex(0x0a3069),
                number: hex(0x0550ae),
                function: hex(0x8250df),
                kind: hex(0x953800),
                property: hex(0x0550ae),
                punctuation: hex(0x424a53),
                tag: hex(0x116329),
            },
        }
    }

    /// The colour of a piece of source code.
    pub fn token(&self, token: Token) -> Hsla {
        let syntax = &self.syntax;
        match token {
            Token::Comment => syntax.comment,
            Token::Keyword | Token::Operator => syntax.keyword,
            Token::String => syntax.string,
            Token::Number | Token::Constant => syntax.number,
            Token::Function => syntax.function,
            Token::Type => syntax.kind,
            Token::Property | Token::Attribute => syntax.property,
            Token::Punctuation => syntax.punctuation,
            Token::Tag => syntax.tag,
            Token::Heading => self.accent,
            Token::Variable => self.text,
            Token::Invalid => self.danger,
        }
    }

    pub fn lane(&self, color: u16) -> Hsla {
        self.lanes[usize::from(color) % self.lanes.len()]
    }
}

/// Sets the colours and fonts the settings ask for: before the first view draws, when the user
/// changes them, and when the OS turns dark or light under a theme that follows it.
pub fn follow_settings(cx: &mut App) {
    let settings = Settings::get(cx);
    let dark = match settings.theme {
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
        ThemeChoice::System => matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    apply(dark, cx);
}

/// Sets the colours of the dark or the light theme, and the settings' fonts.
fn apply(dark: bool, cx: &mut App) {
    let palette = if dark {
        Palette::dark()
    } else {
        Palette::light()
    };
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let settings = Settings::get(cx);
    let font_size = settings.font_size;
    let mono_font = settings.mono_font.clone();
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        color_widgets(&mut theme.colors, &palette);
        // Widgets size their text and padding by this: their small text is 7/8 of it, which
        // lands on the size of Cairn's own.
        theme.font_size = px(font_size + 2.);
        theme.mono_font_size = px(font_size - 0.5);
        if let Some(family) = mono_font {
            theme.mono_font_family = family;
        }
        // The code editor has colours of its own.
        let editor = &mut std::sync::Arc::make_mut(&mut theme.highlight_theme).style;
        editor.editor_background = Some(palette.background);
        editor.editor_gutter_background = Some(palette.background);
        editor.editor_active_line = Some(palette.row_hover);
        theme.radius = px(4.);
        theme.radius_lg = px(6.);
        theme.shadow = false;
    });
    cx.set_global(palette);
    cx.refresh_windows();
}

/// Gives gpui-component's widgets the palette's colours.
fn color_widgets(colors: &mut ThemeColor, palette: &Palette) {
    let p = palette;
    // A step towards the text: what a pressed or hovered filled button turns to.
    let step = |color: Hsla, by: f32| color.blend(p.text.opacity(by));
    let quiet_hover = p.row_hover.opacity(if p.dark { 0.08 } else { 0.06 });
    colors.background = p.background;
    colors.foreground = p.text;
    colors.border = p.border;
    colors.window_border = p.border;
    colors.input = p.border;
    colors.ring = p.accent;
    colors.caret = p.accent;
    colors.selection = p.accent.opacity(0.35);
    colors.muted = p.button;
    colors.muted_foreground = p.muted;
    colors.accent = quiet_hover;
    colors.accent_foreground = p.text;
    colors.overlay = gpui::black().opacity(if p.dark { 0.45 } else { 0.25 });

    colors.primary = p.accent;
    colors.primary_hover = step(p.accent, 0.12);
    colors.primary_active = step(p.accent, 0.2);
    colors.primary_foreground = p.on_accent;
    colors.button_primary = p.accent;
    colors.button_primary_hover = colors.primary_hover;
    colors.button_primary_active = colors.primary_active;
    colors.button_primary_foreground = p.on_accent;

    colors.secondary = p.button;
    colors.secondary_hover = p.button_hover;
    colors.secondary_active = step(p.button_hover, 0.06);
    colors.secondary_foreground = p.text;
    colors.button = p.button;
    colors.button_hover = p.button_hover;
    colors.button_active = colors.secondary_active;
    colors.button_foreground = p.text;
    colors.button_secondary = p.button;
    colors.button_secondary_hover = p.button_hover;
    colors.button_secondary_active = colors.secondary_active;
    colors.button_secondary_foreground = p.text;

    colors.danger = p.danger;
    colors.danger_hover = step(p.danger, 0.12);
    colors.danger_active = step(p.danger, 0.2);
    colors.danger_foreground = p.on_accent;
    colors.button_danger = p.danger.opacity(0.16);
    colors.button_danger_hover = p.danger.opacity(0.26);
    colors.button_danger_active = p.danger.opacity(0.34);
    colors.button_danger_foreground = p.danger;
    colors.warning = p.warning;
    colors.warning_hover = step(p.warning, 0.12);
    colors.warning_active = step(p.warning, 0.2);
    colors.warning_foreground = p.on_accent;
    colors.success = p.success;
    colors.success_foreground = p.on_accent;
    colors.info = p.accent;
    colors.info_foreground = p.on_accent;
    colors.link = p.accent;
    colors.link_hover = colors.primary_hover;
    colors.link_active = colors.primary_active;

    colors.popover = p.raised;
    colors.popover_foreground = p.text;
    colors.list = p.background;
    colors.list_even = p.background;
    colors.list_hover = p.row_hover;
    colors.list_active = p.row_selected;
    colors.list_active_border = p.accent;
    colors.list_highlight_foreground = p.accent;
    colors.table = p.background;
    colors.table_even = p.background;
    colors.table_hover = p.row_hover;
    colors.table_active = p.row_selected;
    colors.table_active_border = p.accent;
    colors.table_row_border = p.border;

    colors.sidebar = p.panel;
    colors.sidebar_foreground = p.text;
    colors.sidebar_border = p.border;
    colors.sidebar_accent = p.row_selected;
    colors.sidebar_accent_foreground = p.text;
    colors.tab_bar = p.panel;
    colors.tab = p.panel;
    colors.tab_foreground = p.muted;
    colors.tab_active = p.background;
    colors.tab_active_foreground = p.text;
    colors.tab_bar_segmented = p.button;
    colors.title_bar = p.panel;
    colors.title_bar_border = p.border;
    colors.status_bar = p.panel;
    colors.status_bar_border = p.border;
    colors.group_box = p.panel;
    colors.group_box_foreground = p.text;
    colors.progress_bar = p.accent;
    colors.switch = p.button_hover;
    colors.switch_thumb = gpui::white();
    colors.scrollbar = gpui::transparent_black();
    colors.scrollbar_thumb = p.muted.opacity(0.35);
    colors.scrollbar_thumb_hover = p.muted.opacity(0.6);
    colors.drag_border = p.accent;
}
