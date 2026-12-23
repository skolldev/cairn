//! HTML, XML and the component files that are mostly HTML, with the languages in them.

use super::code::{Code, Lang};
use super::css::{Css, Dialect};
use super::language::Kind;
use super::reader::Reader;
use super::spans::{Spans, blanks, count, find, is_word, near, starts_word, word_len};
use crate::model::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flavour {
    Astro,
    /// Angular's templates, and those of Jinja, Handlebars and the like.
    Html,
    /// C#'s pages.
    Razor,
    Svelte,
    Vue,
    Xml,
}

use Flavour::*;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Markup {
    flavour: Flavour,
    place: Place,
    /// The element whose tag was opened last, and what language its text is in.
    element: Element,
    language: Option<Kind>,
    /// The reader of what is in `place`, if it isn't markup.
    inside: Option<Box<Reader>>,
    /// Code in the middle of `place`.
    hole: Option<Hole>,
    /// Nothing but blank lines so far.
    fresh: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Text,
    Comment,
    /// `<![CDATA[`
    Data,
    /// `<!DOCTYPE`
    Declaration,
    Tag,
    Value {
        quote: u8,
        /// Whether it is the `lang` or `type` of a script or style.
        names_language: bool,
    },
    /// The text of a script or style, up to its end tag.
    Raw,
    /// Astro's code between two `---`.
    Fence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Element {
    Script,
    Style,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
struct Hole {
    code: Code,
    /// What ends it, where that isn't a bracket the code itself finds.
    end: Option<&'static [u8]>,
}

impl Markup {
    pub(super) fn new(flavour: Flavour) -> Self {
        Self {
            flavour,
            place: Place::Text,
            element: Element::Other,
            language: None,
            inside: None,
            hole: None,
            fresh: true,
        }
    }

    /// Whether no tag or anything else is open.
    pub(super) fn is_done(&self) -> bool {
        self.place == Place::Text && self.hole.is_none()
    }

    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        let fence = line.trim_ascii_end() == b"---";
        if fence && self.place == Place::Fence {
            out.add(0..3, Token::Punctuation);
            self.place = Place::Text;
            self.inside = None;
            return;
        }
        if fence && self.fresh && self.flavour == Astro {
            out.add(0..3, Token::Punctuation);
            self.place = Place::Fence;
            self.inside = Some(Box::new(Reader::new(Kind::Code(Lang::TypeScript))));
            self.fresh = false;
            return;
        }
        self.fresh &= blanks(line) == line.len();
        let mut at = 0;
        while at < line.len() {
            at = if self.hole.is_some() {
                self.hole(line, at, out)
            } else {
                match self.place {
                    Place::Text => self.text(line, at, out),
                    Place::Comment => self.until(line, at, b"-->", Token::Comment, out),
                    Place::Data => self.until(line, at, b"]]>", Token::String, out),
                    Place::Declaration => self.declaration(line, at, out),
                    Place::Tag => self.tag(line, at, out),
                    Place::Value {
                        quote,
                        names_language,
                    } => self.value(line, at, quote, names_language, out),
                    Place::Raw => self.raw(line, at, out),
                    Place::Fence => self.inner(line, at, line.len(), out),
                }
            };
        }
        if let Some(hole) = &mut self.hole {
            hole.code.end_line(line);
        }
        if let Some(inside) = &mut self.inside {
            inside.end_line(line);
        }
    }

    fn until(
        &mut self,
        line: &[u8],
        at: usize,
        end: &[u8],
        token: Token,
        out: &mut Spans,
    ) -> usize {
        let found = find(&line[at..], end).map(|start| at + start + end.len());
        if found.is_some() {
            self.place = Place::Text;
        }
        let end = found.unwrap_or(line.len());
        out.add(at..end, token);
        end
    }

    /// Has the reader of another language read a part of the line.
    fn inner(&mut self, line: &[u8], at: usize, end: usize, out: &mut Spans) -> usize {
        if let Some(inside) = &mut self.inside {
            out.within(at, |out| inside.read(&line[at..end], out));
        }
        end
    }

    fn hole(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let Some(hole) = &mut self.hole else {
            return at;
        };
        let rest = &line[at..];
        let found = hole.end.map(|end| (find(rest, end), end.len()));
        let (end, len) = match found {
            Some((Some(end), len)) => {
                out.within(at, |out| hole.code.read(&rest[..end], out));
                (end, len)
            }
            Some((None, _)) => {
                out.within(at, |out| hole.code.read(rest, out));
                return line.len();
            }
            None => match out.within(at, |out| hole.code.read(rest, out)) {
                Some(end) => (end, 1),
                None => return line.len(),
            },
        };
        self.hole = None;
        out.add(at + end..at + end + len, Token::Punctuation);
        at + end + len
    }

    fn open_hole(&mut self, lang: Lang, end: End) {
        let (until, end) = match end {
            End::Bracket(byte) => (Some(byte), None),
            End::Mark(mark) => (None, Some(mark)),
        };
        let code = Code::expression(lang, until);
        self.hole = Some(Hole { code, end });
    }

    /// Opens the template's code that `line` has at `at`, if there is any.
    fn template(&mut self, line: &[u8], at: usize, out: &mut Spans) -> Option<usize> {
        let rest = &line[at..];
        let mark = |out: &mut Spans, len: usize| out.add(at..at + len, Token::Punctuation);
        match (self.flavour, rest[0]) {
            (Html | Vue, b'{') if rest.starts_with(b"{{") => {
                // Handlebars' comment.
                if rest.starts_with(b"{{!") {
                    let end = find(rest, b"}}").map_or(rest.len(), |end| end + 2);
                    out.add(at..at + end, Token::Comment);
                    return Some(at + end);
                }
                mark(out, 2);
                self.open_hole(Lang::TypeScript, End::Mark(b"}}"));
                Some(at + 2)
            }
            (Html, b'{') if rest.starts_with(b"{%") => {
                mark(out, 2);
                let name = at + 2 + count(&line[at + 2..], |b| b == b' ' || b == b'-');
                let end = name + word_len(&line[name..]);
                out.add(name..end, Token::Keyword);
                self.open_hole(Lang::Python, End::Mark(b"%}"));
                Some(end)
            }
            (Html, b'{') if rest.starts_with(b"{#") => {
                let end = find(near(rest), b"#}")? + 2;
                out.add(at..at + end, Token::Comment);
                Some(at + end)
            }
            (Svelte, b'{') => {
                mark(out, 1);
                let mut end = at + 1;
                if matches!(rest.get(1), Some(b'#' | b':' | b'/' | b'@')) {
                    end += 1 + word_len(&rest[2..]);
                    // `{:else if x}`
                    end += if line[end..].starts_with(b" if ") {
                        3
                    } else {
                        0
                    };
                    out.add(at + 1..end, Token::Keyword);
                }
                self.open_hole(Lang::TypeScript, End::Bracket(b'}'));
                Some(end)
            }
            (Astro, b'{') => {
                mark(out, 1);
                self.open_hole(Lang::Tsx, End::Bracket(b'}'));
                Some(at + 1)
            }
            (Html, b'@') => self.block(line, at, ANGULAR, Lang::TypeScript, out),
            (Razor, b'@') => {
                match rest.get(1)? {
                    b'*' => {
                        let end = find(rest, b"*@").map_or(rest.len(), |end| end + 2);
                        out.add(at..at + end, Token::Comment);
                        return Some(at + end);
                    }
                    &open @ (b'(' | b'{') => {
                        mark(out, 2);
                        let close = if open == b'(' { b')' } else { b'}' };
                        self.open_hole(Lang::CSharp, End::Bracket(close));
                        return Some(at + 2);
                    }
                    b'@' => return Some(at + 2),
                    _ => {}
                }
                let block = self.block(line, at, RAZOR, Lang::CSharp, out);
                if block.is_some() {
                    return block;
                }
                let name = count(&rest[1..], |b| is_word(b) || b == b'.');
                let name = rest[1..1 + name]
                    .strip_suffix(b".")
                    .map_or(name, <[u8]>::len);
                let starts = at == 0 || !is_word(line[at - 1]);
                if name == 0 || !starts {
                    return None;
                }
                out.add(at..at + 1 + name, Token::Variable);
                Some(at + 1 + name)
            }
            _ => None,
        }
    }

    /// `@if (…) {` and the like.
    fn block(
        &mut self,
        line: &[u8],
        at: usize,
        words: &[&[u8]],
        lang: Lang,
        out: &mut Spans,
    ) -> Option<usize> {
        let name = &line[at + 1..];
        let name = &name[..word_len(name)];
        if !words.contains(&name) || at > 0 && !b" \t}".contains(&line[at - 1]) {
            return None;
        }
        let mut end = at + 1 + name.len();
        if name == b"else" && line[end..].starts_with(b" if") {
            end += 3;
        }
        out.add(at..end, Token::Keyword);
        let next = end + blanks(&line[end..]);
        let (close, open) = match line.get(next) {
            Some(b'(') => (b')', true),
            Some(b'{') => (b'}', matches!(name, b"code" | b"functions")),
            _ => (0, false),
        };
        if open {
            out.add(next..next + 1, Token::Punctuation);
            self.open_hole(lang, End::Bracket(close));
            if close == b'}'
                && let Some(hole) = &mut self.hole
            {
                hole.code.start_statement();
            }
            return Some(next + 1);
        }
        Some(end)
    }

    fn text(&mut self, line: &[u8], start: usize, out: &mut Spans) -> usize {
        let at = start + count(&line[start..], |b| !b"<&{@".contains(&b));
        let rest = &line[at..];
        match rest {
            [] => return at,
            [b'<', ..] if rest.starts_with(b"<!--") => {
                self.place = Place::Comment;
                out.add(at..at + 4, Token::Comment);
                return at + 4;
            }
            [b'<', ..] if rest.starts_with(b"<![CDATA[") => {
                self.place = Place::Data;
                out.add(at..at + 9, Token::String);
                return at + 9;
            }
            [b'<', b'!', next, ..] if next.is_ascii_alphabetic() => {
                self.place = Place::Declaration;
                let end = at + 2 + word_len(&rest[2..]);
                out.add(at..end, Token::Keyword);
                return end;
            }
            [b'<', b'?' | b'/', next, ..] if starts_word(*next) => {
                return self.open_tag(line, at, 2, out);
            }
            [b'<', next, ..] if starts_word(*next) => return self.open_tag(line, at, 1, out),
            // A fragment.
            [b'<', b'>', ..] | [b'<', b'/', b'>', ..] if self.flavour == Astro => {
                let len = count(rest, |b| b != b'>') + 1;
                out.add(at..at + len, Token::Punctuation);
                return at + len;
            }
            [b'&', ..] => {
                let len = 1 + count(&rest[1..], |b| is_word(b) || b == b'#');
                if len > 1 && rest.get(len) == Some(&b';') {
                    out.add(at..at + len + 1, Token::Constant);
                    return at + len + 1;
                }
            }
            [b'{' | b'@', ..] => {
                if let Some(at) = self.template(line, at, out) {
                    return at;
                }
            }
            _ => {}
        }
        at + 1
    }

    /// A tag's name, after a `<` or `</` of `sign` bytes.
    fn open_tag(&mut self, line: &[u8], at: usize, sign: usize, out: &mut Spans) -> usize {
        let start = at + sign;
        let len = count(&line[start..], |b| is_word(b) || b"-:.".contains(&b));
        let end = start + len;
        out.add(at..start, Token::Punctuation);
        out.add(start..end, Token::Tag);
        self.place = Place::Tag;
        self.element = Element::Other;
        if sign == 1 && self.flavour != Xml {
            let name = &line[start..end];
            (self.element, self.language) = if name.eq_ignore_ascii_case(b"script") {
                let language = Kind::Code(Lang::JavaScript);
                (Element::Script, Some(language))
            } else if name.eq_ignore_ascii_case(b"style") {
                (Element::Style, Some(Kind::Css(Dialect::Css)))
            } else {
                (Element::Other, None)
            };
        }
        end
    }

    fn tag(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        match rest[0] {
            b if b.is_ascii_whitespace() => return at + blanks(rest),
            b'>' => {
                out.add(at..at + 1, Token::Punctuation);
                self.place = Place::Text;
                if self.element != Element::Other {
                    self.place = Place::Raw;
                    let reader = |kind| Box::new(Reader::new(kind));
                    self.inside = self.language.map(reader);
                }
                return at + 1;
            }
            b'/' | b'?' if rest.get(1) == Some(&b'>') => {
                out.add(at..at + 2, Token::Punctuation);
                self.place = Place::Text;
                return at + 2;
            }
            b'<' => {
                // Nobody closed the tag before.
                self.place = Place::Text;
                return self.text(line, at, out);
            }
            b'=' => {
                out.add(at..at + 1, Token::Operator);
                return at + 1;
            }
            quote @ (b'"' | b'\'') => {
                out.add(at..at + 1, Token::String);
                let names_language = self.name_of_value(line, at);
                self.place = Place::Value {
                    quote,
                    names_language,
                };
                return at + 1;
            }
            b'{' => {
                if let Some(at) = self.template(line, at, out) {
                    return at;
                }
            }
            _ => {}
        }
        let len = count(rest, |b| {
            !b.is_ascii_whitespace() && !b"=>\"'{<".contains(&b)
        });
        // `<br/>`, but `href=/path/`.
        let len = if rest[..len].ends_with(b"/") && rest.get(len) == Some(&b'>') {
            len - 1
        } else {
            len
        };
        let len = len.max(1);
        let value = at > 0 && line[at - 1] == b'=';
        let token = if value {
            Token::String
        } else {
            Token::Attribute
        };
        out.add(at..at + len, token);
        at + len
    }

    /// Looks at the name before the value whose quote is at `at`. Opens a reader if the value is
    /// code, and says whether it names the element's language.
    fn name_of_value(&mut self, line: &[u8], at: usize) -> bool {
        self.inside = None;
        let before = line[..at].trim_ascii_end();
        let Some(before) = before.strip_suffix(b"=") else {
            return false;
        };
        let before = before.trim_ascii_end();
        let ends = |&b: &u8| b.is_ascii_whitespace() || b"\"'}".contains(&b);
        let start = before.iter().rposition(ends).map_or(0, |at| at + 1);
        let name = &before[start..];
        let is_code = match self.flavour {
            Xml | Razor | Astro | Svelte => false,
            Html => matches!(
                name,
                [b'(' | b'[' | b'*' | b':' | b'@', ..] | [b'x', b'-', ..]
            ),
            Vue => matches!(name, [b':' | b'@' | b'#', ..] | [b'v', b'-', ..]),
        };
        let handler = self.flavour != Xml && matches!(name, [b'o', b'n', b'a'..=b'z', ..]);
        if is_code || handler {
            let code = Code::expression(Lang::TypeScript, None);
            self.inside = Some(Box::new(Reader::Code(code)));
        } else if self.flavour != Xml && name == b"style" {
            self.inside = Some(Box::new(Reader::Css(Css::declarations())));
        }
        self.element != Element::Other && matches!(name, b"lang" | b"type")
    }

    fn value(
        &mut self,
        line: &[u8],
        at: usize,
        quote: u8,
        names_language: bool,
        out: &mut Spans,
    ) -> usize {
        let rest = &line[at..];
        let len = count(rest, |b| b != quote);
        if self.inside.is_some() && len > 0 {
            return self.inner(line, at, at + len, out);
        }
        if len > 0 {
            // The text up to a template's code.
            let mut text = at;
            while text < at + len {
                text += count(&line[text..at + len], |b| b != b'{' && b != b'@');
                if text == at + len {
                    break;
                }
                let mut hole = Spans::default();
                if let Some(end) = self.template(line, text, &mut hole) {
                    out.add(at..text, Token::String);
                    for span in hole.into_vec() {
                        out.add(span.range, span.token);
                    }
                    return end;
                }
                text += 1;
            }
            out.add(at..at + len, Token::String);
            if names_language {
                self.language = embedded(&rest[..len]);
            }
            return at + len;
        }
        out.add(at..at + 1, Token::String);
        self.place = Place::Tag;
        self.inside = None;
        at + 1
    }

    fn raw(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let name: &[u8] = match self.element {
            Element::Style => b"</style",
            _ => b"</script",
        };
        let ends = |start: &usize| {
            let text = line.get(*start..start + name.len());
            text.is_some_and(|text| text.eq_ignore_ascii_case(name))
        };
        let end = (at..line.len()).filter(|&at| line[at] == b'<').find(ends);
        self.inner(line, at, end.unwrap_or(line.len()), out);
        let Some(end) = end else {
            return line.len();
        };
        self.place = Place::Text;
        self.inside = None;
        self.open_tag(line, end, 2, out)
    }

    fn declaration(&mut self, line: &[u8], at: usize, out: &mut Spans) -> usize {
        let rest = &line[at..];
        let (len, token) = match rest[0] {
            b'>' => {
                self.place = Place::Text;
                (1, Token::Keyword)
            }
            quote @ (b'"' | b'\'') => {
                let len = find(&rest[1..], &[quote]).map_or(rest.len(), |end| end + 2);
                (len, Token::String)
            }
            _ => return at + count(rest, |b| !b">\"'".contains(&b)),
        };
        out.add(at..at + len, token);
        at + len
    }
}

enum End {
    Bracket(u8),
    Mark(&'static [u8]),
}

const ANGULAR: &[&[u8]] = &[
    b"case",
    b"default",
    b"defer",
    b"else",
    b"empty",
    b"error",
    b"for",
    b"if",
    b"let",
    b"loading",
    b"placeholder",
    b"switch",
];

const RAZOR: &[&[u8]] = &[
    b"addTagHelper",
    b"attribute",
    b"await",
    b"bind",
    b"code",
    b"else",
    b"for",
    b"foreach",
    b"functions",
    b"if",
    b"implements",
    b"inherits",
    b"inject",
    b"layout",
    b"lock",
    b"model",
    b"namespace",
    b"page",
    b"section",
    b"switch",
    b"try",
    b"typeparam",
    b"using",
    b"while",
];

/// The language a script's or style's `lang` or `type` names.
fn embedded(name: &[u8]) -> Option<Kind> {
    let name = name.to_ascii_lowercase();
    let name = name.rsplit(|&b| b == b'/').next()?;
    Some(match name {
        b"ts" | b"typescript" => Kind::Code(Lang::TypeScript),
        b"tsx" => Kind::Code(Lang::Tsx),
        b"js" | b"jsx" | b"javascript" | b"module" | b"babel" | b"ecmascript" => {
            Kind::Code(Lang::JavaScript)
        }
        b"json" | b"ld+json" | b"importmap" | b"speculationrules" => Kind::Json,
        b"css" | b"postcss" => Kind::Css(Dialect::Css),
        b"scss" => Kind::Css(Dialect::Scss),
        b"less" => Kind::Css(Dialect::Less),
        // Such as a template, which isn't run.
        _ => return None,
    })
}
