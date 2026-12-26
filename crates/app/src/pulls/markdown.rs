//! Markdown that somebody wrote on a forge, set the way Cairn sets text.
//!
//! What is on a page here comes from people Cairn knows nothing of. So nothing in it is fetched: a
//! picture is a link that says what is on it, because its server would learn who looks and when.
//! And a link leads to the web or nowhere, never to a file or a program on this computer.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use cairn_diff::Highlighter;
use cairn_repo::{RepoPath, Token};
use gpui::{
    AnyElement, App, Div, ElementId, HighlightStyle, ImageSource, IntoElement, ParentElement,
    SharedString, StyleRefinement, Styled, StyledText, Window, div, prelude::*, px, relative, rems,
};
use gpui_component::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, TextView,
    TextViewStyle, markdown_ast::Node,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use super::kit;
use crate::icons::IconName;
use crate::theme::ActivePalette;

/// As much of a block of code as is coloured. More is generated.
const MOST: usize = 64 * 1024;

pub fn view(id: impl Into<ElementId>, text: &str, cx: &App) -> AnyElement {
    let palette = cx.palette();
    let mono = cx.theme().mono_font_family.clone();
    let plain = StyleRefinement::default;
    let mut table = (plain().border_color(palette.border)).bg(palette.background);
    table.overflow.x = Some(gpui::Overflow::Scroll);
    let style = TextViewStyle::default()
        .paragraph_gap(rems(0.7))
        // Hierarchy is weight. A description is no title page.
        .heading_font_size(|level, base| match level {
            1 => base * 1.22,
            2 => base * 1.1,
            _ => base,
        })
        .table(table)
        .table_head(plain().bg(palette.panel).text_color(palette.text));
    TextView::markdown(id, without_pictures(text).into_owned())
        .style(style)
        .inline_code_style(
            plain()
                .font_family(mono)
                .text_size(rems(0.8))
                .bg(palette.button.opacity(0.8))
                .rounded(px(4.))
                .px(px(4.)),
        )
        .list_style(plain().text_color(palette.muted))
        // Set back into the page, without the usual stripe.
        .blockquote_style(
            plain()
                .border_l_0()
                .rounded(px(6.))
                .bg(palette.text.opacity(0.04))
                .px(px(12.))
                .py(px(8.)),
        )
        // `without_pictures` leaves none. Should it miss one, this still asks nobody for it.
        .image_source(|_| {
            ImageSource::Custom(Arc::new(|_, _| {
                Some(Err(gpui::ImageCacheError::Asset("not fetched".into())))
            }))
        })
        .link(|link, _| is_web(&link.url).then(|| link.clone()))
        .link_tooltip(|url, window, cx| Tooltip::new(url.clone()).build(window, cx))
        .markdown_extensions(EXTENSIONS.clone())
        .selectable(true)
        .into_any_element()
}

/// Whether a link may be followed. A footnote's stays on the page.
fn is_web(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    ["https://", "http://", "mailto:", "#"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
}

/// One for all of it: made anew for each frame, they would have the text read again.
static EXTENSIONS: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
    let alerts: [(&str, &str, IconName); 5] = [
        ("note", "Note", IconName::Info),
        ("tip", "Tip", IconName::Lightbulb),
        ("important", "Important", IconName::CircleAlert),
        ("warning", "Warning", IconName::TriangleAlert),
        ("caution", "Caution", IconName::TriangleAlert),
    ];
    alerts.into_iter().fold(
        MarkdownExtensions::default().plugin(CodeBlock),
        |extensions, (name, title, icon)| {
            extensions.block_surface(name, move |_, cx| alert(name, title, icon, cx))
        },
    )
});

/// GitHub's `> [!NOTE]` and its like.
fn alert(name: &str, title: &'static str, icon: IconName, cx: &App) -> Div {
    let palette = cx.palette();
    let color = match name {
        "warning" => palette.warning,
        "caution" => palette.danger,
        _ => palette.quiet(),
    };
    v_flex()
        .px(px(12.))
        .py(px(10.))
        .gap(px(4.))
        .rounded(px(6.))
        .bg(palette.text.opacity(0.04))
        .child(
            h_flex().gap(px(6.)).child(kit::icon(icon, color)).child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(title),
            ),
        )
}

/// A fenced block of code, with the colours a diff has.
struct CodeBlock;

struct Coloured {
    code: SharedString,
    /// What somebody proposes in place of the lines a comment is on.
    suggestion: bool,
    tokens: Vec<(Range<usize>, Token)>,
}

