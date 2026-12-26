//! Where a pull request stands: its cairn, large enough to press, with each stone in words beside
//! it, and what there is to one stone below. When it goes in, the last stone is put on the cairn
//! (`DESIGN.md`).

use std::sync::Arc;

use cairn_forge::{
    Change, Check, CheckState, Details, Merging, Person, Pull, PullState, Reviewer, Set, Stone,
    Verdict,
};
use cairn_repo::RefName;
use gpui::{
    AnyElement, App, Context, Focusable as _, FontWeight, Hsla, IntoElement, ParentElement,
    SharedString, Styled, Window, div, prelude::*, px, rems,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};

use super::{Overview, Page, Spot, parts};
use crate::graph_view::stone::Fall;
use crate::icons::IconName;
use crate::motion::ease_out;
use crate::operations::count;
use crate::pulls::kit;
use crate::theme::{ActivePalette, figures};
use crate::when;

/// How large one of the 24 units across the cairn is, in logical pixels.
const UNIT: f32 = 5.;
/// The words beside a stone are as high as this, which fits the stones' distance.
const ROW: f32 = 25.;
/// How far the last stone comes down, in logical pixels.
const DROP: f32 = 18.;
/// So many checks are all listed. Of more, only those that didn't pass.
const FEW_CHECKS: usize = 8;
const FEW_COMMITS: usize = 6;
/// How many people are offered to be asked, before some letters of a name.
const OFFERED: usize = 6;

/// How a stone lies, in words that stand on their own.
pub(super) fn says(details: &Details, stone: Stone) -> String {
    let pull = &details.pull;
    let of = |n: u32, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    match stone {
        Stone::Merges => match (pull.merging, pull.draft) {
            (Merging::Conflicts, _) => format!("Conflicts with {}", pull.target.name),
            (_, true) => "Still a draft".to_owned(),
            (Merging::Clean, _) => "Merges cleanly".to_owned(),
            (Merging::Unknown, _) => "Trying the merge…".to_owned(),
        },
        Stone::Checks => match pull.checks {
            None => "No checks".to_owned(),
            Some(checks) if checks.failed > 0 => of(checks.failed, "check failed", "checks failed"),
            Some(checks) if checks.running > 0 => {
                of(checks.running, "check is running", "checks are running")
            }
            Some(checks) => of(checks.passed, "check passed", "checks passed"),
        },
        Stone::Threads => match pull.unresolved {
            Some(open) if open > 0 => of(open, "open thread", "open threads"),
            _ => "No open threads".to_owned(),
        },
        Stone::Review => {
            let who = |test: fn(Verdict) -> bool| {
                (pull.reviewers.iter())
                    .find(|reviewer| reviewer.verdict.is_some_and(test))
                    .map(|reviewer| &reviewer.person)
            };
            match (pull.stone(stone), pull.approvals_missing) {
                (Set::Off, _) => match who(Verdict::blocks) {
                    Some(who) if who.you => "You want changes".to_owned(),
                    Some(who) => format!("{} wants changes", who.name),
                    None => "Changes are asked for".to_owned(),
                },
                (Set::Placed, _) => match who(Verdict::approves) {
                    Some(who) => format!("Approved by {}", kit::name_of(who)),
                    None => "Needs no approval".to_owned(),
                },
                (Set::Waiting, Some(missing)) if missing > 0 => {
                    of(missing, "approval to go", "approvals to go")
                }
                (Set::Waiting, _) => "Not reviewed yet".to_owned(),
            }
        }
    }
}

/// The stone to look at first: what is wrong before what is only waited for.
fn first_to_see(pull: &Pull) -> Option<Stone> {
    let with = |set| {
        Stone::ALL
            .into_iter()
            .rev()
            .find(|stone| pull.stone(*stone) == set)
    };
    // Until it is no draft, nothing else matters.
    let draft = pull.draft.then_some(Stone::Merges);
    with(Set::Off).or(draft).or_else(|| with(Set::Waiting))
}

