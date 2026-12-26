//! Switching to a pull request's branch, from its review.

use cairn_forge::{Pull, PullState};
use cairn_repo::{Intent, JobKind, LocalWrite, RefName};
use gpui::{App, Window};

use super::{Operations, names};

impl Operations {
    /// Switches to the branch of a pull request on `remote`. As with every other switch, git
    /// refuses to overwrite uncommitted changes, and the way on is offered then.
    ///
    /// `here` says that the pull request's commits are in the repository.
    pub fn check_out_pull(
        &self,
        pull: &Pull,
        remote: &str,
        here: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(reason) = self.busy(cx) {
            self.tell(reason, window, cx);
            return;
        }
        let repo = self.repo.read(cx);
        let there = tracking(pull, remote);
        let known = repo.find(&there).map(|entry| entry.target.clone());
        let gone = known.is_none() && pull.state != PullState::Open;
        if pull.source.fork.is_some() || gone {
            // The remote has no branch of it to follow.
            if here {
                self.branch_at_head(pull, window, cx);
            } else {
                let wait = "The commits aren't here yet. Try again in a moment.";
                self.tell(wait, window, cx);
            }
            return;
        }
        // One of the same name that follows nothing: git wouldn't make another.
        let own = repo.local(&pull.source.name);
        if own.is_some_and(|own| own.upstream.is_none()) {
            self.switch(&pull.source.name, window, cx);
        } else if known.as_ref() == Some(&pull.source.oid) {
            self.switch_to_remote(&there, window, cx);
        } else {
            self.after(JobKind::Fetch, move |this, window, cx| {
                this.switch_to_remote(&there, window, cx);
            });
            self.send(Intent::Fetch);
        }
    }

    /// Switches to a local branch at the pull request's head: the one that is there already, or a
    /// new one under the first name that is free.
    fn branch_at_head(&self, pull: &Pull, window: &mut Window, cx: &mut App) {
        let head = &pull.source.oid;
        let refs = self.repo.read(cx).refs();
        let local = refs.map_or(&[][..], |refs| &refs.local);
        for name in local_names(pull) {
            let taken = local.iter().find(|entry| entry.name.short() == name);
            if taken.is_some_and(|entry| entry.target == *head) {
                self.switch(&name, window, cx);
                return;
            }
            let others = local.iter().map(|entry| entry.name.short());
            if names::problem_with(&name).is_none() && names::clash(&name, others).is_none() {
                self.write(LocalWrite::CreateBranch {
                    name,
                    at: Some(head.to_string()),
                    switch: true,
                });
                return;
            }
        }
        let name = &pull.source.name;
        let message = format!("There is another {name} here already. Rename it, and try again.");
        self.tell(message, window, cx);
    }

    /// Whether HEAD is on the branch of this pull request.
    pub fn is_on_pull(&self, pull: &Pull, remote: &str, cx: &App) -> bool {
        let repo = self.repo.read(cx);
        let Some(entry) = repo.head_entry() else {
            return false;
        };
        let there = tracking(pull, remote);
        let follows = |name: &RefName| pull.source.fork.is_none() && *name == there;
        let named = local_names(pull).any(|name| name == entry.name.short());
        (entry.upstream.as_ref()).is_some_and(|upstream| follows(&upstream.name))
            || named && entry.target == pull.source.oid
    }
}

/// The remote-tracking branch of a pull request that comes from its own repository.
fn tracking(pull: &Pull, remote: &str) -> RefName {
    RefName::new(format!("refs/remotes/{remote}/{}", pull.source.name))
}

/// What a local branch of it may be called, the best first. A fork's is often `main`.
fn local_names(pull: &Pull) -> impl Iterator<Item = String> {
    let name = &pull.source.name;
    let owned = (pull.source.fork.as_ref()).map(|fork| format!("{fork}/{name}"));
    let numbered = format!("pull/{}", pull.id.number);
    [Some(name.clone()), owned, Some(numbered)]
        .into_iter()
        .flatten()
}
