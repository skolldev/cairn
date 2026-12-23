//! Syntax colours: which language a file gets, what its words are, and that every way of reading
//! a part of a file agrees with reading it from the top.

mod common;

use std::cell::Cell;
use std::sync::Arc;

use cairn_core::RepoPath;
use cairn_diff::{
    DiffBody, DiffHighlighter, FileDiff, Highlighter, Highlights, LineKind, Span, TextDiff, Token,
    highlight,
};
use common::{Repo, diff_with, fixture, parsed, read};

const ALL: std::ops::Range<usize> = 0..usize::MAX;

fn path(path: &str) -> RepoPath {
    RepoPath::new(path)
}

fn go_on() -> bool {
    false
}

/// The colour of each piece of `text` looked for, in the one line it is on.
fn tokens(name: &str, content: &str, looked_for: &[&str]) -> Vec<Option<Token>> {
    let lines = highlight(&path(name), content.as_bytes(), ALL, &go_on);
    let token = |text: &&str| {
        let found = content.lines().zip(&lines).find_map(|(line, spans)| {
            let at = line.find(text)?;
            Some(
                spans
                    .iter()
                    .find(|span| span.range.contains(&at))
                    .map(|span| span.token),
            )
        });
        found.unwrap_or_else(|| panic!("{text} isn't in {name}"))
    };
    looked_for.iter().map(token).collect()
}

#[test]
fn a_file_gets_its_language_from_its_name_extension_or_first_line() {
    let cases = [
        ("src/main.rs", "", "Rust"),
        ("a.ts", "", "TypeScript"),
        ("a.TSX", "", "TypeScriptReact"),
        ("a.mjs", "", "JavaScript"),
        ("Cargo.toml", "", "TOML"),
        ("Cargo.lock", "", "TOML"),
        ("a.kt", "", "Kotlin"),
        ("a.swift", "", "Swift"),
        ("docker/Dockerfile", "", "Dockerfile"),
        ("Dockerfile.dev", "", "Dockerfile"),
        ("a.ps1", "", "PowerShell"),
        ("a.vue", "", "Vue Component"),
        ("a.svelte", "", "Svelte"),
        ("a.h", "", "C++"),
        ("a.fs", "", "F#"),
        ("a.csproj", "", "XML"),
        ("a.cs", "", "C#"),
        ("a.component.html", "", "HTML"),
        ("a.scss", "", "SCSS"),
        ("a.yml", "", "YAML"),
        ("a.gradle.kts", "", "Kotlin"),
        (".env.local", "", "INI"),
        (".bashrc", "", "Shell"),
        // Read by syntect.
        ("a.rb", "", "Ruby"),
        ("a.php", "", "PHP"),
        ("Makefile", "", "Makefile"),
        ("bin/run", "#!/usr/bin/env ruby\n", "Ruby"),
        ("bin/run", "#!/bin/sh -e\n", "Shell"),
        ("bin/tsx", "#!/bin/sh\n", "Shell"),
        ("page", "<!DOCTYPE html>\n", "HTML"),
        ("tsconfig.jsonc", "", "JSON"),
        (".gitignore", "", "Git Ignore"),
        ("config.toml.example", "", "TOML"),
        ("bin/run", "#!/usr/bin/env python3\n", "Python"),
    ];
    for (name, content, language) in cases {
        let highlighter = Highlighter::new(&path(name), content);
        assert_eq!(highlighter.map(|h| h.language()), Some(language), "{name}");
    }
    for name in [
        "notes.txt",
        "LICENSE",
        "a.unheard-of",
        "bin/go",
        "dir.rs/file",
        "config",
    ] {
        assert!(Highlighter::new(&path(name), "x\n").is_none(), "{name}");
    }
}

