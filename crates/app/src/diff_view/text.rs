//! A diff line's bytes as the screen shows them: tabs as spaces, and what has no shape of its own,
//! such as a control character or one that reorders the text around it, spelled out.

use std::ops::Range;

/// Columns from one tab stop to the next.
const TAB: usize = 4;

/// A line is cut here, and a note says how much is left.
pub const MAX_COLUMNS: usize = 10_000;

/// A line without its `\n` or `\r\n`.
pub fn body(content: &[u8]) -> &[u8] {
    let body = content.strip_suffix(b"\n").unwrap_or(content);
    body.strip_suffix(b"\r").unwrap_or(body)
}

/// How a line ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    None,
    Lf,
    CrLf,
}

impl Ending {
    pub fn of(content: &[u8]) -> Self {
        if content.ends_with(b"\r\n") {
            Ending::CrLf
        } else if content.ends_with(b"\n") {
            Ending::Lf
        } else {
            Ending::None
        }
    }
}

/// A line as it is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display {
    pub text: String,
    /// Where each byte of the line, and its end, is in `text`. `None` when they are the same.
    map: Option<Vec<u32>>,
    /// Characters left out at the end.
    pub cut: usize,
    /// Where `text` has a code point in place of a character that would be invisible.
    pub codes: Vec<Range<usize>>,
}

impl Display {
    pub fn new(content: &[u8]) -> Self {
        let body = body(content);
        if plain(body) {
            return Self {
                text: String::from_utf8_lossy(body).into_owned(),
                map: None,
                cut: 0,
                codes: Vec::new(),
            };
        }
        let mut text = String::with_capacity(body.len() + 16);
        let mut map = Vec::with_capacity(body.len() + 1);
        let mut codes = Vec::new();
        let (_, cut) = walk(body, |len, shown| {
            map.resize(map.len() + len, text.len() as u32);
            match shown {
                Shown::Char(c) => text.push(c),
                Shown::Tab(columns) => text.extend(std::iter::repeat_n(' ', columns)),
                Shown::Code(c) => {
                    let start = text.len();
                    text.push_str(&format!("<U+{:04X}>", u32::from(c)));
                    codes.push(start..text.len());
                }
            }
        });
        map.resize(body.len() + 1, text.len() as u32);
        Self {
            text,
            map: Some(map),
            cut,
            codes,
        }
    }

    /// Where these bytes of the line are in the text.
    pub fn range(&self, bytes: &Range<usize>) -> Range<usize> {
        self.offset(bytes.start)..self.offset(bytes.end)
    }

    fn offset(&self, byte: usize) -> usize {
        match &self.map {
            Some(map) => map[byte.min(map.len() - 1)] as usize,
            None => byte.min(self.text.len()),
        }
    }

    /// The byte of the line drawn at `offset` of the text.
    pub fn byte(&self, offset: usize) -> usize {
        match &self.map {
            Some(map) => {
                let at = map.partition_point(|&shown| (shown as usize) < offset);
                at.min(map.len() - 1)
            }
            None => offset.min(self.text.len()),
        }
    }
}

/// How many columns [`Display::text`] takes, without making it.
pub fn columns(content: &[u8]) -> usize {
    let body = body(content);
    if plain(body) {
        return body.len();
    }
    walk(body, |_, _| {}).0
}

fn plain(body: &[u8]) -> bool {
    body.len() <= MAX_COLUMNS && body.iter().all(|b| (0x20..0x7f).contains(b))
}

enum Shown {
    Char(char),
    /// As many spaces.
    Tab(usize),
    /// Its code point, spelled out.
    Code(char),
}

/// Calls `each` with every character's length in bytes and what stands for it, up to
/// [`MAX_COLUMNS`]. Returns the columns taken and how many characters are left.
fn walk(body: &[u8], mut each: impl FnMut(usize, Shown)) -> (usize, usize) {
    let mut column = 0;
    let mut cut = 0;
    let mut put = |len, c: char| {
        if column >= MAX_COLUMNS {
            cut += 1;
            return;
        }
        let shown = match c {
            '\t' => Shown::Tab(TAB - column % TAB),
            // Unicode has a picture of each.
            '\0'..='\x1f' => Shown::Char(char::from_u32(0x2400 + c as u32).unwrap_or(c)),
            '\x7f' => Shown::Char('\u{2421}'),
            c if hidden(c) => Shown::Code(c),
            c => Shown::Char(c),
        };
        column += match shown {
            Shown::Tab(columns) => columns,
            Shown::Char(c) => width(c),
            Shown::Code(_) => 8,
        };
        each(len, shown);
    };
    for chunk in body.utf8_chunks() {
        for c in chunk.valid().chars() {
            put(c.len_utf8(), c);
        }
        for _ in chunk.invalid() {
            put(1, '\u{fffd}');
        }
    }
    (column, cut)
}

/// A character that takes no space and changes how the text around it reads. Code can hide
/// behind one, so it never stays invisible in a diff.
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{80}'..='\u{9f}' | '\u{ad}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'
        | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Columns of a monospace grid that a character takes, near enough to lay a line out by. What is
