//! Push and pull.

use cairn_repo::{Head, Intent, JobKind, LocalWrite, PullMode, PushRequest, RefName};
use gpui::{App, SharedString, Window};

use super::dialogs::{Answers, Form, Verdict};
use super::{Operations, command, count, names, web};
use crate::settings::Settings;

impl Operations {
    /// Pushes HEAD's branch, asking where when it has no upstream.
    pub fn push(&self, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(refs) = repo.refs() else {
            return;
        };
        let name = match &refs.head {
            Head::Detached { .. } => {
                self.tell(
                    "HEAD is detached, so there is no branch to push. Create one here first.",
                    window,
                    cx,
                );
                return;
            }
            Head::Branch { name, target: None } => {
                let message = format!("{} has no commits to push yet.", name.short());
                self.tell(message, window, cx);
                return;
            }
            Head::Branch { name, .. } => name.short().to_owned(),
        };
        self.push_branch(&name, window, cx);
    }

    /// Pushes this local branch, asking where when it has no upstream on a remote.
    pub fn push_branch(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(entry) = repo.local(name) else {
            return;
        };
        let upstream = entry.upstream.as_ref().filter(|up| up.target.is_some());
        let Some((remote, to)) = upstream.and_then(|up| repo.on_remote(&up.name)) else {
            self.publish(name, window, cx);
            return;
        };
        // The user's own config may push the current branch elsewhere than its upstream.
        self.push_now(if repo.branch() == Some(name) {
            PushRequest::Configured
        } else {
            PushRequest::Branch {
                branch: name.to_owned(),
                remote,
                to,
                set_upstream: false,
                force_with_lease: false,
                tags: false,
            }
        });
    }

    /// Asks where a branch goes that is on no remote yet.
    fn publish(&self, name: &str, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let remotes = repo.remotes();
        if remotes.is_empty() {
            self.tell(
                format!("There is no remote to push {name} to. Add one first."),
                window,
                cx,
            );
            self.add_remote(window, cx);
            return;
        }
        let origin = remotes.iter().position(|name| name == "origin");
        let many = remotes.len() > 1;
        let title = if many {
            format!("Push {name}")
        } else {
            format!("Push {name} to {}", remotes[0])
        };
        let options: Vec<(SharedString, SharedString)> = remotes
            .iter()
            .map(|name| {
                let url = web::public_url(repo.remote_url(name).unwrap_or_default());
                (name.clone().into(), url.into())
            })
            .collect();
        let make = {
            let branch = name.to_owned();
            move |answers: &Answers| PushRequest::Branch {
                branch: branch.clone(),
                remote: remotes[answers.choice("remote")].clone(),
                to: answers.text("name").to_owned(),
                set_upstream: answers.on("upstream"),
                force_with_lease: false,
                tags: false,
            }
        };
        let mut form = Form::new(title).about(format!("{name} has no upstream yet."));
        if many {
            form = form.choice("remote", options, origin.unwrap_or(0));
        }
        let check = {
            let make = make.clone();
            move |answers: &Answers, _: &App| {
                let name = answers.text("name");
                Verdict::ready("Push")
                    .missing(name.is_empty())
                    .problem(
                        "name",
                        names::problem_with(name).filter(|_| !name.is_empty()),
                    )
                    .command((!name.is_empty()).then(|| command::push(&make(answers))))
            }
        };
        let this = self.clone();
        form.text("name", "Name on the remote", name, "")
            .toggle("upstream", "Set it as the upstream", true)
            .check(check)
            .open(&self.repo, window, cx, move |answers, _, _| {
                let push = make(answers);
                if let PushRequest::Branch {
                    branch, remote, to, ..
                } = &push
                {
                    let (branch, remote, to) = (branch.clone(), remote.clone(), to.clone());
                    this.after(JobKind::Push(push.clone()), move |this, window, cx| {
                        this.offer_pull_request(&branch, &remote, &to, window, cx);
                    });
                }
                this.push_now(push);
            });
    }

