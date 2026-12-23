# The graph's first row is always the working tree

The plan showed a WIP row only while the worktree is dirty. We decided that row 0 of every graph is the working tree, laid out as a child of HEAD, whether or not anything has changed.

A row that comes and goes would shift every row below it and change the lanes, so each first edit and each commit would need a new layout, about a second of work on the kernel, for a change that touches no commit. Laid out first, the working tree also takes the leftmost lane, so the branch the user is on always runs down the left edge.

## Consequences

- A clean worktree still has a row. It says there is nothing to commit, and selecting it opens the commit panel.
- Saving a file changes no graph Snapshot, only what the row says.
