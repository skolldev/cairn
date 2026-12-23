//! Branches and tags: making, naming and deleting them.

use cairn_repo::{JobKind, LocalWrite, Oid, PushRequest, RefEntry, RefName, Seen};
use gpui::{App, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command, count, names, shown};

/// A branch as the dialogs that delete it need to know it.
struct Doomed {
    name: String,
    target: Oid,
    /// Commits that go with it, when that is known.
    only_here: Option<usize>,
}

/// The branch on the remote that a local one can take along when it is deleted.
#[derive(Clone)]
struct OnRemote {
    remote: String,
    branch: String,
    /// Where it is, as far as the user can see.
    expected: Oid,
    /// Commits that go with the two, when that is known. The local branch alone may lose none,
    /// because this one has them.
    only_on_both: Option<usize>,
}

impl Operations {
    /// Asks for a name, and creates a branch at `at`, or at HEAD.
    pub fn create_branch(&self, at: Option<String>, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let remote = at.as_ref().and_then(|at| {
            let name = RefName::new(if at.starts_with("refs/") {
                at.clone()
            } else {
                format!("refs/remotes/{at}")
            });
            repo.find(&name)?;
            repo.on_remote(&name)
        });
        let track = remote.as_ref().map(|(remote, branch)| {
            let short = format!("{remote}/{branch}");
            (RefName::new(format!("refs/remotes/{short}")), short)
        });
        // A branch made from a remote one is most often its local twin.
        let suggestion = remote
            .map(|(_, branch)| branch)
            .filter(|branch| repo.local(branch).is_none())
            .unwrap_or_default();
        let unborn = at.is_none() && repo.head().is_none();
        let from = match &at {
            Some(at) => format!("It starts at {}.", shown(at)),
            None if unborn => format!("{} has no commits yet.", repo.head_name()),
            None => {
                let id = repo.head().map_or("", |id| id.short(7));
                format!("It starts where you are: {}, at {id}.", repo.head_name())
            }
        };
        let this = self.clone();
        let make = {
            let at = at.clone();
            move |name: &str, switch: bool| LocalWrite::CreateBranch {
                name: name.to_owned(),
                at: at.clone(),
                switch,
            }
        };
        let check = {
            let (this, make) = (this.clone(), make.clone());
            move |answers: &Answers, cx: &App| {
                let (name, switch) = (answers.text("name"), answers.on("switch"));
                let button = if switch {
                    "Create and switch"
                } else {
                    "Create branch"
                };
                let nowhere = (unborn && !switch)
                    .then_some("Until there is a commit, git can only switch to a new branch");
                Verdict::ready(button)
                    .missing(name.is_empty())
                    .problem("name", this.new_branch_problem(name, cx))
                    .refusal(nowhere)
                    .refusal(this.busy(cx).filter(|_| switch))
                    .command(command::write(&make(name, switch)).filter(|_| !name.is_empty()))
            }
        };
        let twin = !suggestion.is_empty();
        let mut form = Form::new("Create branch")
            .about(from)
            .text("name", "Name", suggestion, "feature/login")
            .toggle("switch", "Switch to it", true);
        if let Some((_, short)) = &track {
            form = form.toggle("track", format!("Track {short}"), twin);
        }
        form.check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                let name = answers.text("name");
                let write = make(name, answers.on("switch"));
                if answers.on("track")
                    && let Some((upstream, _)) = &track
                {
                    let upstream = LocalWrite::SetUpstream {
                        branch: name.to_owned(),
                        upstream: Some(upstream.clone()),
                    };
                    this.after(JobKind::Write(write.clone()), move |this, _, _| {
                        this.write(upstream);
                    });
                }
                this.write(write);
            });
    }

    /// Why no branch can have this name. An empty one is only missing.
    fn new_branch_problem(&self, name: &str, cx: &App) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        let refs = self.repo.read(cx).refs();
        let existing = refs.map_or(&[][..], |refs| &refs.local);
        names::problem_with(name)
            .or_else(|| names::clash(name, existing.iter().map(|entry| entry.name.short())))
    }

    pub fn rename_branch(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(entry) = repo.local(name) else {
            return;
        };
        let upstream = entry.upstream.as_ref().map(|up| up.name.short().to_owned());
        let from = name.to_owned();
        let this = self.clone();
        let check = {
            let (this, from) = (this.clone(), from.clone());
            move |answers: &Answers, cx: &App| {
                let to = answers.text("name");
                let refs = this.repo.read(cx).refs();
                let others = refs
                    .map_or(&[][..], |refs| &refs.local)
                    .iter()
                    .map(|entry| entry.name.short())
                    .filter(|name| *name != from);
                let problem = names::problem_with(to).or_else(|| names::clash(to, others));
                let mut verdict = Verdict::ready("Rename branch")
                    .problem("name", problem.filter(|_| !to.is_empty()))
                    .missing(to.is_empty() || to == from)
                    .command(command::write(&LocalWrite::RenameBranch {
                        from: from.clone(),
                        to: to.to_owned(),
                    }));
                if let Some(upstream) = &upstream {
                    verdict = verdict.note(format!(
                        "It keeps tracking {upstream}, which isn't renamed on the remote."
                    ));
                }
                verdict
            }
        };
        Form::new(format!("Rename {name}"))
            .text("name", "New name", name, "")
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(LocalWrite::RenameBranch {
                    from: from.clone(),
                    to: answers.text("name").to_owned(),
                });
            });
    }

    /// Asks first, and again to force it when the branch isn't merged.
    pub fn delete_branch(&self, name: &str, window: &mut Window, cx: &mut App) {
        self.delete_branches(&[name.to_owned()], window, cx);
    }

    /// Deletes these local branches, asking once for all of them. The one HEAD is on is left
    /// out, since git never deletes it.
    pub fn delete_branches(&self, names: &[String], window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let current = repo.branch().unwrap_or_default();
        let doomed: Vec<Doomed> = names
            .iter()
            .filter(|name| *name != current)
            .filter_map(|name| {
                let entry = repo.local(name)?;
                Some(Doomed {
                    name: name.clone(),
                    target: entry.target.clone(),
                    only_here: self.only_on(entry, cx),
                })
            })
            .collect();
        let [first, rest @ ..] = &doomed[..] else {
            if names.iter().any(|name| name == current) {
                let message =
                    format!("You are on {current}. Switch to another branch to delete it.");
                self.tell(message, window, cx);
            }
            return;
        };
        let upstream = rest
            .is_empty()
            .then(|| repo.local(&first.name)?.upstream.as_ref())
            .flatten();
        let gone = upstream.filter(|up| up.target.is_none());
        let on_remote = upstream.and_then(|up| {
            let (remote, branch) = repo.on_remote(&up.name)?;
            let on_remote = OnRemote {
                expected: up.target.clone()?,
                only_on_both: (repo.local(&first.name).zip(repo.find(&up.name)))
                    .and_then(|(here, there)| self.only_on_both(here, there, cx)),
                remote,
                branch,
            };
            (!repo.is_default_branch(&on_remote.remote, &on_remote.branch)).then_some(on_remote)
        });
        let lost: usize = doomed.iter().filter_map(|branch| branch.only_here).sum();
        let unknown = doomed.iter().any(|branch| branch.only_here.is_none());

        let title = if rest.is_empty() {
            format!("Delete {}", first.name)
        } else {
            format!("Delete {}", count(doomed.len(), "branch"))
        };
        let mut form = Form::new(title);
        if let Some(gone) = gone {
            form = form.about(format!(
                "Its upstream {} is gone from the remote.",
                gone.name.short()
            ));
        }
        if let Some(OnRemote { remote, branch, .. }) = &on_remote {
            form = form.toggle(
                "remote",
                format!("Delete {remote}/{branch} on the remote too"),
                false,
            );
        }
        let list: Vec<String> = if rest.is_empty() {
            Vec::new()
        } else {
            doomed
                .iter()
                .map(|branch| match branch.only_here {
                    Some(n) if n > 0 => {
                        format!("{} ({} only here)", branch.name, count(n, "commit"))
                    }
                    _ => branch.name.clone(),
                })
                .collect()
        };
        let single = rest.is_empty();
        let write = LocalWrite::DeleteBranch {
            name: first.name.clone(),
            force: lost > 0,
        };
        let restore = format!("git branch {} {}", first.name, first.target.short(10));
        let shared = on_remote.clone();
        let check = move |answers: &Answers, _: &App| {
            let shared = shared.as_ref().filter(|_| answers.on("remote"));
            let lost = shared.map_or(Some(lost), |there| there.only_on_both);
            let (lost, unknown) = (lost.unwrap_or(0), unknown || lost.is_none());
            let mut verdict = Verdict::ready(if single {
                "Delete branch".to_owned()
            } else {
                format!("Delete {}", count(list.len(), "branch"))
            })
            .list(list.clone());
            if single {
                verdict = verdict.command(command::write(&write));
            }
            if lost > 0 {
                let commits = count(lost, "commit");
                verdict = verdict
                    .lose(if single {
                        format!("{commits} on it, and on no other branch or tag, will be lost.")
                    } else {
                        format!("{commits} on no other branch or tag will be lost.")
                    })
                    .danger();
                if single {
                    verdict =
                        verdict.note(format!("Until git cleans up, `{restore}` brings it back."));
                }
            } else if unknown {
                verdict = verdict.note(if shared.is_some() {
                    "Cairn can't tell yet whether another branch has the commits on it."
                } else if single {
                    "If it has commits that aren't merged, git refuses and Cairn asks again."
                } else {
                    "git leaves those with commits that aren't merged."
                });
            } else {
                verdict = verdict.note("Every commit on it is on another branch or tag too.");
            }
            if let Some(OnRemote { remote, .. }) = shared {
                verdict = verdict
                    .warn(format!("Everyone who uses {remote} loses it there."))
                    .danger();
            }
            verdict
        };
        let this = self.clone();
        form.check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                for branch in &doomed {
                    let force = branch.only_here.is_some_and(|n| n > 0);
                    this.delete_now(&branch.name, &branch.target, force);
                }
                if answers.on("remote")
                    && let Some(there) = &on_remote
                {
                    this.push_now(PushRequest::DeleteBranch {
                        remote: there.remote.clone(),
                        branch: there.branch.clone(),
                        expected: there.expected.clone(),
                    });
                }
            });
    }

    /// Sends the deletion, which the window then offers back.
    fn delete_now(&self, name: &str, target: &Oid, force: bool) {
        // What was said to be lost is what the branch had then.
        let full = RefName::new(format!("refs/heads/{name}"));
        self.write_if_still(
            vec![Seen::Ref(full, target.clone())],
            LocalWrite::DeleteBranch {
                name: name.to_owned(),
                force,
            },
        );
    }

    /// git wouldn't delete it: it has commits nothing it was compared with has.
    pub fn force_delete_branch(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(entry) = repo.local(name) else {
            return;
        };
        let target = entry.target.clone();
        // git compares with the upstream when there is one, and with HEAD otherwise.
        let compared = match &entry.upstream {
            Some(up) if up.target.is_some() => up.name.short().to_owned(),
            _ => repo.head_name(),
        };
        let ahead = repo.count(entry).map(|n| n.ahead).filter(|n| *n > 0);
        let commits = ahead.map_or("commits".to_owned(), |n| count(n, "commit"));
        let write = LocalWrite::DeleteBranch {
            name: name.to_owned(),
            force: true,
        };
        let restore = format!("git branch {name} {}", target.short(10));
        let check = move |_: &Answers, _: &App| {
            Verdict::ready("Delete anyway")
                .danger()
                .lose(format!("It has {commits} that {compared} doesn't."))
                .note(format!("Until git cleans up, `{restore}` brings it back."))
                .command(command::write(&write))
        };
        let (this, name) = (self.clone(), name.to_owned());
        Form::new(format!("{name} isn't merged")).check(check).open(
            &self.repo,
            window,
            cx,
            move |_, _, _| {
                this.delete_now(&name, &target, true);
            },
        );
    }

    pub fn delete_remote_branch(&self, name: &RefName, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some((remote, branch)) = repo.on_remote(name) else {
            return;
        };
        // What goes is what the user sees there, and not what a fetch brings while they read.
        let Some(entry) = repo.find(name) else {
            return;
        };
        let lost = self.only_on(entry, cx).filter(|n| *n > 0);
        let at = entry.target.short(10).to_owned();
        let expected = entry.target.clone();
        let default = repo.is_default_branch(&remote, &branch);
        let local = repo.refs().and_then(|refs| {
            let tracks =
                |entry: &&RefEntry| entry.upstream.as_ref().is_some_and(|up| up.name == *name);
            refs.local.iter().find(tracks)
        });
        let kept = local.map(|entry| entry.name.short().to_owned());
        let push = PushRequest::DeleteBranch {
            remote: remote.clone(),
            branch: branch.clone(),
            expected,
        };
        let command = command::push(&push);
        let title = format!("Delete {branch} on {remote}");
        let check = move |_: &Answers, _: &App| {
            let mut verdict = Verdict::ready(format!("Delete on {remote}"))
                .danger()
                .command(command.clone())
                .lose(format!("Everyone who uses {remote} loses {branch} there."));
            if let Some(lost) = lost {
                verdict = verdict.lose(format!(
                    "{} on it, up to {at}, and on no other branch or tag here, will be lost.",
                    count(lost, "commit")
                ));
            }
            if default {
                verdict = verdict.warn(format!("{branch} looks like {remote}'s default branch."));
            }
            verdict.note(match &kept {
                Some(local) => format!("Your local branch {local} stays."),
                None => "You have no local branch that tracks it.".to_owned(),
            })
        };
        let this = self.clone();
        Form::new(title)
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.push_now(push.clone());
            });
    }

    /// Asks which remote-tracking branch this local one tracks.
    pub fn set_upstream(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let now = repo
            .local(name)
            .and_then(|entry| entry.upstream.as_ref())
            .map(|up| up.name.short().to_owned());
        let guess = now.clone().or_else(|| {
            let remote = repo.default_remote()?;
            let twin = format!("{remote}/{name}");
            repo.find(&RefName::new(format!("refs/remotes/{twin}")))
                .map(|_| twin)
        });
        let title = format!("Set the upstream of {name}");
        let write = {
            let (branch, had) = (name.to_owned(), now.is_some());
            move |upstream: &str| {
                (had || !upstream.is_empty()).then(|| LocalWrite::SetUpstream {
                    branch: branch.clone(),
                    upstream: (!upstream.is_empty())
                        .then(|| RefName::new(format!("refs/remotes/{upstream}"))),
                })
            }
        };
        let this = self.clone();
        let check = {
            let (this, write) = (this.clone(), write.clone());
            move |answers: &Answers, cx: &App| {
                let upstream = answers.text("upstream");
                let exists = this
                    .repo
                    .read(cx)
                    .find(&RefName::new(format!("refs/remotes/{upstream}")))
                    .is_some();
                let write = write(upstream);
                let button = if upstream.is_empty() && write.is_some() {
                    "Remove upstream"
                } else {
                    "Set upstream"
                };
                Verdict::ready(button)
                    .missing(write.is_none())
                    .problem(
                        "upstream",
                        (!upstream.is_empty() && !exists)
                            .then(|| format!("There is no remote-tracking branch {upstream}")),
                    )
                    .command(write.as_ref().and_then(command::write))
            }
        };
        let repo = self.repo.clone();
        Form::new(title)
            .about("Pull takes from it, push goes to it, and the sidebar counts against it.")
            .text(
                "upstream",
                "Remote-tracking branch",
                guess.unwrap_or_default(),
                "origin/main",
            )
            .suggest(move |cx| {
                let refs = repo.read(cx).refs();
                refs.map_or(&[][..], |refs| &refs.remote)
                    .iter()
                    .filter(|entry| entry.symref.is_none())
                    .map(|entry| entry.name.short().to_owned())
                    .collect()
            })
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                if let Some(write) = write(answers.text("upstream")) {
                    this.write(write);
                }
            });
    }

    /// Switches to what a ref names: a local branch, the local twin of a remote one, or a
    /// tag's commit, detached, after saying what that means.
    pub fn check_out(&self, name: &RefName, window: &mut Window, cx: &mut App) {
        if name.is_local_branch() {
            self.switch(name.short(), window, cx);
        } else if name.is_remote_branch() {
            self.switch_to_remote(name, window, cx);
        } else if let Some(entry) = self.repo.read(cx).find(name) {
            let commit = entry.peeled.as_ref().unwrap_or(&entry.target).clone();
            self.check_out_commit(commit, window, cx);
        }
    }

    /// Puts HEAD at this commit and on no branch, after saying what that means.
    pub fn check_out_commit(&self, commit: Oid, window: &mut Window, cx: &mut App) {
        let write = LocalWrite::SwitchDetached(commit.clone());
        let this = self.clone();
        let check = {
            let (this, write) = (this.clone(), write.clone());
            move |_: &Answers, cx: &App| {
                Verdict::ready("Check out commit")
                    .refusal(this.busy(cx))
                    .command(command::write(&write))
            }
        };
        Form::new(format!("Check out {}", commit.short(7)))
            .about(
                "HEAD will be detached: on this commit, and on no branch. To keep commits you \
                 make there, create a branch.",
            )
            .check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.write(write.clone());
            });
    }

    pub fn create_tag(&self, at: Option<Oid>, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(commit) = at.clone().or_else(|| repo.head().cloned()) else {
            self.tell("There is no commit to tag yet.", window, cx);
            return;
        };
        let remote = repo.default_remote();
        let this = self.clone();
        let make = move |answers: &Answers| LocalWrite::CreateTag {
            name: answers.text("name").to_owned(),
            at: at.clone(),
            message: answers.given("message"),
        };
        let check = {
            let (this, make) = (this.clone(), make.clone());
            move |answers: &Answers, cx: &App| {
                let name = answers.text("name");
                let refs = this.repo.read(cx).refs();
                let existing = refs.map_or(&[][..], |refs| &refs.tags);
                let problem = names::problem_with(name)
                    .or_else(|| names::clash(name, existing.iter().map(|tag| tag.name.short())));
                Verdict::ready(if answers.on("push") {
                    "Create and push"
                } else {
                    "Create tag"
                })
                .missing(name.is_empty())
                .problem("name", problem.filter(|_| !name.is_empty()))
                .note("With a message the tag is annotated: it keeps who made it, and when.")
                .command(command::write(&make(answers)).filter(|_| !name.is_empty()))
            }
        };
        let mut form = Form::new("Create tag")
            .about(format!("On commit {}.", commit.short(7)))
            .text("name", "Name", "", "v1.0.0")
            .text("message", "Message (optional)", "", "")
            .several_lines();
        if let Some(remote) = &remote {
            form = form.toggle("push", format!("Push it to {remote}"), false);
        }
        form.check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                let write = make(answers);
                if answers.on("push")
                    && let Some(remote) = &remote
                {
                    let push = PushRequest::Tag {
                        remote: remote.clone(),
                        tag: answers.text("name").to_owned(),
                    };
                    // A push runs beside Local write Jobs, so it has to wait for the tag.
                    this.after(JobKind::Write(write.clone()), move |this, _, _| {
                        this.push_now(push);
                    });
                }
                this.write(write);
            });
    }

    pub fn delete_tag(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(entry) = repo.find(&RefName::new(format!("refs/tags/{name}"))) else {
            return;
        };
        let annotated = entry.peeled.is_some();
        let remote = repo.default_remote();
        let write = LocalWrite::DeleteTag(name.to_owned());
        let shared = remote.clone();
        let check = {
            let write = write.clone();
            move |answers: &Answers, _: &App| {
                let mut verdict = Verdict::ready("Delete tag")
                    .danger()
                    .command(command::write(&write));
                if annotated {
                    verdict = verdict.lose("Its message goes with it. The commit stays.");
                } else {
                    verdict = verdict.note("The commit it is on stays.");
                }
                if answers.on("remote")
                    && let Some(remote) = &shared
                {
                    verdict = verdict.warn(format!("Everyone who uses {remote} loses it there."));
                }
                verdict
            }
        };
        let mut form = Form::new(format!("Delete tag {name}"));
        if let Some(remote) = &remote {
            form = form.toggle("remote", format!("Delete it on {remote} too"), false);
        }
        let (this, tag) = (self.clone(), name.to_owned());
        form.check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                this.write(write.clone());
                if answers.on("remote")
                    && let Some(remote) = &remote
                {
                    this.push_now(PushRequest::DeleteTag {
                        remote: remote.clone(),
                        tag: tag.clone(),
                    });
                }
            });
    }
}
