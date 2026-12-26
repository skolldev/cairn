//! The press that makes a pull request: what stands in its way, the push that comes first, and what
//! git and the forge say to it.

use cairn_forge::{NewPull, Problem, Repository};
use cairn_repo::{AuthFailureKind, Intent, JobKind, JobSnapshot, JobState, PushRequest};
use gpui::{Context, SharedString, Window};

use super::route::Push;
use super::{Failure, Going, NewPullView, Page, Plan, Step};
use crate::pulls::Done;
use crate::pulls::kept::{self, Kept};

impl NewPullView {
    /// Why it can't be made now, if it can't. Said beside the button.
    pub(super) fn refusal(&self, plan: &Plan, cx: &gpui::App) -> Option<SharedString> {
        let page = self.page()?;
        let into = &plan.into.repository;
        if self.existing(plan, cx).is_some() {
            return Some("It has a pull request already".into());
        }
        if self.is_itself(plan) {
            return Some("A branch can't go into itself".into());
        }
        if plan.from.is_none() {
            return Some(format!("Fetch {}/{} first", plan.into.remote, plan.target).into());
        }
        if let Some(Ok(commits)) = &page.commits
            && commits.commits.is_empty()
        {
            return Some("There is nothing to open one for".into());
        }
        if self.signed_out(into, cx).is_some() {
            return Some(format!("Sign in to {} first", into.site.name()).into());
        }
        if page.title.read(cx).value().trim().is_empty() {
            return Some("It needs a title".into());
        }
        None
    }

    pub(super) fn is_itself(&self, plan: &Plan) -> bool {
        plan.into.remote == plan.route.from.remote && plan.target == plan.route.name
    }

