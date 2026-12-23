//! The languages Cairn reads itself (ADR 0014): what each of them can start a line inside of, and
//! that the state between two lines is all there is to know about what is above.

mod common;

use cairn_core::RepoPath;
use cairn_diff::{DiffBody, DiffHighlighter, Highlighter, Span, Token, highlight};
use common::{Random, Repo};

/// A file's name, and its lines, each with a line below it that has a letter for the colour of
/// every byte, as [`letter`] gives them. A blank is plain text.
type Sample = (&'static str, &'static str);

fn letter(token: Token) -> char {
    match token {
        Token::Attribute => 'a',
        Token::Comment => 'c',
        Token::Constant => 'C',
        Token::Function => 'f',
        Token::Heading => 'h',
        Token::Invalid => '!',
        Token::Keyword => 'k',
        Token::Number => 'n',
        Token::Operator => 'o',
        Token::Property => 'p',
        Token::Punctuation => '.',
        Token::String => 's',
        Token::Tag => 't',
        Token::Type => 'T',
        Token::Variable => 'v',
    }
}

fn go_on() -> bool {
    false
}

fn whole(name: &str, content: &[u8]) -> Vec<Vec<Span>> {
    highlight(&RepoPath::new(name), content, 0..usize::MAX, &go_on)
}

/// The sample's file, without the letters.
fn content((_, block): Sample) -> String {
    let lines = block.trim_matches('\n').lines().step_by(2);
    lines.map(|line| format!("{line}\n")).collect()
}

fn check(sample: Sample) {
    let (name, block) = sample;
    let content = content(sample);
    let mut seen = String::from("\n");
    for (line, spans) in content.lines().zip(whole(name, content.as_bytes())) {
        let mut letters = vec![' '; line.len()];
        for span in spans {
            letters[span.range].fill(letter(span.token));
        }
        let letters: String = letters.into_iter().collect();
        seen += &format!("{line}\n{}\n", letters.trim_end());
    }
    assert_eq!(seen, block, "{name}: on the left as it is coloured");
}

#[test]
fn a_line_is_coloured_by_what_it_starts_inside_of() {
    for sample in SAMPLES {
        check(*sample);
    }
}

/// A file with a few pieces cut out, doubled or replaced by what upsets a reader most.
fn damaged(sample: Sample, random: &mut Random) -> Vec<u8> {
    let mut content = content(sample).into_bytes();
    const BITS: &[&str] = &[
        "\"",
        "'",
        "`",
        "/*",
        "*/",
        "${",
        "{",
        "}",
        "(",
        ")",
        "<",
        "</",
        ">",
        "#",
        "\\",
        "\n",
        "\n\n",
        "\"\"\"",
        "'''",
        "---",
        "```",
        "<<EOF",
        "=",
        "/",
        "[",
        "]",
        ":",
        "\u{e4}",
        "\u{1f980}",
        "\r",
    ];
    for _ in 0..random.below(5) {
        let at = random.below(content.len());
        let end = (at + random.below(12)).min(content.len());
        let part = match random.below(3) {
            0 => Vec::new(),
            1 => [&content[at..end], &content[at..end]].concat(),
            _ => random.pick(BITS).as_bytes().to_vec(),
        };
        content.splice(at..end, part);
    }
    content
}

/// Seen red with a peek above the last line read starting right there instead of at the top.
#[test]
fn a_file_has_the_same_colours_however_it_is_reached() {
    let mut random = Random::new(14);
    for round in 0..40 {
        for sample in SAMPLES {
            let content = damaged(*sample, &mut random);
            let all = whole(sample.0, &content);
            let shown = String::from_utf8_lossy(&content);
            for (line, spans) in content.split(|&b| b == b'\n').zip(&all) {
                let mut end = 0;
                for span in spans {
                    let range = span.range.clone();
                    let fits = end <= range.start && range.start < range.end;
                    assert!(fits && range.end <= line.len(), "{span:?} in\n{shown}");
                    if let Ok(line) = std::str::from_utf8(line) {
                        assert!(line.get(range).is_some(), "{span:?} cuts\n{shown}");
                    }
                    end = span.range.end;
                }
            }
            let mut highlighter =
                Highlighter::new(&RepoPath::new(sample.0), content.clone()).unwrap();
            let from = random.below(all.len());
            highlighter.advance(from, &go_on);
            let start = random.below(all.len());
            let end = (start + random.below(6)).min(all.len());
            // From above, and from below too.
            let peek = highlighter.peek(start..end, &go_on).unwrap();
            assert_eq!(
                peek,
                all[start..end],
                "round {round} of {}\n{shown}",
                sample.0
            );
            // The next read goes on where the last one was.
            assert_eq!(highlighter.advance(usize::MAX, &go_on), all[from..]);
        }
    }
}

