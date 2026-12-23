//! Languages of words, strings and brackets: C's family, and Python and SQL, which are close
//! enough. One reader knows them all, and asks which one it is where they differ.

use std::ops::Range;

use super::spans::{
    Spans, blanks, char_len, count, escape_len, find, is_word, near, number_len, starts_word,
    word_len,
};
use super::words::{Word, look_up};
use crate::model::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lang {
    C,
    Cpp,
    CSharp,
    Dart,
    Glsl,
    Go,
    Groovy,
    Java,
    JavaScript,
    Kotlin,
    Proto,
    Python,
    Rust,
    Sql,
    Swift,
    /// TypeScript with JSX.
    Tsx,
    TypeScript,
}

use Lang::*;

impl Lang {
    pub(super) const COUNT: usize = TypeScript as usize + 1;

    fn is_script(self) -> bool {
        matches!(self, JavaScript | TypeScript | Tsx)
    }

    fn has_jsx(self) -> bool {
        matches!(self, JavaScript | Tsx)
    }

    fn has_preprocessor(self) -> bool {
        matches!(self, C | Cpp | CSharp | Glsl)
    }

    fn nests_comments(self) -> bool {
        matches!(self, Rust | Kotlin | Swift | Dart)
    }

    fn line_comment(self, text: &[u8]) -> bool {
        match self {
            Python => text[0] == b'#',
            Sql => text.starts_with(b"--"),
            _ => text.starts_with(b"//"),
        }
    }

    fn has_block_comments(self) -> bool {
        self != Python
    }

    fn is_name(self, byte: u8) -> bool {
        is_word(byte) || byte == b'$' && (self.is_script() || matches!(self, Java | Dart))
    }
}

/// What came last, blanks and comments aside. It tells a regex from a division, a tag from a
/// comparison, and what a name is the name of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Before {
    /// Nothing, or the end of a statement or block.
    Start,
    /// Something that has a value: a name, a number, a closing bracket.
    Value,
    /// The name of a type.
    Type,
    /// `fn` or the like, so that the next name is a function's.
    Fn,
    /// `class` or the like, so that the next name is a type's.
    Class,
    /// `let` or the like, so that the next name is a variable's.
    Let,
    /// `:` or a word such as `extends`: a type can stand here.
    Colon,
    /// `import` or the like, which a dotted path can follow.
    Import,
    /// Any other keyword.
    Keyword,
    /// `.`, so that the next name is a member's.
    Dot,
    /// Any other operator or an opening bracket.
    Operator,
}

/// A string that is open, and how it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Text {
    quote: u8,
    /// How many quotes end it, and how many `#` come after them.
    quotes: u8,
    hashes: u8,
    /// Whether it can go on after the end of a line. One that can't ends there, so that a quote
    /// nobody closed doesn't turn the rest of the file inside out.
    lines: bool,
    escape: Escape,
    holes: Holes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escape {
    None,
    Backslash,
    /// A backslash keeps the quote after it from ending the string, but is a backslash.
    Kept,
    /// Two quotes stand for one.
    Doubled,
}

/// What a string has in it besides text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holes {
    None,
    /// `${code}`
    DollarBrace,
    /// `$name` and `${code}`
    Dollar,
    /// `{code}`, with that many braces.
    Braces(u8),
    /// `\(code)`
    Paren,
    /// `{}`, `{name}` and `{:?}`, as Rust's formatting has them.
    Fields,
    /// `%d`
    Percent,
}

impl Text {
    const fn new(quote: u8) -> Self {
        Self {
            quote,
            quotes: 1,
            hashes: 0,
            lines: false,
            escape: Escape::Backslash,
            holes: Holes::None,
        }
    }

    const fn long(quote: u8) -> Self {
        Self {
            quotes: 3,
            lines: true,
            ..Self::new(quote)
        }
    }

    /// How many bytes at the start of `text` end the string.
    fn end(&self, lang: Lang, text: &[u8]) -> Option<usize> {
        let text = near(text);
        let quotes = self.quotes as usize;
        let run = count(text, |b| b == self.quote);
        if run < quotes {
            return None;
        }
        // `"""a""""` ends with the last three.
        let run = if quotes == 3 && matches!(lang, Kotlin | Swift | Java | CSharp) {
            run
        } else {
            quotes
        };
        let hashes = self.hashes as usize;
        let closed = count(&text[run..], |b| b == b'#') >= hashes;
        closed.then_some(run + hashes)
    }
}

/// Brackets that are open, one bit each: 1 for a brace. The highest bit set marks the outermost
/// place, so 1 is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Brackets(u64);

impl Brackets {
    const NONE: Self = Self(1);

    fn open(&mut self, brace: bool) {
        // The outermost are forgotten when there are too many.
        self.0 = (self.0 << 1) | brace as u64 | (self.0 & (1 << 63));
    }

    /// Closes the innermost, and whatever was left open inside a brace. `false` if there was none.
    fn close(&mut self, brace: bool) -> bool {
        while brace && self.0 > 1 && !self.in_brace() {
            self.0 >>= 1;
        }
        if self.0 == 1 {
            return false;
        }
        if self.in_brace() == brace {
            self.0 >>= 1;
        }
        true
    }

    fn in_brace(self) -> bool {
        self.0 > 1 && self.0 & 1 == 1
    }
}

/// Where the code around a hole goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Outer {
    brackets: Brackets,
    before: Before,
}

/// Something open inside the code, or inside the frame below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    Comment {
        depth: u8,
    },
    Text(Text),
    /// C++'s `R"x(`, up to `)x"`.
    Delimited {
        len: u8,
        hash: u32,
    },
    /// Code inside a string or JSX.
    Hole {
        outer: Outer,
        close: u8,
        count: u8,
        /// Whether a `:` starts a format.
        format: bool,
    },
    /// The format of a hole, up to its `}`.
    Format,
    /// `#[…]`
    Attribute {
        outer: Outer,
    },
    /// What the preprocessor leaves out after `#if 0`, with how many more `#if` are open in it.
    Disabled {
        depth: u8,
    },
    /// From `<name` to `>`.
    Tag {
        closing: bool,
    },
    /// What is between two tags.
    Children,
}

/// More than this open at once is no code that anybody reads.
const DEEPEST: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Code {
    lang: Lang,
    brackets: Brackets,
    before: Before,
    open: Vec<Frame>,
    /// A bracket that ends the code when nothing in it opened it.
    until: Option<u8>,
}

impl Code {
    pub(super) fn new(lang: Lang) -> Self {
        Self {
            lang,
            brackets: Brackets::NONE,
            before: Before::Start,
            open: Vec::new(),
            until: None,
        }
    }

    /// An expression inside a page, up to `until`.
    pub(super) fn expression(lang: Lang, until: Option<u8>) -> Self {
        Self {
            before: Before::Operator,
            until,
            ..Self::new(lang)
        }
    }

