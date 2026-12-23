//! Which language a file is in.

use syntect::parsing::SyntaxReference;

use super::code::Lang;
use super::css::Dialect;
use super::fallback::syntaxes;
use super::markup::Flavour;

#[derive(Clone, Copy)]
pub(super) enum Language {
    Known(&'static Known),
    Syntax(&'static SyntaxReference),
}

impl Language {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Known(known) => known.name,
            Self::Syntax(syntax) => &syntax.name,
        }
    }
}

/// The languages Cairn reads itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Code(Lang),
    Css(Dialect),
    Dockerfile,
    Ini,
    Json,
    Markdown,
    Markup(Flavour),
    PowerShell,
    Shell,
    Toml,
    Yaml,
}

pub(super) struct Known {
    name: &'static str,
    pub(super) kind: Kind,
    extensions: &'static str,
    /// Whole names of files.
    files: &'static str,
    /// What `#!` and Markdown's fences call it, besides its extensions.
    names: &'static str,
}

const fn known(
    name: &'static str,
    kind: Kind,
    extensions: &'static str,
    files: &'static str,
    names: &'static str,
) -> Known {
    Known {
        name,
        kind,
        extensions,
        files,
        names,
    }
}

const KNOWN: &[Known] = &[
    known("Rust", Kind::Code(Lang::Rust), "rs", "", "rust"),
    known(
        "TypeScript",
        Kind::Code(Lang::TypeScript),
        "ts mts cts",
        "",
        "typescript deno",
    ),
    known("TypeScriptReact", Kind::Code(Lang::Tsx), "tsx", "", ""),
    known(
        "JavaScript",
        Kind::Code(Lang::JavaScript),
        "js jsx mjs cjs es6",
        "",
        "javascript node bun",
    ),
    known(
        "C#",
        Kind::Code(Lang::CSharp),
        "cs csx cake",
        "",
        "csharp c#",
    ),
    known("C", Kind::Code(Lang::C), "c", "", ""),
    // `.h` can be C's or Objective-C's, which it reads fine.
    known(
        "C++",
        Kind::Code(Lang::Cpp),
        "cpp cc cxx c++ h hh hpp hxx h++ inl ipp tpp txx ixx cppm cu cuh hip cl ino metal",
        "",
        "c++",
    ),
    known("Go", Kind::Code(Lang::Go), "go", "", "golang"),
    known("Java", Kind::Code(Lang::Java), "java", "", ""),
    known("Kotlin", Kind::Code(Lang::Kotlin), "kt kts", "", "kotlin"),
    known(
        "Groovy",
        Kind::Code(Lang::Groovy),
        "groovy gradle gvy",
        "Jenkinsfile",
        "",
    ),
    known("Swift", Kind::Code(Lang::Swift), "swift", "", ""),
    known("Dart", Kind::Code(Lang::Dart), "dart", "", ""),
    known(
        "GLSL",
        Kind::Code(Lang::Glsl),
        "glsl vert frag geom comp tesc tese hlsl hlsli fx usf ush shader cginc",
        "",
        "",
    ),
    known(
        "Protocol Buffer",
        Kind::Code(Lang::Proto),
        "proto",
        "",
        "protobuf",
    ),
    known(
        "Python",
        Kind::Code(Lang::Python),
        "py pyi pyw bazel bzl star gn gni",
        "BUILD WORKSPACE Tiltfile SConstruct SConscript wscript",
        "python python2 python3 starlark",
    ),
    known(
        "SQL",
        Kind::Code(Lang::Sql),
        "sql ddl dml psql pgsql",
        "",
        "mysql postgresql sqlite",
    ),
    known(
        "HTML",
        Kind::Markup(Flavour::Html),
        "html htm xhtml hbs handlebars mustache njk jinja jinja2 j2 twig",
        "",
        "angular",
    ),
    known(
        "Razor",
        Kind::Markup(Flavour::Razor),
        "cshtml razor",
        "",
        "",
    ),
    known("Vue Component", Kind::Markup(Flavour::Vue), "vue", "", ""),
    known("Svelte", Kind::Markup(Flavour::Svelte), "svelte", "", ""),
    known("Astro", Kind::Markup(Flavour::Astro), "astro", "", ""),
    known(
        "XML",
        Kind::Markup(Flavour::Xml),
        "xml xsd xsl xslt svg rss atom axaml xaml config csproj fsproj vbproj vcxproj filters \
         manifest nuspec plist props targets resx slnx storyboard wxs wxi xib wsdl pom iml \
         ruleset runsettings pubxml",
        "",
        "",
    ),
    known("CSS", Kind::Css(Dialect::Css), "css pcss postcss", "", ""),
    known("SCSS", Kind::Css(Dialect::Scss), "scss", "", ""),
    known("Less", Kind::Css(Dialect::Less), "less", "", ""),
    known(
        "JSON",
        Kind::Json,
        "json json5 jsonc jsonl ndjson geojson topojson har webmanifest code-workspace babelrc \
         eslintrc swcrc prettierrc ipynb avsc sublime-settings asmdef",
        "composer.lock flake.lock deno.lock bun.lock",
        "",
    ),
    known(
        "YAML",
        Kind::Yaml,
        "yaml yml clang-format clang-tidy clangd cff sublime-syntax",
        "",
        "",
    ),
    known(
        "TOML",
        Kind::Toml,
        "toml",
        "Cargo.lock poetry.lock uv.lock Pipfile pdm.lock",
        "",
    ),
    known(
        "INI",
        Kind::Ini,
        "ini cfg conf cnf inf properties npmrc editorconfig gitconfig gitmodules service socket \
         timer mount target desktop iss reg env",
        "config.ini",
        "dotenv",
    ),
    known(
        "Shell",
        Kind::Shell,
        "sh bash zsh ksh dash ash bats bashrc zshrc profile bash_profile zprofile zshenv envrc \
         ebuild",
        "APKBUILD PKGBUILD",
        "shell console shell-session",
    ),
    known(
        "Dockerfile",
        Kind::Dockerfile,
        "dockerfile containerfile",
        "Dockerfile Containerfile dockerfile",
        "docker",
    ),
    known(
        "PowerShell",
        Kind::PowerShell,
        "ps1 psm1 psd1",
        "",
        "powershell pwsh",
    ),
    known(
        "Markdown",
        Kind::Markdown,
        "md markdown mdown mkd mdx mdc rmd qmd",
        "",
        "",
    ),
];

