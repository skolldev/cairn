//! The languages Cairn doesn't read itself, by syntect's regexes and bat's syntaxes.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::OnceLock;

use syntect::parsing::{
    BasicScopeStackOp, ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet,
};

use crate::model::{Span, Token};

pub(super) fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

#[derive(Clone, PartialEq)]
pub(super) struct SyntaxState {
    parser: ParseState,
    scopes: ScopeStack,
    /// What text is inside each of `scopes`.
    tokens: Vec<Option<Token>>,
}

impl SyntaxState {
    pub(super) fn new(syntax: &SyntaxReference) -> Self {
        Self {
            parser: ParseState::new(syntax),
            scopes: ScopeStack::new(),
            tokens: Vec::new(),
        }
    }

    pub(super) fn line(&mut self, line: &[u8]) -> Vec<Span> {
        let mut text = String::with_capacity(line.len() + 1);
        for chunk in line.utf8_chunks() {
            text.push_str(chunk.valid());
            // One byte for one, so that positions in the text are positions in the line.
            text.extend(chunk.invalid().iter().map(|_| '?'));
        }
        // The syntaxes are written for lines that end in `\n`.
        text.push('\n');
        let Ok(ops) = self.parser.parse_line(&text, syntaxes()) else {
            return Vec::new();
        };
        let mut spans: Vec<Span> = Vec::new();
        let mut start = 0;
        let mut add = |range: Range<usize>, token: Option<Token>| {
            let Some(token) = token else { return };
            match spans.last_mut() {
                Some(last) if last.token == token && last.range.end == range.start => {
                    last.range.end = range.end;
                }
                _ => spans.push(Span { range, token }),
            }
        };
        for (at, op) in ops {
            let at = at.min(line.len());
            if at > start {
                add(start..at, self.tokens.last().copied().flatten());
                start = at;
            }
            let tokens = &mut self.tokens;
            let applied = self.scopes.apply_with_hook(&op, |op, scopes| match op {
                BasicScopeStackOp::Push(scope) => {
                    let outer = tokens.last().copied().flatten();
                    tokens.push(match meaning(scope) {
                        Meaning::Is(Token::String) if in_key(scopes) => Some(Token::Property),
                        Meaning::Is(token) => Some(token),
                        Meaning::Plain => None,
                        Meaning::Unknown => outer,
                    });
                }
                BasicScopeStackOp::Pop => {
                    tokens.pop();
                }
            });
            if applied.is_err() {
                break;
            }
        }
        if start < line.len() {
            add(start..line.len(), self.tokens.last().copied().flatten());
        }
        spans
    }
}

/// What a scope says about the text in it.
#[derive(Clone, Copy)]
enum Meaning {
    Is(Token),
    /// Code again, inside a string for example.
    Plain,
    /// Nothing, so what is around it counts.
    Unknown,
}

/// The meaning of a scope name and every name it starts. The longest match counts.
const MEANINGS: &[(&str, Meaning)] = {
    use Meaning::{Is, Plain, Unknown};
    use Token::*;
    &[
        ("comment", Is(Comment)),
        ("constant", Is(Constant)),
        ("constant.numeric", Is(Number)),
        ("entity.name", Is(Type)),
        ("entity.name.constant", Is(Constant)),
        ("entity.name.function", Is(Function)),
        ("entity.name.label", Is(Constant)),
        ("entity.name.section", Is(Heading)),
        ("entity.name.tag", Is(Tag)),
        ("entity.name.tag.toml", Is(Property)),
        ("entity.name.tag.yaml", Is(Property)),
        ("entity.name.variable", Is(Variable)),
        ("entity.other.attribute-name", Is(Attribute)),
        ("entity.other.inherited-class", Is(Type)),
        ("entity.type", Is(Type)),
        ("entity.type.function", Is(Function)),
        ("invalid", Is(Invalid)),
        ("invalid.deprecated", Unknown),
        ("keyword", Is(Keyword)),
        ("keyword.operator", Is(Operator)),
        ("keyword.operator.word", Is(Keyword)),
        ("keyword.other.unit", Is(Number)),
        ("markup.heading", Is(Heading)),
        ("markup.raw", Is(String)),
        ("markup.underline.link", Is(String)),
        ("meta.annotation", Is(Attribute)),
        ("meta.interpolation", Plain),
        ("meta.template.expression", Plain),
        ("punctuation", Is(Punctuation)),
        ("punctuation.definition", Unknown),
        ("punctuation.definition.tag", Is(Punctuation)),
        ("punctuation.separator.decimal", Unknown),
        ("source", Plain),
        ("storage", Is(Keyword)),
        ("storage.type.string", Is(String)),
        ("string", Is(String)),
        ("support.class", Is(Type)),
        ("support.constant", Is(Constant)),
        ("support.function", Is(Function)),
        ("support.macro", Is(Function)),
        ("support.module", Is(Type)),
        ("support.punctuation", Is(Punctuation)),
        ("support.type", Is(Type)),
        ("support.type.property-name", Is(Property)),
        ("text", Plain),
        ("variable", Is(Variable)),
        ("variable.annotation", Is(Attribute)),
        ("variable.function", Is(Function)),
        ("variable.language", Is(Keyword)),
        ("variable.other.member", Is(Property)),
        ("variable.other.property", Is(Property)),
    ]
};

/// Whether the innermost of `scopes` is directly inside a key, as JSON's are.
fn in_key(scopes: &[Scope]) -> bool {
    static KEY: OnceLock<Scope> = OnceLock::new();
    let key = KEY.get_or_init(|| Scope::new("meta.mapping.key").expect("a short scope name"));
    let around = scopes.len().checked_sub(2).map(|at| scopes[at]);
    around.is_some_and(|around| key.is_prefix_of(around))
}

fn meaning(scope: Scope) -> Meaning {
    thread_local! {
        static SEEN: std::cell::RefCell<HashMap<Scope, Meaning>> = Default::default();
    }
    static PREFIXES: OnceLock<Vec<(Scope, Meaning)>> = OnceLock::new();
    SEEN.with_borrow_mut(|seen| {
        *seen.entry(scope).or_insert_with(|| {
            let prefixes = PREFIXES.get_or_init(|| {
                let scope = |name| Scope::new(name).expect("a scope name has few parts");
                MEANINGS.iter().map(|&(name, m)| (scope(name), m)).collect()
            });
            prefixes
                .iter()
                .filter(|(prefix, _)| prefix.is_prefix_of(scope))
                .max_by_key(|(prefix, _)| prefix.len())
                .map_or(Meaning::Unknown, |&(_, meaning)| meaning)
        })
    })
}
