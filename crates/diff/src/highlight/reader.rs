//! Cairn's own readers of the languages that come up every day: small enough to write by hand,
//! and some hundred times as fast as the regexes of [`fallback`](super::fallback) (ADR 0014).
//!
//! None of them checks a file. Each knows what a line can start inside of, so that comments and
//! strings are right however they nest, and goes by looks and conventions for the rest.

use super::code::Code;
use super::css::Css;
use super::data::{Json, Toml, Yaml, ini};
use super::language::Kind;
use super::markdown::Markdown;
use super::markup::Markup;
use super::powershell;
use super::shell::Shell;
use super::spans::Spans;

/// What a line starts inside of, for each kind of language. It is small, so that it can be kept,
/// and two that are equal colour what follows the same.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Reader {
    Code(Code),
    Css(Css),
    Ini,
    Json(Json),
    Markdown(Markdown),
    Markup(Markup),
    PowerShell(powershell::Inside),
    Shell(Shell),
    Toml(Toml),
    Yaml(Yaml),
}

impl Reader {
    pub(super) fn new(kind: Kind) -> Self {
        match kind {
            Kind::Code(lang) => Self::Code(Code::new(lang)),
            Kind::Css(dialect) => Self::Css(Css::new(dialect)),
            Kind::Dockerfile => Self::Shell(Shell::new(true)),
            Kind::Ini => Self::Ini,
            Kind::Json => Self::Json(Json::default()),
            Kind::Markdown => Self::Markdown(Markdown::default()),
            Kind::Markup(flavour) => Self::Markup(Markup::new(flavour)),
            Kind::PowerShell => Self::PowerShell(powershell::Inside::default()),
            Kind::Shell => Self::Shell(Shell::new(false)),
            Kind::Toml => Self::Toml(Toml::default()),
            Kind::Yaml => Self::Yaml(Yaml::default()),
        }
    }

    /// Reads a line, given without its terminator.
    pub(super) fn line(&mut self, line: &[u8], out: &mut Spans) {
        self.read(line, out);
        self.end_line(line);
    }

    /// Reads a line, or the part of one that is in this language. Those that never are in the
    /// middle of another's line take it as the whole.
    pub(super) fn read(&mut self, line: &[u8], out: &mut Spans) {
        match self {
            Self::Code(code) => {
                code.read(line, out);
            }
            Self::Css(css) => css.read(line, out),
            Self::Ini => ini(line, out),
            Self::Json(json) => json.line(line, out),
            Self::Markdown(markdown) => markdown.line(line, out),
            Self::Markup(markup) => markup.line(line, out),
            Self::PowerShell(inside) => powershell::line(inside, line, out),
            Self::Shell(shell) => shell.line(line, out),
            Self::Toml(toml) => toml.line(line, out),
            Self::Yaml(yaml) => yaml.line(line, out),
        }
    }

    /// Ends the line whose last part `read` was given.
    pub(super) fn end_line(&mut self, line: &[u8]) {
        if let Self::Code(code) = self {
            code.end_line(line);
        }
    }
}