fn has(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace()
        .any(|known| known.eq_ignore_ascii_case(word))
}

fn by_extension(extension: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| has(known.extensions, extension))
}

fn by_file(name: &str) -> Option<&'static Known> {
    let is = |known: &&Known| {
        known
            .files
            .split_ascii_whitespace()
            .any(|file| file == name)
    };
    KNOWN.iter().find(is)
}

/// The language a fence in Markdown names.
pub(super) fn fenced(name: &[u8]) -> Option<Kind> {
    let name = std::str::from_utf8(name)
        .ok()
        .filter(|name| !name.is_empty())?;
    let is = |known: &&Known| has(known.extensions, name) || has(known.names, name);
    KNOWN.iter().find(is).map(|known| known.kind)
}

/// `None` for a language nobody knows and for plain text.
pub(super) fn pick(path: &str, content: &[u8]) -> Option<Language> {
    let name = path.rsplit('/').next().unwrap_or_default();
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    let ours = by_file(name)
        .or_else(|| by_extension(extension?))
        // Such as `Dockerfile.dev`, `.env.local` and `.bashrc.old`.
        .or_else(|| by_file(name.split('.').next()?))
        .or_else(|| name.starts_with(".env.").then(|| by_extension("env"))?);
    if let Some(known) = ours {
        return Some(Language::Known(known));
    }
    if let Some((stem, extension)) = name.rsplit_once('.')
        && has("dist example in orig sample template tmpl", extension)
        && !stem.is_empty()
    {
        return pick(stem, content);
    }
    if extension.is_some_and(|extension| has("log text txt", extension)) {
        return None;
    }
    let line = content.split(|&b| b == b'\n').next().unwrap_or_default();
    let line = String::from_utf8_lossy(&line[..line.len().min(200)]);
    // A script can be called `tsx` or `sh`.
    by_command(&line)
        .or_else(|| by_syntax(name, extension))
        .or_else(|| by_first_line(&line))
}

/// Looks in the syntaxes, which takes the first call a while.
fn by_syntax(name: &str, extension: Option<&str>) -> Option<Language> {
    let set = syntaxes();
    let alias = |name: &str| {
        let (_, syntax) = ALIASES.iter().find(|(names, _)| has(names, name))?;
        set.find_syntax_by_name(syntax)
    };
    alias(name)
        .or_else(|| {
            // It has names in the same list, such as `Rakefile`.
            let is_name = by_extension(name).is_none();
            is_name.then(|| set.find_syntax_by_extension(name))?
        })
        .or_else(|| alias(extension?))
        .or_else(|| set.find_syntax_by_extension(extension?))
        .filter(|syntax| syntax.name != "Plain Text")
        .map(Language::Syntax)
}

/// What the syntaxes don't list, or list for something rarer.
const ALIASES: &[(&str, &str)] = &[("fs", "F#"), ("justfile Makefile", "Makefile")];

/// By the program a `#!` names.
fn by_command(line: &str) -> Option<Language> {
    // `/usr/bin/env -S python3 -u` and `/bin/sh -e` alike.
    let words = line.strip_prefix("#!")?.split_ascii_whitespace();
    let mut names = words.map(|word| word.rsplit('/').next().unwrap_or_default());
    let name = names.find(|name| *name != "env" && !name.starts_with('-'))?;
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let is = |known: &&Known| has(known.names, name) || has(known.extensions, name);
    KNOWN.iter().find(is).map(Language::Known)
}

fn by_first_line(line: &str) -> Option<Language> {
    let known = |extension| by_extension(extension).map(Language::Known);
    if line.starts_with("<?xml") {
        return known("xml");
    }
    if line
        .get(..14)
        .is_some_and(|start| start.eq_ignore_ascii_case("<!doctype html"))
    {
        return known("html");
    }
    // Asking the syntaxes takes a regex for each, so only where a first line can say something.
    if !["#!", "<?", "%", "-*-", "# -*-"]
        .iter()
        .any(|start| line.starts_with(start))
    {
        return None;
    }
    let syntax = syntaxes().find_syntax_by_first_line(line)?;
    (syntax.name != "Plain Text").then_some(Language::Syntax(syntax))
}