    /// Reads a line, or a part of one. `Some` is where it met the bracket that ends it.
    pub(super) fn read(&mut self, line: &[u8], out: &mut Spans) -> Option<usize> {
        let mut at = 0;
        while at < line.len() {
            at = match self.open.last().copied() {
                None | Some(Frame::Hole { .. } | Frame::Attribute { .. }) => {
                    match self.code(line, at, out) {
                        Ok(at) => at,
                        Err(at) => return Some(at),
                    }
                }
                Some(Frame::Comment { depth }) => self.comment(line, at, depth, out),
                Some(Frame::Text(text)) => self.text(line, at, text, out),
                Some(Frame::Delimited { len, hash }) => self.delimited(line, at, len, hash, out),
                Some(Frame::Format) => self.format(line, at, out),
                Some(Frame::Tag { closing }) => self.tag(line, at, closing, out),
                Some(Frame::Children) => self.children(line, at, out),
                Some(Frame::Disabled { depth }) => self.disabled(line, depth, out),
            };
        }
        None
    }

    /// Has a statement come next.
    pub(super) fn start_statement(&mut self) {
        self.before = Before::Start;
    }

    /// Ends the line `read` was given, or the last part of.
    pub(super) fn end_line(&mut self, line: &[u8]) {
        let backslashes = line.iter().rev().take_while(|&&b| b == b'\\').count();
        let goes_on = backslashes % 2 == 1;
        let one_line = |frame: &Frame| matches!(frame, Frame::Text(text) if !text.lines);
        if let Some(first) = self.open.iter().position(one_line)
            && !(goes_on && first + 1 == self.open.len())
        {
            while self.open.len() > first {
                self.close_frame();
            }
            self.before = Before::Value;
        }
        let directive = self.lang.has_preprocessor()
            && self.open.is_empty()
            && line.get(blanks(line)) == Some(&b'#')
            && !goes_on;
        if directive || self.lang == Python && self.brackets == Brackets::NONE {
            self.before = Before::Start;
        }
    }

    /// Closes the innermost frame, and goes on where the code around it was.
    fn close_frame(&mut self) {
        if let Some(Frame::Hole { outer, .. } | Frame::Attribute { outer }) = self.open.pop() {
            self.brackets = outer.brackets;
            self.before = outer.before;
        }
    }

    fn open_hole(&mut self, close: u8, count: u8, format: bool) {
        let outer = Outer {
            brackets: self.brackets,
            before: self.before,
        };
        self.open.push(Frame::Hole {
            outer,
            close,
            count,
            format,
        });
        self.brackets = Brackets::NONE;
        self.before = Before::Operator;
    }

    fn full(&self) -> bool {
        self.open.len() >= DEEPEST
    }

    fn in_attribute(&self) -> bool {
        matches!(self.open.last(), Some(Frame::Attribute { .. }))
    }

    /// Adds a span. In an attribute, only what stands out there keeps its own colour.
    fn put(&self, out: &mut Spans, range: Range<usize>, token: Token) {
        use Token::*;
        let own = matches!(token, Comment | Constant | Number | String);
        let token = if self.in_attribute() && !own {
            Attribute
        } else {
            token
        };
        out.add(range, token);
    }

    // Code itself. Every step takes at least one byte or opens a frame.

    /// One step from `at`. `Err` is where the code ended.
    fn code(&mut self, line: &[u8], at: usize, out: &mut Spans) -> Result<usize, usize> {
        let rest = &line[at..];
        let byte = rest[0];
        let next = rest.get(1).copied().unwrap_or(b' ');
        if byte.is_ascii_whitespace() {
            return Ok(at + blanks(rest));
        }
        if matches!(byte, b'/' | b'#' | b'-') && self.lang.line_comment(rest) {
            out.add(at..line.len(), Token::Comment);
            return Ok(line.len());
        }
        if at == 0 && rest.starts_with(b"#!/") {
            out.add(0..line.len(), Token::Comment);
            return Ok(line.len());
        }
        if rest.starts_with(b"/*") && self.lang.has_block_comments() {
            out.add(at..at + 2, Token::Comment);
            self.open.push(Frame::Comment { depth: 1 });
            return Ok(at + 2);
        }
        if starts_word(byte) || byte == b'$' && self.lang.is_name(b'$') {
            return Ok(self.word(line, at, out));
        }
        if matches!(byte, b'"' | b'\'' | b'`' | b'$' | b'@' | b'#')
            && let Some(at) = self.string(line, at, 0, out)
        {
            return Ok(at);
        }
        let before = self.before;
        let (len, token, then) = match byte {
            b'0'..=b'9' => {
                let len = self.number(rest);
                (len, Token::Number, Before::Value)
            }
            b'.' if next.is_ascii_digit() && before != Before::Value => {
                (1 + number_len(&rest[1..]), Token::Number, Before::Value)
            }
            b'.' if next == b'.' => {
                let len = count(rest, |b| b == b'.');
                (len, Token::Operator, Before::Operator)
            }
            b'.' => (1, Token::Punctuation, Before::Dot),
            b'\'' if self.lang == Rust => {
                let token = Token::Keyword;
                (1 + word_len(&rest[1..]), token, Before::Operator)
            }
            // A name in quotes.
            b'`' if matches!(self.lang, Kotlin | Swift | Groovy) => {
                self.before = Before::Value;
                return Ok(at + find(&rest[1..], b"`").map_or(1, |end| end + 2));
            }
            b'{' => {
                self.brackets.open(true);
                (1, Token::Punctuation, Before::Start)
            }
            b'[' if self.attribute_len(line, at).is_some() => {
                let len = self.attribute_len(line, at).unwrap_or(1);
                self.open_attribute();
                self.put(out, at..at + len, Token::Attribute);
                return Ok(at + len);
            }
            b'(' | b'[' => {
                self.brackets.open(false);
                (1, Token::Punctuation, Before::Operator)
            }
            b'}' | b')' | b']' => return self.closing(line, at, out),
            b';' => (1, Token::Punctuation, Before::Start),
            b',' => (1, Token::Punctuation, Before::Operator),
            b':' if next == b':' => (2, Token::Punctuation, Before::Operator),
            b':' if self.formats(next) => {
                self.open.push(Frame::Format);
                out.add(at..at + 1, Token::String);
                return Ok(at + 1);
            }
            b':' if next == b'=' => (2, Token::Operator, Before::Operator),
            b':' => (1, Token::Punctuation, Before::Colon),
            b'<' if self.starts_tag(rest) => {
                self.open.push(Frame::Tag { closing: false });
                out.add(at..at + 1, Token::Punctuation);
                return Ok(self.tag_name(line, at + 1, out));
            }
            // Around a type rather than between two values.
            b'<' if at > 0 && is_generic(line[at - 1]) && !b" =<".contains(&next) => {
                (1, Token::Punctuation, Before::Operator)
            }
            b'>' if at > 0 && !b" -=<".contains(&line[at - 1]) && next != b'=' => {
                (1, Token::Punctuation, Before::Type)
            }
            b'-' if next == b'>' => {
                let member = matches!(self.lang, C | Cpp);
                let then = if member { Before::Dot } else { Before::Colon };
                (2, Token::Operator, then)
            }
            b'=' if next == b'>' => (2, Token::Operator, Before::Operator),
            b'+' | b'-' if next == byte && before == Before::Value => {
                (2, Token::Operator, Before::Value)
            }
            // C#'s `int?`
            b'?' if before == Before::Type
                && self.lang == CSharp
                && at > 0
                && line[at - 1] != b' ' =>
            {
                (1, Token::Operator, Before::Type)
            }
            // `value!`
            b'!' if before == Before::Value && next != b'=' && at > 0 && line[at - 1] != b' ' => {
                (1, Token::Operator, Before::Value)
            }
            b'/' => match self.regex_len(rest) {
                Some(len) => (len, Token::String, Before::Value),
                None => (1, Token::Operator, Before::Operator),
            },
            b'#' => return Ok(self.hash(line, at, out)),
            b'@' if starts_word(next) && (self.lang != Python || before == Before::Start) => {
                return Ok(self.decorator(line, at, out));
            }
            // A parameter of a macro or a query.
            b'$' | b'@' if is_word(next) && matches!(self.lang, Rust | Sql) => {
                (1 + word_len(&rest[1..]), Token::Variable, Before::Value)
            }
            b'=' | b'+' | b'-' | b'*' | b'%' | b'<' | b'>' | b'!' | b'&' | b'|' | b'^' | b'~'
            | b'?' | b'@' => (1, Token::Operator, Before::Operator),
            _ => {
                self.before = Before::Operator;
                return Ok(at + 1);
            }
        };
        self.put(out, at..at + len, token);
        self.before = then;
        Ok(at + len)
    }

