# Cairn

A native desktop git client built to replace GitKraken in daily work. This glossary fixes the language used across the plan, issues and code.

## Language

**Job**:
A single piece of git work done on the user's behalf, either a read of the repository or a run of the `git` CLI.
_Avoid_: Task, operation, command

**Repo service**:
The UI-independent heart of Cairn for one open repository. It accepts Intents and publishes Snapshots, and owns everything between them.
_Avoid_: Backend, core

**Intent**:
Something the user wants from the repository, such as selecting a commit or pulling. The UI speaks in Intents and never in Jobs.
_Avoid_: Action, request

**Snapshot**:
An immutable view of repository state published by the Repo service for the UI to show.

**Job scheduler**:
The private part of the Repo service that decides which Jobs run, in what order, and when one stops.
_Avoid_: Executor, runtime

**Read Job**:
A Job that only looks at the repository, whose result nobody needs once a newer one replaces it.

**Interactive lane**:
The Read Jobs answering something the user just did. They have capacity that background work can never take.

**Background lane**:
The Read Jobs with no one directly waiting on them, such as the history walk or a message search.

**Slot**:
One purpose a Read Job serves, such as "file list for the selected commit". A Slot holds at most one running and one pending Read Job.

**Network Job**:
A Job that talks to a remote. It stops only when the user asks.

**Automatic fetch**:
A fetch that the Repo service starts by itself every so often, when the user has turned that on. It asks nobody anything, and starts only while there is no other Network Job.
_Avoid_: Background fetch, polling

**Local write Job**:
A Job that changes the local repository. Once started it always runs to completion.
_Avoid_: Write (alone, because a push also writes)

**Local write**:
One change to the local repository as data, such as a commit or a branch's deletion. Each runs as one Local write Job.
_Avoid_: Operation, command

**Undo**:
Taking back what one Job, or the last command in the terminal, did: itself a Local write Job. It fails and changes nothing once the repository has moved on, or where uncommitted work would be lost.
_Avoid_: Revert (git's own word for a commit that undoes another), Abort

**Recent actions**:
What moved HEAD lately, from its reflog: commits, switches, resets and the rest, whether a Job or the terminal made them. The user can go back to where HEAD was after any of them.
_Avoid_: Reflog, history (that is the graph's)

**Working tree row**:
The first row of the graph, which stands for the files as they are now. It is always there, a child of HEAD, whether or not anything has changed.
_Avoid_: WIP

**Selection**:
What the window shows: the graph row that is selected or the two commits that are compared, and what is open in the graph's place, which is a file's diff, its history or its blame. Every panel follows it.

**Place**:
One state of the Selection, to which Back, Forward and Escape return.
_Avoid_: Page, location

**File history**:
The commits that changed one file, followed back through its renames. The file as one of them left it is a **version**.
_Avoid_: File log, revisions

**Comparison**:
Which files differ between two commits. With "since they diverged" it is what the newer side has done since the commit both came from, as a pull request shows it.

**Prompt**:
A question that git, or a program git runs such as `ssh`, asks the user before a Job can go on. Cairn either shows it or makes it fail. A Job never waits on one.
_Avoid_: Dialog, popup (those are Cairn's own windows)

**Quit**:
Leaving Cairn without risk to the repository: Read Jobs are dropped, Network Jobs stopped, and Local write Jobs run to their end first. It is itself an Intent.

**Force quit**:
Leaving Cairn without waiting for Local write Jobs, after a warning, because exiting can kill git mid-step. It is the only way out while one runs, such as under a hung hook.

**Pull**:
One user action made of two Jobs: a Network Job that fetches the upstream, then a Local write Job that integrates it. The second starts only if the first succeeds.

**Stash and switch**:
One user action made of two Local write Jobs: one that stashes the local changes, then the switch. The second starts only if the first succeeds. It is offered only when git refused a switch because local changes would be overwritten, whether to a local branch or to a remote one, and the second Job makes that same switch.

**External change**:
A change to the repository made outside Cairn, such as a file saved in an editor or a `git` command run in a terminal. Cairn learns of it through the watcher, never from a Job of its own. Cairn's own Jobs wake the watcher too, and the extra refresh coalesces in the Slot.

**Recheck**:
Reading again, when the user comes back to the window, every Slot whose last Snapshot was an error. It answers the user looking again, not the failure, so it is not a retry.
_Avoid_: Retry, refresh

**Supersede**:
To drop a Read Job because a newer Read Job for the same purpose has made its result unwanted.
_Avoid_: Cancel

**Rebase plan**:
What the user wants to become of each commit an interactive rebase replays: pick, reword, edit, squash, fixup or drop, and in which order. Cairn hands it to git as the todo list, so git does the rebase.
_Avoid_: Script, instructions

**Abort**:
Git's own exit from an in-progress merge, rebase, cherry-pick or revert. It is a Local write Job, not a way of stopping one.
_Avoid_: Cancel

**Conflict**:
One place in a file that both sides changed differently, which git marks for the user to settle. A file with one or more is a **conflicted file**. Some have none to mark, as when one side deleted the file.
_Avoid_: Clash, collision

**Side**:
One of the two versions a conflict is between. The user knows it by its branch or commit. git's own words, ours and theirs, are for code: a rebase turns them round.

**Resolution**:
What the user puts in a Conflict's place: lines of one Side or both, the lines from before, or text of their own.

**Forge**:
The server a remote is on that keeps pull requests: GitHub, Azure DevOps, or Forgejo and Gitea. Cairn reads from it what people say of a change, and from git what the change is.
_Avoid_: Provider, host, platform

**Pull request**:
A branch somebody wants in another, on a Forge.
_Avoid_: PR in what the user reads, merge request

**Turn**:
Who has to do something before a pull request can go on: the user, or somebody else. The dashboard is sorted by it.
_Avoid_: Status, inbox

**Stones**:
The four things a pull request needs before it goes in: it merges, its checks pass, its threads are resolved, it is approved. Each is placed, waited for, or off. With all four placed it is whole, and ready.
_Avoid_: Score, health

**Review**:
What the user says to a pull request at once: a Verdict, a few words, and every Draft. Until it is sent, no Forge knows of it.

**Verdict**:
What a reviewer decides: approved, changes asked for, or only a comment. Azure DevOps has two more.
_Avoid_: Vote

**Thread**:
Comments that answer each other on one place of a change. It is open until somebody resolves it.
_Avoid_: Discussion, conversation

**Draft**:
A comment on the change that the user hasn't sent. Cairn keeps it through a restart.
_Avoid_: Pending comment

**Viewed**:
A file the user has marked as read in a review. It holds for that content only: once a push changes the file, it isn't viewed any more.

**Budget**:
The performance one interaction must reach for a phase gate to pass. A Budget is set from measurements, and a Budget with no measurement behind it is unproven and gates nothing until a phase measures it.
_Avoid_: Target

**Floor**:
The worst result that still passes a Phase 0 gate, fixed before any measurement. Each Floor names the one component that a miss condemns, and it never moves once results are in.
_Avoid_: Budget, threshold