impl MarkdownPlugin for CodeBlock {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "cairn-code"
    }

    fn parse(&self, node: &Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Code(code) = node else {
            return None;
        };
        let language = code.lang.as_deref().unwrap_or_default();
        let text = SharedString::from(code.value.clone());
        let coloured = Coloured {
            code: text.clone(),
            suggestion: language == "suggestion",
            tokens: tokens(language, &code.value),
        };
        Some(MarkdownNode::new("cairn-code", coloured).text(text))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = cx.palette().clone();
        let Some(block) = node.data::<Coloured>() else {
            return div().into_any_element();
        };
        let text = match block.code.is_empty() {
            true => "Take these lines out".into(),
            false => block.code.clone(),
        };
        let styles = block.tokens.iter().map(|(range, token)| {
            let color = Some(palette.token(*token));
            let style = HighlightStyle {
                color,
                ..HighlightStyle::default()
            };
            (range.clone(), style)
        });
        // A long line wraps. One that has to be scrolled to looks as if it ended there.
        v_flex()
            .rounded(px(6.))
            .bg(palette.text.opacity(0.04))
            .when(block.suggestion, |well| {
                well.child(
                    div()
                        .px(px(12.))
                        .pt(px(8.))
                        .text_size(rems(0.8))
                        .text_color(palette.muted)
                        .child("Suggested change"),
                )
            })
            .child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .text_size(rems(0.8))
                    .line_height(relative(1.55))
                    .map(|code| match block.code.is_empty() {
                        true => code.text_color(palette.muted),
                        false => code.font_family(cx.theme().mono_font_family.clone()),
                    })
                    .child(StyledText::new(text).with_highlights(styles)),
            )
            .into_any_element()
    }
}

/// What the parts of `code` are, by the name its fence has for the language. This runs while the
/// Markdown is read, and not in a frame.
fn tokens(language: &str, code: &str) -> Vec<(Range<usize>, Token)> {
    let language = language.split([' ', ',', '{']).next().unwrap_or_default();
    if language.is_empty() || code.len() > MOST {
        return Vec::new();
    }
    // A fence says `rs` or `rust`: how a file's name ends, or what a script's first line says.
    let by_extension = || {
        let path = RepoPath::new(format!("code.{language}").as_bytes());
        Some((Highlighter::new(&path, code)?, 0))
    };
    let by_name = || {
        let line = format!("#!/usr/bin/env {language}\n");
        let content = format!("{line}{code}");
        Some((
            Highlighter::new(&RepoPath::new(b"code"), content)?,
            line.len(),
        ))
    };
    let Some((mut highlighter, before)) = by_extension().or_else(by_name) else {
        return Vec::new();
    };
    let lines = highlighter.advance(usize::MAX, &|| false);
    let mut start = 0;
    let mut found = Vec::new();
    let skip = usize::from(before > 0);
    for (line, spans) in code.split_inclusive('\n').zip(lines.into_iter().skip(skip)) {
        found.extend(
            (spans.into_iter())
                .map(|span| (start + span.range.start..start + span.range.end, span.token))
                .filter(|(range, _)| {
                    !range.is_empty() && code.get(range.start..range.end).is_some()
                }),
        );
        start += line.len();
    }
    found
}

/// `text` with a link in place of each picture, named by what the picture is said to show, and
/// without what its author left for authors, as templates do in `<!-- -->`. Code stays as it is.
pub fn without_pictures(text: &str) -> Cow<'_, str> {
    let lower = text.to_ascii_lowercase();
    if !["![", "<img", "<!--"]
        .iter()
        .any(|mark| lower.contains(mark))
    {
        return Cow::Borrowed(text);
    }
    let mut writer = Writer {
        out: String::with_capacity(text.len()),
    };
    let mut fence: Option<&str> = None;
    // Inside a block of HTML, Markdown means nothing.
    let mut html = false;
    // What isn't in a fence, up to the next one, since a comment may span several lines.
    let mut start = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches([' ', '>', '\t']);
        let opens = ["```", "~~~"]
            .into_iter()
            .find(|mark| trimmed.starts_with(mark));
        match (fence, opens) {
            (None, Some(mark)) => {
                writer.prose(&text[start..at], &mut html);
                start = at;
                fence = Some(mark);
            }
            (Some(mark), Some(end)) if mark == end => {
                at += line.len();
                writer.out.push_str(&text[start..at]);
                start = at;
                fence = None;
                html = false;
                continue;
            }
            _ => {}
        }
        at += line.len();
    }
    match fence {
        Some(_) => writer.out.push_str(&text[start..]),
        None => writer.prose(&text[start..], &mut html),
    }
    Cow::Owned(writer.out)
}

struct Writer {
    out: String,
}

/// What a picture without any words is called.
const UNNAMED: &str = "Picture";

