//! JSON, YAML, TOML and INI files.

use super::spans::{
    Spans, blanks, char_len, count, escape_len, find, is_word, number_len, starts_word, word_len,
};
use crate::model::Token;

/// JSON, with the comments and bare keys some files have.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Json {
    in_comment: bool,
}

impl Json {
    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        let mut at = 0;
        while at < line.len() {
            let rest = &line[at..];
            if self.in_comment {
                let end = find(rest, b"*/").map(|end| end + 2);
                self.in_comment = end.is_none();
                let len = end.unwrap_or(rest.len());
                out.add(at..at + len, Token::Comment);
                at += len;
                continue;
            }
            at += match rest[0] {
                b' ' | b'\t' => blanks(rest),
                quote @ (b'"' | b'\'') => {
                    let len = string_len(rest, quote);
                    let after = &rest[len..];
                    if after[blanks(after)..].starts_with(b":") {
                        out.add(at..at + len, Token::Property);
                    } else {
                        escaped(out, line, at, len);
                    }
                    len
                }
                b'/' if rest.starts_with(b"//") => {
                    out.add(at..line.len(), Token::Comment);
                    rest.len()
                }
                b'/' if rest.starts_with(b"/*") => {
                    out.add(at..at + 2, Token::Comment);
                    self.in_comment = true;
                    2
                }
                b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                b'-' | b'+' | b'.' | b'0'..=b'9' => {
                    let signed = usize::from(!rest[0].is_ascii_digit());
                    let len = signed + number_len(&rest[signed..]);
                    out.add(at..at + len, Token::Number);
                    len
                }
                byte if starts_word(byte) || byte == b'$' => {
                    let len = 1 + word_len(&rest[1..]);
                    let after = &rest[len..];
                    if after[blanks(after)..].starts_with(b":") {
                        out.add(at..at + len, Token::Property);
                    } else if matches!(
                        &rest[..len],
                        b"true" | b"false" | b"null" | b"NaN" | b"Infinity"
                    ) {
                        out.add(at..at + len, Token::Constant);
                    } else {
                        out.add(at..at + len, Token::Invalid);
                    }
                    len
                }
                _ => 1,
            };
        }
    }
}

/// How long the string `text` starts with is on this line, its quotes included.
fn string_len(text: &[u8], quote: u8) -> usize {
    let mut at = 1;
    while at < text.len() {
        match text[at] {
            b'\\' => at += 2,
            byte if byte == quote => return at + 1,
            _ => at += 1,
        }
    }
    text.len()
}