    /// Where a push of `branch` goes: the remote and the branch there.
    pub(super) fn push_target(
        &self,
        branch: &str,
        push: &PushRequest,
        cx: &App,
    ) -> Option<(String, String)> {
        if let PushRequest::Branch { remote, to, .. } | PushRequest::Overwrite { remote, to, .. } =
            push
        {
            return Some((remote.clone(), to.clone()));
        }
        let repo = self.repo.read(cx);
        repo.on_remote(&repo.local(branch)?.upstream.as_ref()?.name)
    }

    /// Asks first, and once more loudly for a default branch, then replaces what the remote has.
    pub(super) fn force_push(
        &self,
        branch: &str,
        remote: &str,
        to: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let repo = self.repo.read(cx);
        let default = repo.is_default_branch(remote, to);
        let behind = repo
            .local(branch)
            .and_then(|entry| repo.count(entry))
            .map(|count| count.behind)
            .filter(|n| *n > 0);
        let there = format!("{remote}/{to}");
        // What is confirmed here is the loss of what the user can see, so the push holds only
        // while the remote is still there.
        let seen = repo.find(&RefName::new(format!("refs/remotes/{there}")));
        let Some(expected) = seen.map(|entry| entry.target.clone()) else {
            self.tell(
                format!("Cairn hasn't seen {there} yet. Fetch first."),
                window,
                cx,
            );
            return;
        };
        let at = expected.short(7).to_owned();
        let push = PushRequest::Overwrite {
            branch: branch.to_owned(),
            remote: remote.to_owned(),
            to: to.to_owned(),
            expected,
        };
        let command = command::push(&push);
        let mut form = Form::new(format!("Replace {there} with your {branch}"));
        if default {
            form = form.toggle(
                "default",
                format!("Yes, rewrite {to}, which others build on"),
                false,
            );
        }
        let (branch, to) = (branch.to_owned(), to.to_owned());
        let check = move |answers: &Answers, _: &App| {
            let lost = match behind {
                Some(n) => format!(
                    "{} on {there} that {branch} doesn't have",
                    count(n, "commit")
                ),
                None => format!("Commits on {there} that {branch} doesn't have"),
            };
            let mut verdict = Verdict::ready("Force with lease")
                .danger()
                .missing(default && !answers.on("default"))
                .lose(format!("{lost} will be gone from it, for everyone."));
            if default {
                verdict = verdict.warn(format!("{to} looks like the default branch."));
            }
            verdict
                .note(format!("git refuses if {there} isn't at {at} any more."))
                .command(command.clone())
        };
        let this = self.clone();
        form.check(check)
            .open(&self.repo, window, cx, move |_, _, _| {
                this.push_now(push.clone());
            });
    }

    /// Pushes this tag to a remote.
    pub fn push_tag(&self, remote: &str, tag: &str) {
        self.push_now(PushRequest::Tag {
            remote: remote.to_owned(),
            tag: tag.to_owned(),
        });
    }

    /// Pulls as the settings say.
    pub fn pull(&self, window: &mut Window, cx: &mut App) {
        self.pull_as(Settings::get(cx).pull_mode, window, cx);
    }

    /// Pulls this once in this way, asking for an upstream when there is none.
    pub fn pull_as(&self, mode: PullMode, window: &mut Window, cx: &mut App) {
        let repo = self.repo.read(cx);
        let Some(refs) = repo.refs() else {
            return;
        };
        let Head::Branch { name, .. } = &refs.head else {
            self.tell(
                "HEAD is detached, so there is no branch to pull into.",
                window,
                cx,
            );
            return;
        };
        let name = name.short().to_owned();
        let upstream = repo.local(&name).and_then(|entry| entry.upstream.as_ref());
        match upstream.map(|up| (up.name.short().to_owned(), up.target.is_some())) {
            Some((_, true)) => self.send(Intent::Pull(mode)),
            Some((gone, false)) => {
                let message = format!("{gone}, the upstream of {name}, is gone from the remote.");
                self.tell(message, window, cx);
            }
            None => self.set_upstream(&name, window, cx),
        }
    }

    /// Brings HEAD up to an upstream that is fetched already.
    pub(super) fn integrate(&self, mode: PullMode) {
        self.write(LocalWrite::IntegrateUpstream(mode));
    }
}