    fn number(&self, text: &[u8]) -> usize {
        let mut len = number_len(text);
        // C++'s `1'000`.
        while matches!(self.lang, C | Cpp)
            && let [b'\'', digit, ..] = &text[len..]
            && digit.is_ascii_hexdigit()
        {
            len += 1 + number_len(&text[len + 1..]);
        }
        len.max(1)
    }

    fn closing(&mut self, line: &[u8], at: usize, out: &mut Spans) -> Result<usize, usize> {
        let byte = line[at];
        if !self.brackets.close(byte == b'}') {
            match self.open.last().copied() {
                Some(Frame::Hole { close, count, .. }) if close == byte => {
                    let run = count_of(&line[at..], byte);
                    let len = run.min(count as usize);
                    out.add(at..at + len, Token::Punctuation);
                    self.close_frame();
                    return Ok(at + len);
                }
                Some(Frame::Attribute { .. }) if byte == b']' => {
                    self.close_frame();
                    // C++ closes with two.
                    let len = if self.lang == Cpp && line[at..].starts_with(b"]]") {
                        2
                    } else {
                        1
                    };
                    out.add(at..at + len, Token::Attribute);
                    return Ok(at + len);
                }
                None if self.until == Some(byte) => return Err(at),
                _ => {}
            }
        }
        self.put(out, at..at + 1, Token::Punctuation);
        self.before = match byte {
            b'}' => Before::Start,
            b']' => self.array(line, at),
            _ => Before::Value,
        };
        Ok(at + 1)
    }

    /// What `[]` or `[,]` leaves before the next word: in C#, a type if there is one before it.
    fn array(&self, line: &[u8], at: usize) -> Before {
        let start = line[..at].iter().rposition(|&b| b == b'[').unwrap_or(0);
        let typed = start > 0 && is_generic(line[start - 1]);
        if self.lang == CSharp && typed {
            Before::Type
        } else {
            Before::Value
        }
    }

    /// Whether a `:` starts the format of the hole it is in.
    fn formats(&self, next: u8) -> bool {
        let hole = matches!(self.open.last(), Some(Frame::Hole { format: true, .. }));
        hole && self.brackets == Brackets::NONE && next != b':'
    }

    /// `/regex/` with its flags, all on one line. A division if there is a value before it.
    fn regex_len(&self, text: &[u8]) -> Option<usize> {
        let next = *text.get(1)?;
        let possible = match self.before {
            Before::Value | Before::Type | Before::Dot => false,
            // After a `}`, a space says that it was a value's.
            Before::Start => next != b' ',
            _ => true,
        };
        if !possible || !self.lang.is_script() {
            return None;
        }
        let mut at = 1;
        let mut in_class = false;
        while let Some(&byte) = text.get(at) {
            match byte {
                b'\\' => at += 1,
                b'[' => in_class = true,
                b']' => in_class = false,
                b'/' if !in_class => {
                    return Some(at + 1 + count(&text[at + 1..], |b| b.is_ascii_lowercase()));
                }
                _ => {}
            }
            at += 1;
        }
        None
    }

    // Attributes and the like.

    fn open_attribute(&mut self) {
        let outer = Outer {
            brackets: self.brackets,
            before: Before::Start,
        };
        self.open.push(Frame::Attribute { outer });
        self.brackets = Brackets::NONE;
        self.before = Before::Start;
    }

    /// How long the opening of C#'s `[Attribute]` or C++'s `[[attribute]]` at `at` is.
    fn attribute_len(&self, line: &[u8], at: usize) -> Option<usize> {
        let rest = &line[at..];
        if matches!(self.lang, C | Cpp) {
            let found = rest.starts_with(b"[[") && self.before != Before::Value;
            return (found && find(near(rest), b"]]").is_some()).then_some(2);
        }
        if self.lang != CSharp || !starts_word(*rest.get(1)?) || self.in_attribute() {
            return None;
        }
        let mut depth = 0;
        let end = rest.iter().position(|&b| {
            depth += match b {
                b'[' => 1,
                b']' => -1,
                _ => 0,
            };
            depth == 0
        });
        let after = end.map_or(&[][..], |end| &rest[end + 1..]);
        let after = &after[blanks(after)..];
        let after = after.first().copied();
        let found = match self.before {
            // Not the index in `{ [key] = value }`.
            Before::Start => after.is_none_or(|b| !b"=.,;)}".contains(&b)),
            // On a parameter or an enum's member. Otherwise it is a list.
            Before::Operator => match after {
                None => end.is_some() && blanks(line) == at,
                Some(b) => starts_word(b) || b == b'[',
            },
            _ => false,
        };
        found.then_some(1)
    }

