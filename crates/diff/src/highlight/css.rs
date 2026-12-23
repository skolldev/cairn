//! CSS, SCSS and Less.

use super::spans::{Spans, blanks, count, escape_len, find, is_word, near, number_len};
use crate::model::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dialect {
    Css,
    Less,
    Scss,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Css {
    dialect: Dialect,
    /// How many braces are open.
    depth: u16,
    part: Part,
    open: Option<Open>,
    /// Brackets open in a value or an at-rule.
    parens: u8,
}

/// Which part of a rule comes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// A selector, a property or an at-rule.
    Start,
    Selector,
    /// After a property's `:`, or in an at-rule. Up to `;` or `{`.
    Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    Comment,
    /// A string that a backslash carries over the end of a line.
    Text(u8),
    /// `url(` without quotes.
    Url,
}

impl Css {
    pub(super) fn new(dialect: Dialect) -> Self {
        Self {
            dialect,
            depth: 0,
            part: Part::Start,
            open: None,
            parens: 0,
        }
    }

    /// The inside of a rule, as a `style` attribute has it.
    pub(super) fn declarations() -> Self {
        Self {
            depth: 1,
            ..Self::new(Dialect::Css)
        }
    }

    /// Reads a line, or what of it is CSS.
    pub(super) fn read(&mut self, line: &[u8], out: &mut Spans) {
        let mut at = 0;
        while at < line.len() {
            at = match self.open {
                Some(Open::Comment) => {
                    let end = find(&line[at..], b"*/");
                    let end = end.map(|end| at + end + 2);
                    if end.is_some() {
                        self.open = None;
                    }
                    let end = end.unwrap_or(line.len());
                    out.add(at..end, Token::Comment);
                    end
                }
                Some(Open::Text(quote)) => self.text(line, at, quote, out),
                Some(Open::Url) => {
                    let end = at + count(&line[at..], |b| b != b')');
                    out.add(at..end, Token::String);
                    if end < line.len() {
                        self.open = None;
                    }
                    end
                }
                None => self.code(line, at, out),
            };
        }
        // So that a quote nobody closed doesn't turn the rest of the file inside out.
        if matches!(self.open, Some(Open::Text(_))) && !line.ends_with(b"\\") {
            self.open = None;
        }
    }

    fn text(&mut self, line: &[u8], start: usize, quote: u8, out: &mut Spans) -> usize {
        let mut at = start;
        while at < line.len() {
            match line[at] {
                b'\\' => {
                    out.add(at..(at + 2).min(line.len()), Token::Constant);
                    at += 2;
                }
                b'#' | b'@' if line[at + 1..].starts_with(b"{") => {
                    let end = find(&line[at..], b"}").map_or(line.len(), |end| at + end + 1);
                    out.add(at..end, Token::Variable);
                    at = end;
                }
                byte => {
                    out.add(at..at + 1, Token::String);
                    at += 1;
                    if byte == quote {
                        self.open = None;
                        return at;
                    }
                }
            }
        }
        at.min(line.len())
    }

    fn code(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let next = rest.get(1).copied().unwrap_or(b' ');
        let mut add = |len: usize, token: Token| {
            out.add(at..at + len, token);
            at + len
        };
        match rest[0] {
            b if b.is_ascii_whitespace() => return at + blanks(rest),
            b'/' if next == b'*' => {
                self.open = Some(Open::Comment);
                return add(2, Token::Comment);
            }
            b'/' if next == b'/' && self.dialect != Dialect::Css => {
                return add(rest.len(), Token::Comment);
            }
            quote @ (b'"' | b'\'') => {
                self.open = Some(Open::Text(quote));
                if self.part == Part::Start {
                    self.part = Part::Selector;
                }
                return add(1, Token::String);
            }
            // SCSS's `#{…}` and Less's `@{…}`, which can be a part of anything.
            b'#' | b'@' if next == b'{' => {
                let end = find(near(rest), b"}").map_or(rest.len(), |end| end + 1);
                return add(end, Token::Variable);
            }
            b'{' => {
                self.depth = self.depth.saturating_add(1);
                self.part = Part::Start;
                self.parens = 0;
                return add(1, Token::Punctuation);
            }
            b'}' => {
                self.depth = self.depth.saturating_sub(1);
                self.part = Part::Start;
                self.parens = 0;
                return add(1, Token::Punctuation);
            }
            b';' if self.parens == 0 || self.part != Part::Value => {
                self.part = Part::Start;
                return add(1, Token::Punctuation);
            }
            b'@' if self.part == Part::Start => return self.at_rule(line, at, out),
            _ => {}
        }
        if self.part == Part::Start {
            self.part = self.what_starts(rest);
            if self.part == Part::Value {
                return self.property(line, at, out);
            }
        }
        if self.part == Part::Selector {
            self.selector(line, at, out)
        } else {
            self.value(line, at, out)
        }
    }