/// The checks in the order they matter: failed, running, waiting, passed, skipped.
pub(super) fn in_order(checks: &[Check]) -> Vec<&Check> {
    let mut checks: Vec<&Check> = checks.iter().collect();
    checks.sort_by_key(|check| match check.state {
        CheckState::Failed => 0,
        CheckState::Running => 1,
        CheckState::Waiting => 2,
        CheckState::Passed => 3,
        CheckState::Skipped => 4,
    });
    checks
}

/// Whoever reports a check says where it leads, and the system opens whatever it is given.
fn leads_to_a_page(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

impl Overview {
    pub(super) fn standing(
        &mut self,
        details: &Arc<Details>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        let pull = &details.pull;
        let is_in = pull.state == PullState::Merged || page.landed.is_some();
        let open = match (page.stone, is_in || pull.state == PullState::Closed) {
            (_, true) => None,
            (Some(chosen), _) => chosen,
            (None, _) => first_to_see(pull),
        };
        let detail = open.map(|stone| self.detail(details, stone, window, cx));
        let cairn = match is_in {
            true => self.landing(details, window, cx),
            false => self.cairn(details, open, cx),
        };
        v_flex()
            .px(px(20.))
            .py(px(20.))
            .gap(px(24.))
            .child(v_flex().gap(px(16.)).child(cairn).children(detail))
            .when(!pull.labels.is_empty(), |parts| {
                parts.child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .children(pull.labels.iter().map(|label| kit::label(label, cx))),
                )
            })
            .when(!details.commits.is_empty(), |parts| {
                parts.child(self.commits(details, cx))
            })
            .into_any_element()
    }

    /// The cairn, and its stones in words. Pressing one shows what there is to it.
    fn cairn(&self, details: &Details, open: Option<Stone>, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let pull = &details.pull;
        let sets = pull.stones();
        let closed = pull.state == PullState::Closed;
        let whole = sets.iter().all(|set| *set == Set::Placed) && !closed;
        let stones = (kit::STONES.into_iter().zip(Stone::ALL)).zip(sets);
        div()
            .debug_selector(|| "pull:stones".to_owned())
            .relative()
            .h(px(24. * UNIT))
            .children(stones.map(|(((x, y, w, h), stone), set)| {
                let color = match closed {
                    true => palette.muted.opacity(0.6),
                    false => kit::stone_color(set, whole, &palette),
                };
                let slipped = if set == Set::Off { 2.5 } else { 0. };
                let is_open = open == Some(stone);
                let name = kit::stone_words(pull, stone).0;
                div()
                    .id(name)
                    .debug_selector(move || format!("pull:stone:{stone:?}:{set:?}"))
                    .absolute()
                    .top(px((y + h / 2.) * UNIT - ROW / 2.))
                    .left(px(-8.))
                    .right(px(-8.))
                    .h(px(ROW))
                    .rounded(px(6.))
                    .when(!closed, |row| {
                        row.tab_index(0)
                            .cursor_pointer()
                            .hover(|row| row.bg(palette.row_hover))
                            .focus_visible(|row| row.bg(palette.row_selected))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(page) = view.page(cx) {
                                    page.stone = Some((!is_open).then_some(stone));
                                }
                                cx.notify();
                            }))
                    })
                    .when(is_open, |row| row.bg(palette.row_hover))
                    .child(piece(
                        (x - 3. + slipped, (ROW / UNIT - h) / 2., w, h),
                        color,
                        set == Set::Waiting,
                    ))
                    .child(
                        h_flex()
                            .absolute()
                            .left(px(8. + 21. * UNIT + 8.))
                            .right(px(8.))
                            .h_full()
                            .child(parts::line(says(details, stone)).map(|line| match set {
                                Set::Off => line.text_color(palette.danger),
                                Set::Waiting => line,
                                Set::Placed => line.text_color(palette.quiet()),
                            })),
                    )
            }))
            .into_any_element()
    }

    /// It is in. The last stone is on its way down for a moment, and then the cairn is whole.
    fn landing(&self, details: &Details, window: &Window, cx: &App) -> AnyElement {
        let palette = cx.palette();
        let landed = self.shown(cx).and_then(|(page, _)| page.landed);
        let now = cx.background_executor().now();
        let fall = (landed.filter(|_| !cx.reduce_motion()))
            .and_then(|since| Fall::after(0, now.saturating_duration_since(since)));
        if fall.is_some() {
            window.request_animation_frame();
        }
        let above = fall.map_or(0., |fall| DROP * (1. - fall.drop));
        let ring = fall.and_then(|fall| fall.ring);
        let merged = (details.timeline.iter().rev())
            .find(|event| matches!(event.what, cairn_forge::Happened::Merged { .. }));
        let top = kit::STONES[3];
        div()
            .debug_selector(|| "pull:landed".to_owned())
            .relative()
            // Where they were while they could be pressed.
            .mx(px(-8.))
            .h(px(24. * UNIT))
            .children(
                kit::STONES
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (x, y, w, h))| {
                        let above = if ix == 3 { above / UNIT } else { 0. };
                        piece((x - 3., y - above, w, h), palette.accent, false)
                    }),
            )
            .children(ring.map(|ring| {
                let around = 24. + 22. * ease_out(ring);
                let (x, y) = (top.0 - 3. + top.2 / 2., top.1 + top.3 / 2.);
                div()
                    .absolute()
                    .left(px(8. + x * UNIT - around / 2.))
                    .top(px(y * UNIT - around / 2.))
                    .size(px(around))
                    .rounded_full()
                    .border(px(1.5))
                    .border_color(palette.accent.opacity(0.7 * (1. - ring)))
            }))
            .child(
                v_flex()
                    .absolute()
                    .left(px(8. + 21. * UNIT + 8.))
                    .right(px(8.))
                    .h_full()
                    .justify_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(rems(1.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Merged into {}", details.pull.target.name)),
                    )
                    .children(merged.map(|event| {
                        h_flex()
                            .gap(px(4.))
                            .child(
                                parts::small(cx)
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("by {},", kit::name_of(&event.who))),
                            )
                            .child(parts::ago("merged", event.when, cx))
                    })),
            )
            .into_any_element()
    }

    /// What there is to a stone, and what to do about it.
    fn detail(
        &mut self,
        details: &Arc<Details>,
        stone: Stone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let detail = match stone {
            Stone::Merges => self.merges(details, cx),
            Stone::Checks => self.checks(details, cx),
            Stone::Threads => self.open_threads(details, cx),
            Stone::Review => self.reviewers(details, window, cx),
        };
        div()
            .debug_selector(move || format!("pull:detail:{stone:?}"))
            .child(detail)
            .into_any_element()
    }

    fn checks(&self, details: &Details, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let all = self.shown(cx).is_some_and(|(page, _)| page.all_checks);
        let checks = in_order(&details.checks);
        let quiet = |check: &Check| matches!(check.state, CheckState::Passed | CheckState::Skipped);
        let fold = checks.len() > FEW_CHECKS && !all;
        let folded = checks.iter().filter(|check| quiet(check)).count();
        let shown = checks.iter().filter(|check| !fold || !quiet(check));
        let hint = |text: &'static str| parts::small(cx).child(text).into_any_element();
        if checks.is_empty() {
            let site = details.pull.id.repository.site.name();
            return match details.pull.checks {
                None => hint("Nothing checks a pull request of this repository."),
                Some(_) => parts::small(cx)
                    .child(format!("{site} doesn't say which."))
                    .into_any_element(),
            };
        }
        v_flex()
            .children(shown.enumerate().map(|(ix, check)| {
                let (icon, color, state) = kit::check_sign(check.state, &palette);
                let took = match (check.started, check.ended) {
                    _ if check.state == CheckState::Skipped => None,
                    (Some(started), Some(ended)) => Some(parts::lasted(ended - started)),
                    (Some(started), None) => Some(parts::lasted(when::now() - started)),
                    _ => None,
                };
                let url = check.url.clone().filter(|url| leads_to_a_page(url));
                let mut told = format!("{}: {}", check.name, state.to_lowercase());
                if let Some(summary) = &check.summary {
                    told = format!("{told}. {summary}");
                }
                let says = check
                    .summary
                    .clone()
                    .filter(|_| check.state == CheckState::Failed);
                let name = check.name.clone();
                parts::row(("check", ix), cx)
                    .debug_selector(move || format!("pull:check:{name}"))
                    .when(url.is_none(), |row| row.cursor_default())
                    .child(kit::icon(icon, color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(parts::line(check.name.clone()))
                            .children(says.map(|says| {
                                parts::small(cx)
                                    .pb(px(4.))
                                    .min_w_0()
                                    .line_clamp(2)
                                    .child(says)
                            })),
                    )
                    .children(took.map(|took| {
                        parts::small(cx)
                            .flex_none()
                            .font_features(figures())
                            .child(took)
                    }))
                    .tooltip(move |window, cx| Tooltip::new(told.clone()).build(window, cx))
                    .when_some(url, |row, url| {
                        row.on_click(move |_, _, cx| cx.open_url(&url))
                    })
            }))
            .when(fold && folded > 0, |list| {
                list.child(
                    self.more("all-checks", format!("{folded} more passed"), cx, |page| {
                        page.all_checks = true;
                    }),
                )
            })
            .into_any_element()
    }

    /// The row at the end of a list that has more.
    fn more(
        &self,
        id: &'static str,
        label: String,
        cx: &mut Context<Self>,
        show: fn(&mut Page),
    ) -> impl IntoElement + use<> {
        let muted = cx.palette().muted;
        parts::row(id, cx)
            .debug_selector(move || format!("pull:{id}"))
            .child(kit::icon(IconName::ChevronDown, muted))
            .child(div().text_color(muted).child(label))
            .on_click(cx.listener(move |view, _, _, cx| {
                if let Some(page) = view.page(cx) {
                    show(page);
                }
                cx.notify();
            }))
    }

    fn open_threads(&self, details: &Details, cx: &mut Context<Self>) -> AnyElement {
        let open: Vec<_> = (details.threads.iter()).filter(|t| !t.resolved).collect();
        let resolved = details.threads.len() - open.len();
        let note = match (open.len(), resolved) {
            (0, 0) => "Nobody has commented on a line yet.".to_owned(),
            (_, 0) => String::new(),
            (0, n) => format!("{} resolved.", count(n, "thread")),
            (_, n) => format!("{n} more resolved."),
        };
        v_flex()
            .gap(px(2.))
            .children(open.into_iter().map(|thread| self.thread(thread, cx)))
            .when(!note.is_empty(), |list| {
                list.child(parts::small(cx).child(note))
            })
            .into_any_element()
    }

    /// Whether git can merge it, and what to do if it can't, which takes the clone.
    fn merges(&self, details: &Details, cx: &mut Context<Self>) -> AnyElement {
        let pull = &details.pull;
        let (source, target) = (pull.source.name.clone(), pull.target.name.clone());
        let note = |text: String| parts::small(cx).child(text);
        if pull.merging != Merging::Conflicts {
            let says = match (pull.draft, pull.merging) {
                (true, _) => "A draft can't go in, and nobody is asked to review it.".to_owned(),
                (_, Merging::Clean) => format!("Git finds no conflict with {target}."),
                _ => format!(
                    "{} hasn't said yet whether it goes into {target} without a conflict.",
                    pull.id.repository.site.name()
                ),
            };
            return note(says).into_any_element();
        }
        let clone = self.operations.repo().read(cx);
        let remote = self.pulls(cx).remote_in(clone, &pull.id.repository);
        let here = self.operations.repo().read(cx).branch() == Some(&source);
        let own = pull.source.fork.is_none();
        let operations = self.operations.clone();
        let action = match remote.filter(|_| own) {
            Some(remote) if here => {
                let what = format!("refs/remotes/{remote}/{target}");
                Some(
                    Button::new("merge-target")
                        .label(format!("Merge {target} into it…"))
                        .icon(IconName::GitMerge)
                        .on_click(move |_, window, cx| operations.merge(&what, window, cx)),
                )
            }
            Some(remote) => {
                let branch = RefName::new(format!("refs/remotes/{remote}/{source}"));
                Some(
                    Button::new("check-out")
                        .label("Check it out")
                        .icon(IconName::GitBranch)
                        .on_click(move |_, window, cx| operations.check_out(&branch, window, cx)),
                )
            }
            None => None,
        };
        let says = match here {
            true => format!("Merge {target} into this branch, resolve it here in Cairn, and push."),
            false => format!(
                "Both sides changed the same lines. Check {source} out, merge {target} into it, \
                 resolve it here in Cairn, and push."
            ),
        };
        v_flex()
            .gap(px(10.))
            .items_start()
            .child(note(says))
            .children(action.map(|button| {
                button
                    .debug_selector(|| "pull:conflict:action".to_owned())
                    .small()
            }))
            .into_any_element()
    }

    fn reviewers(&self, details: &Details, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some((page, _)) = self.shown(cx) else {
            return div().into_any_element();
        };
        let permissions = &details.permissions;
        let may_ask = permissions.edit || !permissions.merge.is_empty();
        let problem = page.problems.get(&Spot::Reviewers).cloned();
        let asking = page.asking.clone();
        let nobody = details.pull.reviewers.is_empty();
        v_flex()
            .when(nobody, |list| {
                list.child(parts::small(cx).child("Nobody is asked for a review yet."))
            })
            .children(
                (details.pull.reviewers.iter())
                    .enumerate()
                    .map(|(ix, reviewer)| {
                        let name = kit::name_first(&reviewer.person);
                        self.reviewer(ix, reviewer, name, may_ask, cx)
                    }),
            )
            .children(problem.map(|p| parts::problem("pull:reviewers:problem", &p, cx)))
            .when(may_ask, |list| {
                list.child(match asking {
                    Some(field) => self.who_to_ask(details, &field, cx),
                    None => {
                        let muted = cx.palette().muted;
                        parts::row("ask", cx)
                            .debug_selector(|| "pull:ask".to_owned())
                            .child(
                                div()
                                    .w(px(20.))
                                    .flex()
                                    .justify_center()
                                    .child(kit::icon(IconName::Plus, muted)),
                            )
                            .child(div().text_color(muted).child("Ask for a review"))
                            .on_click(cx.listener(|view, _, window, cx| view.ask(window, cx)))
                            .into_any_element()
                    }
                })
            })
            .into_any_element()
    }

    fn reviewer(
        &self,
        ix: usize,
        reviewer: &Reviewer,
        called: SharedString,
        may_ask: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let (icon, color, says) = kit::verdict_sign(reviewer.verdict, &palette);
        let says = match (reviewer.verdict, reviewer.required) {
            (None, true) => "Required".to_owned(),
            (None, false) => "Asked".to_owned(),
            _ => says.to_owned(),
        };
        let person = reviewer.person.clone();
        let name = person.name.clone();
        let verdict = reviewer.verdict;
        h_flex()
            .id(("reviewer", ix))
            .debug_selector(move || format!("pull:reviewer:{name}:{verdict:?}"))
            .h(px(30.))
            .gap(px(8.))
            .child(kit::face(&person, 20., cx))
            .child(parts::line(called).flex_1())
            .when(may_ask && verdict.is_some(), |row| {
                let selector = format!("pull:ask-again:{}", person.name);
                row.child(
                    Button::new("ask-again")
                        .debug_selector(move || selector)
                        .ghost()
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .tooltip("Ask for another review")
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.send(Change::AskForReview(vec![person.clone()]), cx);
                        })),
                )
            })
            .child(parts::small(cx).flex_none().child(says))
            .child(kit::icon(icon, color))
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = (self.review.read(cx).id()).map(|id| id.repository.clone()) else {
            return;
        };
        let pulls = self.review.read(cx).pulls.clone();
        pulls.update(cx, |pulls, cx| {
            if !matches!(pulls.choices(&repository), Some(Ok(_))) {
                pulls.ask_choices(&repository, cx);
            }
        });
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Find somebody"));
        window.focus(&field.focus_handle(cx), cx);
        let sends = cx.subscribe(&field, |view, field, event, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                let typed = field.read(cx).value().to_string();
                let shown = view.shown(cx).map(|(_, details)| details.clone());
                let first =
                    shown.and_then(|details| view.askable(&details, &typed, cx).into_iter().next());
                if let Some(person) = first {
                    view.ask_person(person, cx);
                }
            }
            _ => {}
        });
        if let Some(page) = self.page(cx) {
            page.asking = Some(field);
            // It stays open though this may be all that was missing.
            page.stone = Some(Some(Stone::Review));
            // One field after another: the last one's is of no use any more.
            page._subscriptions.truncate(2);
            page._subscriptions.push(sends);
        }
        cx.notify();
    }

    fn ask_person(&mut self, person: Person, cx: &mut Context<Self>) {
        if let Some(page) = self.page(cx) {
            page.asking = None;
        }
        self.send(Change::AskForReview(vec![person]), cx);
    }

    /// Who can still be asked, by some letters of their name.
    fn askable(&self, details: &Details, typed: &str, cx: &App) -> Vec<Person> {
        let pull = &details.pull;
        let Some(Ok(choices)) = self.pulls(cx).choices(&pull.id.repository) else {
            return Vec::new();
        };
        let typed = typed.trim().to_lowercase();
        let asked = |person: &Person| {
            person.id == pull.author.id
                || (pull.reviewers.iter()).any(|reviewer| reviewer.person.id == person.id)
        };
        (choices.reviewers.iter())
            .filter(|person| !asked(person) && person.name.to_lowercase().contains(&typed))
            .take(OFFERED)
            .cloned()
            .collect()
    }

    fn who_to_ask(
        &self,
        details: &Details,
        field: &gpui::Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let choices = self.pulls(cx).choices(&details.pull.id.repository);
        let problem = choices.and_then(|choices| choices.as_ref().err()).cloned();
        let read = matches!(choices, Some(Ok(_)));
        let people = self.askable(details, &field.read(cx).value(), cx);
        let none = read && people.is_empty();
        v_flex()
            .debug_selector(|| "pull:asking".to_owned())
            .pt(px(4.))
            .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                if let Some(page) = view.page(cx) {
                    page.asking = None;
                }
                window.blur(cx);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(Input::new(field).small().bg(cx.palette().background))
            .child(
                v_flex()
                    .pt(px(4.))
                    .children(people.into_iter().map(|person| {
                        let selector = format!("pull:ask:{}", person.name);
                        parts::row(SharedString::from(selector.clone()), cx)
                            .debug_selector(move || selector)
                            .child(kit::face(&person, 20., cx))
                            .child(parts::line(person.name.clone()))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.ask_person(person.clone(), cx);
                            }))
                    }))
                    .when(none, |list| {
                        list.child(parts::small(cx).child("Nobody else of that name can be asked."))
                    })
                    .children(problem.map(|p| parts::problem("pull:asking:problem", &p, cx))),
            )
            .into_any_element()
    }

    fn commits(&self, details: &Details, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let commits = &details.commits;
        let all = self.shown(cx).is_some_and(|(page, _)| page.all_commits);
        let hidden = match all || commits.len() <= FEW_COMMITS + 1 {
            true => 0,
            false => commits.len() - FEW_COMMITS,
        };
        // Those after the one the user last reviewed.
        let seen = details.pull.reviewed_at.as_ref();
        let seen = seen.and_then(|seen| commits.iter().position(|commit| commit.oid == *seen));
        v_flex()
            .gap(px(4.))
            .child(parts::heading(count(commits.len(), "commit")))
            .child(
                v_flex()
                    .when(hidden > 0, |list| {
                        let label = format!("{hidden} earlier");
                        list.child(self.more("all-commits", label, cx, |page| {
                            page.all_commits = true;
                        }))
                    })
                    .children(commits.iter().enumerate().skip(hidden).map(|(ix, commit)| {
                        let new = seen.is_some_and(|seen| ix > seen);
                        let operations = self.operations.clone();
                        let oid = commit.oid.clone();
                        let short = commit.oid.short(7).to_owned();
                        let mut told = format!(
                            "{}\n{}, {}",
                            commit.subject,
                            commit.author,
                            when::exact(commit.when)
                        );
                        if new {
                            told.push_str("\nNew since your last review");
                        }
                        parts::row(("commit", ix), cx)
                            .debug_selector({
                                let short = short.clone();
                                move || format!("pull:commit:{short}")
                            })
                            .child(
                                // As the graph draws one, in the accent if it is news.
                                div().w(px(8.)).flex_none().child(
                                    div().size(px(7.)).rounded_full().map(|dot| match new {
                                        true => dot.bg(palette.accent),
                                        false => dot.bg(palette.muted.opacity(0.6)),
                                    }),
                                ),
                            )
                            .child(parts::line(commit.subject.clone()).flex_1())
                            .child(
                                parts::small(cx)
                                    .flex_none()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .child(short),
                            )
                            .tooltip(move |window, cx| Tooltip::new(told.clone()).build(window, cx))
                            .on_click(move |_, _, cx| operations.show_commit(oid.clone(), cx))
                    })),
            )
    }
}

