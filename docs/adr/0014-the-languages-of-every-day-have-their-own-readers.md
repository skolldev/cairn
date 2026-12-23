# The languages of every day have their own readers

Syntax colours came from syntect's regexes with bat's syntaxes. They are good, and too slow: in release on Windows, a hundred TypeScript lines took 50 to 70 ms, the first use of TypeScript 200 to 450 ms, and 10,000 lines 3 to 5 s (Rust 0.9 s). The Budget from selecting a file to its coloured first screen is 50 ms, and git takes 15 to 25 of them. The plan's way out was tree-sitter, "only if profiling demands it".

We decided to read the common languages with small readers written by hand (`crates/diff/src/highlight`), and to keep syntect for every other language.

**Why not tree-sitter.** It parses a file from the top before it can colour one line, and a diff has two files. JSON has the smallest grammar there is: 1 MB in 10,000 lines took 150 ms to parse and as long again to query. Only tree-sitter's JSON grammar was measured, because no other is on the machine; larger grammars don't parse faster. Each grammar is also generated C to compile on every platform, with a query and a licence of its own, and a parse tree is more than a colour needs.

**What a reader is.** It goes through a line once and keeps what a line can start inside of: a comment, a string and how it ends, the code inside a string, a tag, a here-document. That is all that carries over from line to line, so reading can stop and go on anywhere, and where two sides of a diff are in equal states only one is read. For everything else it goes by looks and conventions, as a TextMate grammar does: `Name` is a type, `name(` a function, `.name` a member. One reader, `code.rs`, has the C-like languages, Python and SQL, with a table of words for each. Markup, CSS, shell, Markdown and the data formats have their own, and markup and Markdown call the others for what is inside them.

Measured on the same machine, over real files:

| | before | now |
| --- | --- | --- |
| 100 lines at line 5,000 of a 10,000-line file, first use in a new process | 40 to 450 ms | 0.4 to 1.4 ms |
| 10,000 lines | 0.9 to 5 s | 1.4 to 5.4 ms |
| Throughput | 0.1 to 0.4 MB/s | 80 to 380 MB/s |
| Size of a program that only highlights | 3.06 MB | 3.20 MB |

syntect's answer for strings and comments was the oracle, over 3,700 files. In TypeScript, JavaScript, Rust, C, C++, JSON and YAML, 0 to 0.6% of the lines differ. What differs elsewhere is mostly a choice (a Python docstring is a string here, and a regex, a documentation comment or a table's quoted name has one colour throughout) or something syntect's grammar doesn't know, such as Java's text blocks. The comparison also found real mistakes, now fixed and in `tests/languages.rs`.

## Consequences

- A first screen is no longer a guess in these languages: `peek` reads the file from the top. Only syntect's languages still guess.
- Nothing has to be loaded or warmed up before the first diff. `load_syntaxes` is for the other languages, whose first file still takes 15 to 65 ms more.
- A reader can be wrong where only a parser would know: a regex after `if (x)`, an unusual generic call, a type in lower case. The colour of a word is wrong then, not the lines after it. A string that can't go on over a line ends with its line, so a quote nobody closed costs one line.
- A new language costs a table of words if it is C-like. A new kind of string or comment needs a sample in `tests/languages.rs`, which shows the colour of every byte, and goes through the two random tests beside it.
- Plain names have no span. They looked like the text around them before, too.
