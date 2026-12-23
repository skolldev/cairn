# Cairn keeps no cache of a repository

The plan stored graph layouts and commit metadata in redb, keyed by the tips, so that opening a repository again would skip the walk. We decided to store nothing.

Measured on the kernel's 1.5M commits, in release on Windows: the graph's first thousand rows are read and laid out in 21 to 56 ms, and everything in 0.7 to 1.2 s behind them (`cairn-graph`'s `measure` example). That is already inside the Cached open Budget of 200 ms, so a cache could only make the rows nobody is looking at yet arrive sooner. It would cost a file format to version, a second copy of the truth that can be wrong, and a database to open at launch.

## Consequences

- Cached open and First open are the same thing, and the stricter Budget applies to both.
- A kernel-sized repository without a commit-graph takes as long as `git log --graph` does to show its whole history, about 16 s, though its first rows come as fast. Cairn offers to write git's own commit-graph file, which every git tool then profits from.
- `redb` is no longer a dependency.
