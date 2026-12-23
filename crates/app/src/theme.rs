//! Cairn's colours, dark and light. Every view takes its colours from [`Palette`], never from a
//! literal, and gpui-component's own widgets are given the same ones.

use cairn_repo::Token;
use gpui::{App, Global, Hsla, rgb, rgba};
use gpui_component::{Theme, ThemeMode};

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

/// Sets the colours, before the first view draws or when the user picks a theme.
pub fn apply(dark: bool, cx: &mut App) {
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
    Theme::change(mode, None, cx);
    let theme = Theme::global_mut(cx);
    theme.background = palette.background;
    theme.foreground = palette.text;
    theme.muted_foreground = palette.muted;
    theme.border = palette.border;
    theme.popover = palette.raised;
    theme.popover_foreground = palette.text;
    theme.primary = palette.accent;
    theme.primary_foreground = palette.on_accent;
    theme.danger = palette.danger;
    cx.set_global(palette);
    cx.refresh_windows();
}