    /// `#`, where it doesn't start a comment or a string.
    fn hash(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        if self.lang == Rust {
            let len = match rest {
                [b'#', b'[', ..] => 2,
                [b'#', b'!', b'[', ..] => 3,
                _ => {
                    out.add(at..at + 1, Token::Operator);
                    return at + 1;
                }
            };
            self.open_attribute();
            out.add(at..at + len, Token::Attribute);
            return at + len;
        }
        if self.lang.has_preprocessor() && blanks(line) == at {
            return self.directive(line, at, out);
        }
        let len = word_len(&rest[1..]);
        if self.lang.is_script() && len > 0 {
            // A private member.
            let call = rest.get(1 + len) == Some(&b'(');
            let token = if call {
                Token::Function
            } else {
                Token::Property
            };
            out.add(at..at + 1 + len, token);
            self.before = Before::Value;
        } else if self.lang == Swift {
            out.add(at..at + 1 + len, Token::Keyword);
            self.before = Before::Keyword;
        } else {
            out.add(at..at + 1, Token::Operator);
            self.before = Before::Operator;
            return at + 1;
        }
        at + 1 + len
    }

    /// A line of the preprocessor. What follows the directive is mostly code.
    fn directive(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let name = at + 1 + blanks(&line[at + 1..]);
        let end = name + word_len(&line[name..]);
        out.add(at..end, Token::Keyword);
        self.before = Before::Operator;
        let rest = &line[end..];
        let argument = end + blanks(rest);
        match &line[name..end] {
            b"include" | b"include_next" | b"import" if line[argument..].starts_with(b"<") => {
                let len = find(rest, b">").map_or(rest.len(), |end| end + 1);
                out.add(argument..end + len, Token::String);
                end + len
            }
            b"define" => {
                let len = word_len(&line[argument..]);
                let call = line.get(argument + len) == Some(&b'(');
                let token = if call {
                    Token::Function
                } else {
                    Token::Constant
                };
                out.add(argument..argument + len, token);
                argument + len
            }
            // Prose, with apostrophes. It ends with the line.
            b"error" | b"warning" => {
                self.open.push(Frame::Text(Text::new(b'\n')));
                argument
            }
            b"region" | b"endregion" => line.len(),
            b"if" if never(&line[argument..]) => {
                let len = word_len(&line[argument..]);
                out.add(argument..argument + len, Token::Constant);
                out.add(argument + len..line.len(), Token::Comment);
                self.before = Before::Start;
                self.open.push(Frame::Disabled { depth: 0 });
                line.len()
            }
            _ => end,
        }
    }

    fn disabled(&mut self, line: &[u8], depth: u8, out: &mut Spans) -> usize {
        let start = blanks(line);
        let directive = line[start..].strip_prefix(b"#").unwrap_or_default();
        let directive = directive.trim_ascii_start();
        let mut set = |depth| {
            *self.open.last_mut().expect("it is open") = Frame::Disabled { depth };
        };
        if directive.starts_with(b"if") {
            set(depth.saturating_add(1));
        } else if directive.starts_with(b"endif") && depth > 0 {
            set(depth - 1);
        } else if depth == 0 && (directive.starts_with(b"e") && !directive.starts_with(b"er")) {
            // `#endif`, `#else` or `#elif`.
            self.open.pop();
            return start.min(line.len());
        }
        out.add(start..line.len(), Token::Comment);
        line.len()
    }

    /// `@Name` or `@name.of.it`.
    fn decorator(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let path = |b| is_word(b) || b == b'.';
        let end = at + 1 + count(&line[at + 1..], path);
        let (token, then) = match (self.lang, &line[at + 1..end]) {
            (Java | Groovy, b"interface") => (Token::Keyword, Before::Class),
            // `@class` is a name in C#.
            (CSharp, _) => {
                self.before = Before::Value;
                return end;
            }
            _ => (Token::Attribute, Before::Start),
        };
        out.add(at..end, token);
        self.before = then;
        end
    }

    // Words.

    fn word(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let lang = self.lang;
        let end = at + count(&line[at..], |b| lang.is_name(b));
        let word = &line[at..end];
        let rest = &line[end..];
        let before = self.before;
        if word.len() <= 3
            && matches!(rest.first(), Some(b'"' | b'\'' | b'#'))
            && let Some(at) = self.string(line, at, word.len(), out)
        {
            return at;
        }
        // Rust's `r#type`.
        if lang == Rust && word == b"r" && rest.starts_with(b"#") {
            self.before = Before::Value;
            return end + 1 + word_len(&rest[1..]);
        }
        if before == Before::Import && rest.first() == Some(&b'.') {
            let len = count(rest, |b| is_word(b) || b == b'.');
            let last = line[..end + len].iter().rposition(|&b| b == b'.');
            let last = last.map_or(end, |dot| dot + 1);
            if line[last..].first().is_some_and(u8::is_ascii_uppercase) && lang != CSharp {
                out.add(last..end + len, Token::Type);
            }
            self.before = Before::Value;
            return end + len;
        }
        // An object's key can be any word.
        let word_key = lang.is_script() && word != b"default" && self.is_key(line, at, rest);
        let known = if before == Before::Dot || word_key {
            None
        } else {
            look_up(lang, word)
        };
        let (token, then) = match known {
            Some(Word::Keyword(then)) => (Token::Keyword, then),
            Some(Word::Soft(then)) if self.is_soft_keyword(word, rest, line) => {
                (Token::Keyword, then)
            }
            Some(Word::Type) => (Token::Type, Before::Type),
            Some(Word::SoftType) if self.is_soft_type(rest) => (Token::Type, Before::Type),
            Some(Word::Constant) => (Token::Constant, Before::Value),
            _ => return self.name(line, at..end, out),
        };
        self.put(out, at..end, token);
        self.before = then;
        end
    }

    fn name(&mut self, line: &[u8], range: Range<usize>, out: &mut Spans) -> usize {
        let lang = self.lang;
        let before = self.before;
        let mut end = range.end;
        let word = &line[range.clone()];
        let rest = &line[end..];
        let next = rest.get(blanks(rest)).copied().unwrap_or(0);
        let close = rest.first().copied().unwrap_or(0);
        let capital = word[0].is_ascii_uppercase();
        let shouts = capital && word.len() > 1 && !word.iter().any(u8::is_ascii_lowercase);
        let member = before == Before::Dot;
        let token = if lang == Rust && member && word == b"await" {
            Some(Token::Keyword)
        } else if lang == Rust && close == b'!' && !rest.starts_with(b"!=") && !member {
            end += 1;
            Some(Token::Function)
        } else if before == Before::Fn {
            // The type an extension is for.
            let receiver = close == b'.';
            Some(if receiver {
                Token::Type
            } else {
                Token::Function
            })
        } else if before == Before::Class {
            (capital || close != b'.').then_some(Token::Type)
        } else if self.is_call(rest, next) {
            let constructs = capital && !shouts && !matches!(lang, C | Cpp | CSharp | Go | Sql);
            Some(if constructs {
                Token::Type
            } else {
                Token::Function
            })
        } else if self.is_key(line, range.start, rest) {
            Some(Token::Property)
        } else if member {
            let nested = capital && !matches!(lang, CSharp | Go | C | Cpp | Sql | Glsl);
            Some(match () {
                () if shouts => Token::Constant,
                () if nested => Token::Type,
                () => Token::Property,
            })
        } else if lang == Sql || lang == CSharp && before == Before::Import {
            None
        } else if shouts {
            Some(Token::Constant)
        } else if capital && !word.contains(&b'_') {
            let is_type = lang != CSharp || self.is_type_name(line, &range, close, next);
            Some(if is_type {
                Token::Type
            } else {
                Token::Property
            })
        } else if matches!(lang, C | Cpp | Glsl) && word.ends_with(b"_t") {
            Some(Token::Type)
        } else if lang.is_script() && before == Before::Let && holds_function(rest) {
            Some(Token::Function)
        } else {
            None
        };
        match token {
            Some(token) => self.put(out, range.start..end, token),
            None if self.in_attribute() => out.add(range, Token::Attribute),
            None => {}
        }
        self.before = match token {
            Some(Token::Type) => Before::Type,
            _ if word == b"macro_rules" => Before::Fn,
            _ => Before::Value,
        };
        end
    }

