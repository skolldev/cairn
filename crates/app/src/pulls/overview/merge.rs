//! The end of a pull request: how it goes in, what its commit says, and what stops it. Or that it
//! is closed, or no draft any more.

use std::sync::Arc;

use cairn_forge::{Change, CheckState, Checks, Details, MergeMethod, Merging, PullState, Site};
use cairn_repo::Oid;
use gpui::{
    AnyElement, App, Context, Entity, Focusable as _, IntoElement, ParentElement, Styled, Window,
    div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{IndentInline, OutdentInline, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Disableable as _, Sizable as _, h_flex, v_flex};

use super::{Overview, Page, Spot, field, parts};
use crate::actions;
use crate::icons::IconName;
use crate::pulls::kit;
use crate::pulls::markdown::without_pictures;
use crate::theme::ActivePalette;

/// What the user has said of the merge so far.
pub(super) struct MergeForm {
    /// Its message is in view, and one more press does it.
    pub open: bool,
    /// The repository's own choice, unless the user made another.
    method: Option<MergeMethod>,
    pub message: Entity<TextareaState>,
    /// What Cairn put into the message. Anything else in it the user wrote.
    filled: String,
    delete_branch: bool,
    /// The head it was opened for, and the branch it goes into.
    pub of: Option<(Oid, String)>,
}

impl MergeForm {
    pub fn new(window: &mut Window, cx: &mut Context<Overview>) -> Self {
        Self {
            open: false,
            method: None,
            message: field("", "The commit's message", window, cx),
            filled: String::new(),
            delete_branch: false,
            of: None,
        }
    }
}

/// Whether it can go in.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Way {
    /// Why it can't.
    pub stop: Option<String>,
    /// What to think of before it does.
    pub warn: Vec<String>,
}

/// What stops it, the first thing to do about it first, and what only speaks against it.
pub(super) fn way(details: &Details) -> Way {
    let pull = &details.pull;
    let mut way = Way::default();
    let required = |state: CheckState| {
        (details.checks.iter()).find(|check| check.required && check.state == state)
    };
    let must = (pull.reviewers.iter()).find(|reviewer| {
        reviewer.required && !reviewer.verdict.is_some_and(|verdict| verdict.approves())
    });
    way.stop = if pull.draft {
        Some("It is still a draft.".to_owned())
    } else if pull.merging == Merging::Conflicts {
        Some(format!("It conflicts with {}.", pull.target.name))
    } else if let Some(check) = required(CheckState::Failed) {
        Some(format!("“{}” has to pass first.", check.name))
    } else if let Some(missing) = pull.approvals_missing.filter(|missing| *missing > 0) {
        Some(match missing {
            1 => "It needs 1 more approval.".to_owned(),
            n => format!("It needs {n} more approvals."),
        })
    } else if let Some(reviewer) = must {
        Some(match reviewer.person.you {
            true => "You have to approve it first.".to_owned(),
            false => format!("{} has to approve it first.", reviewer.person.name),
        })
    } else if let Some(check) = required(CheckState::Running).or(required(CheckState::Waiting)) {
        Some(format!("“{}” isn't done yet.", check.name))
    } else {
        details.blocked.clone()
    };
    let Checks {
        failed, running, ..
    } = pull.checks.unwrap_or_default();
    let mut warn = |many: u32, one: &str, more: &str| match many {
        0 => {}
        1 => way.warn.push(format!("1 {one}.")),
        n => way.warn.push(format!("{n} {more}.")),
    };
    warn(failed, "check failed", "checks failed");
    warn(
        running,
        "check is still running",
        "checks are still running",
    );
    warn(
        pull.unresolved.unwrap_or(0),
        "thread is open",
        "threads are open",
    );
    let blocks = (pull.reviewers.iter())
        .find(|reviewer| reviewer.verdict.is_some_and(|verdict| verdict.blocks()));
    if let Some(reviewer) = blocks {
        way.warn.push(format!(
            "{} asked for changes.",
            kit::name_first(&reviewer.person)
        ));
    }
    way
}

