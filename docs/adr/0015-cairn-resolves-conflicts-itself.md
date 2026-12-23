# Cairn resolves conflicts itself

The plan left merge conflicts to the user's `git mergetool`, and success was "conflicts as the only reason to open another tool". The owner has since asked for the complete product, so a conflicted file now opens in a view of Cairn's own: both sides above, the result below them. The mergetool stays, a menu item away.

**The file on disk decides.** git has already merged the file, with the strategy, options, merge driver and `rerere` the user has, and wrote its markers where it couldn't. Cairn takes that file apart (`crates/diff/src/merge.rs`) instead of merging again. So it can't disagree with git, and what the user has edited since is part of what they see. The three stages in the index say what the lines around the conflicts are: the same on both sides, changed by one of them, or edited. `git merge-file` is asked only for "Start over" and for a file that is gone from the disk.

**The result's text is the whole state.** A resolution isn't kept beside the text: which side a conflict was given, or which of its lines, is read back out of the text in its place (`Merge::recognise`). A click on a side is an edit like typing is, so undo goes back through both, and what is saved is exactly what is shown. An unresolved conflict therefore shows git's markers in the result. They are what is on disk, what another editor shows, and what the user may type between.

**Everything is as a checkout writes it.** The sides are read through `git cat-file --filters`, so line endings and filters are those of the file on disk, and a resolution is staged by `git add`, which converts it as it would any edit. The alternative, resolving the text as the index stores it and writing it out as a checkout does, would have rewritten lines nobody touched, and run a clean filter over text full of markers. Git LFS would have stored that as an object.

## Consequences

- `ResolveConflict` carries what the user was looking at, as `ApplyPart` does. The Job writes nothing if the file or its stages have changed since. The new file takes the old one's place in one step.
- What isn't staged is saved when the user goes to another file, another window or quits, still in conflict, so work on a long merge is never only in memory. It is also where a terminal or an editor finds it.
- Sides are named by branch, commit and subject, never by "ours" and "theirs" alone, which a rebase turns round.
- What has no lines to merge (binary and LFS files, links, submodules, a file one side deleted or both renamed) gets the two or three ways out git has, in words.
- A file that holds lines like git's markers of its own is told apart by the sides having them too. One whose side has such a line inside a conflict can still be cut in the wrong place, as `git checkout --conflict` can't tell either. The text on disk stays right, and can be edited.