    /// Whether the word at `at`, with `rest` after it, is the key or member that a `:` follows.
    fn is_key(&self, line: &[u8], at: usize, rest: &[u8]) -> bool {
        let colon = match rest {
            [b':', b':', ..] => false,
            [b':', ..] => true,
            [b'?', b':', ..] => self.lang.is_script(),
            _ => false,
        };
        // Not the middle of `a?b:c`, nor a closure's parameter.
        let inside = at > 0 && b"?|".contains(&line[at - 1]);
        let named = matches!(self.before, Before::Let | Before::Colon);
        colon && self.lang.has_keys() && self.brackets.in_brace() && !named && !inside
    }

    /// Whether a name with a capital is a type's in C#, where a member's has one too.
    fn is_type_name(&self, line: &[u8], range: &Range<usize>, close: u8, next: u8) -> bool {
        let word = &line[range.clone()];
        // A member's name comes after its type.
        if self.before == Before::Type {
            return false;
        }
        let opened = range.start > 0 && line[range.start - 1] == b'<';
        let interface = matches!(word, [b'I', b'A'..=b'Z', b'a'..=b'z', ..]);
        let cast = close == b')' && {
            let after = &line[range.end + 1..];
            let starts = after.first().is_some_and(|&b| starts_word(b) || b == b'(');
            starts && line[..range.start].ends_with(b"(")
        };
        let named = close == b' ' && starts_word(next) && !self.joins(&line[range.end..]);
        matches!(self.before, Before::Colon)
            || opened
            || interface
            || cast
            || named
            || matches!(close, b'.' | b'<' | b'>' | b'?')
            || line[range.end..].starts_with(b"[]")
    }

    /// Whether the word after a blank is an operator rather than a name.
    fn joins(&self, rest: &[u8]) -> bool {
        let rest = &rest[blanks(rest)..];
        let word = &rest[..word_len(rest)];
        const JOIN: &[&[u8]] = &[
            b"and",
            b"as",
            b"else",
            b"if",
            b"in",
            b"instanceof",
            b"is",
            b"not",
            b"of",
            b"or",
            b"switch",
            b"when",
            b"with",
        ];
        JOIN.contains(&word)
    }

    fn is_call(&self, rest: &[u8], next: u8) -> bool {
        match rest.first() {
            Some(b'(') => true,
            // GNU's style.
            Some(b' ') if next == b'(' => matches!(self.lang, C | Cpp),
            // A lambda as the only argument.
            Some(b' ') if next == b'{' => {
                matches!(self.lang, Kotlin | Groovy)
                    && matches!(self.before, Before::Start | Before::Dot | Before::Operator)
            }
            Some(b'<') if !matches!(self.lang, C | Go | Python | Sql | Glsl | Rust) => {
                calls_with_types(rest)
            }
            Some(b':') if self.lang == Rust => {
                rest.starts_with(b"::<") && find(rest, b">(").is_some()
            }
            Some(b'?') => self.lang.is_script() && rest.starts_with(b"?.("),
            Some(b'`') => self.lang.is_script(),
            _ => false,
        }
    }

    fn is_soft_keyword(&self, word: &[u8], rest: &[u8], line: &[u8]) -> bool {
        let gap = blanks(rest);
        let after = &rest[gap..];
        const JOINS: &[&[u8]] = &[
            b"and",
            b"as",
            b"by",
            b"from",
            b"is",
            b"keyof",
            b"not",
            b"of",
            b"on",
            b"or",
            b"readonly",
            b"satisfies",
            b"when",
            b"where",
            b"with",
            b"equals",
            b"in",
        ];
        let joins = JOINS.contains(&word);
        if self.lang == Python && word != b"type" {
            let block = line.contains(&b':');
            return self.before == Before::Start
                && block
                && gap > 0
                && after.first().is_some_and(|b| !b"=.,)".contains(b));
        }
        let accessor = matches!(word, b"get" | b"set" | b"init" | b"add" | b"remove");
        match after.first() {
            None => self.before == Before::Start || joins,
            Some(&b) if starts_word(b) => gap > 0 && (joins || !self.joins(rest)),
            Some(b'"' | b'\'' | b'`' | b'*') => true,
            Some(b'{' | b'[' | b'$' | b'@' | b'#') => gap > 0,
            Some(b'(') => match word {
                b"async" => find(after, b"=>").is_some() || after.last() == Some(&b'('),
                b"catch" | b"constructor" | b"nameof" => true,
                _ if accessor => self.lang == Kotlin && self.before == Before::Start,
                _ => gap > 0 && joins,
            },
            Some(b';' | b'=') if self.lang == CSharp && accessor => {
                after[0] == b';' || after.starts_with(b"=>")
            }
            Some(b'-' | b'<' | b'>') => gap > 0 && joins,
            Some(_) => false,
        }
    }

    fn is_soft_type(&self, rest: &[u8]) -> bool {
        let next = rest.get(blanks(rest)).copied();
        match self.before {
            Before::Colon => !matches!(next, Some(b'(' | b'.' | b':')),
            Before::Operator => next.is_none_or(|b| b",;)>|&[={]".contains(&b)),
            _ => false,
        }
    }

    // Comments and strings.

    fn comment(&mut self, line: &[u8], start: usize, mut depth: u8, out: &mut Spans) -> usize {
        let mut at = start;
        while at < line.len() {
            match &line[at..] {
                [b'*', b'/', ..] => {
                    at += 2;
                    depth -= 1;
                    if depth == 0 {
                        self.open.pop();
                        out.add(start..at, Token::Comment);
                        return at;
                    }
                }
                [b'/', b'*', ..] if self.lang.nests_comments() => {
                    at += 2;
                    depth = depth.saturating_add(1);
                }
                _ => at += 1,
            }
        }
        out.add(start..at, Token::Comment);
        *self.open.last_mut().expect("the comment is open") = Frame::Comment { depth };
        at
    }