#[test]
fn words_have_the_colours_of_what_they_are() {
    use Token::*;
    let rust = "/* a\n b */ pub fn run(x: Foo) { let s = \"one\\n\"; call(1.5) }\n";
    assert_eq!(
        tokens(
            "a.rs",
            rust,
            &["/*", "b */", "fn", "run", "one", "\\n", "call", "1.5", "{"]
        ),
        [
            Comment,
            Comment,
            Keyword,
            Function,
            String,
            Constant,
            Function,
            Number,
            Punctuation
        ]
        .map(Some)
    );
    // Code inside a string is code.
    let ts = "class A extends B { x: string = `size ${a.b} px`; }\n";
    assert_eq!(
        tokens("a.ts", ts, &["class", "A", "string", "size", "b}", "px"]),
        [Keyword, Type, Type, String, Property, String].map(Some)
    );
    assert_eq!(
        tokens(
            "a.toml",
            "[package]\nname = \"x\" # why\n",
            &["name", "\"x\"", "# why"]
        ),
        [Property, String, Comment].map(Some)
    );
    // A key is told apart from a value.
    assert_eq!(
        tokens(
            "a.json",
            "{ \"key\": [\"value\", true] }\n",
            &["key", "value", "true"]
        ),
        [Property, String, Constant].map(Some)
    );
    assert_eq!(
        tokens(
            "a.html",
            "<p class=\"b\">text</p>\n",
            &["p", "class", "\"b\"", "text"]
        ),
        [Some(Tag), Some(Attribute), Some(String), None]
    );
    assert_eq!(
        tokens("a.md", "# Title\nplain\n", &["Title", "plain"]),
        [Some(Heading), None]
    );
}

/// Cairn's own reader, since the syntax set has none.
#[test]
fn powershell_is_coloured() {
    use Token::*;
    let script = concat!(
        "<# Help\n",
        "   text #> param([string]$Name)\n",
        "function Get-Thing { return $null } # note\n",
        "if ($Name -ceq 'it''s' -or $env:HOME) { Copy-Item -Recurse \"to $dir`n\" 42 }\n",
        "$x = @\"\nhere \"quoted\" $y\n\"@; $x.Length; $x.Trim()\n",
    );
    let words = [
        "Help",
        "text",
        "param",
        "string",
        "$Name",
        "function",
        "Get-Thing",
        "$null",
        "# note",
        "-ceq",
        "'it''s'",
        "$env:HOME",
        "Copy-Item",
        "-Recurse",
        "\"to",
        "$dir",
        "`n",
        "42",
        "here",
        "quoted",
        "$y",
        "\"@",
        "Length",
        "Trim",
    ];
    let expected = [
        Comment, Comment, Keyword, Type, Variable, Keyword, Function, Constant, Comment, Operator,
        String, Variable, Function, Attribute, String, Variable, Constant, Number, String, String,
        Variable, String, Property, Function,
    ];
    assert_eq!(tokens("a.ps1", script, &words), expected.map(Some));
}

