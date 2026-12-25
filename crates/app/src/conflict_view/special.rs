//! Conflicts with no lines to merge, said in plain words with the few ways out of each, and what
//! stands in the view while there is nothing to resolve in it.

use cairn_repo::merge::Source;
use cairn_repo::{Conflict, ConflictKind, InProgress, LocalWrite, Oid, RepoPath, Side, Whole};
use gpui::{
    AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::label::Label;
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};

use super::draft::source_color;
use super::header::words;
use super::{Body, ConflictView, Special, change};
use crate::actions::ContinueOperation;
use crate::diff_view::states::bytes;
use crate::icons::IconName;
use crate::jobs::signs;
use crate::theme::ActivePalette;

/// One way out.
struct Choice {
    id: &'static str,
    label: String,
    detail: String,
    write: LocalWrite,
    source: Option<Source>,
}

struct Page {
    icon: IconName,
    title: String,
    text: String,
    choices: Vec<Choice>,
}

fn take(paths: Vec<RepoPath>, side: Side) -> LocalWrite {
    LocalWrite::TakeSide { paths, side }
}

fn page(conflict: &Conflict) -> Page {
    let (ours, theirs) = (words(&conflict.ours).short, words(&conflict.theirs).short);
    let path = conflict.path.clone();
    let paths = vec![path.clone()];
    let name = {
        let path = path.to_string();
        path.rsplit('/').next().unwrap_or_default().to_owned()
    };
    let sided = |side| match side {
        Side::Ours => (ours.as_str(), Source::Ours),
        Side::Theirs => (theirs.as_str(), Source::Theirs),
    };
    let whole = |side: Side, detail: String| {
        let (from, source) = sided(side);
        Choice {
            id: match side {
                Side::Ours => "whole-left",
                Side::Theirs => "whole-right",
            },
            label: format!("Take it from {from}"),
            detail,
            write: take(paths.clone(), side),
            source: Some(source),
        }
    };
    let as_is = |label: &str, detail: &str| Choice {
        id: "whole-as-is",
        label: label.to_owned(),
        detail: detail.to_owned(),
        write: LocalWrite::MarkResolved(paths.clone()),
        source: None,
    };
    match &conflict.kind {
        ConflictKind::Deleted { by, edited, .. } => {
            let other = match by {
                Side::Ours => Side::Theirs,
                Side::Theirs => Side::Ours,
            };
            let ((deleted, _), (kept, source)) = (sided(*by), sided(other));
            let mut choices = Vec::new();
            if *edited {
                choices.push(as_is(
                    "Keep it as it is on disk",
                    "With what was edited since",
                ));
            }
            choices.push(Choice {
                id: "keep-file",
                label: "Keep the file".to_owned(),
                detail: format!("As it is on {kept}"),
                write: take(paths.clone(), other),
                source: Some(source),
            });
            choices.push(Choice {
                id: "delete-file",
                label: "Delete the file".to_owned(),
                detail: format!("As {deleted} did"),
                write: take(paths.clone(), *by),
                source: Some(sided(*by).1),
            });
            Page {
                icon: IconName::Trash,
                title: format!("{deleted} deleted {name}, and {kept} changed it"),
                text: "Git can't tell which of the two you want.".to_owned(),
                choices,
            }
        }
        ConflictKind::Renamed {
            from,
            ours: a,
            theirs: b,
        } => {
            let all = vec![from.clone(), a.clone(), b.clone()];
            let keep = |id, new: &RepoPath, side| Choice {
                id,
                label: format!("Name it {new}"),
                detail: format!("As on {}", sided(side).0),
                write: take(all.clone(), side),
                source: Some(sided(side).1),
            };
            Page {
                icon: IconName::GitCompareArrows,
                title: format!("Both sides renamed {from}"),
                text: format!("It is {a} on {ours}, and {b} on {theirs}."),
                choices: vec![
                    keep("name-left", a, Side::Ours),
                    keep("name-right", b, Side::Theirs),
                    Choice {
                        id: "name-both",
                        label: "Keep both files".to_owned(),
                        detail: "Each under its own name, with the same content".to_owned(),
                        write: LocalWrite::MarkResolved(all.clone()),
                        source: None,
                    },
                ],
            }
        }
        ConflictKind::Whole {
            why,
            ours: left,
            theirs: right,
        } => {
            let size = |size: &Option<u64>| size.map(bytes).unwrap_or_default();
            let text = match why {
                Whole::Binary => "It isn't text, so it can only be taken whole from one side.",
                Whole::TooLarge => "It is too large to merge here line by line.",
                Whole::Lfs => {
                    "Git LFS keeps its content, so it can only be taken whole from one side."
                }
                Whole::Types => "One side has a file here, and the other something else.",
            };
            Page {
                icon: IconName::FileDigit,
                title: format!("Both sides changed {name}"),
                text: text.to_owned(),
                choices: vec![
                    whole(Side::Ours, size(left)),
                    whole(Side::Theirs, size(right)),
                    as_is(
                        "Keep it as it is on disk",
                        "For when you have merged it in another program",
                    ),
                ],
            }
        }
        ConflictKind::Symlink {
            ours: left,
            theirs: right,
        } => Page {
            icon: IconName::FileSymlink,
            title: format!("{name} is a link that leads to two places"),
            text: "Take the one it should lead to.".to_owned(),
            choices: vec![
                whole(Side::Ours, format!("Leads to {left}")),
                whole(Side::Theirs, format!("Leads to {right}")),
            ],
        },
        ConflictKind::Submodule {
            ours: left,
            theirs: right,
        } => {
            let commit = |commit: &Option<(Oid, Option<String>)>| match commit {
                Some((id, Some(subject))) => format!("{} {subject}", id.short(7)),
                Some((id, None)) => format!("Commit {}", id.short(7)),
                None => "Without it".to_owned(),
            };
            Page {
                icon: IconName::FolderGit2,
                title: format!("The submodule {name} is at another commit on each side"),
                text: "Take one here. To merge the two, do that inside the submodule first, and \
                       then stage it."
                    .to_owned(),
                choices: vec![
                    whole(Side::Ours, commit(left)),
                    whole(Side::Theirs, commit(right)),
                ],
            }
        }
        ConflictKind::OnlyOn(side) => {
            let (from, source) = sided(*side);
            let other = match side {
                Side::Ours => Side::Theirs,
                Side::Theirs => Side::Ours,
            };
            Page {
                icon: IconName::File,
                title: format!("Only {from} has {name}"),
                text: "The other side moved it, or has something else in its place.".to_owned(),
                choices: vec![
                    Choice {
                        id: "keep-file",
                        label: "Keep the file".to_owned(),
                        detail: format!("As it is on {from}"),
                        write: take(paths.clone(), *side),
                        source: Some(source),
                    },
                    Choice {
                        id: "delete-file",
                        label: "Delete the file".to_owned(),
                        detail: "Leave it out of the result".to_owned(),
                        write: take(paths.clone(), other),
                        source: None,
                    },
                ],
            }
        }
        ConflictKind::Gone => Page {
            icon: IconName::Trash,
            title: format!("Neither side has {name} any more"),
            text: "Both moved or deleted it.".to_owned(),
            choices: vec![Choice {
                id: "delete-file",
                label: "Leave it deleted".to_owned(),
                detail: String::new(),
                write: take(paths.clone(), Side::Ours),
                source: None,
            }],
        },
        // Its bytes are none that an editor can hold and give back.
        ConflictKind::Text { .. } => Page {
            icon: IconName::FileDigit,
            title: format!("{name} can't be shown as text"),
            text: "Take it whole from one side, or merge it in another program.".to_owned(),
            choices: vec![
                whole(Side::Ours, String::new()),
                whole(Side::Theirs, String::new()),
                as_is("Keep it as it is on disk", ""),
            ],
        },
    }
}

