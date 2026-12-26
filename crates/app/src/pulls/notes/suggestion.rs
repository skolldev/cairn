//! A suggestion inside a comment: a code block of the language `suggestion`, which every forge has.
//! It says what its lines should be instead.

use gpui::{
    AnyElement, App, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::diff_view::text::Display;
use crate::theme::ActivePalette;

/// A piece of a comment, in the order they come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// The lines there should be. None of them, to take the old ones away.
    Suggestion(Vec<String>),
}

/// The fence a line opens: its character, how many there are, and the block's language.
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let line = line.trim_end();
    let own = line.trim_start_matches(' ');
    let mark = own.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let count = own.chars().take_while(|c| *c == mark).count();
    // Four spaces make it code of another kind.
    (count >= 3 && line.len() - own.len() < 4).then(|| (mark, count, own[count..].trim()))
}

/// Takes the suggestions out of a comment's Markdown.
pub fn parts(body: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut text: Vec<&str> = Vec::new();
    let mut lines = body.lines();
    while let Some(line) = lines.next() {
        let Some((mark, count, language)) = fence(line) else {
            text.push(line);
            continue;
        };
        let suggests = language == "suggestion" || language.starts_with("suggestion:");
        let mut inside: Vec<&str> = Vec::new();
        let mut end = None;
        for line in lines.by_ref() {
            if matches!(fence(line), Some((own, n, "")) if own == mark && n >= count) {
                end = Some(line);
                break;
            }
            inside.push(line);
        }
        if suggests {
            let said = std::mem::take(&mut text).join("\n");
            if !said.trim().is_empty() {
                parts.push(Part::Text(said));
            }
            parts.push(Part::Suggestion(
                inside.into_iter().map(str::to_owned).collect(),
            ));
        } else {
            text.push(line);
            text.extend(inside);
            text.extend(end);
        }
    }
    let said = text.join("\n");
    if !said.trim().is_empty() {
        parts.push(Part::Text(said));
    }
    parts
}

/// A comment that suggests these lines as they are, for the user to change.
pub fn block(lines: &[String]) -> String {
    let longest = lines.iter().filter_map(|line| fence(line)).map(|own| own.1);
    let fence = "`".repeat(longest.max().map_or(3, |longest| longest + 1));
    let mut block = format!("{fence}suggestion\n");
    for line in lines {
        block += line;
        block.push('\n');
    }
    block + &fence
}

/// What a line of a suggestion is beside the lines there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Same,
    Removed,
    Added,
}

/// The old lines and the new ones as one short diff. What both begin or end with is the same.
fn compare<'a>(old: &'a [String], new: &'a [String]) -> Vec<(Kind, &'a str)> {
    let same = |pair: &(&String, &String)| pair.0 == pair.1;
    let before = old.iter().zip(new).take_while(same).count();
    let (rest, other) = (&old[before..], &new[before..]);
    let after = (rest.iter().rev().zip(other.iter().rev()))
        .take_while(same)
        .count();
    let kind = |kind| move |line: &'a String| (kind, line.as_str());
    (old[..before].iter().map(kind(Kind::Same)))
        .chain(rest[..rest.len() - after].iter().map(kind(Kind::Removed)))
        .chain(other[..other.len() - after].iter().map(kind(Kind::Added)))
        .chain(rest[rest.len() - after..].iter().map(kind(Kind::Same)))
        .collect()
}

/// A suggestion as the lines it takes away and those it puts there.
pub fn view(old: &[String], new: &[String], cx: &App) -> AnyElement {
    let palette = cx.palette();
    let theme = cx.theme();
    let rows = compare(old, new).into_iter().map(|(kind, line)| {
        let (mark, back, color) = match kind {
            Kind::Same => (" ", None, palette.muted),
            Kind::Removed => ("\u{2212}", Some(palette.removed_line), palette.removed),
            Kind::Added => ("+", Some(palette.added_line), palette.added),
        };
        h_flex()
            .items_start()
            .px_2()
            .gap_2()
            .when_some(back, |row, back| row.bg(back))
            .child(div().flex_none().w(px(10.)).text_color(color).child(mark))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // An empty line is as high as any.
                    .min_h(px(19.))
                    // As the diff shows it, with nothing in it that hides.
                    .child(SharedString::from(Display::new(line.as_bytes()).text)),
            )
    });
    let what = match (new.is_empty(), old.len()) {
        (false, _) => "Suggested change",
        (true, 0 | 1) => "Suggests removing this line",
        (true, _) => "Suggests removing these lines",
    };
    v_flex()
        .debug_selector(|| "note-suggestion".to_owned())
        .w_full()
        .rounded(px(6.))
        .border_1()
        .border_color(palette.border)
        .bg(palette.background)
        .overflow_hidden()
        .child(
            div()
                .px_2()
                .py(px(3.))
                .border_b_1()
                .border_color(palette.border)
                .text_size(px(12.))
                .text_color(palette.muted)
                .child(what),
        )
        .child(
            v_flex()
                .py(px(2.))
                .font_family(theme.mono_font_family.clone())
                .text_size(theme.mono_font_size * 0.96)
                .line_height(px(19.))
                .children(rows),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_suggestion_is_taken_out_of_the_words_around_it() {
        let body = "Shorter:\n\n```suggestion\nlet a = 1;\n```\nor not";
        assert_eq!(
            parts(body),
            [
                Part::Text("Shorter:\n".into()),
                Part::Suggestion(vec!["let a = 1;".into()]),
                Part::Text("or not".into()),
            ]
        );
        assert_eq!(parts("```suggestion\n```"), [Part::Suggestion(vec![])]);
        // Not closed, as while somebody still writes it.
        assert_eq!(parts("~~~suggestion\na"), [Part::Suggestion(lines("a"))]);
    }

    #[test]
    fn a_suggestion_quoted_in_another_block_is_only_text() {
        let body = "````md\n```suggestion\na\n```\n````";
        assert_eq!(parts(body), [Part::Text(body.into())]);
        let code = "```rust\nlet a = 1;\n```";
        assert_eq!(parts(code), [Part::Text(code.into())]);
    }

    #[test]
    fn a_block_comes_back_as_the_lines_it_was_made_of() {
        for own in ["one\n  two", "```rust\ncode\n```", ""] {
            let own = lines(own);
            // Seen red with the last of them: a fence of three was closed by the lines' own.
            assert_eq!(parts(&block(&own)), [Part::Suggestion(own)]);
        }
    }

    #[test]
    fn only_what_differs_is_taken_away_and_added() {
        let (old, new) = (lines("a\nb\nc\nd"), lines("a\nx\ny\nd"));
        let kinds: Vec<_> = compare(&old, &new).into_iter().map(|own| own.0).collect();
        use Kind::*;
        assert_eq!(kinds, [Same, Removed, Removed, Added, Added, Same]);
        // Lines that repeat aren't counted from both ends.
        let (old, new) = (lines("a\na"), lines("a\na\na"));
        assert_eq!(compare(&old, &new).len(), 3);
    }
}