impl Writer {
    fn prose(&mut self, text: &str, html: &mut bool) {
        let mut rest = text;
        let mut line_start = true;
        // Inside a link of HTML's own, another link means nothing.
        let mut linked = false;
        while let Some(next) = rest.chars().next() {
            if line_start {
                let line = rest.lines().next().unwrap_or_default().trim_start();
                let opens = line.strip_prefix('<').is_some_and(|tag| {
                    tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
                });
                let own_line = line.to_ascii_lowercase().starts_with("<img");
                *html = !line.is_empty() && (*html || opens && !own_line);
                linked &= *html;
            }
            let taken = match next {
                '\\' if !*html => {
                    let two: usize = rest.chars().take(2).map(char::len_utf8).sum();
                    self.out.push_str(&rest[..two]);
                    two
                }
                '`' if !*html => {
                    let whole = code_span(rest);
                    self.out.push_str(&rest[..whole]);
                    whole
                }
                '<' => self.tag(rest, *html, &mut linked),
                '!' if rest.starts_with("![") && !*html => match bracketed(&rest[1..]) {
                    Some(alt) => {
                        self.out.push('[');
                        self.out.push_str(named(alt));
                        self.out.push(']');
                        // Where it leads follows, and serves a link as well.
                        1 + alt.len() + 2
                    }
                    None => self.copy(next),
                },
                // A picture that is a link leads where the link does.
                '[' if !*html => match bracketed(rest).filter(|_| linked_picture(rest)) {
                    Some(inside) => {
                        self.out.push('[');
                        self.out.push_str(&only_words(inside));
                        self.out.push(']');
                        inside.len() + 2
                    }
                    None => self.copy(next),
                },
                _ => self.copy(next),
            };
            line_start = rest[..taken].ends_with('\n');
            rest = &rest[taken..];
        }
    }

    fn copy(&mut self, next: char) -> usize {
        self.out.push(next);
        next.len_utf8()
    }

    /// Something of HTML's. Returns how much of `rest` it was.
    fn tag(&mut self, rest: &str, html: bool, linked: &mut bool) -> usize {
        if rest.starts_with("<!--") {
            return rest.find("-->").map_or(rest.len(), |end| end + 3);
        }
        let Some(end) = tag_end(rest) else {
            return self.copy('<');
        };
        let tag = &rest[..end];
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("<a ") {
            *linked = true;
        } else if lower.starts_with("</a") {
            *linked = false;
        }
        let is_picture = lower
            .strip_prefix("<img")
            .is_some_and(|after| after.starts_with([' ', '\n', '\t', '/', '>']));
        if !is_picture {
            self.out.push_str(tag);
            return end;
        }
        let alt = attribute(tag, "alt").unwrap_or_default();
        let alt = named(alt.trim()).to_owned();
        let source = attribute(tag, "src").filter(|url| is_web(url) && !url.contains(['<', '>']));
        self.out.push_str(&match source {
            Some(url) if html && !*linked => format!("<a href=\"{url}\">{alt}</a>"),
            Some(url) if !*linked => format!("[{alt}](<{url}>)"),
            _ => alt,
        });
        end
    }
}

fn named(alt: &str) -> &str {
    match alt.trim() {
        "" => UNNAMED,
        alt => alt,
    }
}