impl ConflictView {
    /// What the view shows when there is no text to merge in it.
    pub(super) fn other(&self, cx: &mut Context<Self>) -> AnyElement {
        // It has the focus as the two sides have, or the keyboard would be lost between files.
        div()
            .key_context(super::keys::SIDES)
            .track_focus(&self.focus)
            .size_full()
            .child(self.instead(cx))
            .into_any_element()
    }

    fn instead(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(open) = &self.open else {
            return self.all_done(cx);
        };
        match &open.body {
            Body::Special(special) => self.special(special, cx),
            Body::Failed(error) => self.message(
                IconName::CircleAlert,
                "This conflict couldn't be read",
                "What git said:".into(),
                Some(error.clone()),
                Vec::new(),
                cx,
            ),
            Body::Gone => self.message(
                IconName::CircleCheck,
                "This file is no longer in conflict",
                "It was resolved outside Cairn.".into(),
                None,
                Vec::new(),
                cx,
            ),
            Body::Reading | Body::Text(_) if !open.slow => div().into_any_element(),
            Body::Reading | Body::Text(_) => div()
                .debug_selector(|| "conflict-reading".to_owned())
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(cx.palette().muted)
                .child(signs::running(px(14.), cx.palette().accent))
                .child(format!("Reading {}\u{2026}", open.path))
                .into_any_element(),
        }
    }

