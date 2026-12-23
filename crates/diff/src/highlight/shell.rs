//! Shell scripts, and Dockerfiles, which are mostly that.

use super::code::mark_hash;
use super::spans::{
    Spans, blanks, char_len, count, find, is_word, number_len, starts_word, word_len,
};
use crate::model::Token;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Shell {
    dockerfile: bool,
    next: Next,
    open: Vec<Frame>,
    /// Here-documents this line announced, which start on the next one.
    announced: Vec<Document>,
}

/// What the next word is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Command,
    /// A Dockerfile's `FROM` or the like.
    Instruction,
    Argument,
    /// An argument of `export` or the like, which can set a variable.
    Variable,
    /// After `for` or `case`, up to `in`.
    Loop,
    /// The name of a function.
    Name,
    /// The rest of `NAME=value`. Another variable or the command can follow.
    Value {
        exported: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    /// `"…"`
    Double,
    /// `'…'`, or with escapes `$'…'`.
    Single {
        escapes: bool,
    },
    /// `$(…)`, `(…)` or an array.
    Parens {
        array: bool,
        outer: Next,
    },
    /// `` `…` ``
    Backticks {
        outer: Next,
    },
    /// `$((…))`, with how many brackets are open in it.
    Arithmetic(u8),
    /// `${…}`
    Parameter,
    /// From `case` to `esac`, where a `)` ends a pattern.
    Case,
    Document(Document),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Document {
    len: u8,
    hash: u32,
    /// `<<-`: tabs before the last line don't count.
    tabs: bool,
    /// Whether there are variables in it.
    expands: bool,
}

const DEEPEST: usize = 64;

const KEYWORDS: &[(&[u8], Next)] = &[
    (b"!", Next::Command),
    (b"break", Next::Argument),
    (b"case", Next::Loop),
    (b"continue", Next::Argument),
    (b"declare", Next::Variable),
    (b"do", Next::Command),
    (b"done", Next::Argument),
    (b"elif", Next::Command),
    (b"else", Next::Command),
    (b"esac", Next::Argument),
    (b"exit", Next::Argument),
    (b"export", Next::Variable),
    (b"fi", Next::Argument),
    (b"for", Next::Loop),
    (b"function", Next::Name),
    (b"if", Next::Command),
    (b"local", Next::Variable),
    (b"readonly", Next::Variable),
    (b"return", Next::Argument),
    (b"select", Next::Loop),
    (b"then", Next::Command),
    (b"time", Next::Command),
    (b"typeset", Next::Variable),
    (b"until", Next::Command),
    (b"while", Next::Command),
];

const INSTRUCTIONS: &[(&[u8], Next)] = &[
    (b"ADD", Next::Argument),
    (b"ARG", Next::Variable),
    (b"CMD", Next::Command),
    (b"COPY", Next::Argument),
    (b"ENTRYPOINT", Next::Command),
    (b"ENV", Next::Variable),
    (b"EXPOSE", Next::Argument),
    (b"FROM", Next::Argument),
    (b"HEALTHCHECK", Next::Argument),
    (b"LABEL", Next::Variable),
    (b"MAINTAINER", Next::Argument),
    (b"ONBUILD", Next::Instruction),
    (b"RUN", Next::Command),
    (b"SHELL", Next::Argument),
    (b"STOPSIGNAL", Next::Argument),
    (b"USER", Next::Argument),
    (b"VOLUME", Next::Argument),
    (b"WORKDIR", Next::Argument),
];

impl Shell {
    pub(super) fn new(dockerfile: bool) -> Self {
        let mut shell = Self {
            dockerfile,
            next: Next::Command,
            open: Vec::new(),
            announced: Vec::new(),
        };
        shell.next = shell.first();
        shell
    }

    /// What a line starts with.
    fn first(&self) -> Next {
        if self.dockerfile && self.open.is_empty() {
            Next::Instruction
        } else {
            Next::Command
        }
    }

    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        if let Some(Frame::Document(document)) = self.open.last() {
            let tabs = if document.tabs {
                count(line, |b| b == b'\t')
            } else {
                0
            };
            let mark = &line[tabs..];
            if mark.len() == document.len as usize && mark_hash(mark) == document.hash {
                self.open.pop();
                out.add(tabs..line.len(), Token::Keyword);
                self.end_line(line);
                return;
            }
        }
        // Between the lines of a command, too.
        if self.dockerfile && line.get(blanks(line)) == Some(&b'#') && self.open.is_empty() {
            out.add(blanks(line)..line.len(), Token::Comment);
            return;
        }
        let mut at = 0;
        while at < line.len() {
            at = match self.open.last().copied() {
                None | Some(Frame::Parens { .. } | Frame::Backticks { .. } | Frame::Case) => {
                    self.code(line, at, out)
                }
                Some(Frame::Double) => self.text(line, at, Some(b'"'), out),
                Some(Frame::Single { escapes }) => self.single(line, at, escapes, out),
                Some(Frame::Document(document)) if document.expands => {
                    self.text(line, at, None, out)
                }
                Some(Frame::Document(_)) => {
                    out.add(at..line.len(), Token::String);
                    line.len()
                }
                Some(Frame::Arithmetic(depth)) => self.arithmetic(line, at, depth, out),
                Some(Frame::Parameter) => self.parameter(line, at, out),
            };
        }
        self.end_line(line);
    }

    fn end_line(&mut self, line: &[u8]) {
        let backslashes = line.iter().rev().take_while(|&&b| b == b'\\').count();
        let goes_on = backslashes % 2 == 1;
        if self.dockerfile && !goes_on && self.announced.is_empty() {
            let in_document = |frame: &Frame| matches!(frame, Frame::Document(_));
            if !self.open.iter().any(in_document) {
                self.open.clear();
            }
        }
        let in_code = match self.open.last() {
            None | Some(Frame::Backticks { .. } | Frame::Case) => true,
            Some(Frame::Parens { array, .. }) => !array,
            _ => false,
        };
        if in_code && !goes_on {
            self.next = self.first();
        }
        for document in self.announced.drain(..).rev() {
            self.open.push(Frame::Document(document));
        }
    }

    fn push(&mut self, frame: Frame) {
        if self.open.len() < DEEPEST {
            self.open.push(frame);
        }
    }

    fn code(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let next = rest.get(1).copied().unwrap_or(b' ');
        let after_blank = at == 0 || b" \t;(|&".contains(&line[at - 1]);
        match rest[0] {
            b if b.is_ascii_whitespace() => {
                if let Next::Value { exported } = self.next {
                    self.next = if exported {
                        Next::Variable
                    } else {
                        Next::Command
                    };
                }
                at + blanks(rest)
            }
            b'#' if after_blank => {
                out.add(at..line.len(), Token::Comment);
                line.len()
            }
            b'"' => {
                out.add(at..at + 1, Token::String);
                self.push(Frame::Double);
                self.argue();
                at + 1
            }
            b'\'' => {
                out.add(at..at + 1, Token::String);
                self.push(Frame::Single { escapes: false });
                self.argue();
                at + 1
            }
            b'$' => {
                let end = self.expansion(line, at, out);
                self.argue();
                end
            }
            b'`' => {
                out.add(at..at + 1, Token::Punctuation);
                if let Some(Frame::Backticks { outer }) = self.open.last().copied() {
                    self.open.pop();
                    self.next = outer;
                } else {
                    self.argue();
                    let outer = self.next;
                    self.push(Frame::Backticks { outer });
                    self.next = Next::Command;
                }
                at + 1
            }
            b'(' if next == b'(' && self.next == Next::Command => {
                out.add(at..at + 2, Token::Punctuation);
                self.next = Next::Argument;
                self.push(Frame::Arithmetic(0));
                at + 2
            }
            b'(' => {
                out.add(at..at + 1, Token::Punctuation);
                let array = at > 0 && line[at - 1] == b'=';
                let outer = Next::Argument;
                self.push(Frame::Parens { array, outer });
                self.next = if array { Next::Argument } else { Next::Command };
                at + 1
            }
            b')' => {
                out.add(at..at + 1, Token::Punctuation);
                match self.open.last().copied() {
                    Some(Frame::Parens { outer, .. }) => {
                        self.open.pop();
                        self.next = outer;
                    }
                    _ => self.next = Next::Command,
                }
                at + 1
            }
            b'<' if next == b'<' && rest.get(2) != Some(&b'<') => self.document(line, at, out),
            b'<' | b'>' => {
                let len = count(rest, |b| b"<>&|".contains(&b));
                out.add(at..at + len, Token::Operator);
                at + len
            }
            b'&' if next == b'>' => {
                out.add(at..at + 2, Token::Operator);
                at + 2
            }
            b'|' | b'&' | b';' => {
                let len = count(rest, |b| b"|&;".contains(&b));
                out.add(at..at + len, Token::Operator);
                self.next = Next::Command;
                at + len
            }
            b'{' | b'}' if self.next == Next::Command && !is_word(next) => {
                out.add(at..at + 1, Token::Punctuation);
                at + 1
            }
            b'[' if matches!(self.next, Next::Command) => {
                let len = count(rest, |b| b == b'[').min(2);
                out.add(at..at + len, Token::Keyword);
                self.next = Next::Argument;
                at + len
            }
            b']' if after_blank => {
                let len = count(rest, |b| b == b']').min(2);
                out.add(at..at + len, Token::Keyword);
                at + len
            }
            b'\\' => at + 1 + char_len(&rest[1..]),
            _ => self.word(line, at, out),
        }
    }

    /// Something that isn't a plain word came, so the next one is an argument.
    fn argue(&mut self) {
        if matches!(self.next, Next::Command | Next::Name | Next::Instruction) {
            self.next = Next::Argument;
        }
    }

    fn word(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let len = count(rest, |b| {
            !b.is_ascii_whitespace() && !b";&|<>()$\"'`\\".contains(&b)
        });
        let len = len.max(char_len(rest));
        let word = &rest[..len];
        let end = at + len;
        let joined = at > 0 && !b" \t;&|(=".contains(&line[at - 1]);
        if self.next == Next::Instruction {
            let known = |(name, _): &&(&[u8], Next)| name.eq_ignore_ascii_case(word);
            let known = INSTRUCTIONS.iter().find(known);
            self.next = known.map_or(Next::Argument, |&(_, next)| next);
            if known.is_some() {
                out.add(at..end, Token::Keyword);
            }
            return end;
        }
        // `NAME=value`, before a command or as one.
        if matches!(self.next, Next::Command | Next::Variable) && !joined {
            let name = word_len(word);
            let index = if word[name..].starts_with(b"[") {
                find(&word[name..], b"]").map_or(0, |end| end + 1)
            } else {
                0
            };
            let sign = name + index;
            let equals = match &word[sign..] {
                [b'=', ..] => 1,
                [b'+', b'=', ..] => 2,
                _ => 0,
            };
            if equals > 0 && starts_word(word[0]) {
                out.add(at..at + name, Token::Variable);
                out.add(at + sign..at + sign + equals, Token::Operator);
                let exported = self.next == Next::Variable;
                self.next = Next::Value { exported };
                return at + sign + equals;
            }
        }
        match self.next {
            Next::Command if joined => {
                self.next = Next::Argument;
                end
            }
            Next::Command => {
                if self.open.last() == Some(&Frame::Case) && is_pattern(rest) {
                    let len = count(rest, |b| b != b')');
                    out.add(at..at + len, Token::String);
                    return at + len;
                }
                if let Some((_, next)) = KEYWORDS.iter().find(|(name, _)| *name == word) {
                    out.add(at..end, Token::Keyword);
                    self.next = *next;
                    match word {
                        b"case" => self.push(Frame::Case),
                        b"esac" if self.open.last() == Some(&Frame::Case) => {
                            self.open.pop();
                        }
                        _ => {}
                    }
                    return end;
                }
                out.add(at..end, Token::Function);
                if line[end..].starts_with(b"()") {
                    out.add(end..end + 2, Token::Punctuation);
                    return end + 2;
                }
                self.next = Next::Argument;
                end
            }
            Next::Name => {
                out.add(at..end, Token::Function);
                self.next = Next::Command;
                if line[end..].starts_with(b"()") {
                    out.add(end..end + 2, Token::Punctuation);
                    return end + 2;
                }
                end
            }
            Next::Loop if word == b"in" => {
                out.add(at..end, Token::Keyword);
                self.next = Next::Argument;
                end
            }
            Next::Loop => {
                out.add(at..end, Token::Variable);
                end
            }
            Next::Value { .. } => {
                let number = word.iter().all(u8::is_ascii_digit);
                let token = match word {
                    b"true" | b"false" => Token::Constant,
                    _ if number && !joined => Token::Number,
                    _ => Token::String,
                };
                out.add(at..end, token);
                end
            }
            _ if joined => end,
            _ if self.dockerfile && word.eq_ignore_ascii_case(b"as") => {
                out.add(at..end, Token::Keyword);
                end
            }
            _ => {
                value(line, at..end, out);
                end
            }
        }
    }

    /// `<<EOF`. The text itself starts on the next line.
    fn document(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let tabs = line.get(at + 2) == Some(&b'-');
        let after = at + 2 + usize::from(tabs);
        let start = after + blanks(&line[after..]);
        let rest = &line[start..];
        let (mark, len) = match rest.first() {
            Some(&quote @ (b'"' | b'\'')) => {
                let len = count(&rest[1..], |b| b != quote);
                (&rest[1..1 + len], (len + 2).min(rest.len()))
            }
            Some(b'\\') => {
                let len = count(&rest[1..], |b| is_word(b) || b"-.".contains(&b));
                (&rest[1..1 + len], 1 + len)
            }
            // A shift has a number.
            Some(&b) if starts_word(b) => {
                let len = count(rest, |b| is_word(b) || b"-.".contains(&b));
                (&rest[..len], len)
            }
            _ => (&rest[..0], 0),
        };
        out.add(at..after, Token::Operator);
        if len == 0 {
            return after;
        }
        out.add(start..start + len, Token::Keyword);
        if self.announced.len() < 8 {
            self.announced.push(Document {
                len: mark.len().min(255) as u8,
                hash: mark_hash(mark),
                tabs,
                expands: len == mark.len(),
            });
        }
        start + len
    }

    /// `$name`, `${name}`, `$(command)` and `$((1 + 2))`.
    fn expansion(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let quoted = matches!(
            self.open.last(),
            Some(Frame::Double | Frame::Document(_) | Frame::Parameter)
        );
        match rest.get(1) {
            Some(b'(') if rest.get(2) == Some(&b'(') => {
                out.add(at..at + 3, Token::Punctuation);
                self.push(Frame::Arithmetic(0));
                at + 3
            }
            Some(b'(') => {
                out.add(at..at + 2, Token::Punctuation);
                self.argue();
                let outer = self.next;
                let array = false;
                self.push(Frame::Parens { array, outer });
                self.next = Next::Command;
                at + 2
            }
            Some(b'{') => {
                let sign = 2 + count(&rest[2..], |b| b == b'!' || b == b'#').min(1);
                let special = count(&rest[sign..], |b| b"@*?-$".contains(&b)).min(1);
                let name = word_len(&rest[sign..]).max(special);
                out.add(at..at + sign, Token::Punctuation);
                out.add(at + sign..at + sign + name, Token::Variable);
                self.push(Frame::Parameter);
                at + sign + name
            }
            Some(b'\'') if !quoted => {
                out.add(at..at + 2, Token::String);
                self.push(Frame::Single { escapes: true });
                at + 2
            }
            Some(&b) if starts_word(b) => {
                let len = 1 + word_len(&rest[1..]);
                out.add(at..at + len, Token::Variable);
                at + len
            }
            Some(b'0'..=b'9' | b'@' | b'*' | b'#' | b'?' | b'-' | b'$' | b'!') => {
                out.add(at..at + 2, Token::Variable);
                at + 2
            }
            _ => {
                let quoted_dollar = quoted.then_some(Token::String);
                out.add(at..at + 1, quoted_dollar.unwrap_or(Token::Operator));
                at + 1
            }
        }
    }

    /// Text with variables in it, up to `quote` or to the end of the line.
    fn text(&mut self, line: &[u8], at: usize, quote: Option<u8>, out: &mut Spans) -> usize {
        let len = count(&line[at..], |b| !b"\\$`".contains(&b) && Some(b) != quote);
        let end = at + len;
        out.add(at..end, Token::String);
        let rest = &line[end..];
        match rest.first() {
            None => end,
            Some(b'\\') => {
                let len = 1 + char_len(&rest[1..]);
                let escape = matches!(rest.get(1), Some(b'"' | b'$' | b'`' | b'\\' | b'n' | b't'));
                let token = if escape || len == 1 {
                    Token::Constant
                } else {
                    Token::String
                };
                out.add(end..end + len, token);
                end + len
            }
            Some(b'$') => self.expansion(line, end, out),
            Some(b'`')
                if !matches!(self.open.iter().nth_back(1), Some(Frame::Backticks { .. })) =>
            {
                out.add(end..end + 1, Token::Punctuation);
                let outer = self.next;
                self.push(Frame::Backticks { outer });
                self.next = Next::Command;
                end + 1
            }
            Some(b'`') => {
                // The string is inside backticks that end here, so nobody closed it.
                self.open.pop();
                end
            }
            Some(_) => {
                out.add(end..end + 1, Token::String);
                self.open.pop();
                end + 1
            }
        }
    }

    fn single(&mut self, line: &[u8], at: usize, escapes: bool, out: &mut Spans) -> usize {
        let len = count(&line[at..], |b| b != b'\'' && !(escapes && b == b'\\'));
        let end = at + len;
        out.add(at..end, Token::String);
        match line.get(end) {
            None => end,
            Some(b'\\') => {
                let len = 1 + char_len(&line[end + 1..]);
                out.add(end..end + len, Token::Constant);
                end + len
            }
            Some(_) => {
                out.add(end..end + 1, Token::String);
                self.open.pop();
                end + 1
            }
        }
    }

    fn arithmetic(&mut self, line: &[u8], at: usize, depth: u8, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let mut set = |depth| *self.open.last_mut().expect("it is open") = Frame::Arithmetic(depth);
        let (len, token) = match rest[0] {
            b if b.is_ascii_whitespace() => return at + blanks(rest),
            b'$' => return self.expansion(line, at, out),
            b'(' => {
                set(depth.saturating_add(1));
                (1, Token::Punctuation)
            }
            b')' if depth > 0 => {
                set(depth - 1);
                (1, Token::Punctuation)
            }
            b')' => {
                self.open.pop();
                (count(rest, |b| b == b')').min(2), Token::Punctuation)
            }
            b'0'..=b'9' => (number_len(rest), Token::Number),
            b if starts_word(b) => (word_len(rest), Token::Variable),
            b'"' | b'\\' | b'\'' => return at + 1,
            _ => (1, Token::Operator),
        };
        out.add(at..at + len, token);
        at + len
    }

    /// What is after the name in `${name…}`.
    fn parameter(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let (len, token) = match rest[0] {
            b'}' => {
                self.open.pop();
                (1, Token::Punctuation)
            }
            b'$' => return self.expansion(line, at, out),
            b'\\' => (1 + char_len(&rest[1..]), Token::Constant),
            b'"' => {
                self.push(Frame::Double);
                (1, Token::String)
            }
            // Often an apostrophe. A quote has its other half before the end.
            b'\'' => {
                let end = find(&rest[1..], b"'").map(|end| end + 2);
                (end.unwrap_or(1), Token::String)
            }
            b':' | b'-' | b'+' | b'=' | b'?' | b'#' | b'%' | b'/' | b'^' | b',' | b'[' | b']'
            | b'@' | b'*' => (1, Token::Operator),
            _ => {
                let len = count(rest, |b| is_word(b) || b == b' ');
                (len.max(char_len(rest)), Token::String)
            }
        };
        out.add(at..at + len, token);
        at + len
    }
}

/// A word that is no command: an option, a number or text.
fn value(line: &[u8], range: std::ops::Range<usize>, out: &mut Spans) {
    let word = &line[range.clone()];
    if word.first() == Some(&b'-') && word.len() > 1 && !word[1].is_ascii_digit() {
        let name = count(word, |b| is_word(b) || b == b'-');
        out.add(range.start..range.start + name, Token::Attribute);
    } else if !word.is_empty() && word.iter().all(u8::is_ascii_digit) {
        out.add(range, Token::Number);
    } else if matches!(word, b"true" | b"false") {
        out.add(range, Token::Constant);
    }
}

/// `a)` or `a | "b")` in a `case`.
fn is_pattern(rest: &[u8]) -> bool {
    let len = count(rest, |b| b != b')' && b != b'(' && b != b';');
    let pattern = &rest[..len];
    let words = pattern.split(|&b| b == b'|');
    let one_word = |word: &[u8]| {
        let word = word.trim_ascii();
        word.first() == Some(&b'"') || !word.iter().any(u8::is_ascii_whitespace)
    };
    rest.get(len) == Some(&b')') && words.into_iter().all(one_word)
}