/// How long the code that starts here with backticks is, or the backticks if it isn't any.
fn code_span(text: &str) -> usize {
    let ticks = text.bytes().take_while(|byte| *byte == b'`').count();
    let paragraph = text.find("\n\n").unwrap_or(text.len());
    let mut at = ticks;
    while let Some(next) = text.get(at..paragraph).and_then(|rest| rest.find('`')) {
        let run = text[at + next..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        at += next + run;
        if run == ticks {
            return at;
        }
    }
    ticks
}

/// How many brackets deep a link's words may be. Whoever writes thousands wants every one of them
/// looked for to the end of the text.
const DEEPEST: i32 = 32;

/// What is between the bracket that `text` starts with and the one that closes it.
fn bracketed(text: &str) -> Option<&str> {
    let mut depth = 0;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' if depth == DEEPEST => return None,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[1..at]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether `text` starts with a link that has a picture for its words.
fn linked_picture(text: &str) -> bool {
    bracketed(text).is_some_and(|inside| {
        let after = &text[inside.len() + 2..];
        let picture = inside.contains("![") || inside.to_ascii_lowercase().contains("<img");
        picture && after.starts_with(['(', '['])
    })
}

/// The words of a link's inside, with its pictures' words for them.
fn only_words(inside: &str) -> String {
    let mut words = String::new();
    let mut rest = inside;
    while let Some(next) = rest.chars().next() {
        if let Some(alt) = rest.strip_prefix('!').and_then(bracketed) {
            words.push_str(named(alt));
            rest = &rest[alt.len() + 3..];
            if rest.starts_with('(') {
                rest = rest.find(')').map_or("", |end| &rest[end + 1..]);
            } else if let Some(reference) = bracketed(rest).filter(|_| rest.starts_with('[')) {
                rest = &rest[reference.len() + 2..];
            }
        } else if let Some(end) = tag_end(rest).filter(|_| next == '<') {
            let alt = attribute(&rest[..end], "alt").unwrap_or_default();
            words.push_str(named(&alt));
            rest = &rest[end..];
        } else {
            words.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    words
}

/// Where the tag that `text` starts with ends. A `>` in a quoted value doesn't end it.
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, c) in text.char_indices().skip(1) {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(at + 1),
            (None, '<') => return None,
            _ => {}
        }
    }
    None
}

/// The value of an attribute of a tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        let before = lower[..at].chars().next_back();
        let Some(value) = tag[from..].trim_start().strip_prefix('=') else {
            continue;
        };
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let value = value.trim_start();
        let end = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let inside = &value[1..];
                return Some(inside[..inside.find(quote)?].to_owned());
            }
            _ => value.find([' ', '\n', '\t', '>']).unwrap_or(value.len()),
        };
        return Some(value[..end].to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_becomes_a_link_that_says_what_is_on_it() {
        let cases = [
            (
                "See ![the gauge](https://x.example/a.png \"t\").",
                "See [the gauge](https://x.example/a.png \"t\").",
            ),
            (
                "![](https://x.example/a.png)",
                "[Picture](https://x.example/a.png)",
            ),
            ("![gauge][one]", "[gauge][one]"),
            (
                "<img width=\"400\" alt=\"Oil > half\" src=\"https://x.example/a.png\" />\n",
                "[Oil > half](<https://x.example/a.png>)\n",
            ),
            // One that is itself a link still leads where that does.
            (
                "[![build](https://x.example/b.svg)](https://ci.example)",
                "[build](https://ci.example)",
            ),
            (
                "[<img src='https://x.example/b.svg'>](https://ci.example)",
                "[Picture](https://ci.example)",
            ),
            // Markdown means nothing in a block of HTML.
            (
                "<p align=\"center\">\n  <img src=\"https://x.example/a.png\" alt=\"Logo\">\n</p>\n",
                "<p align=\"center\">\n  <a href=\"https://x.example/a.png\">Logo</a>\n</p>\n",
            ),
            (
                "<a href=\"https://ci.example\"><img src=\"https://x.example/a.png\" alt=\"Logo\"></a>",
                "<a href=\"https://ci.example\">Logo</a>",
            ),
            ("![x](file:///etc/passwd)", "[x](file:///etc/passwd)"),
            ("<img src=\"data:image/png;base64,AA\" alt=\"dot\">", "dot"),
            ("a <!-- say why -->b", "a b"),
        ];
        for (text, expected) in cases {
            assert_eq!(without_pictures(text), expected);
        }
    }

    #[test]
    fn code_and_what_only_looks_like_a_picture_stay_as_they_are() {
        let texts = [
            "```md\n![a](b)\n<!-- c -->\n```\n",
            "Write `![alt](url)` or ``<img ` >``.",
            "Not one: \\![a](b), and a <- b ![open",
            "~~~\n<img src=x>\n",
        ];
        for text in texts {
            assert_eq!(without_pictures(text), text);
        }
        // Seen red: a fence that never ends the search for pictures.
        assert_eq!(
            without_pictures("```\n![a](b)\n```\n![c](d)"),
            "```\n![a](b)\n```\n[c](d)"
        );
    }

    #[test]
    fn brackets_without_an_end_cost_no_more_than_their_length() {
        // As much as GitHub takes in one comment, which is read again for each frame. Seen red:
        // with any depth, this took minutes.
        let text = format!("![a](b) {}", "[".repeat(65_000));
        assert_eq!(without_pictures(&text), text[1..]);
        let pictures = "![".repeat(32_000);
        assert_eq!(without_pictures(&pictures), pictures);
    }

    #[test]
    fn a_link_leads_to_the_web_or_nowhere() {
        for url in [
            "https://a.example",
            "HTTP://a.example",
            "mailto:a@b.example",
            "#user-1",
        ] {
            assert!(is_web(url), "{url}");
        }
        for url in [
            "file:///bin/sh",
            "javascript:alert(1)",
            "vscode://x",
            "docs/a.md",
            "\\\\host\\x",
        ] {
            assert!(!is_web(url), "{url}");
        }
    }

    #[test]
    fn a_fence_is_coloured_by_either_name_of_its_language() {
        let code = "// why\nlet x = \"é\";\n";
        let by_extension = tokens("rs", code);
        assert_eq!(by_extension, tokens("rust,ignore", code));
        let string = code.find('"').unwrap();
        let of = |at| (by_extension.iter()).find(|(range, _)| range.contains(&at));
        assert_eq!(of(0).unwrap().1, Token::Comment);
        assert_eq!(of(string).unwrap().1, Token::String);
        assert!(tokens("no-such-language", code).is_empty());
    }
}