    fn all_done(&self, cx: &mut Context<Self>) -> AnyElement {
        let files = match self.settled {
            1 => "The file is staged".to_owned(),
            n => format!("{n} files are staged"),
        };
        let (text, label) = match &self.during {
            Some(InProgress::Merge) => ("The merge can be committed.", "Continue merge"),
            Some(InProgress::Rebase { step, total, .. }) if step < total => (
                "The rebase can go on with the next commit.",
                "Continue rebase",
            ),
            Some(InProgress::Rebase { .. }) => ("The rebase can be finished.", "Continue rebase"),
            Some(InProgress::CherryPick { .. }) => {
                ("The commit can be made.", "Continue cherry-pick")
            }
            Some(InProgress::Revert { .. }) => ("The commit can be made.", "Continue revert"),
            Some(InProgress::ApplyMailbox) => ("The patch can be committed.", "Continue"),
            _ => (
                "If they came from a stash, git has kept it. Drop it once you are sure.",
                "",
            ),
        };
        let mut buttons = Vec::new();
        if !label.is_empty() {
            buttons.push(
                Button::new("conflicts-continue")
                    .debug_selector(|| "conflicts-continue".to_owned())
                    .primary()
                    .small()
                    .label(label)
                    .tooltip_with_action("Go on with what is staged", &ContinueOperation, None)
                    // From here, not from what has the focus: that was the editor of the file
                    // just resolved, and it is gone.
                    .on_click({
                        let focus = self.focus.clone();
                        move |_, window, cx| focus.dispatch_action(&ContinueOperation, window, cx)
                    })
                    .into_any_element(),
            );
        }
        buttons.push(
            Button::new("conflicts-close")
                .debug_selector(|| "conflicts-close".to_owned())
                .small()
                .label(if label.is_empty() {
                    "Close"
                } else {
                    "Look at the changes first"
                })
                .on_click(cx.listener(|view, _, _, cx| view.close(cx)))
                .into_any_element(),
        );
        let message = self.message(
            IconName::CircleCheck,
            "All conflicts are resolved",
            format!("{files}. {text}").into(),
            None,
            buttons,
            cx,
        );
        div()
            .track_focus(&self.focus)
            .size_full()
            .child(message)
            .into_any_element()
    }

    fn message(
        &self,
        icon: IconName,
        title: &'static str,
        text: SharedString,
        exact: Option<SharedString>,
        buttons: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let mono = cx.theme().mono_font_family.clone();
        let color = match icon {
            IconName::CircleCheck => palette.success,
            _ => palette.danger,
        };
        div()
            .debug_selector(move || format!("conflict-message:{title}"))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(Icon::new(icon).size(px(24.)).text_color(color))
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_size(px(14.))
                    .child(title),
            )
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_color(palette.muted)
                    .child(text),
            )
            .children(exact.map(|exact| {
                Label::new(exact)
                    .selectable(true)
                    .font_family(mono)
                    .text_size(px(12.))
            }))
            .children((!buttons.is_empty()).then(|| div().flex().gap_2().pt_2().children(buttons)))
            .into_any_element()
    }

    /// Runs the way out with this number, if it is such a conflict that is open.
    pub(super) fn choose(&mut self, number: usize, cx: &mut Context<Self>) -> bool {
        let Some(Body::Special(special)) = self.open.as_mut().map(|open| &mut open.body) else {
            return false;
        };
        let choice = page(&special.conflict).choices.into_iter().nth(number);
        // Not twice, for a key held too long.
        if let Some(choice) = choice.filter(|_| !special.chosen) {
            special.chosen = true;
            self.operations.write(choice.write);
            cx.notify();
        }
        true
    }

    fn special(&self, special: &Special, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let page = page(&special.conflict);
        let change = special
            .change
            .as_ref()
            .map(|change| change::view(change, cx));
        let choices = page.choices.into_iter().zip(1..).map(|(choice, key)| {
            let id = choice.id;
            let color = choice
                .source
                .map_or(palette.muted, |source| source_color(source, &palette));
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    Button::new(id)
                        .debug_selector(move || id.to_owned())
                        .small()
                        .outline()
                        .disabled(special.chosen)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(div().size(px(7.)).rounded_full().bg(color))
                                .child(choice.label)
                                .child(div().text_color(palette.muted).child(key.to_string())),
                        )
                        .tooltip(format!("Press {key}"))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.take_focus(window, cx);
                            view.choose(key - 1, cx);
                        })),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(palette.muted)
                        .child(choice.detail),
                )
        });
        div()
            .debug_selector(|| "conflict-special".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap_3()
                    .p_4()
                    .child(
                        Icon::new(page.icon)
                            .flex_none()
                            .mt(px(1.))
                            .size(px(18.))
                            .text_color(palette.conflicted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(page.title),
                            )
                            .child(div().text_color(palette.muted).child(page.text))
                            .child(div().flex().flex_col().gap_2().pt_2().children(choices)),
                    ),
            )
            .children(change)
            .into_any_element()
    }
}