    /// The open pull request that is what this one would be.
    pub(super) fn existing<'a>(
        &self,
        plan: &Plan,
        cx: &'a gpui::App,
    ) -> Option<&'a cairn_forge::Pull> {
        let pulls = self.pulls.read(cx);
        let id = (plan.route.open(pulls))
            .find(|pull| {
                pull.id.repository == plan.into.repository && pull.target.name == plan.target
            })?
            .id
            .clone();
        pulls.find(&id)
    }

    /// What the forge says when nobody is signed in to it.
    pub(super) fn signed_out(
        &self,
        repository: &Repository,
        cx: &gpui::App,
    ) -> Option<Option<String>> {
        match self.pulls.read(cx).choices(repository)? {
            Err(Problem::SignIn(said)) => Some(said.clone()),
            _ => None,
        }
    }

    /// Makes the pull request, after a push if one is needed.
    pub(super) fn create(&mut self, cx: &mut Context<Self>) {
        let Ok(plan) = self.plan(cx) else {
            return;
        };
        let refused = self.refusal(&plan, cx).is_some();
        let (Some(page), Some(branch)) = (self.page(), self.branch()) else {
            return;
        };
        if refused || page.going.is_some() {
            return;
        }
        let new = NewPull {
            title: page.title.read(cx).value().trim().to_owned(),
            body: page.body.read(cx).value().trim_end().to_owned(),
            source: plan.route.source(&plan.into.repository),
            target: plan.target.clone(),
            draft: page.draft,
            reviewers: page.reviewers.clone(),
        };
        let repository = plan.into.repository.clone();
        let step = if plan.push == Push::Needed {
            let repo = self.operations.repo().read(cx);
            let upstream = repo.local(branch).and_then(|entry| entry.upstream.as_ref());
            // Never with force: what the remote has and this doesn't is somebody's work.
            let push = PushRequest::Branch {
                branch: branch.to_owned(),
                remote: plan.route.from.remote.clone(),
                to: plan.route.name.clone(),
                set_upstream: upstream.is_none_or(|upstream| upstream.target.is_none()),
                force_with_lease: false,
                tags: false,
            };
            self.operations.send(Intent::Push(push.clone()));
            Step::Pushing {
                push,
                after: self.last_job,
                progress: None,
            }
        } else {
            Step::Opening(
                self.pulls
                    .update(cx, |pulls, cx| pulls.open(&repository, new.clone(), cx)),
            )
        };
        if let Some(page) = self.page_mut() {
            page.failure = None;
            page.going = Some(Going {
                new,
                repository,
                step,
            });
        }
        cx.notify();
    }

    /// A Job of the tab, such as the push that comes first. Returns whether this view says itself
    /// what became of it.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) -> bool {
        let newest = self.last_job.is_none_or(|last| job.id > last);
        if newest {
            self.last_job = Some(job.id);
        }
        if let (JobKind::AddToken { .. }, JobState::Done(Ok(()))) = (&job.kind, &job.state)
            && self.current.is_some()
        {
            self.pulls.update(cx, |pulls, cx| pulls.signed_in(cx));
        }
        let pushed = |page: &Page| {
            page.going.as_ref().is_some_and(|going| match &going.step {
                Step::Pushing { push, after, .. } => {
                    job.kind == JobKind::Push(push.clone())
                        && after.is_none_or(|after| job.id > after)
                }
                Step::Opening(_) => false,
            })
        };
        let current = self.current.clone();
        let mut pages = self.pages.iter_mut();
        let Some((key, page)) = pages.find(|(key, page)| key.0 == job.workdir && pushed(page))
        else {
            return false;
        };
        let seen = current.as_ref() == Some(key);
        let failed = match &job.state {
            JobState::Queued | JobState::Running => {
                if let Some(Going {
                    step: Step::Pushing { progress, .. },
                    ..
                }) = &mut page.going
                {
                    *progress = job.progress.clone().map(Into::into);
                }
                cx.notify();
                return seen;
            }
            JobState::Done(Ok(())) => {
                if let Some(going) = &mut page.going {
                    let (repository, new) = (going.repository.clone(), going.new.clone());
                    let ticket =
                        (self.pulls).update(cx, |pulls, cx| pulls.open(&repository, new, cx));
                    going.step = Step::Opening(ticket);
                }
                None
            }
            JobState::Done(Err(error)) => {
                let auth = job.auth_failure().filter(|failure| {
                    matches!(
                        failure.kind,
                        AuthFailureKind::NoCredentials | AuthFailureKind::Rejected
                    )
                });
                Some(Failure {
                    title: "git couldn't push the branch".into(),
                    said: error.trim().to_owned().into(),
                    token_for: auth.and_then(|failure| failure.url),
                })
            }
            JobState::Stopped => Some(Failure {
                title: "The push was stopped".into(),
                said: "There is no pull request yet.".into(),
                token_for: None,
            }),
        };
        if failed.is_some() {
            page.going = None;
            page.failure = failed;
        }
        cx.notify();
        // On another page nobody would see it.
        seen
    }

    /// The forge has answered.
    pub(super) fn done(&mut self, done: &Done, window: &mut Window, cx: &mut Context<Self>) {
        let Done::Opened { ticket, result, .. } = done else {
            return;
        };
        let is_it = |page: &Page| {
            let step = page.going.as_ref().map(|going| &going.step);
            matches!(step, Some(Step::Opening(own)) if own == ticket)
        };
        let Some(key) = (self.pages.iter())
            .find(|(_, page)| is_it(page))
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        match result {
            Ok(pull) => {
                self.pages.remove(&key);
                kept::change(&key, cx, |kept| *kept = Kept::default());
                if self.current.as_ref() == Some(&key) {
                    self.current = None;
                    self.operations.show_pull(pull.clone(), cx);
                } else {
                    self.operations.offer_to_show(pull.clone(), window, cx);
                }
            }
            Err(problem) => {
                let Some(page) = self.pages.get_mut(&key) else {
                    return;
                };
                let going = page.going.take();
                let site = going.map(|going| going.repository);
                let name = site.as_ref().map_or("The forge", |on| on.site.name());
                page.failure = Some(Failure {
                    title: match problem {
                        Problem::Offline(_) => format!("{name} didn't answer"),
                        Problem::SignIn(_) => format!("You aren't signed in to {name}"),
                        _ => format!("{name} didn't open it"),
                    }
                    .into(),
                    said: problem.to_string().into(),
                    token_for: (matches!(problem, Problem::SignIn(_) | Problem::Forbidden(_)))
                        .then(|| site.map(|on| on.clone_url()))
                        .flatten(),
                });
                if self.current.as_ref() != Some(&key) {
                    let said = format!("There is no pull request of {} yet: {problem}", key.1);
                    self.operations.tell(said, window, cx);
                }
            }
        }
        cx.notify();
    }
}