/// The message such a commit has on this forge, if the method makes one.
pub(super) fn message(method: MergeMethod, details: &Details) -> Option<String> {
    let pull = &details.pull;
    let (title, number, source) = (&pull.title, pull.id.number, &pull.source.name);
    let subject = match (pull.id.repository.site, method) {
        (_, MergeMethod::Rebase) => return None,
        (Site::AzureDevOps, _) => format!("Merged PR {number}: {title}"),
        (_, MergeMethod::Squash) => format!("{title} (#{number})"),
        (Site::GitHub, _) => format!("Merge pull request #{number} from {source}"),
        (Site::Forgejo, _) => format!(
            "Merge pull request '{title}' (#{number}) from {source} into {}",
            pull.target.name
        ),
    };
    // A squash is all that is left of its commits, so it says all of it. A merge has them.
    let body = match (pull.id.repository.site, method) {
        (_, MergeMethod::Squash) => without_pictures(&details.body).trim().to_owned(),
        (Site::GitHub, _) => title.clone(),
        _ => String::new(),
    };
    Some(match body.is_empty() {
        true => subject,
        false => format!("{subject}\n\n{body}"),
    })
}

fn name_of(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Merge",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
        MergeMethod::RebaseMerge => "Rebase, then merge",
    }
}

fn does(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "All its commits, and a merge commit",
        MergeMethod::Squash => "One commit with all of it",
        MergeMethod::Rebase => "Its commits on top, and no merge commit",
        MergeMethod::RebaseMerge => "Its commits on top, and a merge commit",
    }
}

impl Overview {
    /// The foot of the column: the one thing to do next, and what else ends it.
    pub(super) fn merging(
        &mut self,
        details: &Arc<Details>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        let is_in = details.pull.state == PullState::Merged || page.landed.is_some();
        let foot = v_flex()
            .debug_selector(|| "pull:end".to_owned())
            .px(px(20.))
            .py(px(16.))
            .gap(px(10.));
        if is_in {
            // What went wrong with an earlier try is over. That it left the branch there isn't.
            let left = page.problems.get(&Spot::Merge);
            let left = left.filter(|problem| problem.is_merged());
            let left = left.map(|p| parts::problem("pull:merge:problem", p, cx));
            return foot
                .children(left)
                .child(self.next(details, cx))
                .into_any_element();
        }
        let state = page.problems.get(&Spot::State).cloned();
        let state = state.map(|p| parts::problem("pull:state:problem", &p, cx));
        if details.pull.state == PullState::Closed {
            return foot
                .child(self.closed(details, cx))
                .children(state)
                .into_any_element();
        }
        let main = if details.pull.draft && details.permissions.edit {
            self.draft(cx)
        } else if details.permissions.merge.is_empty() {
            parts::small(cx)
                .child("Somebody who may write to the repository merges it.")
                .into_any_element()
        } else if page.merge.open {
            self.merge_form(details, window, cx)
        } else {
            self.merge_button(details, cx)
        };
        foot.child(main)
            .children(state)
            .when(
                details.permissions.edit && !Self::merge_open(self, cx),
                |foot| foot.child(self.other_ends(details, cx)),
            )
            .into_any_element()
    }

    fn merge_open(&self, cx: &App) -> bool {
        self.shown(cx).is_some_and(|(page, _)| page.merge.open)
    }

    fn method(page: &Page, details: &Details) -> MergeMethod {
        let ways = &details.permissions.merge;
        let chosen = page.merge.method.filter(|method| ways.contains(method));
        chosen
            .or(ways.first().copied())
            .unwrap_or(MergeMethod::Merge)
    }

