# An interactive rebase has no editor

`git rebase -i` asks through editors: one for the todo list, and one for each new message. A Job never waits on a Prompt (ADR 0008), so every git Cairn runs has `:` for both. The user makes the plan in Cairn's window, and git still has to do the rebase.

**The list** goes in through `GIT_SEQUENCE_EDITOR`, which the runner now takes per run (`Invocation::sequence_editor`). It is a constant function of sh that copies the prepared list from the git dir over the one git made. It uses only what sh has built in, and finds both files from the path git passes it, so no path is ever quoted. Before it copies, it compares git's own `orig-head` with the commit the user saw HEAD at. A commit made in a terminal between Cairn's look at HEAD and git's stops the rebase, where it would otherwise be dropped without a word.

**The messages** never pass an editor. A commit that gets a new message is written again first, with the same files, author and date and the new message, and the list says `pick` of that copy. A combined commit is its first commit, copied with the combined message, and `fixup` for the rest. So the message belongs to the step:

- After a conflict it is what git commits, whether the user continues in Cairn or in a terminal.
- When the user skips the step, it goes too. With `exec git commit --amend -F` after the pick, or with `fixup -C` of an empty commit, skipping gives it to the commit before.

The copy's parent is a stand-in commit with the files of the real one. With the real parent, git fast-forwards to the copy where nothing before it changed, and then it is never signed.

**`commit-msg` runs beforehand**, through `git hook run`, because git runs it for `reword` and not for `pick`. A hook that refuses a message does so before anything has changed.

**Merges are kept** where HEAD is built on the commit the rebase starts from. Cairn writes the `label`, `reset` and `merge -C` lines that `--rebase-merges` would. A commit can't move past a merge or a fork, since the list has no single meaning then. Onto a commit HEAD doesn't have, merges are left out, as `git rebase` does it.

**The way back** is in the Job's output, as the copy of a discard is: where HEAD and the other branches were. Continue and Skip read it from git's own files, so a rebase that stopped can be undone too.

## Considered options

- **Cairn, or a helper beside it, as the editor.** It needs the program's path quoted for git's sh, a file format between the two, and a helper that every package ships.
- **`reword` and `squash` with an editor that supplies the messages.** The editor belongs to one git process. After a conflict, `git rebase --continue` is another one, and in a terminal it would open the user's own editor on a message they have already written.

## Consequences

- `post-rewrite` hooks and `notes.rewriteRef` see the copy's id in place of the original's for a commit with a new message, so notes on it aren't carried over.
- A rebase starts after about half a dozen short git runs, and four more for each new message.
- The copies stay in the object database until a `git gc` two weeks later or more.