    /// Opens the string at `at`, after `prefix` letters. `None` if there is none.
    fn string(&mut self, line: &[u8], at: usize, prefix: usize, out: &mut Spans) -> Option<usize> {
        let rest = &line[at..];
        let (len, frame) = self.opening(rest, prefix)?;
        out.add(at..at + len, Token::String);
        self.before = Before::Value;
        if let Some(frame) = frame {
            self.open.push(frame);
        }
        Some(at + len)
    }

    /// How long the opening of the string `text` starts with is, and what is open after it.
    fn opening(&self, text: &[u8], prefix: usize) -> Option<(usize, Option<Frame>)> {
        let (letters, quoted) = near(text).split_at(prefix);
        let byte = *quoted.first()?;
        let run = count(quoted, |b| b == byte);
        let quote = matches!(byte, b'"' | b'\'');
        let plain = Text::new(byte);
        let long = Text::long(byte);
        let has = |letter: u8| letters.iter().any(|b| b.eq_ignore_ascii_case(&letter));
        let open = |len: usize, text: Text| Some((prefix + len, Some(Frame::Text(text))));
        match self.lang {
            Rust => {
                let hashes = count(quoted, |b| b == b'#');
                match letters {
                    b"" | b"b" | b"c" if byte == b'"' => {
                        let holes = if prefix == 0 {
                            Holes::Fields
                        } else {
                            Holes::None
                        };
                        let lines = true;
                        open(
                            1,
                            Text {
                                lines,
                                holes,
                                ..plain
                            },
                        )
                    }
                    b"r" | b"br" | b"cr" if quoted.get(hashes) == Some(&b'"') => {
                        let raw = Text {
                            hashes: hashes.min(255) as u8,
                            escape: Escape::None,
                            lines: true,
                            ..Text::new(b'"')
                        };
                        open(hashes + 1, raw)
                    }
                    // A character, or the start of a lifetime's name.
                    b"" | b"b" if byte == b'\'' => {
                        let inside = &quoted[1..];
                        let len = match inside.first()? {
                            b'\\' => escape_len(inside),
                            _ => char_len(inside),
                        };
                        let closed = inside.get(len) == Some(&b'\'');
                        closed.then_some((prefix + len + 2, None))
                    }
                    _ => None,
                }
            }
            JavaScript | TypeScript | Tsx if prefix == 0 => match byte {
                b'"' | b'\'' => open(1, plain),
                b'`' => {
                    let holes = Holes::DollarBrace;
                    let lines = true;
                    open(
                        1,
                        Text {
                            lines,
                            holes,
                            ..plain
                        },
                    )
                }
                _ => None,
            },
            C | Cpp | Glsl if quote => {
                if self.lang == Cpp && has(b'R') && byte == b'"' {
                    let len = quoted[1..].iter().position(|&b| b == b'(')?;
                    let mark = &quoted[1..1 + len];
                    let hash = mark_hash(mark);
                    let len = len.min(255) as u8;
                    let end = prefix + mark.len() + 2;
                    return Some((end, Some(Frame::Delimited { len, hash })));
                }
                let known = matches!(letters, b"" | b"L" | b"u" | b"U" | b"u8");
                let holes = if byte == b'"' {
                    Holes::Percent
                } else {
                    Holes::None
                };
                known.then(|| open(1, Text { holes, ..plain }))?
            }
            CSharp if prefix == 0 => {
                let signs = count(quoted, |b| b == b'$' || b == b'@');
                let holes = quoted[..signs].iter().filter(|&&b| b == b'$').count();
                let verbatim = quoted[..signs].contains(&b'@');
                let quote = *quoted.get(signs)?;
                if quote == b'\'' && signs == 0 {
                    return open(1, plain);
                }
                if quote != b'"' {
                    return None;
                }
                let run = count(&quoted[signs..], |b| b == b'"');
                let holes = match holes {
                    0 => Holes::None,
                    holes => Holes::Braces(holes.min(255) as u8),
                };
                let text = Text {
                    holes,
                    ..Text::new(b'"')
                };
                if verbatim {
                    let escape = Escape::Doubled;
                    let lines = true;
                    open(
                        signs + 1,
                        Text {
                            escape,
                            lines,
                            ..text
                        },
                    )
                } else if run >= 3 {
                    let text = Text {
                        quotes: run.min(255) as u8,
                        escape: Escape::None,
                        lines: true,
                        ..text
                    };
                    open(signs + run, text)
                } else {
                    open(signs + 1, text)
                }
            }
            Java | Proto if prefix == 0 && quote => {
                if byte == b'"' && run >= 3 {
                    open(3, long)
                } else {
                    open(1, plain)
                }
            }
            Kotlin if prefix == 0 && quote => {
                let holes = if byte == b'"' {
                    Holes::Dollar
                } else {
                    Holes::None
                };
                if byte == b'"' && run >= 3 {
                    let escape = Escape::None;
                    open(
                        3,
                        Text {
                            escape,
                            holes,
                            ..long
                        },
                    )
                } else {
                    open(1, Text { holes, ..plain })
                }
            }
            Groovy if prefix == 0 && quote => {
                let holes = if byte == b'"' {
                    Holes::Dollar
                } else {
                    Holes::None
                };
                let text = if run >= 3 { long } else { plain };
                open(text.quotes as usize, Text { holes, ..text })
            }
            Dart if quote && matches!(letters, b"" | b"r") => {
                let text = if run >= 3 { long } else { plain };
                let text = if letters == b"r" {
                    let escape = Escape::None;
                    Text { escape, ..text }
                } else {
                    let holes = Holes::Dollar;
                    Text { holes, ..text }
                };
                open(text.quotes as usize, text)
            }
            Swift if prefix == 0 => {
                let hashes = count(quoted, |b| b == b'#');
                let run = count(&quoted[hashes..], |b| b == b'"');
                let text = match run {
                    0 => return None,
                    1 | 2 => Text::new(b'"'),
                    _ => Text::long(b'"'),
                };
                let holes = Holes::Paren;
                let len = hashes + text.quotes as usize;
                let hashes = hashes.min(255) as u8;
                open(
                    len,
                    Text {
                        hashes,
                        holes,
                        ..text
                    },
                )
            }
            Go if prefix == 0 => match byte {
                b'"' => {
                    let holes = Holes::Percent;
                    open(1, Text { holes, ..plain })
                }
                b'\'' => open(1, plain),
                b'`' => {
                    let escape = Escape::None;
                    let lines = true;
                    open(
                        1,
                        Text {
                            escape,
                            lines,
                            ..plain
                        },
                    )
                }
                _ => None,
            },
            Python if quote && letters.iter().all(|b| b"rRbBuUfFtT".contains(b)) => {
                let text = if run >= 3 { long } else { plain };
                let raw = has(b'r');
                let formatted = has(b'f') || has(b't');
                let text = Text {
                    escape: if raw { Escape::Kept } else { Escape::Backslash },
                    holes: if formatted {
                        Holes::Braces(1)
                    } else {
                        Holes::None
                    },
                    ..text
                };
                open(text.quotes as usize, text)
            }
            Sql if prefix == 0 && (quote || byte == b'`') => {
                let escape = Escape::Doubled;
                // Only text goes on over lines. A name in quotes never does.
                let lines = byte == b'\'';
                open(
                    1,
                    Text {
                        escape,
                        lines,
                        ..plain
                    },
                )
            }
            _ => None,
        }
    }

