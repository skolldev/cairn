# Pull requests come from the forge, and their files from git

`PRODUCT.md` left pull requests out: Cairn was to be a git client and nothing beside it. The user has decided otherwise: a review is reading code, and in a browser it happens away from the repository, its history and the diff view that was made for reading. So Cairn lists, opens, reviews and merges them, on GitHub, Azure DevOps and Forgejo.

That brings a second source of truth next to git, so the line between the two is drawn once: **the forge's API says what people said and decided, and git says what changed.**

**What comes from the forge** (`crates/forge`): titles, descriptions, threads, reviews, checks, who may merge and how. None of it is in the repository.

**What comes from git:** the files, their diffs, their versions, the commits. Cairn fetches the pull request's head and target and compares them as it compares any two commits, so every word of ADR 0010 holds here too: the user's diff algorithm, their attributes, renames as their git finds them, and no file left out for being too large. Whether a file changed since the last look is a comparison of two blob ids.

**The commits come without refs.** `Intent::FetchPull` runs `git fetch` with an empty `--refmap`, no tags, no pruning, no submodules and no `FETCH_HEAD`. A look at a colleague's change adds nothing to the user's branches, moves no remote-tracking branch behind their back, and needs no cleaning up: `git gc` drops what nothing refers to after two weeks, and until then a second look needs no network. It asks for the refs the forge keeps (`refs/pull/7/head`), and what no ref has any more by id, which is how the target is found that a force push took away. Where the server won't give that out, the Job fails and says so, instead of quietly comparing with another commit.

**Whoever git lets in is signed in.** Cairn's own token for the host comes first. Without one it runs `git credential fill`, so Git Credential Manager, the keychain and `gh auth setup-git` work with nothing to set up. That question is asked behind the user's back, so it may ask nobody: no terminal, no askpass, not even the user's own (which ADR 0008 keeps everywhere else), `GCM_INTERACTIVE=false`, and twenty seconds until it is given up. Its secret stays in memory, and neither it nor what a helper wrote to stderr reaches a log, a span or an error. Cairn never tells the helpers that a forge refused what they said, since `git credential reject` would delete it: git does that itself when its own fetch is refused.

**Nothing is asked before the user looks.** No thread starts, no credential is looked up and no host hears from Cairn until the dashboard or a pull request is opened. From then on the lists are read again only while somebody looks at them, and they are kept in memory, as everything else is (ADR 0013).

**No pictures are fetched**, neither avatars nor images in a description. People are drawn as initials. A picture is a request to a host that whoever wrote the comment chose, and tells it when and where it was read.

**Requests block, on threads of their own.** `crates/forge` has a few threads and a small blocking client, as the Repo service has its own (ADR 0001). A sign-in goes to its own origin alone, over https or to this machine, and never along with a redirect to another one.

**What was sent is waited for.** Whatever the user writes on a pull request is kept in a file until the forge has taken it, so neither a refusal nor a crash loses it. A quit waits for the answers still to come, as it waits for git (ADR 0002). Leaving anyway takes a confirmed question, because nobody knows then whether a comment arrived. A change whose answer got lost says so, and is never sent a second time by itself.

## Considered options

- **The forge's own diff.** One request and no fetch. But GitHub cuts it off for large changes and Azure DevOps has none, it knows nothing of the user's settings, and would need a second parser, a second diff view and an answer for when the two disagree.
- **Refs for what is fetched, such as `refs/cairn/pull/7`.** They would keep the commits from being collected and make the next fetch smaller. They would also show in every `git log --all` and every other client, and somebody has to delete them.
- **`gh`, `az` and `tea`.** Each signs in by itself, and few people have all three. Their output is another interface that changes, and each call is a process.
- **Signing in with OAuth in a browser.** It needs an app registered with each forge, which every self-hosted Forgejo would have to do too. git has already solved this for whoever can push.
- **An async runtime.** Six threads that mostly wait are simpler than a second kind of concurrency beside the services that are there.

## Consequences

- With an ssh remote and no credential helper, at most what is public can be read, and everything else needs a token on the Accounts page.
- A credential helper's token may be allowed less than Cairn needs, such as one that only pushes. The forge's refusal is shown in its own words.
- GitHub has no permission for check runs on a fine-grained token, so with one the checks of a private repository are missing.
- A keychain that wants to be unlocked shows its own dialog, which no setting of git's prevents. It gets the same twenty seconds.
- A shallow clone may not reach back to where a pull request began. Cairn says so and leaves the deepening to the user, because it would change what their log shows.
- In a partial clone the files come when their diff is first read, as they do for any other commit.
- A `git gc` with `gc.pruneExpire=now` drops the commits of a pull request that is being read. Opening it again fetches them.