/// Every range must be one the app can cut a string with.
#[test]
fn spans_are_in_order_and_end_between_characters() {
    let mut contents: Vec<(String, Vec<u8>)> = Vec::new();
    let root = fixture("ripgrep");
    for name in [
        "build.rs",
        "README.md",
        "ci/test-complete",
        "Cargo.toml",
        "pkg/brew/ripgrep-bin.rb",
    ] {
        contents.push((
            name.to_owned(),
            read(&root, &["show", &format!("HEAD:{name}")]),
        ));
    }
    let odd = "x = \"\u{1f980}`\u{e4}`\u{e4}-\u{e4}\" # \u{e4}\u{301}\n`\u{e4}-x \u{e4}$\u{e4}:\u{e4} @\u{1f980}\n<#\u{e4}\n\u{e4}#>\u{e4}\n";
    for extension in ["rs", "ts", "py", "ps1", "md", "yml", "sh", "vue", "css"] {
        contents.push((format!("odd.{extension}"), odd.into()));
        contents.push((
            format!("bytes.{extension}"),
            b"a = \"\xff\xfe\" 1\r\n\xc3\n// \xe4 x".to_vec(),
        ));
    }
    for (name, content) in contents {
        let lines = highlight(&path(&name), &content, ALL, &go_on);
        assert_eq!(
            lines.len(),
            content.split_inclusive(|&b| b == b'\n').count(),
            "{name}"
        );
        for (line, spans) in content.split(|&b| b == b'\n').zip(lines) {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let mut end = 0;
            for span in spans {
                assert!(
                    end <= span.range.start && span.range.start < span.range.end,
                    "{name}"
                );
                end = span.range.end;
                assert!(end <= line.len(), "{name}: {span:?} is past the end");
                if let Ok(line) = std::str::from_utf8(line) {
                    assert!(
                        line.get(span.range.clone()).is_some(),
                        "{name}: {span:?} in {line}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_file_read_in_pieces_has_the_same_colours() {
    let content = read(&fixture("ripgrep"), &["show", "HEAD:build.rs"]);
    let name = path("build.rs");
    let whole = highlight(&name, &content, ALL, &go_on);
    let mut pieces = Vec::new();
    let mut highlighter = Highlighter::new(&name, content.as_slice()).unwrap();
    let asked = Cell::new(0);
    // Stopped after every seventh line, whatever was asked for.
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() % 8 == 0
    };
    while highlighter.line() < whole.len() {
        let before = highlighter.line();
        pieces.extend(highlighter.advance(before + 20, &stop));
        assert_eq!(highlighter.line(), pieces.len());
    }
    assert_eq!(pieces, whole);
    assert!(highlighter.advance(usize::MAX, &go_on).is_empty());
    assert_eq!(highlight(&name, &content, 10..15, &go_on), whole[10..15]);
    // Line endings make no difference.
    let crlf = std::string::String::from_utf8(content)
        .unwrap()
        .replace('\n', "\r\n");
    assert_eq!(highlight(&name, crlf.as_bytes(), ALL, &go_on), whole);
}

#[test]
fn what_would_take_too_long_is_left_plain() {
    let long = format!("let a = \"{}\";\n", "x, ".repeat(1000));
    for name in ["a.rs", "a.scala"] {
        let content = format!("fn a() {{}}\n{long}fn b() {{}}\n");
        let lines = highlight(&path(name), content.as_bytes(), ALL, &go_on);
        assert!(lines[1].is_empty());
        assert_eq!(lines[0], lines[2]);
    }
    let huge = "fn a() {}\n".repeat(220_000);
    assert!(Highlighter::new(&path("a.rs"), huge).is_none());
}

/// The guess for the lines on screen, against reading the file from the top, in a language that is
/// too slow for that.
///
/// Seen red with the start looked for inside a block comment kept.
#[test]
fn a_peek_far_down_a_slow_language_is_nearly_always_right() {
    let function = |n: usize| {
        let comment = if n.is_multiple_of(3) {
            "/** It's\n  * long.\n  */\n"
        } else {
            "// a \"\n"
        };
        format!("{comment}def f{n}(a: Int) = {{\n  val s = \"x {n}\"\n\n  s * a\n}}\n\n")
    };
    let content: std::string::String = (0..200).map(function).collect();
    let name = path("a.scala");
    let whole = highlight(&name, content.as_bytes(), ALL, &go_on);
    assert!(whole.len() > 1500);
    let highlighter = Highlighter::new(&name, content.as_str()).unwrap();
    let mut wrong = 0;
    for start in (0..whole.len() - 100).step_by(150) {
        let peek = highlighter.peek(start..start + 100, &go_on).unwrap();
        assert_eq!(peek.len(), 100);
        wrong += peek
            .iter()
            .zip(&whole[start..])
            .filter(|(a, b)| a != b)
            .count();
    }
    assert_eq!(wrong, 0);

    // Far inside a comment that starts further up.
    let comment =
        "// */ not a start\n\n/*\nsome text\n\nmore text\n".to_owned() + &"text\n\n".repeat(200);
    let content = "def a = 1\n\n".repeat(300) + &comment + "*/\ndef b = 1\n";
    let highlighter = Highlighter::new(&name, content.as_str()).unwrap();
    let peek = highlighter.peek(1000..1003, &go_on).unwrap();
    let comment = |len| {
        vec![Span {
            range: 0..len,
            token: Token::Comment,
        }]
    };
    assert_eq!(peek, [comment(4), vec![], comment(4)]);

    // In a page, what a line is depends on tags far above, so there is no guess to make.
    let page = Highlighter::new(&path("a.php"), "<p>\n".repeat(1000)).unwrap();
    assert!(page.peek(900..910, &go_on).is_none());
    assert_eq!(page.peek(90..110, &go_on).unwrap().len(), 20);
}

/// The languages of every day are read from the top instead, which is as quick.
#[test]
fn a_peek_far_down_a_file_is_right() {
    let root = fixture("ripgrep");
    let content = read(&root, &["show", "HEAD:crates/core/flags/defs.rs"]);
    // Above it is what a guess would be wrong about.
    let content = [b"let a = \"\n\nfn a() {}\n", content.as_slice()].concat();
    let name = path("defs.rs");
    let whole = highlight(&name, &content, ALL, &go_on);
    assert!(whole.len() > 5000);
    let highlighter = Highlighter::new(&name, content).unwrap();
    for start in (0..whole.len() - 100).step_by(700) {
        let peek = highlighter.peek(start..start + 100, &go_on).unwrap();
        assert_eq!(peek, whole[start..start + 100]);
    }
    let page = "<script>\n".to_owned() + &"let a;\n".repeat(900) + "</script>\n<p>\n";
    let page = Highlighter::new(&path("a.html"), page).unwrap();
    let peek = page.peek(900..903, &go_on).unwrap();
    let first = |line: usize| peek[line].iter().map(|span| span.token).take(2).collect();
    let (code, tag): (Vec<_>, Vec<_>) = (first(0), first(2));
    assert_eq!(code, [Token::Keyword, Token::Punctuation]);
    assert_eq!(tag, [Token::Punctuation, Token::Tag]);
}

fn text(file: &FileDiff) -> &TextDiff {
    match &file.body {
        DiffBody::Text(text) => text,
        body => panic!("{body:?}"),
    }
}

/// Seen red with the old side's state not brought up to date where the sides part, both where the
/// diff says so and where only the content does.
#[test]
fn both_sides_of_a_diff_have_the_colours_of_their_whole_file() {
    let repo = Repo::new(&[]);
    let body =
        "fn a() {\n    let s = \"x\"; // y\n}\n\nstruct B; /* of\nmany lines */\n".repeat(30);
    // The new side opens a comment early that closes much later, so the same lines differ.
    // Further down, the sides part and meet again inside a comment.
    let old = format!("// one\n{body}*/\n{body}/* let\nlet a\nlet */\nfn end() {{}}\n");
    let new = format!("/* one\n{body}*/\nlet x = 1;\n{body}/* let\nlet b\nlet */\nfn end() {{}}");
    repo.file("a.rs", old.as_bytes());
    repo.file("new.rs", b"");
    repo.commit();
    repo.file("a.rs", new.as_bytes());
    repo.file("new.rs", b"fn a() {}\n");
    let files = repo.unstaged();
    let file = &files[0];
    let all = |file: &FileDiff, old: &str, new: &str| {
        let highlighter = DiffHighlighter::new(file, old, new).unwrap();
        highlighter.all(text(file), &go_on).unwrap()
    };
    let highlights = all(file, &old, &new);
    let name = path("a.rs");
    assert_eq!(
        highlights.old,
        highlight(&name, old.as_bytes(), ALL, &go_on)
    );
    assert_eq!(
        highlights.new,
        highlight(&name, new.as_bytes(), ALL, &go_on)
    );
    assert_ne!(highlights.old[1], highlights.new[1]);
    // A working tree with other line endings than the index.
    assert_eq!(all(file, &old, &new.replace('\n', "\r\n")), highlights);

    // Content read after it changed again: wrong for the diff, but still coloured as itself.
    let at = new.rfind("many").unwrap();
    let changed = format!("{}/*{}", &new[..at], &new[at + 4..]);
    let highlights = all(file, &old, &changed);
    assert_eq!(
        highlights.old,
        highlight(&name, old.as_bytes(), ALL, &go_on)
    );
    assert_eq!(
        highlights.new,
        highlight(&name, changed.as_bytes(), ALL, &go_on)
    );

    let added = all(&files[1], "", "fn a() {}\n");
    assert_eq!((added.old.len(), added.new.len()), (0, 1));

    let mut stopped = DiffHighlighter::new(file, old.as_str(), new.as_str()).unwrap();
    assert_eq!(stopped.hunks(text(file), &|| true), None);
    // Stopped only once the hunks are done, which isn't all of it.
    let late = DiffHighlighter::new(&files[1], "", "fn a() {}\n".repeat(9)).unwrap();
    let asked = Cell::new(0);
    let stop = || asked.replace(asked.get() + 1) > 4;
    assert_eq!(late.all(text(&files[1]), &stop), None);
}

#[test]
fn real_diffs_are_coloured_like_their_files_and_on_the_first_screen_too() {
    let root = fixture("ripgrep");
    let (from, to) = ("HEAD~300", "HEAD");
    let patch = diff_with(
        &root,
        &["diff"],
        &[from, to, "--", "crates/core", "crates/ignore/src"],
    );
    let mut checked = 0;
    for file in parsed(&patch) {
        let (Some(old), Some(new)) = (&file.old_path, &file.new_path) else {
            continue;
        };
        if !matches!(file.body, DiffBody::Text(_)) || !new.to_string().ends_with(".rs") {
            continue;
        }
        let blob = |commit, path: &RepoPath| read(&root, &["show", &format!("{commit}:{path}")]);
        let (old_text, new_text) = (blob(from, old), blob(to, new));
        if checked == 8 || old_text.len() + new_text.len() > 40_000 {
            continue;
        }
        let mut highlighter =
            DiffHighlighter::new(&file, old_text.clone(), new_text.clone()).unwrap();
        let mut diff = text(&file).clone();
        let first = highlighter.first(&diff, 0..60, &go_on);
        let mut all = highlighter.hunks(&diff, &go_on).unwrap();
        let last = diff.hunks.last().unwrap();
        let end = (last.new_start + last.new_lines - 1) as usize;
        assert_eq!(all.new.len(), end, "the lines below can wait");
        highlighter.rest(&mut all, &go_on);
        assert_eq!(all.old, highlight(old, &old_text, ALL, &go_on));
        assert_eq!(all.new, highlight(new, &new_text, ALL, &go_on));

        let lines: Vec<_> = diff
            .hunks
            .iter()
            .flat_map(|hunk| hunk.lines.clone())
            .collect();
        diff.highlights = Some(Arc::new(all));
        let mut quick = diff.clone();
        quick.highlights = Some(Arc::new(first));
        for line in lines.iter().take(60) {
            assert_eq!(quick.spans(line), diff.spans(line), "{new}: {line:?}");
        }
        checked += 1;
    }
    assert!(checked > 5, "only {checked} files");
}

/// Colours can arrive for content read after the file changed again.
#[test]
fn colours_that_do_not_fit_a_line_are_left_out() {
    let repo = Repo::new(&[]);
    repo.file("a.rs", b"fn a() {}\n");
    repo.commit();
    repo.file("a.rs", b"fn b() {}\n");
    let files = repo.unstaged();
    let mut diff = text(&files[0]).clone();
    let removed = diff.hunks[0].lines[0].clone();
    let added = diff.hunks[0].lines[1].clone();
    assert_eq!(
        (removed.kind, added.kind),
        (LineKind::Removed, LineKind::Added)
    );
    assert!(diff.spans(&added).is_empty());
    let whole = |end| {
        vec![vec![Span {
            range: 0..end,
            token: Token::Comment,
        }]]
    };
    diff.highlights = Some(Arc::new(Highlights {
        old: whole(4),
        new: whole(400),
    }));
    assert_eq!(diff.spans(&removed).len(), 1);
    assert!(diff.spans(&added).is_empty());
    diff.highlights = Some(Arc::new(Highlights::default()));
    assert!(diff.spans(&removed).is_empty());
}