    /// Reads on in a string to its end, a hole in it or the end of the line.
    fn text(&mut self, line: &[u8], start: usize, text: Text, out: &mut Spans) -> usize {
        let mut at = start;
        // Where the part that is only text began.
        let mut from = start;
        let plain = |byte: u8| byte != text.quote && !b"\\$%{}".contains(&byte);
        while at < line.len() {
            at += count(&line[at..], plain);
            let rest = &line[at..];
            let Some(&byte) = rest.first() else { break };
            let special = if byte == text.quote {
                if text.escape == Escape::Doubled && rest.get(1) == Some(&byte) {
                    Some((2, Token::Constant))
                } else if let Some(len) = text.end(self.lang, rest) {
                    out.add(from..at + len, Token::String);
                    self.open.pop();
                    return at + len;
                } else {
                    None
                }
            } else {
                match (byte, text.holes) {
                    (b'\\', Holes::Paren)
                        if count(&rest[1..], |b| b == b'#') >= text.hashes as usize
                            && rest.get(1 + text.hashes as usize) == Some(&b'(')
                            && !self.full() =>
                    {
                        let len = 2 + text.hashes as usize;
                        out.add(from..at, Token::String);
                        out.add(at..at + len, Token::Punctuation);
                        self.open_hole(b')', 1, false);
                        return at + len;
                    }
                    (b'\\', _) => match text.escape {
                        // With hashes, only `\#n` is one.
                        Escape::Backslash if text.hashes == 0 => {
                            Some((escape_len(rest), Token::Constant))
                        }
                        Escape::Kept => {
                            at += 1 + char_len(&rest[1..]);
                            continue;
                        }
                        _ => None,
                    },
                    (b'$', Holes::Dollar | Holes::DollarBrace)
                        if rest.starts_with(b"${") && !self.full() =>
                    {
                        out.add(from..at, Token::String);
                        out.add(at..at + 2, Token::Punctuation);
                        self.open_hole(b'}', 1, false);
                        return at + 2;
                    }
                    (b'$', Holes::Dollar) if rest.get(1).is_some_and(|&b| starts_word(b)) => {
                        Some((1 + word_len(&rest[1..]), Token::Variable))
                    }
                    (b'{', Holes::Braces(needed)) if !self.full() => {
                        let run = count(rest, |b| b == b'{');
                        let needed = needed as usize;
                        let hole = if needed == 1 {
                            run % 2 == 1
                        } else {
                            run >= needed
                        };
                        if hole {
                            let start = at + run - needed;
                            out.add(from..start, Token::String);
                            out.add(start..at + run, Token::Punctuation);
                            self.open_hole(b'}', needed as u8, true);
                            return at + run;
                        }
                        let token = if needed == 1 {
                            Token::Constant
                        } else {
                            Token::String
                        };
                        Some((run, token))
                    }
                    (b'}', Holes::Braces(1)) if rest.starts_with(b"}}") => {
                        Some((2, Token::Constant))
                    }
                    (b'{', Holes::Fields) => field_len(rest).map(|len| (len, Token::Constant)),
                    (b'%', Holes::Percent) => percent_len(rest).map(|len| (len, Token::Constant)),
                    _ => None,
                }
            };
            match special {
                Some((len, token)) => {
                    out.add(from..at, Token::String);
                    let end = (at + len).min(line.len());
                    out.add(at..end, token);
                    at = end;
                    from = at;
                }
                None => at += 1,
            }
        }
        out.add(from..line.len(), Token::String);
        line.len()
    }

    fn delimited(&mut self, line: &[u8], at: usize, len: u8, hash: u32, out: &mut Spans) -> usize {
        let len = len as usize;
        let ends = |&start: &usize| {
            let mark = line.get(start + 1..start + 1 + len);
            line[start] == b')'
                && line.get(start + 1 + len) == Some(&b'"')
                && mark.is_some_and(|mark| mark_hash(mark) == hash)
        };
        let end = (at..line.len()).find(ends).map(|start| start + len + 2);
        if end.is_some() {
            self.open.pop();
        }
        let end = end.unwrap_or(line.len());
        out.add(at..end, Token::String);
        end
    }

    fn format(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let end = at + count(&line[at..], |b| b != b'{' && b != b'}');
        out.add(at..end, Token::String);
        match line.get(end) {
            Some(b'{') if !self.full() => {
                out.add(end..end + 1, Token::Punctuation);
                self.open_hole(b'}', 1, true);
                end + 1
            }
            Some(b'{') => end + 1,
            Some(_) => {
                self.open.pop();
                end
            }
            None => end,
        }
    }

    // JSX.

    /// Whether the `<` that `text` starts with opens a tag.
    fn starts_tag(&self, text: &[u8]) -> bool {
        let next = text.get(1).copied().unwrap_or(b' ');
        let value_expected = !matches!(
            self.before,
            Before::Value | Before::Type | Before::Dot | Before::Fn | Before::Class | Before::Let
        );
        if !self.lang.has_jsx() || !value_expected || self.full() {
            return false;
        }
        if next == b'>' {
            return true;
        }
        if !starts_word(next) {
            return false;
        }
        // A function's `<T,>(`, `<T extends U>(` or, in a type, `<T>(`.
        let name = 1 + count(&text[1..], |b| is_word(b) || b".-:".contains(&b));
        let after = &text[name..];
        let after = &after[blanks(after)..];
        let generic = after.starts_with(b",")
            || after.starts_with(b"extends ")
            || after.starts_with(b"= ")
            || after.starts_with(b">(") && find(after, b"</").is_none();
        !generic
    }

    /// A tag's name, after `<` or `</`.
    fn tag_name(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let len = count(&line[at..], |b| is_word(b) || b".-:$".contains(&b));
        let end = at + len;
        let component = line.get(at).is_some_and(u8::is_ascii_uppercase);
        let token = if component { Token::Type } else { Token::Tag };
        out.add(at..end, token);
        // A component's `<Type>`.
        let rest = &line[end..];
        if rest.starts_with(b"<") {
            let mut depth = 0;
            let close = rest.iter().position(|&b| {
                depth += (b == b'<') as i32 - (b == b'>') as i32;
                depth == 0
            });
            if let Some(close) = close {
                out.add(end + 1..end + close, Token::Type);
                return end + close + 1;
            }
        }
        end
    }

