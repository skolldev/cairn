//! What every reader of a language needs: the spans it fills in, and looking at bytes.

use std::ops::Range;

use crate::model::{Span, Token};

/// A line's spans while they are read.
#[derive(Default)]
pub(super) struct Spans {
    list: Vec<Span>,
    /// Where the part of the line that is being read starts.
    base: usize,
}

impl Spans {
    pub(super) fn into_vec(self) -> Vec<Span> {
        self.list
    }

    pub(super) fn clear(&mut self) {
        self.list.clear();
    }

    /// Has `read` add the spans of the part of the line from `start` on, as if it were a line.
    pub(super) fn within<T>(&mut self, start: usize, read: impl FnOnce(&mut Self) -> T) -> T {
        self.base += start;
        let result = read(self);
        self.base -= start;
        result
    }

    /// Adds what follows on the last span, and joins the two when they are the same.
    pub(super) fn add(&mut self, range: Range<usize>, token: Token) {
        if range.is_empty() {
            return;
        }
        let range = self.base + range.start..self.base + range.end;
        match self.list.last_mut() {
            Some(last) if last.token == token && last.range.end == range.start => {
                last.range.end = range.end;
            }
            _ => self.list.push(Span { range, token }),
        }
    }
}

/// Part of a word in most languages. Every byte of a character outside ASCII counts, so that no
/// span ends inside one.
pub(super) fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// Whether a word can start with it.
pub(super) fn starts_word(byte: u8) -> bool {
    is_word(byte) && !byte.is_ascii_digit()
}

pub(super) fn word_len(text: &[u8]) -> usize {
    count(text, is_word)
}

/// How many bytes at the start of `text` are ones `is` takes.
pub(super) fn count(text: &[u8], is: impl Fn(u8) -> bool) -> usize {
    text.iter().position(|&b| !is(b)).unwrap_or(text.len())
}

pub(super) fn blanks(text: &[u8]) -> usize {
    count(text, |b| b.is_ascii_whitespace())
}

pub(super) fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    let first = *what.first()?;
    let mut at = 0;
    while let Some(next) = text[at..].iter().position(|&b| b == first) {
        at += next;
        if text[at..].starts_with(what) {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// The start of `text`, for a look ahead that a line without end mustn't make slow.
pub(super) fn near(text: &[u8]) -> &[u8] {
    &text[..text.len().min(1000)]
}

/// The length of the character `text` starts with, or 1 where it isn't UTF-8.
pub(super) fn char_len(text: &[u8]) -> usize {
    let more = |at: usize| text.get(at).is_some_and(|b| b & 0xc0 == 0x80);
    match text.first() {
        None => 0,
        Some(0xc0..) => 1 + (1..4).take_while(|&at| more(at)).count(),
        Some(_) => 1,
    }
}

/// How long the number `text` starts with is: `0xff`, `1_000`, `1.5e-3f`, but only the `1` of
/// `1..2` and `1.max(2)`.
pub(super) fn number_len(text: &[u8]) -> usize {
    let hex = matches!(text, [b'0', b'x' | b'X', ..]);
    let mut len = 0;
    let mut dotted = false;
    while let Some(&byte) = text.get(len) {
        let next = text.get(len + 1).copied().unwrap_or(b' ');
        let exponent = len > 0 && matches!(text[len - 1], b'e' | b'E');
        let part = match byte {
            b'.' => !dotted && next != b'.' && (next.is_ascii_digit() || !is_word(next)),
            b'+' | b'-' => exponent && !hex && next.is_ascii_digit(),
            _ => is_word(byte) && byte < 0x80,
        };
        if !part {
            break;
        }
        dotted |= byte == b'.';
        len += 1;
    }
    len
}

/// How long the escape `text` starts with is, its backslash included.
pub(super) fn escape_len(text: &[u8]) -> usize {
    let hex = |from: usize, most: usize| {
        let digits = text.iter().skip(from).take(most);
        from + digits.take_while(|b| b.is_ascii_hexdigit()).count()
    };
    match text.get(1) {
        None => 1,
        Some(b'u' | b'N') if text.get(2) == Some(&b'{') => {
            find(text, b"}").map_or(3, |end| end + 1)
        }
        Some(b'u') => hex(2, 4),
        Some(b'U') => hex(2, 8),
        Some(b'x') => hex(2, 2),
        Some(b'0'..=b'7') => 1 + count(&text[1..text.len().min(4)], |b| matches!(b, b'0'..=b'7')),
        Some(_) => 1 + char_len(&text[1..]),
    }
}