    /// `Value` for a declaration, `Selector` for a rule. The rest of the line decides, and at its
    /// end, how the declaration looks.
    fn what_starts(&self, rest: &[u8]) -> Part {
        let rest = near(rest);
        let name = count(rest, |b| is_name(b) || b"$#{}@".contains(&b));
        let after = &rest[name..];
        let colon = after[blanks(after)..].first() == Some(&b':');
        if !colon {
            return Part::Selector;
        }
        if matches!(rest[0], b'$' | b'@') || rest.starts_with(b"--") {
            return Part::Value;
        }
        if self.depth == 0 {
            return Part::Selector;
        }
        let after = &after[blanks(after) + 1..];
        let mut quote = None;
        for (at, &byte) in after.iter().enumerate() {
            match (quote, byte) {
                (Some(open), _) if open == byte => quote = None,
                (Some(_), _) => {}
                (None, b'"' | b'\'') => quote = Some(byte),
                (None, b';' | b'}') => return Part::Value,
                (None, b'{') if at > 0 && matches!(after[at - 1], b'#' | b'@') => {}
                // `font: { family: x; }` has a blank, `a:hover {` has none.
                (None, b'{') if after[0] != b' ' => return Part::Selector,
                (None, b'{') => return Part::Value,
                _ => {}
            }
        }
        // `a:hover,` goes on below, and so does `transition:`.
        if after.first().is_none_or(u8::is_ascii_whitespace) || !after.ends_with(b",") {
            Part::Value
        } else {
            Part::Selector
        }
    }

    fn property(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let len = count(rest, |b| is_name(b) || b"$@".contains(&b)).max(1);
        let variable = matches!(rest[0], b'$' | b'@') || rest.starts_with(b"--");
        let token = if variable {
            Token::Variable
        } else {
            Token::Property
        };
        out.add(at..at + len, token);
        at + len
    }

    fn at_rule(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let len = 1 + count(&line[at + 1..], is_name);
        let end = at + len;
        let after = &line[end..];
        let after = after[blanks(after)..].first();
        let name = &line[at..end];
        if self.dialect == Dialect::Less && after == Some(&b':') {
            out.add(at..end, Token::Variable);
            self.part = Part::Value;
            return end;
        }
        out.add(at..end, Token::Keyword);
        self.part = match name {
            b"@extend" | b"@at-root" => Part::Selector,
            _ => Part::Value,
        };
        // What a mixin or a function is called comes next.
        let name_at = end + blanks(&line[end..]);
        let called = &line[name_at..];
        let len = count(called, |b| is_name(b) || b == b'.');
        if matches!(name, b"@mixin" | b"@include" | b"@function" | b"@keyframes") {
            out.add(name_at..name_at + len, Token::Function);
            return name_at + len;
        }
        end
    }