    fn tag(&mut self, line: &[u8], at: usize, closing: bool, out: &mut Spans) -> usize {
        let rest = &line[at..];
        match rest[0] {
            b'>' => {
                out.add(at..at + 1, Token::Punctuation);
                self.open.pop();
                if closing {
                    self.end_element();
                } else {
                    self.open.push(Frame::Children);
                }
                at + 1
            }
            b'/' if rest.get(1) == Some(&b'>') => {
                out.add(at..at + 2, Token::Punctuation);
                self.open.pop();
                self.end_element();
                at + 2
            }
            b'/' if rest.starts_with(b"//") => {
                out.add(at..line.len(), Token::Comment);
                line.len()
            }
            b'/' if rest.starts_with(b"/*") => {
                out.add(at..at + 2, Token::Comment);
                self.open.push(Frame::Comment { depth: 1 });
                at + 2
            }
            b'{' => {
                out.add(at..at + 1, Token::Punctuation);
                self.open_hole(b'}', 1, false);
                at + 1
            }
            quote @ (b'"' | b'\'') => {
                out.add(at..at + 1, Token::String);
                let escape = Escape::None;
                let lines = true;
                let text = Text::new(quote);
                self.open.push(Frame::Text(Text {
                    escape,
                    lines,
                    ..text
                }));
                at + 1
            }
            b'=' => {
                out.add(at..at + 1, Token::Operator);
                at + 1
            }
            byte if starts_word(byte) => {
                let len = count(rest, |b| is_word(b) || b"-:.".contains(&b));
                out.add(at..at + len, Token::Attribute);
                at + len
            }
            _ => at + 1,
        }
    }

    fn children(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        // Nobody writes this between tags. It was no tag, or one that nobody closed.
        if at == 0 && STATEMENTS.iter().any(|start| line.starts_with(start)) {
            while matches!(self.open.last(), Some(Frame::Children)) {
                self.open.pop();
            }
            self.before = Before::Start;
            return at;
        }
        let end = at + count(&line[at..], |b| !b"<{&".contains(&b));
        let rest = &line[end..];
        let next = rest.get(1).copied().unwrap_or(b' ');
        match rest.first() {
            None => end,
            Some(b'{') => {
                out.add(end..end + 1, Token::Punctuation);
                self.open_hole(b'}', 1, false);
                end + 1
            }
            Some(b'<') if next == b'/' => {
                out.add(end..end + 2, Token::Punctuation);
                self.open.pop();
                self.open.push(Frame::Tag { closing: true });
                self.tag_name(line, end + 2, out)
            }
            Some(b'<') if (starts_word(next) || next == b'>') && !self.full() => {
                out.add(end..end + 1, Token::Punctuation);
                self.open.push(Frame::Tag { closing: false });
                self.tag_name(line, end + 1, out)
            }
            Some(b'&') => {
                let len = 1 + count(&rest[1..], |b| is_word(b) || b == b'#');
                if rest.get(len) == Some(&b';') {
                    out.add(end..end + len + 1, Token::Constant);
                    end + len + 1
                } else {
                    end + 1
                }
            }
            Some(_) => end + 1,
        }
    }

    fn end_element(&mut self) {
        if !matches!(self.open.last(), Some(Frame::Children)) {
            self.before = Before::Value;
        }
    }
}

impl Lang {
    /// Whether a name with a `:` right after it, inside braces, is a member's.
    fn has_keys(self) -> bool {
        self.is_script() || matches!(self, Rust | Go | Swift | Proto | Dart)
    }
}

/// How a line starts that ends JSX nobody closed.
const STATEMENTS: &[&[u8]] = &[
    b"class ",
    b"const ",
    b"export ",
    b"function ",
    b"import ",
    b"interface ",
    b"let ",
];

/// Whether an `#if` with this after it leaves out what follows, as `0` does.
fn never(condition: &[u8]) -> bool {
    let len = word_len(condition);
    let rest = condition[len..].trim_ascii();
    let bare = rest.is_empty() || rest.starts_with(b"/*") || rest.starts_with(b"//");
    bare && matches!(&condition[..len], b"0" | b"false")
}

/// Whether a `<` after `byte` can open type arguments.
fn is_generic(byte: u8) -> bool {
    is_word(byte) || matches!(byte, b':' | b'>' | b']' | b'?')
}

/// `<Type, …>(`, which `text` starts with.
fn calls_with_types(text: &[u8]) -> bool {
    let mut depth = 0;
    for (at, &byte) in text.iter().take(120).enumerate() {
        match byte {
            b'<' => depth += 1,
            b'>' => depth -= 1,
            b' ' | b',' | b'.' | b'[' | b']' | b'|' | b'?' | b'\'' | b'"' | b'*' | b':' => {}
            _ if is_word(byte) => {}
            _ => return false,
        }
        if depth == 0 {
            return text.get(at + 1) == Some(&b'(');
        }
    }
    false
}

/// Whether ` = (a) => …` or ` = function` comes after a variable's name.
fn holds_function(rest: &[u8]) -> bool {
    let rest = near(&rest[blanks(rest)..]);
    let Some(value) = rest.strip_prefix(b"=") else {
        return false;
    };
    let value = value.trim_ascii_start();
    let value = value
        .strip_prefix(b"async")
        .unwrap_or(value)
        .trim_ascii_start();
    if value.starts_with(b"function") {
        return true;
    }
    match value.first() {
        // Over several lines, the parameters are all that is there.
        Some(b'(' | b'<') => find(value, b"=>").is_some() || value == b"(",
        Some(&b) if starts_word(b) => value[word_len(value)..]
            .trim_ascii_start()
            .starts_with(b"=>"),
        _ => false,
    }
}

/// `{}`, `{name}`, `{0}` or `{:>8.3}`.
fn field_len(text: &[u8]) -> Option<usize> {
    if text.starts_with(b"{{") {
        return None;
    }
    let name = 1 + count(&text[1..], |b| is_word(b) || b == b'.');
    let end = match text.get(name)? {
        b':' => {
            name + count(&text[name..], |b| {
                is_word(b) || b":?#<>^$+-*. ".contains(&b)
            })
        }
        _ => name,
    };
    (text.get(end) == Some(&b'}')).then_some(end + 1)
}

/// `%d`, `%-8.3f`, `%lu` or `%%`.
fn percent_len(text: &[u8]) -> Option<usize> {
    let mut at = 1 + count(&text[1..], |b| b.is_ascii_digit() || b"-+#.*".contains(&b));
    at += count(&text[at..], |b| b"hlzjtL".contains(&b)).min(2);
    let kind = text.get(at)?;
    (kind.is_ascii_alphabetic() || *kind == b'%').then_some(at + 1)
}

fn count_of(text: &[u8], byte: u8) -> usize {
    count(text, |b| b == byte)
}

/// Stands for the word that ends a string or a here-document.
pub(super) fn mark_hash(mark: &[u8]) -> u32 {
    let mix = |hash: u32, &byte: &u8| (hash ^ byte as u32).wrapping_mul(0x0100_0193);
    mark.iter().fold(0x811c_9dc5, mix)
}
