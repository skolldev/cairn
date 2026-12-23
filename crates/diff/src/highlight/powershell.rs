//! PowerShell's colours. two-face has no PowerShell for the pure-Rust regex engine, and loading a
//! syntax file would take a YAML parser.

use std::ops::Range;

use crate::model::{Span, Token};

/// What a line starts inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Inside {
    #[default]
    Code,
    /// `<#` to `#>`.
    Comment,
    /// A string, up to its quote.
    String(u8),
    /// A here-string: `@"` to a line that starts with `"@`.
    Here(u8),
}

const KEYWORDS: &[&str] = &[
    "begin",
    "break",
    "catch",
    "class",
    "clean",
    "continue",
    "data",
    "do",
    "dynamicparam",
    "else",
    "elseif",
    "end",
    "enum",
    "exit",
    "filter",
    "finally",
    "for",
    "foreach",
    "function",
    "if",
    "in",
    "param",
    "process",
    "return",
    "static",
    "switch",
    "throw",
    "trap",
    "try",
    "until",
    "using",
    "while",
];

/// The operators that are words, without the `c` or `i` that says whether case counts.
const OPERATORS: &[&str] = &[
    "and",
    "as",
    "band",
    "bnot",
    "bor",
    "bxor",
    "contains",
    "eq",
    "f",
    "ge",
    "gt",
    "in",
    "is",
    "isnot",
    "join",
    "le",
    "like",
    "lt",
    "match",
    "ne",
    "not",
    "notcontains",
    "notin",
    "notlike",
    "notmatch",
    "or",
    "replace",
    "shl",
    "shr",
    "split",
    "xor",
];

/// Reads one line, without its terminator.
pub(super) fn line(inside: &mut Inside, line: &[u8]) -> Vec<Span> {
    let mut spans = Spans(Vec::new());
    let mut at = 0;
    // The word before is `function`, `class` or the like, so the next one is a name.
    let mut names = None;
    while at < line.len() {
        let rest = &line[at..];
        match *inside {
            Inside::Comment => {
                let end = find(rest, b"#>").map(|end| end + 2);
                spans.add(at..at + end.unwrap_or(rest.len()), Token::Comment);
                at += end.unwrap_or(rest.len());
                if end.is_some() {
                    *inside = Inside::Code;
                }
            }
            Inside::Here(quote) => {
                if at == 0 && rest.starts_with(&[quote, b'@']) {
                    spans.add(0..2, Token::String);
                    at = 2;
                    *inside = Inside::Code;
                } else {
                    string(&mut spans, line, at..line.len(), quote);
                    at = line.len();
                }
            }
            Inside::String(quote) => {
                let end = string_end(rest, quote);
                string(&mut spans, line, at..at + end.unwrap_or(rest.len()), quote);
                at += end.unwrap_or(rest.len());
                if end.is_some() {
                    *inside = Inside::Code;
                }
            }
            Inside::Code => {
                let word = rest.iter().take_while(|&&b| is_word(b)).count();
                let len = match rest {
                    [b'<', b'#', ..] => {
                        *inside = Inside::Comment;
                        continue;
                    }
                    [b'#', ..] => {
                        spans.add(at..line.len(), Token::Comment);
                        break;
                    }
                    [b'@', quote @ (b'"' | b'\''), after @ ..]
                        if after.iter().all(u8::is_ascii_whitespace) =>
                    {
                        spans.add(at..at + 2, Token::String);
                        *inside = Inside::Here(*quote);
                        break;
                    }
                    [quote @ (b'"' | b'\''), ..] => {
                        spans.add(at..at + 1, Token::String);
                        *inside = Inside::String(*quote);
                        1
                    }
                    [b'$' | b'@', ..] if variable_len(rest) > 1 => {
                        let len = variable_len(rest);
                        let constant = [&b"$true"[..], b"$false", b"$null"]
                            .iter()
                            .any(|name| rest[..len].eq_ignore_ascii_case(name));
                        let token = if constant {
                            Token::Constant
                        } else {
                            Token::Variable
                        };
                        spans.add(at..at + len, token);
                        len
                    }
                    [b'[', after @ ..] => {
                        // `[int]` and `[System.IO.Path]`, not an index such as `[0]`.
                        let name = after.iter().take_while(|&&b| is_word(b) || b == b'.');
                        let len = name.count();
                        spans.add(at..at + 1, Token::Punctuation);
                        if after.first().is_some_and(u8::is_ascii_alphabetic)
                            && after.get(len).is_some_and(|b| b"][(".contains(b))
                        {
                            spans.add(at + 1..at + 1 + len, Token::Type);
                            1 + len
                        } else {
                            1
                        }
                    }
                    [b'-', after @ ..] if after.first().is_some_and(u8::is_ascii_alphabetic) => {
                        let len = 1 + after.iter().take_while(|&&b| is_word(b)).count();
                        let token = if is_operator(&rest[1..len]) {
                            Token::Operator
                        } else {
                            Token::Attribute
                        };
                        spans.add(at..at + len, token);
                        len
                    }
                    [b'0'..=b'9', ..] => {
                        let number = |b: &&u8| b.is_ascii_alphanumeric() || **b == b'.';
                        let len = rest.iter().take_while(number).count();
                        spans.add(at..at + len, Token::Number);
                        len
                    }
                    _ if word > 0 => {
                        // `Get-ChildItem` is one word, and so is `git-foo`.
                        let dashed = |b: &&u8| is_word(**b) || **b == b'-';
                        let len = rest.iter().take_while(dashed).count();
                        let text = &rest[..len];
                        let member = at > 0 && (line[at - 1] == b'.' || line[at - 1] == b':');
                        let keyword = KEYWORDS
                            .iter()
                            .any(|word| text.eq_ignore_ascii_case(word.as_bytes()));
                        if let Some(token) = names.take() {
                            spans.add(at..at + len, token);
                        } else if member {
                            let call = rest.get(len) == Some(&b'(');
                            let token = if call {
                                Token::Function
                            } else {
                                Token::Property
                            };
                            spans.add(at..at + len, token);
                        } else if keyword {
                            spans.add(at..at + len, Token::Keyword);
                            names = match text.to_ascii_lowercase().as_slice() {
                                b"function" | b"filter" => Some(Token::Function),
                                b"class" | b"enum" => Some(Token::Type),
                                _ => None,
                            };
                        } else if text.contains(&b'-') {
                            spans.add(at..at + len, Token::Function);
                        }
                        len
                    }
                    [b'(' | b')' | b'{' | b'}' | b']' | b',' | b';', ..] => {
                        spans.add(at..at + 1, Token::Punctuation);
                        1
                    }
                    [
                        b'=' | b'+' | b'-' | b'*' | b'/' | b'%' | b'|' | b'!' | b'&',
                        ..,
                    ] => {
                        spans.add(at..at + 1, Token::Operator);
                        1
                    }
                    // A backtick and what it escapes.
                    [b'`', b'\0'..=b'\x7f', ..] => 2,
                    _ => 1,
                };
                at += len;
            }
        }
    }
    spans.0
}