    fn selector(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let name = count(&rest[1..], is_name);
        let (len, token) = match rest[0] {
            b'.' | b'#' | b'%' if name > 0 => (1 + name, Token::Attribute),
            b':' => {
                let colons = count(rest, |b| b == b':');
                (colons + count(&rest[colons..], is_name), Token::Keyword)
            }
            b'[' => {
                out.add(at..at + 1, Token::Punctuation);
                out.add(at + 1..at + 1 + name, Token::Attribute);
                return at + 1 + name;
            }
            b'&' | b'*' => (1, Token::Tag),
            b'>' | b'+' | b'~' | b'=' | b'|' | b'^' | b'$' => (1, Token::Operator),
            b'(' | b')' | b']' | b',' => (1, Token::Punctuation),
            b'0'..=b'9' => (number_with_unit(rest), Token::Number),
            byte if is_name(byte) => {
                let len = 1 + name;
                // `$=` and `~=` aside, a name after a bracket is a value.
                let in_brackets = line[..at].ends_with(b"=");
                let token = if in_brackets {
                    Token::String
                } else {
                    Token::Tag
                };
                (len, token)
            }
            _ => return at + 1,
        };
        out.add(at..at + len, token);
        at + len
    }

    fn value(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let next = rest.get(1).copied().unwrap_or(b' ');
        let digit = |at: usize| match &rest[at..] {
            [b'.', b, ..] | [b, ..] => b.is_ascii_digit(),
            _ => false,
        };
        let (len, token) = match rest[0] {
            b'#' => {
                let len = 1 + count(&rest[1..], |b| b.is_ascii_hexdigit());
                (len, Token::Constant)
            }
            b'$' | b'@' if is_name(next) => (1 + count(&rest[1..], is_name), Token::Variable),
            b'-' if next == b'-' => (count(rest, is_name), Token::Variable),
            b'!' => {
                let len = 1 + blanks(&rest[1..]);
                (len + count(&rest[len..], is_name), Token::Keyword)
            }
            b'-' | b'+' if digit(1) && !(at > 0 && is_name(line[at - 1])) => {
                (1 + number_with_unit(&rest[1..]), Token::Number)
            }
            _ if digit(0) => (number_with_unit(rest), Token::Number),
            b'(' => {
                self.parens = self.parens.saturating_add(1);
                (1, Token::Punctuation)
            }
            b')' => {
                self.parens = self.parens.saturating_sub(1);
                (1, Token::Punctuation)
            }
            b',' | b':' | b'.' | b'[' | b']' | b';' => (1, Token::Punctuation),
            b'+' | b'*' | b'/' | b'%' | b'=' | b'<' | b'>' | b'&' | b'|' | b'-'
                if !is_name(next) || rest[0] != b'-' =>
            {
                (1, Token::Operator)
            }
            b'\\' => {
                let len = escape_len(rest).min(rest.len());
                return at + len;
            }
            byte if is_name(byte) => return self.word(line, at, out),
            _ => return at + 1,
        };
        out.add(at..at + len, token);
        at + len
    }

    fn word(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let len = count(rest, is_name);
        let end = at + len;
        let after = &rest[len..];
        let word = &rest[..len];
        const WORDS: &[&[u8]] = &[
            b"and", b"as", b"else", b"false", b"from", b"if", b"in", b"not", b"null", b"only",
            b"or", b"through", b"to", b"true", b"when", b"with",
        ];
        let colon = after[blanks(after)..].first() == Some(&b':');
        let token = if after.starts_with(b"(") {
            if word.eq_ignore_ascii_case(b"url") {
                let inside = &after[1..];
                if !matches!(inside.get(blanks(inside)), Some(b'"' | b'\'' | b'$')) {
                    out.add(at..end, Token::Function);
                    out.add(end..end + 1, Token::Punctuation);
                    self.parens = self.parens.saturating_add(1);
                    self.open = Some(Open::Url);
                    return end + 1;
                }
            }
            Token::Function
        } else if WORDS.contains(&word) {
            Token::Keyword
        } else if self.parens > 0 && colon {
            // `(min-width: 1px)` and a map's keys.
            Token::Property
        } else {
            Token::Constant
        };
        out.add(at..end, token);
        end
    }
}

fn is_name(byte: u8) -> bool {
    is_word(byte) || byte == b'-'
}

fn number_with_unit(text: &[u8]) -> usize {
    // `1.5em` is one word to it, and `50%` nearly.
    let len = if text[0] == b'.' {
        1 + number_len(&text[1..])
    } else {
        number_len(text)
    };
    len + text[len..].starts_with(b"%") as usize
}