    fn merge_button(&self, details: &Arc<Details>, cx: &mut Context<Self>) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        let palette = cx.palette().clone();
        let method = Self::method(page, details);
        let way = way(details);
        let problem = page.problems.get(&Spot::Merge).cloned();
        let ready = details.pull.is_ready();
        let stopped = way.stop.is_some();
        let itself = (details.pull.auto_merge)
            .then(|| "It goes in by itself once everything is there.".to_owned());
        let says = way.stop.or_else(|| {
            let says: Vec<String> = itself.into_iter().chain(way.warn).collect();
            (!says.is_empty()).then(|| says.join(" "))
        });
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(4.))
                    .child(
                        Button::new("merge")
                            .debug_selector(move || {
                                format!("pull:merge:{}", if stopped { "stopped" } else { "ready" })
                            })
                            .flex_1()
                            .min_w_0()
                            .icon(IconName::GitMerge)
                            .label(format!("{}…", name_of(method)))
                            .when(ready && !stopped, |button| button.primary())
                            .disabled(stopped)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_merge(window, cx);
                            })),
                    )
                    .when(details.permissions.merge.len() > 1, |line| {
                        line.child(self.methods(details, method, cx))
                    }),
            )
            .children(says.map(|says| {
                parts::small(cx)
                    .debug_selector(|| "pull:merge:says".to_owned())
                    .when(stopped, |line| line.text_color(palette.quiet()))
                    .child(says)
            }))
            .children(problem.map(|p| parts::problem("pull:merge:problem", &p, cx)))
            .into_any_element()
    }

    /// The ways it may go in, each with what it does.
    fn methods(
        &self,
        details: &Arc<Details>,
        chosen: MergeMethod,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let ways = details.permissions.merge.clone();
        Button::new("merge-methods")
            .debug_selector(|| "pull:merge:methods".to_owned())
            .icon(IconName::ChevronDown)
            .tooltip("How it goes in")
            .dropdown_menu_with_anchor(gpui::Anchor::BottomRight, move |menu, _, _| {
                ways.iter().fold(menu, |menu, method| {
                    let (this, method) = (this.clone(), *method);
                    menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            v_flex()
                                .debug_selector(move || format!("pull:method:{method:?}"))
                                .py(px(4.))
                                .child(name_of(method))
                                .child(parts::small(cx).child(does(method)))
                        })
                        .accessibility_label(name_of(method))
                        .checked(method == chosen)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |view, cx| {
                                if let Some(page) = view.page(cx) {
                                    page.merge.method = Some(method);
                                }
                                view.fill_message(window, cx);
                                cx.notify();
                            });
                        }),
                    )
                })
            })
    }

    /// Writes the message that fits, unless the user has written one.
    fn fill_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((page, details)) = self.shown(cx) else {
            return;
        };
        let written = page.merge.message.read(cx).value();
        if *written != page.merge.filled {
            return;
        }
        let text = message(Self::method(page, details), details).unwrap_or_default();
        let field = page.merge.message.clone();
        field.update(cx, |field, cx| {
            field.set_value(text.clone(), window, cx);
        });
        if let Some(page) = self.page(cx) {
            page.merge.filled = text;
        }
    }

    fn open_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill_message(window, cx);
        let deletes = self.deletes_branch;
        let of = self.shown(cx).map(|(_, details)| {
            let pull = &details.pull;
            (pull.source.oid.clone(), pull.target.name.clone())
        });
        let Some(page) = self.page(cx) else {
            return;
        };
        page.merge.open = true;
        page.merge.of = of;
        page.merge.delete_branch = deletes;
        page.problems.remove(&Spot::Merge);
        let field = page.merge.message.clone();
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    fn cancel_merge(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self
            .page(cx)
            .filter(|page| !Self::is_busy(page, Spot::Merge))
        {
            page.merge.open = false;
        }
        cx.notify();
    }

    fn merge(&mut self, cx: &mut Context<Self>) {
        let Some((page, details)) = self.shown(cx) else {
            return;
        };
        if Self::is_busy(page, Spot::Merge) || way(details).stop.is_some() {
            return;
        }
        let method = Self::method(page, details);
        let written = page.merge.message.read(cx).value().trim().to_owned();
        let makes_commit = method != MergeMethod::Rebase;
        let can_delete = details.permissions.delete_branch;
        let delete_branch = can_delete && page.merge.delete_branch;
        let change = Change::Merge {
            method,
            message: Some(written).filter(|text| makes_commit && !text.is_empty()),
            delete_branch,
            head: details.pull.source.oid.clone(),
        };
        if can_delete {
            self.deletes_branch = delete_branch;
        }
        self.send(change, cx);
    }

    /// What the commit will say, and the press that does it.
    fn merge_form(
        &self,
        details: &Arc<Details>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        let palette = cx.palette().clone();
        let pull = &details.pull;
        let method = Self::method(page, details);
        let busy = Self::is_busy(page, Spot::Merge);
        let problem = page.problems.get(&Spot::Merge).cloned();
        let Way { stop, warn } = way(details);
        let against = !warn.is_empty();
        let says = stop.clone().or_else(|| against.then(|| warn.join(" ")));
        let message = page.merge.message.clone();
        let deletes = page.merge.delete_branch;
        v_flex()
            .debug_selector(|| "pull:merge:form".to_owned())
            .gap(px(12.))
            .on_action(cx.listener(|view, _: &actions::Commit, _, cx| view.merge(cx)))
            // The first one only thinks better of it. What was written stays.
            .on_action(cx.listener(|view, _: &actions::CloseFile, window, cx| {
                view.cancel_merge(cx);
                window.focus(&view.back, cx);
            }))
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .child(match method {
                MergeMethod::Rebase => parts::small(cx)
                    .child(format!(
                        "Its commits go on top of {} as they are, each with its own message.",
                        pull.target.name
                    ))
                    .into_any_element(),
                _ => parts::area(&message, cx).disabled(busy).into_any_element(),
            })
            .when(details.permissions.delete_branch, |form| {
                form.child(
                    div()
                        .debug_selector(|| "pull:merge:delete-branch".to_owned())
                        .child(
                            Checkbox::new("delete-branch")
                                .small()
                                .label(format!(
                                    "Delete {} on {}",
                                    pull.source.name,
                                    pull.id.repository.site.name()
                                ))
                                .checked(deletes)
                                .disabled(busy)
                                .on_change(cx.listener(|view, on, _, cx| {
                                    if let Some(page) = view.page(cx) {
                                        page.merge.delete_branch = *on;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
            })
            .children(says.map(|says| {
                h_flex()
                    .debug_selector(|| "pull:merge:warns".to_owned())
                    .items_start()
                    .gap(px(6.))
                    .child(
                        div()
                            .pt(px(2.))
                            .child(kit::icon(IconName::TriangleAlert, palette.warning)),
                    )
                    .child(div().min_w_0().child(says))
            }))
            .children(problem.map(|p| parts::problem("pull:merge:problem", &p, cx)))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("merge-cancel")
                            .debug_selector(|| "pull:merge:cancel".to_owned())
                            .ghost()
                            .label("Cancel")
                            .disabled(busy)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.cancel_merge(cx);
                                window.focus(&view.back, cx);
                            })),
                    )
                    .child(
                        Button::new("merge-now")
                            .debug_selector(|| "pull:merge:now".to_owned())
                            .flex_1()
                            .min_w_0()
                            .label(match (busy, against) {
                                (true, _) => "Merging…",
                                (_, true) => "Merge anyway",
                                _ => name_of(method),
                            })
                            .loading(busy)
                            .disabled(busy || stop.is_some())
                            .map(|button| match against {
                                true => button.danger(),
                                false => button.primary(),
                            })
                            .on_click(cx.listener(|view, _, _, cx| view.merge(cx))),
                    ),
            )
            .into_any_element()
    }

    fn draft(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("ready")
            .debug_selector(|| "pull:ready".to_owned())
            .primary()
            .w_full()
            .label("Ready for review")
            .on_click(cx.listener(|view, _, _, cx| view.send(Change::SetDraft(false), cx)))
            .into_any_element()
    }

    /// Back to a draft, or not at all.
    fn other_ends(&self, details: &Arc<Details>, cx: &mut Context<Self>) -> AnyElement {
        let asks = self.shown(cx).is_some_and(|(page, _)| page.closing);
        let quiet = |id: &'static str, label: &'static str| {
            Button::new(id)
                .debug_selector(move || format!("pull:{id}"))
                .xsmall()
                .label(label)
        };
        let ask = |closing: bool| {
            cx.listener(move |view: &mut Self, _: &gpui::ClickEvent, _, cx| {
                if let Some(page) = view.page(cx) {
                    page.closing = closing;
                }
                cx.notify();
            })
        };
        if asks {
            return h_flex()
                .h(px(20.))
                .gap(px(4.))
                .child(parts::small(cx).flex_1().child("Close it without merging?"))
                .child(quiet("keep-open", "Keep").ghost().on_click(ask(false)))
                .child(quiet("close-now", "Close").danger().on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, _, cx| {
                        // The second press of a double click on the button that asked.
                        if event.click_count() > 1 {
                            return;
                        }
                        if let Some(page) = view.page(cx) {
                            page.closing = false;
                        }
                        view.send(Change::Close, cx);
                    },
                )))
                .into_any_element();
        }
        let muted = cx.palette().muted;
        h_flex()
            .h(px(20.))
            .mx(px(-4.))
            .justify_between()
            .text_color(muted)
            .child(match details.pull.draft {
                true => div().into_any_element(),
                false => quiet("make-draft", "Make it a draft")
                    .ghost()
                    .text_color(muted)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.send(Change::SetDraft(true), cx);
                    }))
                    .into_any_element(),
            })
            .child(
                quiet("close", "Close without merging")
                    .ghost()
                    .text_color(muted)
                    .on_click(ask(true)),
            )
            .into_any_element()
    }

    fn closed(&self, details: &Arc<Details>, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap(px(8.))
            .child(parts::heading("Closed without merging"))
            .when(details.permissions.edit, |foot| {
                foot.child(
                    Button::new("reopen")
                        .debug_selector(|| "pull:reopen".to_owned())
                        .w_full()
                        .label("Reopen")
                        .on_click(cx.listener(|view, _, _, cx| view.send(Change::Reopen, cx))),
                )
            })
            .into_any_element()
    }

    /// It is in: on to the next one, and away with what is left of this one here.
    fn next(&self, details: &Arc<Details>, cx: &mut Context<Self>) -> AnyElement {
        let pull = &details.pull;
        let repo = self.operations.repo().read(cx);
        let (branch, target) = (pull.source.name.clone(), pull.target.name.clone());
        let is_here = pull.source.fork.is_none() && repo.local(&branch).is_some();
        let label = match repo.branch() == Some(&branch) {
            true => format!("Switch to {target} and delete {branch}…"),
            false => format!("Delete {branch} here…"),
        };
        v_flex()
            .gap(px(8.))
            .child(
                Button::new("back")
                    .debug_selector(|| "pull:back".to_owned())
                    .primary()
                    .w_full()
                    .label("Back to the pull requests")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(actions::PullRequests), cx);
                    }),
            )
            .when(is_here, |foot| {
                foot.child(
                    Button::new("tidy")
                        .debug_selector(|| "pull:tidy".to_owned())
                        .w_full()
                        .min_w_0()
                        .label(label)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.leave_branch(branch.clone(), target.clone(), window, cx);
                        })),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use cairn_forge::{Check, Located, Repository, Reviewer, Verdict, fake};

    use super::*;

    fn details(url: &str) -> Details {
        let Some(Located::On(repository)) = Repository::locate(url) else {
            panic!("{url} is on a forge");
        };
        let mut details = fake::details(fake::pull(&repository, 12, "Place a stone", "mira"));
        details.body =
            "Why.\n\n![A stone](https://x.example/a.png)\n<!-- template -->\n".to_owned();
        details
    }

    fn on_github() -> Details {
        details("https://github.com/acme/harbor.git")
    }

    #[test]
    fn a_message_is_the_forges_own_and_a_squash_says_all_of_it() {
        let says = |url, method| message(method, &details(url)).unwrap_or_default();
        let github = "https://github.com/acme/harbor.git";
        assert_eq!(
            says(github, MergeMethod::Squash),
            "Place a stone (#12)\n\nWhy.\n\n[A stone](https://x.example/a.png)"
        );
        assert_eq!(
            says(github, MergeMethod::Merge),
            "Merge pull request #12 from place-a-stone\n\nPlace a stone"
        );
        assert_eq!(
            says(
                "https://dev.azure.com/acme/Lantern/_git/lantern",
                MergeMethod::RebaseMerge
            ),
            "Merged PR 12: Place a stone"
        );
        assert_eq!(
            says("https://codeberg.org/acme/quill.git", MergeMethod::Merge),
            "Merge pull request 'Place a stone' (#12) from place-a-stone into main"
        );
        assert_eq!(message(MergeMethod::Rebase, &on_github()), None);
    }

    #[test]
    fn what_a_forge_would_refuse_stops_it_and_the_rest_only_warns() {
        let mut details = on_github();
        assert_eq!(way(&details), Way::default());

        let check = |required| Check {
            name: "test".to_owned(),
            state: CheckState::Failed,
            summary: None,
            url: None,
            started: None,
            ended: None,
            required,
        };
        details.checks = vec![check(false)];
        details.pull.checks = Some(Checks {
            failed: 1,
            ..Checks::default()
        });
        details.pull.unresolved = Some(2);
        details.pull.reviewers = vec![Reviewer {
            person: fake::person("jonas"),
            verdict: Some(Verdict::ChangesRequested),
            required: false,
        }];
        let against = way(&details);
        assert_eq!(against.stop, None);
        assert_eq!(
            against.warn,
            [
                "1 check failed.",
                "2 threads are open.",
                "jonas asked for changes."
            ]
        );

        details.blocked = Some("The branch is locked.".to_owned());
        assert_eq!(way(&details).stop.as_deref(), Some("The branch is locked."));
        details.checks = vec![check(true)];
        assert_eq!(
            way(&details).stop.as_deref(),
            Some("“test” has to pass first.")
        );
        details.pull.merging = Merging::Conflicts;
        assert_eq!(
            way(&details).stop.as_deref(),
            Some("It conflicts with main.")
        );
    }
}
