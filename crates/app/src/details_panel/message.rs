//! A commit's message as the panel shows it. People break its lines by hand near 72 columns, and
//! a panel of another width would break them again halfway.

use std::ops::Range;

use gpui::SharedString;

/// A line longer than this wasn't broken by hand, so the break after it was meant.
const WIDEST: usize = 100;
/// Nobody breaks prose narrower than this: shorter lines are short on purpose.
const NARROWEST: usize = 45;
/// How much room a hand leaves at the end of a line that one more word would have filled.
const SLACK: usize = 8;

/// How much of a body is laid out before the user asks for the rest, which takes the window a
/// while to do for a message that a tool wrote a log into.
const SHORT_LINES: usize = 200;
const SHORT: usize = 16 << 10;
/// The most that is laid out at all.
const LONGEST: usize = 256 << 10;

/// A message's body as the panel shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub text: SharedString,
    /// How many bytes of it are left out.
    pub more: usize,
    /// Asking for all of it shows more.
    pub expands: bool,
}

pub fn shown(message: &str, all: bool) -> Shown {
    let body = body(message);
    let end = if all {
        fitting(body, usize::MAX, LONGEST)
    } else {
        fitting(body, SHORT_LINES, SHORT)
    };
    Shown {
        text: reflow(&body[..end]).into(),
        more: body.len() - end,
        expands: !all && end < body.len(),
    }
}

/// How much of `text` is no more than so many lines and bytes: whole lines, unless the first is
/// longer than that.
fn fitting(text: &str, lines: usize, bytes: usize) -> usize {
    let mut end = 0;
    for line in text.split_inclusive('\n').take(lines) {
        if end + line.len() > bytes {
            return if end == 0 {
                text.floor_char_boundary(bytes)
            } else {
                end
            };
        }
        end += line.len();
    }
    end
}

/// The message without its subject: what follows the first blank line.
pub fn body(message: &str) -> &str {
    let message = message.trim_start_matches(['\n', '\r']);
    let mut at = 0;
    for line in message.split_inclusive('\n') {
        at += line.len();
        if line.trim().is_empty() {
            return message[at..].trim_matches(['\n', '\r']).trim_end();
        }
    }
    ""
}