/// One stone, at its place in the cairn's units, from the edge its words are inset by.
fn piece((x, y, w, h): (f32, f32, f32, f32), color: Hsla, waits: bool) -> gpui::Div {
    div()
        .absolute()
        .left(px(8. + x * UNIT))
        .top(px(y * UNIT))
        .w(px(w * UNIT))
        .h(px(h * UNIT))
        .rounded_full()
        .map(|stone| match waits {
            true => stone.border(px(1.5)).border_color(color),
            false => stone.bg(color),
        })
}

#[cfg(test)]
mod tests {
    use cairn_forge::{Checks, fake};

    use super::*;

    fn check(name: &str, state: CheckState) -> Check {
        Check {
            name: name.to_owned(),
            state,
            summary: None,
            url: None,
            started: None,
            ended: None,
            required: false,
        }
    }

    #[test]
    fn a_check_leads_to_a_page_and_to_no_other_program() {
        assert!(leads_to_a_page("https://ci.example/7"));
        for url in ["httpx://run", "file:///bin/sh", "vscode://x", "/checks/7"] {
            assert!(!leads_to_a_page(url), "{url}");
        }
    }

    #[test]
    fn what_is_wrong_is_seen_before_what_is_waited_for() {
        let Some(cairn_forge::Located::On(repository)) =
            cairn_forge::Repository::locate("https://github.com/acme/harbor.git")
        else {
            panic!("GitHub");
        };
        let mut pull = fake::pull(&repository, 1, "One", "mira");
        assert_eq!(
            first_to_see(&pull),
            Some(Stone::Review),
            "nobody has reviewed"
        );
        pull.checks = Some(Checks {
            failed: 1,
            ..Checks::default()
        });
        assert_eq!(first_to_see(&pull), Some(Stone::Checks));
        pull.checks = None;
        pull.approvals_missing = Some(0);
        assert_eq!(first_to_see(&pull), None);
    }

    #[test]
    fn checks_are_in_the_order_they_matter_and_else_as_the_forge_has_them() {
        let checks = [
            check("b", CheckState::Passed),
            check("a", CheckState::Passed),
            check("s", CheckState::Skipped),
            check("r", CheckState::Running),
            check("f", CheckState::Failed),
        ];
        let names: Vec<_> = in_order(&checks).iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["f", "r", "b", "a", "s"]);
    }
}
