//! Markdown, with the languages in its fences.

use super::language::{Kind, fenced};
use super::markup::Flavour;
use super::reader::Reader;
use super::spans::{Spans, blanks, char_len, count, find, is_word, near, starts_word};
use crate::model::Token;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Markdown {
    /// Whether a line was read already: `---` on the first one starts the front matter.
    started: bool,
    /// Whether a line indented by four would be code: nothing but blank lines and code since the
    /// last text, and no list, whose text is indented too.
    code_can_start: bool,
    in_list: bool,
    inside: Inside,
    reader: Option<Box<Reader>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Inside {
    #[default]
    Nothing,
    /// Up to the line that starts it.
    FrontMatter(u8),
    Fence {
        mark: u8,
        len: u8,
    },
    /// `<!--`
    Comment,
    /// An HTML tag over several lines, which `reader` has.
    Tag,
}

impl Markdown {
    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        let first = !std::mem::replace(&mut self.started, true);
        let start = blanks(line);
        let text = &line[start..];
        match self.inside {
            Inside::FrontMatter(mark) => {
                if line.trim_ascii_end() == [mark; 3] {
                    out.add(0..3, Token::Punctuation);
                    self.leave();
                } else if let Some(reader) = &mut self.reader {
                    reader.line(line, out);
                }
                return;
            }
            Inside::Fence { mark, len } => {
                let run = count(text, |b| b == mark);
                if run >= len as usize && blanks(&text[run..]) == text.len() - run {
                    out.add(start..start + run, Token::Punctuation);
                    self.leave();
                } else if let Some(reader) = &mut self.reader {
                    reader.line(line, out);
                } else {
                    out.add(0..line.len(), Token::String);
                }
                return;
            }
            Inside::Comment => {
                let end = find(line, b"-->").map(|end| end + 3);
                out.add(0..end.unwrap_or(line.len()), Token::Comment);
                if let Some(end) = end {
                    self.leave();
                    self.inline(line, end, out);
                }
                return;
            }
            Inside::Tag => {
                self.tag_line(line, 0, out);
                return;
            }
            Inside::Nothing => {}
        }
        if text.is_empty() {
            self.code_can_start = !self.in_list;
            return;
        }
        if self.code_can_start && (line.starts_with(b"    ") || line.starts_with(b"\t")) {
            out.add(start..line.len(), Token::String);
            return;
        }
        self.code_can_start = false;
        // Text that isn't indented ends a list, unless it goes on with the line before.
        self.in_list &= start > 0;
        let whole = line.trim_ascii_end();
        if first && (whole == b"---" || whole == b"+++") {
            out.add(0..3, Token::Punctuation);
            self.inside = Inside::FrontMatter(whole[0]);
            let kind = if whole[0] == b'-' {
                Kind::Yaml
            } else {
                Kind::Toml
            };
            self.reader = Some(Box::new(Reader::new(kind)));
            return;
        }
        let at = self.markers(line, start, out);
        let text = &line[at..];
        let Some(&byte) = text.first() else { return };
        let run = count(text, |b| b == byte);
        match byte {
            b'`' | b'~' if run >= 3 && !text[run..].contains(&b'`') => {
                let info = at + run + blanks(&text[run..]);
                let name = count(&line[info..], |b| is_word(b) || b"+#-_.".contains(&b));
                out.add(at..at + run, Token::Punctuation);
                out.add(info..info + name, Token::Constant);
                self.inside = Inside::Fence {
                    mark: byte,
                    len: run.min(255) as u8,
                };
                let kind = fenced(&line[info..info + name]);
                self.reader = kind.map(|kind| Box::new(Reader::new(kind)));
            }
            b'#' if run <= 6 && text.get(run).is_none_or(u8::is_ascii_whitespace) => {
                self.heading(line, at, out);
            }
            // The line below a heading, or between two parts.
            b'=' | b'-' | b'*' | b'_' if run >= 3 && blanks(&text[run..]) == text.len() - run => {
                let heading = byte == b'=';
                let token = if heading {
                    Token::Heading
                } else {
                    Token::Punctuation
                };
                out.add(at..at + run, token);
            }
            _ => self.inline(line, at, out),
        }
    }

    fn leave(&mut self) {
        self.inside = Inside::Nothing;
        self.reader = None;
    }

    /// The `>`, `-` or `1.` a line starts with, and where the text after them does.
    fn markers(&mut self, line: &[u8], mut at: usize, out: &mut Spans) -> usize {
        loop {
            let rest = &line[at..];
            let digits = count(rest, |b| b.is_ascii_digit());
            let len = match rest.get(digits) {
                Some(b'>') if digits == 0 => 1,
                Some(b'-' | b'*' | b'+') if digits == 0 => 1,
                Some(b'.' | b')') if (1..=9).contains(&digits) => digits + 1,
                _ => return at,
            };
            let quoted = rest[0] == b'>';
            if !quoted && !rest.get(len).is_some_and(u8::is_ascii_whitespace) {
                return at;
            }
            self.in_list |= !quoted;
            // `- - -` and `* * *` are lines.
            out.add(at..at + len, Token::Punctuation);
            at += len + blanks(&rest[len..]);
            // A task.
            if let [b'[', b' ' | b'x' | b'X', b']', b' ', ..] = &line[at..] {
                out.add(at..at + 3, Token::Constant);
                at += 3;
            }
        }
    }

    fn heading(&mut self, line: &[u8], start: usize, out: &mut Spans) {
        let mut inside = Spans::default();
        self.inline(line, start, &mut inside);
        let mut at = start;
        // Of what is in it, only code and links stand out.
        for span in inside.into_vec() {
            if span.token == Token::String {
                out.add(at..span.range.start, Token::Heading);
                at = span.range.end;
                out.add(span.range, Token::String);
            }
        }
        out.add(at..line.len(), Token::Heading);
    }

    /// Reads on in a tag from `at` to its end or the end of the line.
    fn tag_line(&mut self, line: &[u8], at: usize, out: &mut Spans) {
        let Some(Reader::Markup(markup)) = self.reader.as_deref_mut() else {
            return;
        };
        out.within(at, |out| markup.line(&line[at..], out));
        if markup.is_done() {
            self.leave();
        }
    }

    fn inline(&mut self, line: &[u8], start: usize, out: &mut Spans) {
        let mut at = start;
        while at < line.len() {
            at += count(&line[at..], |b| !b"`\\<[]*h|&".contains(&b));
            let rest = &line[at..];
            let Some(&byte) = rest.first() else { return };
            let before = at.checked_sub(1).map(|at| line[at]);
            at += match byte {
                b'\\' => 1 + char_len(&rest[1..]),
                b'`' => {
                    let run = count(rest, |b| b == b'`');
                    let mut end = run;
                    let closed = loop {
                        end += count(&rest[end..], |b| b != b'`');
                        let close = count(&rest[end..], |b| b == b'`');
                        end += close;
                        if close == run || close == 0 {
                            break close == run;
                        }
                    };
                    let len = if closed { end } else { run };
                    if closed {
                        out.add(at..at + len, Token::String);
                    }
                    len
                }
                b'<' if rest.starts_with(b"<!--") => {
                    let end = find(rest, b"-->").map(|end| end + 3);
                    if end.is_none() {
                        self.inside = Inside::Comment;
                    }
                    let len = end.unwrap_or(rest.len());
                    out.add(at..at + len, Token::Comment);
                    len
                }
                b'<' if rest.starts_with(b"<http") || rest.starts_with(b"<mailto:") => {
                    let len = find(rest, b">").map_or(rest.len(), |end| end + 1);
                    out.add(at..at + len, Token::String);
                    len
                }
                b'<' if at == blanks(line)
                    && rest.get(1).is_some_and(u8::is_ascii_alphabetic)
                    && find(rest, b">").is_none() =>
                {
                    self.inside = Inside::Tag;
                    self.reader = Some(Box::new(Reader::new(Kind::Markup(Flavour::Html))));
                    self.tag_line(line, at, out);
                    return;
                }
                b'<' => tag(line, at, out),
                b']' if rest.starts_with(b"](") || rest.starts_with(b"]: ") => {
                    let link = &rest[2..];
                    let mut depth = 0;
                    let end = link.iter().position(|&b| {
                        depth += (b == b'(') as i32 - (b == b')') as i32;
                        depth < 0
                    });
                    let len = if rest[1] == b':' { None } else { end };
                    let len = len.unwrap_or(link.len());
                    out.add(at..at + 2, Token::Punctuation);
                    out.add(at + 2..at + 2 + len, Token::String);
                    out.add(
                        at + 2 + len..(at + 3 + len).min(line.len()),
                        Token::Punctuation,
                    );
                    2 + len
                }
                b'[' | b']' => {
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                b'*' if rest.starts_with(b"**") => {
                    out.add(at..at + 2, Token::Punctuation);
                    2
                }
                b'|' if line[..at].iter().all(u8::is_ascii_whitespace)
                    || line[blanks(line)] == b'|' =>
                {
                    out.add(at..at + 1, Token::Punctuation);
                    1
                }
                b'h' if !before.is_some_and(is_word)
                    && (rest.starts_with(b"http://") || rest.starts_with(b"https://")) =>
                {
                    let ends = |b: u8| b.is_ascii_whitespace() || b"<>)\"`|".contains(&b);
                    let len = count(rest, |b| !ends(b));
                    // A sentence's dot isn't part of it.
                    let last = rest[..len].iter().rposition(|b| !b".,;:!?'*".contains(b));
                    let len = last.map_or(len, |last| last + 1);
                    out.add(at..at + len, Token::String);
                    len
                }
                _ => 1,
            };
        }
    }
}

/// An HTML tag inside text. Returns its length, or 1 for a `<` that opens none.
fn tag(line: &[u8], at: usize, out: &mut Spans) -> usize {
    let rest = &line[at..];
    let sign = if rest.starts_with(b"</") { 2 } else { 1 };
    let name = count(&rest[sign..], |b| is_word(b) || b == b'-');
    let Some(end) = find(near(rest), b">") else {
        return 1;
    };
    let named = rest.get(sign).is_some_and(|&b| starts_word(b));
    let after = rest.get(sign + name).copied().unwrap_or(b'>');
    if !named || !b" >/\t".contains(&after) {
        return 1;
    }
    out.add(at..at + sign, Token::Punctuation);
    out.add(at + sign..at + sign + name, Token::Tag);
    let mut part = sign + name;
    while part < end {
        let rest = &rest[part..end];
        let (len, token) = match rest[0] {
            quote @ (b'"' | b'\'') => {
                let len = find(&rest[1..], &[quote]).map_or(rest.len(), |end| end + 2);
                (len, Some(Token::String))
            }
            b if starts_word(b) => {
                let len = count(rest, |b| is_word(b) || b"-:".contains(&b));
                (len, Some(Token::Attribute))
            }
            _ => (1, None),
        };
        if let Some(token) = token {
            out.add(at + part..at + part + len, token);
        }
        part += len;
    }
    out.add(at + end..at + end + 1, Token::Punctuation);
    end + 1
}