/// `body` with the breaks taken out that only kept its lines short. Prose and list items become
/// one line each. Whatever else has lines keeps them: code, quotes, tables, trailers, and lines
/// that end well before the others do.
pub fn reflow(body: &str) -> String {
    let lines: Vec<&str> = body.lines().map(str::trim_end).collect();
    let trailers = trailers(&lines);
    let kinds = kinds(&lines, &trailers);
    let width = lines
        .iter()
        .zip(&kinds)
        .filter(|(line, kind)| **kind != Kind::Kept && line.contains(' '))
        .map(|(line, _)| line.chars().count())
        .filter(|width| *width <= WIDEST)
        .max()
        .unwrap_or(0);
    let mut out = String::with_capacity(body.len());
    for (ix, line) in lines.iter().enumerate() {
        let joins = ix > 0
            && match (kinds[ix - 1], kinds[ix]) {
                (Kind::Prose | Kind::Item(_), Kind::Prose) => is_full(lines[ix - 1], line, width),
                // It is lined up with the item's text, so it goes on with it.
                (Kind::Item(_) | Kind::More, Kind::More) => true,
                _ => false,
            };
        if joins {
            out.push(' ');
            out.push_str(line.trim_start());
        } else {
            if ix > 0 {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    out
}

/// Whether `line` ends because the first word of the `next` had no room on it.
fn is_full(line: &str, next: &str, width: usize) -> bool {
    let word = next.split_whitespace().next().unwrap_or_default();
    let length = line.chars().count();
    let with_word = length + 1 + word.chars().count();
    (NARROWEST..=WIDEST).contains(&length) && with_word + SLACK > width
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Blank,
    Prose,
    /// The first line of a list item, whose text starts at this column.
    Item(usize),
    /// A further line of a list item, lined up with its text.
    More,
    /// It stays as it is.
    Kept,
}

fn kinds(lines: &[&str], trailers: &Range<usize>) -> Vec<Kind> {
    let mut kinds = Vec::with_capacity(lines.len());
    let mut fenced = false;
    // The column of the text of the list item we are in.
    let mut item = None;
    for (ix, line) in lines.iter().enumerate() {
        let text = line.trim_start();
        let indent = line.chars().count() - text.chars().count();
        let fence = text.starts_with("```") || text.starts_with("~~~");
        let kind = if fence || fenced {
            fenced ^= fence;
            Kind::Kept
        } else if text.is_empty() {
            Kind::Blank
        } else if trailers.contains(&ix) {
            Kind::Kept
        } else if let Some(marker) = marker(text).filter(|_| indent < 4 || item.is_some()) {
            Kind::Item(indent + marker)
        } else if indent > 0 {
            match item {
                Some(column) if indent == column && !line.contains('\t') => Kind::More,
                _ => Kind::Kept,
            }
        } else if is_marked(text) {
            Kind::Kept
        } else {
            Kind::Prose
        };
        item = match kind {
            Kind::Item(column) => Some(column),
            // A blank line, or code, can stand between two paragraphs of one item.
            Kind::Blank | Kind::More => item,
            Kind::Kept if indent > 0 => item,
            Kind::Kept | Kind::Prose => None,
        };
        kinds.push(kind);
    }
    kinds
}

/// How far the text of a list item is from the start of its marker, such as `- ` or `12. `.
fn marker(text: &str) -> Option<usize> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let sign = match text[digits..].chars().next()? {
        '-' | '*' | '+' | '•' if digits == 0 => 1,
        '.' | ')' if (1..=3).contains(&digits) => digits + 1,
        _ => return None,
    };
    let rest = text.char_indices().nth(sign).map(|(at, _)| &text[at..])?;
    let gap = rest.bytes().take_while(|b| *b == b' ').count();
    (gap > 0).then_some(sign + gap)
}

/// Quotes, headings, tables, commands and rules.
fn is_marked(text: &str) -> bool {
    text.starts_with(['>', '#', '|', '$']) || !text.chars().any(char::is_alphanumeric)
}

/// The lines at the end such as `Reviewed-by: Ada <ada@example.com>`, if the last paragraph has
/// nothing else in it.
fn trailers(lines: &[&str]) -> Range<usize> {
    let start = lines
        .iter()
        .rposition(|line| line.is_empty())
        .map_or(0, |blank| blank + 1);
    let is_trailer = |line: &&str| {
        line.starts_with([' ', '\t'])
            || line.starts_with("(cherry picked from commit ")
            || line.split_once(": ").is_some_and(|(key, _)| {
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    };
    if lines[start..].iter().all(is_trailer) {
        start..lines.len()
    } else {
        0..0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_and_list_items_lose_the_breaks_that_kept_them_short() {
        let body = "\
The warehouse system goes to sleep every night at two o'clock and takes
about ninety seconds to come back, so the first import after that
always failed.

- Keeping the connection open all night. The warehouse closes it
  after ten minutes whatever we send.
- A bigger timeout, which
  didn't help.
  - Nested, and long enough that a hand would have broken it near
    the end.";
        assert_eq!(
            reflow(body),
            "\
The warehouse system goes to sleep every night at two o'clock and takes \
about ninety seconds to come back, so the first import after that always failed.

- Keeping the connection open all night. The warehouse closes it after ten minutes whatever we send.
- A bigger timeout, which didn't help.
  - Nested, and long enough that a hand would have broken it near the end."
        );
    }

    #[test]
    fn whatever_has_lines_on_purpose_keeps_them() {
        for body in [
            // Code, whatever its lines' length.
            "    let pause = base * 2u32.pow(attempt).min(limit).max(1) as u64;\n    pause = min(pause, limit)",
            "```\nlet pause = base * 2u32.pow(attempt).min(limit).max(1) as u64;\nsleep(pause)\n```",
            "\tlet pause = base * 2u32.pow(attempt).min(limit).max(1) as u64;\n\tsleep(pause)",
            "- An item with code under it, which nobody should touch at all:\n\n      cargo test -p cairn-app --bin cairn -- --nocapture a_name_that_is_long\n      cargo fmt",
            // Quotes, tables, commands, headings and rules.
            "> The warehouse system goes to sleep every night at two o'clock and takes\n> about ninety seconds",
            "| the first column of the table | the second column of the table |\n|---|---|\n| a | b |",
            "$ git push --force-with-lease=main:0123456789abcdef origin main:main\n$ git fetch",
            "What was tried and what did not work in the end, in one long heading\n---------------",
            // Short lines, and lines too long to have been broken by hand.
            "First line.\nSecond line.",
            "The warehouse system goes to sleep every night at two o'clock and takes about ninety seconds to come back, so.\nAnd then more.",
            // Trailers.
            "Signed-off-by: Somebody With A Long Name <somebody.with@a-long.example>\nReviewed-by: Ada <ada@example.com>\n(cherry picked from commit 0123456789abcdef0123456789abcdef01234567)",
        ] {
            assert_eq!(reflow(body), body);
        }
        // CRLF is a line's end like any other.
        assert_eq!(reflow("one\r\ntwo\r\n\r\nthree"), "one\ntwo\n\nthree");
    }

    #[test]
    fn a_line_that_had_room_for_more_was_ended_on_purpose() {
        let body = "\
The importer has three parts now, which used to be one.
The reader takes the file, and that is all of it.
The parser is the part that everybody will want to look at the closest.";
        assert_eq!(reflow(body), body);
    }

    #[test]
    fn a_body_nobody_reads_to_its_end_is_cut_until_asked_for() {
        let short = "One.\n\nTwo.";
        let lines = "a line of a log\n".repeat(10_000);
        let one = "ü".repeat(1 << 20);
        let cut = |body: &str, all| shown(&format!("Subject\n\n{body}"), all);
        let whole = Shown {
            text: short.into(),
            more: 0,
            expands: false,
        };
        assert_eq!(
            [cut(short, false), cut(short, true)],
            [whole.clone(), whole]
        );

        let start = cut(&lines, false);
        assert_eq!(start.text.lines().count(), SHORT_LINES);
        assert_eq!(start.more, lines.trim_end().len() - SHORT_LINES * 16);
        assert!(start.expands);
        assert_eq!(cut(&lines, true).text, lines.trim_end());

        assert!(cut(&one, false).text.len() <= SHORT);
        let most = cut(&one, true);
        assert_eq!((most.text.len(), most.expands), (LONGEST, false));
        assert_eq!(most.more, one.len() - LONGEST);
    }

    #[test]
    fn the_body_starts_after_the_first_blank_line() {
        assert_eq!(body("Subject\ngoes on\n\nBody\n\nMore\n"), "Body\n\nMore");
        assert_eq!(body("\n\nSubject\n"), "");
    }
}