/// Where both sides of a diff are the same and in the same state, only one is read. So two states
/// that are equal must colour alike whatever comes next.
///
/// Seen red with what came last left out when two states of code are compared.
#[test]
fn two_equal_states_colour_alike() {
    let mut random = Random::new(3);
    let mut files = Vec::new();
    for round in 0..12 {
        for (at, sample) in SAMPLES.iter().enumerate() {
            let name = format!("{round}/{at}/{}", sample.0);
            let twice = [content(*sample), content(*sample)].concat();
            let new = [damaged(*sample, &mut random), content(*sample).into_bytes()].concat();
            files.push((name, twice.into_bytes(), new));
        }
    }
    let repo = Repo::new(&[]);
    for (name, old, _) in &files {
        repo.file(name, old);
    }
    repo.commit();
    for (name, _, new) in &files {
        repo.file(name, new);
    }
    let mut checked = 0;
    for diff in repo.unstaged() {
        let path = diff.new_path.as_ref().unwrap().to_string();
        let DiffBody::Text(text) = &diff.body else {
            continue;
        };
        let (name, old, new) = files.iter().find(|(name, ..)| *name == path).unwrap();
        let highlighter = DiffHighlighter::new(&diff, old.as_slice(), new.as_slice()).unwrap();
        let both = highlighter.all(text, &go_on).unwrap();
        assert_eq!(both.old, whole(name, old), "{name}");
        assert_eq!(both.new, whole(name, new), "{name}");
        checked += 1;
    }
    assert!(checked > 200, "only {checked} files differ");
}

/// Nobody closes a quote in half of a diff's versions of a file. Where the language ends a string
/// with its line, so does the colour.
#[test]
fn a_quote_nobody_closed_ends_with_its_line() {
    let cases = [
        ("a.ts", "const a = 'b;\nconst c = 1;\n"),
        ("a.cs", "var a = $\"b {c;\nvar d = 1;\n"),
        ("a.c", "char *a = \"b;\nint c;\n"),
        ("a.py", "a = f\"b {c\ndef d(): pass\n"),
        ("a.go", "a := \"b\nfunc c() {}\n"),
        ("a.scss", ".a { b: 'c\n}\n"),
        ("a.toml", "a = \"b\nc = 1\n"),
        ("a.json", "{ \"a\": \"b\n\"c\": 1 }\n"),
    ];
    for (name, content) in cases {
        let (_, next) = content.split_once('\n').unwrap();
        assert_eq!(
            whole(name, content.as_bytes())[1],
            whole(name, format!("\n{next}").as_bytes())[1],
            "{name}"
        );
    }
}

/// Long lines are generated. They stay plain, but what they leave open counts.
#[test]
fn what_a_long_line_opens_is_open_after_it() {
    let long = "a, ".repeat(1000);
    let content = format!("let a = [{long}/* b\nc */ let d;\n");
    let lines = whole("a.ts", content.as_bytes());
    assert!(lines[0].is_empty());
    assert_eq!(lines[1][0].token, Token::Comment);
}

/// Rust's nested comments, raw strings, characters, lifetimes and attributes.
const RUST: Sample = (
    "a.rs",
    r####"
/* one /* two */ still */ fn a() {}
ccccccccccccccccccccccccc kk f.. ..
let s = r#"raw "quoted" \n // no
kkk   o ssssssssssssssssssssssss
"# ; let c = '"'; let e = '\''; let u = '\u{1F600}';
ss . kkk   o sss. kkk   o ssss. kkk   o sssssssssss.
'outer: for x in 0..n { break 'outer }
kkkkkk. kkk   kk noo  . kkkkk kkkkkk .
fn f<'a>(x: &'a str) -> Vec<&'a T> { x as u8 }
kk f.kk.. . okk TTT. oo TTT.okk T. .   kk TT .
#[derive(Clone, Debug)] #[doc = "a [b]"]
aaaaaaaaaaaaaaa aaaaaaa aaaaa a sssssssa
#![allow(x)]
aaaaaaaaaaaa
println!("{a} {:?} {{b}} \" {}", 1.5e-3);
ffffffff.sCCCsCCCCssCCCssCCsCCs. nnnnnn..
let t = "one
kkk   o ssss
  // two"; x.0 / 2; // "