/// Adds a string with its escapes.
fn escaped(out: &mut Spans, line: &[u8], start: usize, len: usize) {
    let end = start + len;
    let mut at = start;
    while at < end {
        let text = count(&line[at..end], |b| b != b'\\');
        out.add(at..at + text, Token::String);
        at += text;
        if at < end {
            let len = escape_len(&line[at..end]).min(end - at);
            out.add(at..at + len, Token::Constant);
            at += len;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Yaml {
    inside: InYaml,
    /// How many `[` and `{` are open.
    flow: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum InYaml {
    #[default]
    Nothing,
    /// Text after `|` or `>`, of the lines indented by more than this. -1 for the whole document's.
    Block(i32),
    /// A string in quotes.
    Text(u8),
}

impl Yaml {
    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        let indent = count(line, |b| b == b' ');
        let blank = blanks(line) == line.len();
        let mut at = 0;
        match self.inside {
            InYaml::Block(parent) => {
                if blank || indent as i32 > parent {
                    out.add(indent.min(line.len())..line.len(), Token::String);
                    return;
                }
                self.inside = InYaml::Nothing;
            }
            InYaml::Text(quote) => match self.text(line, 0, quote, out) {
                Some(end) => at = end,
                None => return,
            },
            InYaml::Nothing => {}
        }
        if at == 0 && (line.starts_with(b"---") || line.starts_with(b"...")) {
            let ends = line.get(3).is_none_or(u8::is_ascii_whitespace);
            if ends {
                self.flow = 0;
                out.add(0..3, Token::Punctuation);
                at = 3;
            }
        } else if at == 0 && line.starts_with(b"%") {
            out.add(0..line.len(), Token::Keyword);
            return;
        }
        // The column of the innermost key or `-`, which a block's text is indented from.
        let mut parent = if at == 3 { -1 } else { indent as i32 - 1 };
        // Whether a key or an entry can start here.
        let mut fresh = true;
        while at < line.len() {
            let rest = &line[at..];
            let next = rest.get(1).copied().unwrap_or(b' ');
            let spaced = at == 0 || line[at - 1].is_ascii_whitespace();
            at += match rest[0] {
                b if b.is_ascii_whitespace() => blanks(rest),
                b'#' if spaced => {
                    out.add(at..line.len(), Token::Comment);
                    return;
                }
                b'-' | b'?' if fresh && next.is_ascii_whitespace() => {
                    out.add(at..at + 1, Token::Punctuation);
                    parent = at as i32;
                    1
                }
                b'[' | b'{' if !rest.starts_with(b"{{") => {
                    self.flow = self.flow.saturating_add(1);
                    out.add(at..at + 1, Token::Punctuation);
                    fresh = true;
                    1
                }
                b']' | b'}' | b',' if self.flow > 0 => {
                    if rest[0] != b',' {
                        self.flow -= 1;
                    }
                    out.add(at..at + 1, Token::Punctuation);
                    fresh = true;
                    1
                }
                b':' if next.is_ascii_whitespace() || self.flow > 0 => {
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                b'&' | b'*' if is_word(next) => {
                    let len = 1 + count(&rest[1..], |b| is_word(b) || b"-./".contains(&b));
                    out.add(at..at + len, Token::Variable);
                    len
                }
                b'!' => {
                    let len = count(rest, |b| !b.is_ascii_whitespace() && !b",]}".contains(&b));
                    out.add(at..at + len, Token::Type);
                    len
                }
                b'|' | b'>' if self.flow == 0 && is_block_header(rest) => {
                    let len = count(rest, |b| !b.is_ascii_whitespace());
                    out.add(at..at + len, Token::Operator);
                    self.inside = InYaml::Block(parent);
                    len
                }
                quote @ (b'"' | b'\'') => {
                    let len = quoted_len(rest, quote);
                    if let Some(len) = len
                        && fresh
                        && is_key_end(&rest[len..], true)
                    {
                        out.add(at..at + len, Token::Property);
                        parent = at as i32;
                        len
                    } else {
                        out.add(at..at + 1, Token::String);
                        self.inside = InYaml::Text(quote);
                        fresh = false;
                        match self.text(line, at + 1, quote, out) {
                            Some(end) => end - at,
                            None => return,
                        }
                    }
                }
                _ => {
                    let len = self.plain_len(rest, fresh);
                    let text = &rest[..len];
                    if fresh && is_key_end(&rest[len..], self.flow > 0) {
                        out.add(at..at + len, Token::Property);
                        parent = at as i32;
                    } else {
                        plain(out, at, text);
                        fresh = false;
                    }
                    len
                }
            };
        }
    }

    /// Reads on in a string in quotes. `None` if it goes on below the line.
    fn text(&mut self, line: &[u8], start: usize, quote: u8, out: &mut Spans) -> Option<usize> {
        let mut at = start;
        while at < line.len() {
            let rest = &line[at..];
            let (len, token) = match rest[0] {
                b'\\' if quote == b'"' => (escape_len(rest).min(rest.len()), Token::Constant),
                b'\'' if quote == b'\'' && rest.starts_with(b"''") => (2, Token::Constant),
                byte if byte == quote => {
                    out.add(at..at + 1, Token::String);
                    self.inside = InYaml::Nothing;
                    return Some(at + 1);
                }
                _ => {
                    let len = count(rest, |b| b != quote && b != b'\\').max(1);
                    (len, Token::String)
                }
            };
            out.add(at..at + len, token);
            at += len;
        }
        None
    }

    /// How long the text without quotes at the start of `rest` is. With `key`, it ends at a `:`.
    fn plain_len(&self, rest: &[u8], key: bool) -> usize {
        let mut at = 0;
        while at < rest.len() {
            let next = rest.get(at + 1).copied().unwrap_or(b' ');
            match rest[at] {
                b'{' if rest[at..].starts_with(b"{{") => {
                    let end = find(&rest[at..], b"}}");
                    at = end.map_or(rest.len(), |end| at + end + 2);
                    continue;
                }
                b':' if key
                    && (next.is_ascii_whitespace() || self.flow > 0 && b",]}".contains(&next)) =>
                {
                    break;
                }
                b',' | b']' | b'}' | b'[' | b'{' if self.flow > 0 => break,
                b' ' | b'\t' if next == b'#' => break,
                _ => at += 1,
            }
        }
        let text = rest[..at].trim_ascii_end().len();
        text.max(char_len(rest).min(rest.len()))
    }
}

/// How long a string in quotes is, if it ends on this line.
fn quoted_len(text: &[u8], quote: u8) -> Option<usize> {
    let mut at = 1;
    while at < text.len() {
        match text[at] {
            b'\\' if quote == b'"' => at += 2,
            byte if byte == quote && quote == b'\'' && text.get(at + 1) == Some(&quote) => at += 2,
            byte if byte == quote => return Some(at + 1),
            _ => at += 1,
        }
    }
    None
}

fn is_key_end(rest: &[u8], tight: bool) -> bool {
    let rest = &rest[blanks(rest)..];
    rest.first() == Some(&b':') && (tight || rest.get(1).is_none_or(u8::is_ascii_whitespace))
}

/// `|`, `>-`, `|2` and the like, with nothing but a comment after it.
fn is_block_header(text: &[u8]) -> bool {
    let len = 1 + count(&text[1..], |b| b"+-123456789".contains(&b));
    let rest = &text[len..];
    let after = &rest[blanks(rest)..];
    after.is_empty() || after.len() < rest.len() && after[0] == b'#'
}

/// A YAML value without quotes.
fn plain(out: &mut Spans, at: usize, text: &[u8]) {
    let lower = text.to_ascii_lowercase();
    let token = match lower.as_slice() {
        b"true" | b"false" | b"null" | b"~" | b"yes" | b"no" | b"on" | b"off" => Token::Constant,
        _ if is_number(text) => Token::Number,
        _ if text.starts_with(b"{{") => Token::Variable,
        _ => Token::String,
    };
    out.add(at..at + text.len(), token);
}

/// A number, a date or a time, and not a version or an address.
fn is_number(text: &[u8]) -> bool {
    let digits = text
        .strip_prefix(b"-")
        .or(text.strip_prefix(b"+"))
        .unwrap_or(text);
    let digits = digits.strip_prefix(b".").unwrap_or(digits);
    if !digits.first().is_some_and(u8::is_ascii_digit) {
        return matches!(text, b".inf" | b"-.inf" | b".nan");
    }
    let hex = digits.starts_with(b"0x");
    let part = |b: &u8| match b {
        b'e' | b'E' | b'_' | b'.' => true,
        b'+' | b'-' | b':' | b'T' | b'Z' | b' ' => true,
        b'x' | b'o' => hex || digits.starts_with(b"0o"),
        _ => b.is_ascii_digit() || hex && b.is_ascii_hexdigit(),
    };
    let dots = digits.iter().filter(|&&b| b == b'.').count();
    digits.iter().all(part) && dots < 2
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Toml {
    /// The quote of an open `"""` or `'''`.
    text: Option<u8>,
    /// Brackets open in a value, one bit each: 1 for a table, whose keys are keys.
    open: u32,
}

impl Toml {
    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        let mut at = 0;
        // A key can come next.
        let mut key = self.open == 0 || self.open & 1 == 1;
        if self.text.is_none() && self.open == 0 {
            let start = blanks(line);
            let rest = &line[start..];
            if rest.first() == Some(&b'[') {
                let brackets = 1 + usize::from(rest.starts_with(b"[["));
                out.add(start..start + brackets, Token::Punctuation);
                at = start + brackets;
                let end = at + table_len(&line[at..]);
                out.add(at..end, Token::Type);
                at = end;
                key = false;
            }
        }
        while at < line.len() {
            let rest = &line[at..];
            if let Some(quote) = self.text {
                let len = match find(rest, &[quote; 3]) {
                    Some(end) if quote == b'\'' || !escapes(&rest[..end]) => {
                        self.text = None;
                        // Up to two more quotes belong to the text.
                        end + count(&rest[end..], |b| b == quote).min(5)
                    }
                    Some(end) => end + 1,
                    None => rest.len(),
                };
                if quote == b'"' {
                    escaped(out, line, at, len);
                } else {
                    out.add(at..at + len, Token::String);
                }
                at += len;
                continue;
            }
            at += match rest[0] {
                b if b.is_ascii_whitespace() => blanks(rest),
                b'#' => {
                    out.add(at..line.len(), Token::Comment);
                    return;
                }
                quote @ (b'"' | b'\'') => {
                    if !key && rest.starts_with(&[quote; 3]) {
                        out.add(at..at + 3, Token::String);
                        self.text = Some(quote);
                        3
                    } else {
                        let len = if quote == b'"' {
                            string_len(rest, quote)
                        } else {
                            find(&rest[1..], b"'").map_or(rest.len(), |end| end + 2)
                        };
                        if key {
                            out.add(at..at + len, Token::Property);
                        } else if quote == b'"' {
                            escaped(out, line, at, len);
                        } else {
                            out.add(at..at + len, Token::String);
                        }
                        len
                    }
                }
                b'=' => {
                    out.add(at..at + 1, Token::Operator);
                    key = false;
                    1
                }
                b'.' => {
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                bracket @ (b'[' | b'{') => {
                    // The highest bit set marks the outermost place.
                    let top = self.open & (1 << 31);
                    self.open = (self.open.max(1) << 1) | u32::from(bracket == b'{') | top;
                    key = bracket == b'{';
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                b']' | b'}' => {
                    self.open >>= 1;
                    if self.open == 1 {
                        self.open = 0;
                    }
                    key = false;
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                b',' => {
                    key = self.open & 1 == 1;
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                _ => {
                    let bare = |b| is_word(b) || b == b'-';
                    let len = count(rest, bare);
                    if key {
                        out.add(at..at + len, Token::Property);
                        len.max(1)
                    } else if matches!(&rest[..len], b"true" | b"false") {
                        out.add(at..at + len, Token::Constant);
                        len
                    } else {
                        // A date and a time are one value, and so is `1e+6`.
                        let len = count(rest, |b| bare(b) || b":+.".contains(&b));
                        out.add(at..at + len, Token::Number);
                        len.max(1)
                    }
                }
            };
        }
    }
}

/// How long a table's name is: up to its `]`, one inside quotes aside.
fn table_len(text: &[u8]) -> usize {
    let mut quote = None;
    let ends = |&byte: &u8| {
        match quote {
            Some(open) if open == byte => quote = None,
            Some(_) => {}
            None if matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None => return byte == b']',
        }
        false
    };
    text.iter().position(ends).unwrap_or(text.len())
}

/// Whether the backslashes `text` ends with escape what comes next.
fn escapes(text: &[u8]) -> bool {
    text.iter().rev().take_while(|&&b| b == b'\\').count() % 2 == 1
}

/// INI and everything like it: git's config, `.editorconfig`, `.env`, systemd's units.
pub(super) fn ini(line: &[u8], out: &mut Spans) {
    let start = blanks(line);
    let rest = &line[start..];
    match rest.first() {
        None => return,
        Some(b'#' | b';' | b'!') => {
            out.add(start..line.len(), Token::Comment);
            return;
        }
        Some(b'[') => {
            let end = start + 1 + table_len(&rest[1..]);
            out.add(start..start + 1, Token::Punctuation);
            out.add(start + 1..end, Token::Type);
            out.add(end..(end + 1).min(line.len()), Token::Punctuation);
            return;
        }
        _ => {}
    }
    let Some(equals) = rest.iter().position(|&b| b == b'=' || b == b':') else {
        return;
    };
    let key = rest[..equals].trim_ascii_end().len();
    out.add(start..start + key, Token::Property);
    let at = start + equals;
    out.add(at..at + 1, Token::Operator);
    let at = at + 1 + blanks(&line[at + 1..]);
    let value = &line[at..];
    // A comment after a value needs a blank before it, and isn't one everywhere.
    let comment = (1..value.len())
        .find(|&at| matches!(value[at], b'#' | b';') && value[at - 1].is_ascii_whitespace());
    let end = comment.unwrap_or(value.len());
    let text = value[..end].trim_ascii_end();
    let token = match text.to_ascii_lowercase().as_slice() {
        b"true" | b"false" | b"yes" | b"no" | b"on" | b"off" | b"null" => Token::Constant,
        _ if is_number(text) => Token::Number,
        _ => Token::String,
    };
    out.add(at..at + text.len(), token);
    out.add(at + end..line.len(), Token::Comment);
}