/// drawn and clicked goes by the shaped text.
fn width(c: char) -> usize {
    match c {
        ' '..='~' => 1,
        '\u{300}'..='\u{36f}' | '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' => 0,
        '\u{1100}'..='\u{115f}'
        | '\u{2e80}'..='\u{303e}'
        | '\u{3041}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f300}'..='\u{1f64f}'
        | '\u{1f900}'..='\u{1f9ff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

/// Part of a line's text that is drawn in one go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub range: Range<usize>,
    /// Which of the line's rows it is on, when it is wrapped.
    pub row: usize,
    /// The column it starts at.
    pub column: usize,
}

/// Columns of a line that isn't wrapped that are shaped together. Only the pieces on screen are.
const CHUNK: usize = 256;

/// Lays out `text` in rows of `wrap` columns, or in one row.
pub fn pieces(text: &str, wrap: Option<usize>) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let limit = wrap.unwrap_or(CHUNK).max(8);
    // Later rows start where the line's own text does.
    let indent = match wrap {
        Some(_) => text
            .bytes()
            .take_while(|b| *b == b' ')
            .count()
            .min(limit / 2),
        None => 0,
    };
    // The row's start, its columns so far, and the last place it can break with the columns
    // before it.
    let (mut start, mut used) = (0, 0);
    let mut good: Option<(usize, usize)> = None;
    // Past the indent. A row of nothing else would be lost space.
    let mut inside = false;
    let mut column = 0;
    let mut push = |range: Range<usize>, columns: usize| {
        let row = if wrap.is_some() { pieces.len() } else { 0 };
        pieces.push(Piece { range, row, column });
        column = if wrap.is_some() {
            indent
        } else {
            column + columns
        };
    };
    for (at, c) in text.char_indices() {
        let wide = width(c);
        let room = if wrap.is_some() && start > 0 {
            limit - indent
        } else {
            limit
        };
        if used + wide > room && at > start {
            let (end, columns) = good.filter(|_| wrap.is_some()).unwrap_or((at, used));
            push(start..end, columns);
            (start, used, good) = (end, used - columns, None);
        }
        used += wide;
        inside |= c != ' ';
        if inside && matches!(c, ' ' | ',' | ';' | '/' | '|' | '&' | '(' | '{' | '[' | '=') {
            good = Some((at + c.len_utf8(), used));
        }
    }
    push(start..text.len(), used);
    pieces
}

/// How many rows a line takes at `wrap` columns.
pub fn rows(content: &[u8], columns: usize, wrap: usize) -> usize {
    if columns <= wrap.max(8) {
        return 1;
    }
    pieces(&Display::new(content).text, Some(wrap)).len()
}

/// The word around `offset`, for a double-click.
pub fn word(text: &str, offset: usize) -> Range<usize> {
    let class = |c: char| (c.is_alphanumeric() || c == '_', c.is_whitespace());
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let Some(kind) = text[offset..].chars().next().map(class) else {
        return offset..offset;
    };
    // A sign is a word of its own.
    if kind == (false, false) {
        return offset..offset + text[offset..].chars().next().map_or(0, char::len_utf8);
    }
    let same = |c: &char| class(*c) == kind;
    let before: usize = text[..offset]
        .chars()
        .rev()
        .take_while(same)
        .map(char::len_utf8)
        .sum();
    let after: usize = text[offset..]
        .chars()
        .take_while(same)
        .map(char::len_utf8)
        .sum();
    offset - before..offset + after
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_reaches_the_next_stop_and_ranges_follow_it() {
        let line = Display::new(b"\tif\tx\r\n");
        assert_eq!(line.text, "    if  x");
        assert_eq!(line.range(&(1..3)), 4..6);
        assert_eq!(line.range(&(4..6)), 8..9, "the line ending isn't drawn");
        assert_eq!((line.byte(4), line.byte(8), line.byte(9)), (1, 4, 5));
        assert_eq!(columns(b"\tif\tx\r\n"), 9);
    }

    #[test]
    fn what_would_be_invisible_is_spelled_out() {
        let line = Display::new("a\u{202e}b\x1b\u{e9}".as_bytes());
        assert_eq!(line.text, "a<U+202E>b\u{241b}\u{e9}");
        assert_eq!(line.range(&(4..5)), 9..10);
        assert_eq!(Display::new(b"caf\xe9!").text, "caf\u{fffd}!");
    }

    #[test]
    fn a_very_long_line_is_cut_and_says_by_how_much() {
        let long = "\u{e9}".repeat(MAX_COLUMNS + 7);
        let line = Display::new(long.as_bytes());
        assert_eq!(line.cut, 7);
        assert_eq!(line.text.chars().count(), MAX_COLUMNS);
        assert_eq!(
            line.range(&(long.len() - 2..long.len())),
            line.text.len()..line.text.len()
        );
    }

    #[test]
    fn wrapping_breaks_between_words_and_keeps_the_indent() {
        let text = "    let value = compute(alpha, beta);";
        let rows: Vec<_> = pieces(text, Some(20))
            .into_iter()
            .map(|p| (&text[p.range], p.row, p.column))
            .collect();
        assert_eq!(
            rows,
            [
                ("    let value = ", 0, 0),
                ("compute(alpha, ", 1, 4),
                ("beta);", 2, 4)
            ]
        );
        assert_eq!(self::rows(text.as_bytes(), text.len(), 20), 3);
        // Nowhere to break, so anywhere.
        assert_eq!(pieces(&"x".repeat(45), Some(20)).len(), 3);
    }

    #[test]
    fn a_line_that_isnt_wrapped_is_drawn_in_chunks_that_meet() {
        let text = "ab, ".repeat(200);
        let chunks = pieces(&text, None);
        assert!(
            chunks
                .iter()
                .all(|p| p.row == 0 && p.column == p.range.start)
        );
        assert_eq!(chunks.last().unwrap().range.end, text.len());
        assert_eq!(chunks[1].range.start, CHUNK);
    }

    #[test]
    fn a_double_click_takes_a_word_or_one_sign() {
        assert_eq!(word("let foo_1 = x", 6), 4..9);
        assert_eq!(word("a::b", 1), 1..2);
        assert_eq!(word("ab", 2), 2..2);
    }
}