sssssssss.  .n o n. cccc
let r#type = br"\"; b"\xff"; MAX
kkk        o sssss. ssCCCCs. CCC
"####,
);

/// Regexes and divisions, templates inside templates, and JSX.
const JAVASCRIPT: Sample = (
    "a.js",
    r####"
#!/usr/bin/env node
ccccccccccccccccccc
const re = /[/"]\/`/g, half = a / 2 / b;
kkkkk    o ssssssssss.      o   o n o  .
if (/x/.test(y)) return /"/;
kk .sss.ffff. .. kkkkkk sss.
const t = `a ${b ? `c ${d({ e: 1 })} f` : '}'} g
kkkkk   o sss..  o sss..f.. p. n ...sss . sss.ss
  // text ${x}`; x = i++ / 2; // done
ssssssssss.. .s.   o  oo o n. ccccccc
const go = async (a) => a, run = function () {};
kkkkk ff o kkkkk . . oo  .     o kkkkkkkk .. ...
f(a?.b ?? null, { default: 1, class: c }, "it's");
f. o.p oo CCCC. . kkkkkkk. n. ppppp.   .. ssssss..
<p title="it's">Don't {a /* b */} &amp; <b/></p>
.t aaaaaossssss.      .  ccccccc. CCCCC .t....t.
"####,
);

/// Types, and words that are only sometimes keywords.
const TYPESCRIPT: Sample = (
    "a.ts",
    r####"
class A<T extends B> implements C { private x?: Map<string, T>; #y = 1; }
kkkkk T.T kkkkkkk T. kkkkkkkkkk T . kkkkkkk po. TTT.TTTTTT. T.. pp o n. .
type K = keyof typeof obj | "a"; const type = x.type;
kkkk T o kkkkk kkkkkk     o sss. kkkkk      o  .pppp.
function f(this: A, number: string): x is number { return <T>y; }
kkkkkkkk f.kkkk. T.       . TTTTTT..   kk TTTTTT . kkkkkk oT. . .
@Input({ required: true }) name!: string;
aaaaaa.. pppppppp. CCCC ..     o. TTTTTT.
get size(): number { return a < b ? c : d; }
kkk ffff... TTTTTT . kkkkkk   o   o   .  . .
abstract class D { static async *g<T>(x: T): Promise<void> {} }
kkkkkkkk kkkkk T . kkkkkk kkkkk of.T.. . T.. TTTTTTT.TTTT. .. .
"####,
);

/// JSX with components, types and code in it, against generics and comparisons.
const TSX: Sample = (
    "a.tsx",
    r####"
const id = <T,>(x: T) => x; type F = <T>(x: T) => T;
kkkkk ff o oT... . T. oo  . kkkk T o oT.. . T. oo T.
return a < b ? <App.Nav<Item> on={() => f(1)} {...rest}>
kkkkkk   o   o .TTTTTTT TTTT  aao... oo f.n.. .ooo    ..
  it's {xs.map((x) => <li key={x.id}>{x} / {`a ${x}`}</li>)}
       .  .fff.. . oo .tt aaao. .pp... .   .sss.. .s...tt...
  {a && <></>} // text
  .  oo ......
</App.Nav> : <Foo />;
..TTTTTTT. . .TTT ...
const x = 1;
kkkkk   o n.
"####,
);

/// A tag nobody closed, which ends where the next statement starts.
const UNCLOSED_JSX: Sample = (
    "a.tsx",
    r####"
const a = <div>
kkkkk   o .ttt.
  it's {open}
       .    .
export const b = "x";
kkkkkk kkkkk   o sss.
const c = 'y';
kkkkk   o sss.
"####,
);

/// Strings of every kind, attributes, members and types by their place.
const CSHARP: Sample = (
    "a.cs",
    r####"
#region Don't break
kkkkkkk
/// <summary>It's</summary>
ccccccccccccccccccccccccccc
[Serializable, Obsolete("a")] public class A<T> : B, IBase where T : new() {
aaaaaaaaaaaaaa aaaaaaaaasssaa kkkkkk kkkkk T.T. . T. TTTTT kkkkk T . kkk.. .
string a = @"C:\", b = @"say ""hi""
TTTTTT   o ssssss.   o ssssssCCssCC
  // text"; int c = '\'';
ssssssssss. TTT   o sCCs.
var d = $"a {x:N2} {{b}} {(y ? "}" : z["k"])}\n";
kkk   o ssss. sss.sCCsCCs..  o sss .  .sss...CCs.
var e = $@"{a}\"; var f = """
kkk   o sss. .ss. kkk   o sss
  "a" {b} \
sssssssssss
  """; var g = $$"""{ {{h}} }""";
sssss. kkk   o sssssss.. ..sssss.
[Range(0, 1)] public List<int> Items { get; private set; } = [1, 2];
aaaaaaana naa kkkkkk TTTT.TTT. ppppp . kkk. kkkkkkk kkk. . o .n. n..
public Foo Bar([FromBody] Baz baz) => xs[i] is not null ? new Foo { X = 1 } : null;
kkkkkk TTT fff.aaaaaaaaaa TTT    . oo   . . kk kkk CCCC o kkk TTT . p o n . . CCCC.
#if false
kkk CCCCC
  don't
  ccccc
#else
kkkkk
#endif
kkkkkk
"####,
);

/// The preprocessor, what it leaves out, and lines that go on.
const C: Sample = (
    "a.c",
    r####"
#include <stdio.h> // a
kkkkkkkk sssssssss cccc
#define MAX(a) ((a) * 2)
kkkkkkk fff. . .. . o n.
#if 0 /* not yet */
kkk Ccccccccccccccc
  don't
  ccccc
#ifdef X
cccccccc
#endif
cccccc
#else
kkkkk
static u32 f(struct foo *p, size_t n) { return p->len % 'x'; }
kkkkkk TTT f.kkkkkk TTT o . TTTTTT  . . kkkkkk  ooppp o sss. .
#endif
kkkkkk
#error don't \
kkkkkk ssssssC
  do it
sssssss
char *s = "a %-5.2lf\n \
TTTT o  o sssCCCCCCCCCsC
  b"; int x = 'a' / 2;
ssss. TTT   o sss o n.
"####,
);

/// Raw strings and attributes.
const CPP: Sample = (
    "a.cpp",
    r####"
auto s = R"x(a )" \
kkkk   o ssssssssss
  // )x" ; [[nodiscard]] int n = 1'000 / 2;
ssssssss . aaaaaaaaaaaaa TTT   o nnnnn o n.
template <typename T> std::vector<T> Foo::bar() const { return this->x_; }
kkkkkkkk okkkkkkkk T.    ..      .T. TTT..fff.. kkkkk . kkkkkk kkkkoopp. .
"####,
);

/// Text blocks.
const JAVA: Sample = (
    "a.java",
    r####"
@Override public String a() { return """
aaaaaaaaa kkkkkk TTTTTT f.. . kkkkkk sss
  say "hi" \""" // no
sssssssssssCCssssssss
  """ + 'c' + b.<T>c(); } // d
sssss o sss o  .oT.f... . cccc
import java.util.Map;
kkkkkk           TTT.
"####,
);

/// Raw strings, runes and verbs.
const GO: Sample = (
    "a.go",
    r####"
func (s *Store) Get(id string) (*Item, error) { s.x = `a\
kkkk .  oTTTTT. fff.   TTTTTT. .oTTTT. TTTTT. .  .p o sss
  "b`; return nil, fmt.Errorf("no %d: %w", 'x', err) }
sssss. kkkkkk CCC.    .ffffff.ssssCCssCCs. sss.    . .
"####,
);

/// Templates in strings.
const KOTLIN: Sample = (
    "a.kt",
    r####"
/* a /* b */ c */ fun String.f(x: Int): Foo = "a $x ${y.map { "b $it" }} \$z"
ccccccccccccccccc kkk TTTTTT.f. . TTT.. TTT o sssvvs.. .fff . sssvvvs ..sCCss
val s = """a \
kkk   o ssssss
  "b" $c """" ; data class A(val b: Int)
ssssssvvsssss . kkkk kkkkk T.kkk  . TTT.
"####,
);

/// Code in strings, with hashes or without.
const SWIFT: Sample = (
    "a.swift",
    r####"
let s = "a \(b ? "c \(d)" : "e") f"; let r = #"a "b" \(c) \#(d)"#
kkk   o sss..  o sss.. .s . sss.sss. kkk   o sssssssssssss... .ss
let t = """
kkk   o sss
  say "hi" \(x)
sssssssssss.. .
  """; @State var y: Int?
sssss. aaaaaa kkk  . TTTo
"####,
);

/// Strings of every kind.
const DART: Sample = (
    "a.dart",
    r####"
/* a /* b */ */ final s = '''it's $a ${b['c']} \n
ccccccccccccccc kkkkk   o ssssssssvvs.. .sss..sCC
  // no'''; const r = r'\'; // d
ssssssssss. kkkkk   o ssss. cccc
class A extends B { @override int get x => y!.z(1); }
kkkkk T kkkkkkk T . aaaaaaaaa TTT kkk   oo  o.f.n.. .
"####,
);

/// A build script.
const GROOVY: Sample = (
    "a.gradle",
    r####"
plugins { id 'java' } // a
fffffff .    ssssss . cccc
def s = "b ${c.d('e')} $f" + '''g
kkk f o sss.. .f.sss..svvs o ssss
  "h'''; dependencies { implementation "x:y:$z" }
sssssss. ffffffffffff .                sssssvvs .
"####,
);

/// A shader.
const GLSL: Sample = (
    "a.frag",
    r####"
#version 450
kkkkkkkk nnn
uniform vec4 a; void main() { gl_FragColor = a * 0.5f; /* b */ }
kkkkkkk TTTT  . TTTT ffff.. .              o   o nnnn. ccccccc .
"####,
);

/// A message.
const PROTO: Sample = (
    "a.proto",
    r####"
message A { repeated string b = 1; } // c
kkkkkkk T . kkkkkkkk TTTTTT   o n. . cccc
"####,
);

/// Formatted strings, docstrings and soft keywords.
const PYTHON: Sample = (
    "a.py",
    r####"
@app.route("/x")
aaaaaaaaaa.ssss.
async def f(self, *a: int) -> Foo:
kkkkk kkk f.kkkk. o . TTT. oo TTT.
    s = f"{x!r:>{w}} {d['k']:,.2f} {{n}} it's" + rb'\'' # c
      o ss. o ss. ..s. .sss.sssss.sCCsCCssssss o ssssss ccc
    """doc
    ssssss
    # not a comment
sssssssssssssssssss
    """; match = m @ n
sssssss.       o   o
    match match:
    kkkkk      .
        case Point(x=0): return None, 1_000 // 2
        kkkk TTTTT. on.. kkkkkk CCCC. nnnnn oo n
"####,
);

/// Strings over lines, and names in quotes.
const SQL: Sample = (
    "a.sql",
    r####"
SELECT count(*), 'it''s -- no
kkkkkk fffff.o.. sssCCsssssss
  /* no */' FROM "users" AS u WHERE u.id = $1 -- yes
sssssssssss kkkk sssssss kk   kkkkk  .pp o vv cccccc
create table x (id bigint primary key); /* a
kkkkkk kkkkk   .   TTTTTT kkkkkkk kkk.. cccc
b */ insert into x values (null);
cccc kkkkkk kkkk   kkkkkk .CCCC..
"####,
);

/// Scripts, styles and attributes over several lines.
const HTML: Sample = (
    "a.html",
    r####"
<!DOCTYPE html><!-- a
kkkkkkkkk     kcccccc
<p> --><p class="a
ccccccc.t aaaaaoss
b" hidden>x &lt; y</p>
ss aaaaaa.  CCCC  ..t.
<style>a { color: red }</style><script>
.ttttt.t . ppppp. CCC ...ttttt..tttttt.
let s = `</p>`; // it's
kkk   o ssssss. ccccccc
</script><script type="application/json">{"a": 1}</script>
..tttttt..tttttt aaaaossssssssssssssssss..ppp. n...tttttt.
<p style="color: red" onclick="f('x')">a@if.de</p>
.t aaaaaosppppp. CCCs aaaaaaaosf.sss.s.       ..t.
"####,
);

/// Bindings, control flow and interpolation.
const ANGULAR: Sample = (
    "a.component.html",
    r####"
@if (user(); as u) { <b [x]="a?.b | date:'s'" (click)="go($event,
kkk .ffff... kk  .   .t aaaos o.p o     .ssss aaaaaaaosff.      .
  'y')" *ngFor="let x of xs" #r>{{ u.name ?? "none" }}</b> } @else {
  sss.s aaaaaaoskkk   kk   s aa...  .pppp oo ssssss ....t.   kkkkk
"####,
);

/// Bindings, and blocks in the language they name.
const VUE: Sample = (
    "a.vue",
    r####"
<script setup lang="ts">
.tttttt aaaaa aaaaossss.
const a = ref<string>('x')
kkkkk   o fff.TTTTTT..sss.
</script>
..tttttt.
<template><p :class="{ on: n > 3 }" @click="go('a')" title="a">{{ a }}</p></template>
.tttttttt..t aaaaaaos. pp.   o n .s aaaaaaosff.sss.s aaaaaosss...   ....t...tttttttt.
<style lang="scss">
.ttttt aaaaossssss.
.a { .b { color: $c; } } // d
aa . aa . ppppp. vv. . . cccc
</style>
..ttttt.
"####,
);

/// Blocks and code in braces.
const SVELTE: Sample = (
    "a.svelte",
    r####"
{#if a > 1 && b === '}'}<Foo on:x={() => { y() }} class="a {b} c" {z} />{:else}
.kkk   o n oo   ooo sss..ttt aaaao... oo . f.. .. aaaaaosss. .sss . . ...kkkkk.
{/if}{@html raw} it's
.kkk..kkkkk    .
"####,
);

/// A fence of code, and JSX.
const ASTRO: Sample = (
    "a.astro",
    r####"
---
...
const { a } = Astro.props; // it's
kkkkk .   . o TTTTT.ppppp. ccccccc
---
...
<A b={c}>{d.map((e) => <li>{e}</li>)}</A> it's
.t ao. ... .fff.. . oo .tt.. ...tt.....t.
"####,
);

/// C# in a page.
const RAZOR: Sample = (
    "a.cshtml",
    r####"
@model Foo.Bar
kkkkkk
@foreach (var x in Model.Items) { <a href="@x.Url">@x.Name</a> @(a + "b") me@x.de }
kkkkkkkk .kkk   kk TTTTT.ppppp.   .t aaaaosvvvvvvs.vvvvvvv..t. ..  o sss.
@{ var y = "it's"; }
.. kkk   o ssssss. .
"####,
);

/// CDATA.
const XML: Sample = (
    "a.csproj",
    r####"
<?xml version="1.0"?>
..ttt aaaaaaaosssss..
<a:b c='d'><![CDATA[ <x>
.ttt aosss.sssssssssssss
it's ]]></a:b>
ssssssss..ttt.
"####,
);

/// Nesting, interpolation, and selectors against declarations.
const SCSS: Sample = (
    "a.scss",
    r####"
$gap: (a: 4px, 'b': $x); // it's
vvvv. .p. nnn. sss. vv.. ccccccc
.a:hover > #b[c="d"], &-x, %e {
aakkkkkk o aa.aosss.. ttt. aa .
  background: url(http://x.y/z) no-repeat; color: #fff !important; }
  pppppppppp. fff.ssssssssssss. CCCCCCCCC. ppppp. CCCC kkkkkkkkkk. .
  a:hover { transition: color .2s, margin -1.5em; } b
  tkkkkkk . pppppppppp. CCCCC nnn. CCCCCC nnnnnn. . t
  c { width: calc(100% - #{$gap}); --my-x: var(--y); }
  t . ppppp. ffff.nnnn o vvvvvvv.. vvvvvv. fff.vvv.. .
@media (min-width: 1px) and (x) { @include foo($a); }
kkkkkk .ppppppppp. nnn. kkk .C. . kkkkkkkk fff.vv.. .
"####,
);

/// Variables and mixins.
const LESS: Sample = (
    "a.less",
    r####"
@a: 1px; .m() { width: @a; .n(); } // b
vv. nnn. aa.. . ppppp. vv. aa... . cccc
"####,
);

/// Keys, comments and escapes.
const JSON: Sample = (
    "a.json",
    r####"
{ "a": ["b\n", -1.5e3, true, null], // c
. ppp. .ssCCs. nnnnnn. CCCC. CCCC.. cccc
  "d" : "e: f", g: 'h' } /* i
  ppp . ssssss. p. sss . cccc
j */
cccc
"####,
);

/// Block scalars, flow and strings over lines.
const YAML: Sample = (
    "a.yaml",
    r####"
--- # a
... ccc
a: b # c
p. s ccc
"d": [e, 'it''s', { f: 1 }]
ppp. .s. sssCCss. . p. n ..
run: |
ppp. o
  x: y # no
  sssssssss


  it's
  ssss
- &z name: >-
. vv pppp. oo
    text
    ssss
- *z
. vv
url: http://x.y/#z
ppp. sssssssssssss
g: "h
p. ss
  i: j" # k
sssssss ccc
version: 1.2.3
ppppppp. sssss
size: 12
pppp. nn
on: !!str true
pp. TTTTT CCCC
"####,
);

/// Tables, strings and dates.
const TOML: Sample = (
    "a.toml",
    r####"
[a."b]c"] # d
.TTTTTTT. ccc
e.f = """g
p.p o ssss
# h \""" i"""
ssssCCsssssss
j = [ 1, "k", { l = true },
p o . n. sss. . p o CCCC ..
  2024-01-02T03:04:05Z ] # m
  nnnnnnnnnnnnnnnnnnnn . ccc
'n' = 'C:\'
ppp o sssss
"####,
);

/// Sections and values.
const INI: Sample = (
    "a.ini",
    r####"
[core]
.TTTT.
	autocrlf = true ; a
 pppppppp o CCCC ccc
; b
ccc
url = "http://x"
ppp o ssssssssss
"####,
);

/// Here-documents, nested expansions and patterns.
const SHELL: Sample = (
    "a.sh",
    r####"
a="b $c ${d:-"e f"} $(g "h $(i)" | j) \" k" # l
vosssvvs..voosssss.s..f sss..f.s o f.sCCsss ccc
cat <<EOF <<-'END' | m
fff ookkk oookkkkk o f
it's $n
sssssvv
EOF
kkk
	$o "
sssss
	END
 kkk
p() { local q=$1; [[ -f "$q" && $r != *.s ]] && return 1; }
f.. . kkkkk vovvo kk aa svvs oo vv        kk oo kkkkkk no .
echo ${#t[@]} $((1 << 2)) u#v don\'t "it's" '$w' $'\''
ffff ...vooo. ...n oo n..            ssssss ssss ssCCs
case $x in
kkkk vv kk
  -y|--z) export A=1 ;;
  ssssss. kkkkkk von oo
esac
kkkk
"####,
);

/// Instructions, and a comment inside one.
const DOCKERFILE: Sample = (
    "Dockerfile",
    r####"
FROM a:1 AS b
kkkk     kk
RUN x && \
kkk f oo
  # c
  ccc
  y "z"
  f sss
LABEL d=it's
kkkkk vossss
ENV E=1
kkk von
"####,
);

/// Front matter, a fence and inline parts.
const MARKDOWN: Sample = (
    "a.md",
    r####"
---
...
a: b
p. s
---
...
# T `c`
hhhhsss
- x `y` [z](http://a.b) **b**
.   sss . ..ssssssssss. .. ..


```rust
...CCCC
let a = "`";
kkk   o sss.
```
...
> <b class="c">d</b> <!-- e
. .t aaaaa sss. ..t. cccccc
f --> g
ccccc
"####,
);

const SAMPLES: &[Sample] = &[
    RUST,
    JAVASCRIPT,
    TYPESCRIPT,
    TSX,
    UNCLOSED_JSX,
    CSHARP,
    C,
    CPP,
    JAVA,
    GO,
    KOTLIN,
    SWIFT,
    DART,
    GROOVY,
    GLSL,
    PROTO,
    PYTHON,
    SQL,
    HTML,
    ANGULAR,
    VUE,
    SVELTE,
    ASTRO,
    RAZOR,
    XML,
    SCSS,
    LESS,
    JSON,
    YAML,
    TOML,
    INI,
    SHELL,
    DOCKERFILE,
    MARKDOWN,
];
