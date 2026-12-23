# Diffs are git's own output, parsed

The plan had Cairn compute line diffs through `gix-diff` and prove them equal to `git diff` with golden tests. We decided to run `git diff` and `git diff-tree` as Read Jobs and parse what they print. gix still reads blobs, for highlighting and for showing the lines around a hunk, and `gix-diff` still compares the words of a changed pair of lines, which git's patch output doesn't mark.

"Never disagree with git" is a product principle, and with git's own output there is nothing to disagree. `diff.algorithm` (patience included), `.gitattributes`, clean filters, autocrlf, the slider heuristics and rename scores all come out as the user's git has them, so the diff needs no fallback scope either. The patch for staging a line is cut from the same text that `git apply` will read.

The price is one process per selected file: about 12 ms on Windows with the tuned runner (#12), out of a 50 ms Budget.

## Consequences

- The three-scope CLI fallback no longer covers diffs.
- A diff's flags are fixed by Cairn (`--no-ext-diff`, `--no-textconv`, `--no-color`, prefixes), so a user's `diff.external`, `diff.mnemonicPrefix` or `color.ui` can't change what the parser reads.
- Golden tests compare Cairn's parsed model, printed back, with `git diff` byte for byte.