struct Spans(Vec<Span>);

impl Spans {
    fn add(&mut self, range: Range<usize>, token: Token) {
        match self.0.last_mut() {
            Some(last) if last.token == token && last.range.end == range.start => {
                last.range.end = range.end;
            }
            _ if range.is_empty() => {}
            _ => self.0.push(Span { range, token }),
        }
    }
}

/// Part of a string, with the variables in it if it is a double-quoted one.
fn string(spans: &mut Spans, line: &[u8], range: Range<usize>, quote: u8) {
    let mut at = range.start;
    while at < range.end {
        let rest = &line[at..range.end];
        let (len, token) = match rest {
            [b'`', b'\0'..=b'\x7f', ..] if quote == b'"' => (2, Token::Constant),
            [b'$', ..] if quote == b'"' && variable_len(rest) > 1 => {
                (variable_len(rest), Token::Variable)
            }
            _ => (1, Token::String),
        };
        spans.add(at..at + len, token);
        at += len;
    }
}

/// Where a string ends, its quote included. A doubled quote stands for itself.
fn string_end(text: &[u8], quote: u8) -> Option<usize> {
    let mut at = 0;
    while at < text.len() {
        at += match &text[at..] {
            [b'`', ..] if quote == b'"' => 2,
            [a, b, ..] if *a == quote && *b == quote => 2,
            [a, ..] if *a == quote => return Some(at + 1),
            _ => 1,
        };
    }
    None
}

/// `$name`, `${any name}`, `$env:NAME`, and `@name` for splatting. 1 or less when it is none.
fn variable_len(text: &[u8]) -> usize {
    if text.starts_with(b"${") {
        return find(text, b"}").map_or(1, |end| end + 1);
    }
    if let [b'$', b'$' | b'?' | b'^', ..] = text {
        return 2;
    }
    let mut len = 1;
    while let Some(&byte) = text.get(len) {
        let scope = byte == b':' && text.get(len + 1).is_some_and(|&b| is_word(b));
        if !is_word(byte) && !scope {
            break;
        }
        len += 1;
    }
    len
}

fn is_operator(word: &[u8]) -> bool {
    let is = |word: &[u8]| {
        OPERATORS
            .iter()
            .any(|operator| word.eq_ignore_ascii_case(operator.as_bytes()))
    };
    is(word) || matches!(word, [b'c' | b'i' | b'C' | b'I', rest @ ..] if is(rest))
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    text.windows(what.len()).position(|window| window == what)
}
