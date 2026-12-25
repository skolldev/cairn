//! The strip over the panels while git is stopped in the middle of something: what it is, how
//! far it got, and the ways on.

#[cfg(test)]
mod tests;

use cairn_repo::{InProgress, JobKind, LocalWrite};
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled, Window, div, prelude::*,
    px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::{Disableable, Sizable, WindowExt};

use crate::actions::{AbortOperation, ContinueOperation, SkipStep};
use crate::icons::IconName;
use crate::jobs::signs;
use crate::motion;
use crate::operations::Opening;
use crate::theme::ActivePalette;
use crate::workspace::Workspace;

/// What is in progress, in words.
fn describe(operation: &InProgress, branch: Option<&str>) -> String {
    let into = branch.map(|branch| format!(" into {branch}"));
    let into = into.unwrap_or_default();
    match operation {
        InProgress::Merge => format!("Merging{into}"),
        InProgress::CherryPick { commit } => {
            format!("Cherry-picking {}{into}", commit.short(8))
        }
        InProgress::Revert { commit } => format!("Reverting {}", commit.short(8)),
        InProgress::Rebase { branch, onto, .. } => {
            let what = branch.as_deref().unwrap_or("a detached HEAD");
            match onto {
                Some(onto) => format!("Rebasing {what} onto {}", onto.short(8)),
                None => format!("Rebasing {what}"),
            }
        }
        InProgress::ApplyMailbox => "Applying mailed patches".to_owned(),
        InProgress::Bisect => "Bisecting".to_owned(),
    }
}

fn icon(operation: &InProgress) -> IconName {
    match operation {
        InProgress::Merge => IconName::GitMerge,
        InProgress::CherryPick { .. } => IconName::GitCommitHorizontal,
        InProgress::Revert { .. } => IconName::Undo2,
        InProgress::Rebase { .. } => IconName::GitBranch,
        InProgress::ApplyMailbox => IconName::FileText,
        InProgress::Bisect => IconName::Search,
    }
}

/// How far a rebase got.
fn step(operation: &InProgress) -> Option<String> {
    match operation {
        InProgress::Rebase { step, total, .. } if *total > 0 => {
            Some(format!("step {step} of {total}"))
        }
        _ => None,
    }
}

/// What is in the way.
fn in_the_way(conflicts: usize) -> Option<String> {
    match conflicts {
        0 => None,
        1 => Some("1 file has conflicts".to_owned()),
        n => Some(format!("{n} files have conflicts")),
    }
}

fn moving_on(workspace: &Workspace, cx: &gpui::App) -> bool {
    workspace.jobs.read(cx).running(|kind| {
        matches!(
            kind,
            JobKind::Write(LocalWrite::Continue { .. } | LocalWrite::Skip | LocalWrite::Abort)
        )
    })
}

pub fn in_progress(workspace: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let repo = workspace.repo.read(cx);
    let operation = repo.in_progress()?;
    let conflicts = repo.conflicts();
    let bisecting = *operation == InProgress::Bisect;
    let can_skip = operation.can_skip();
    let said = describe(operation, repo.branch());
    // git says so only where nobody looks.
    let editing = repo.state().and_then(|state| state.editing.as_ref());
    let editing = editing.map(|commit| {
        let id = commit.short(8);
        format!("stopped for you to edit {id}: change its files and stage them, then continue")
    });
    let busy = moving_on(workspace, cx);
    let palette = cx.palette().clone();
    let progress = [
        (step(operation), palette.muted),
        (in_the_way(conflicts), palette.conflicted),
        (editing, palette.muted),
    ];
    let icon = icon(operation);
    let go_on = Button::new("continue")
        .debug_selector(|| "in-progress:continue".to_owned())
        .small()
        .primary()
        .label("Continue")
        .disabled(conflicts > 0 || busy);
    let go_on = if conflicts > 0 {
        go_on.tooltip("Resolve every conflict and stage the files first")
    } else {
        go_on.tooltip_with_action(
            "Go on with the changes as they are",
            &ContinueOperation,
            None,
        )
    };
    let words = div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(signs::picture(icon, px(15.), palette.accent))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(said),
        )
        .children(progress.into_iter().filter_map(|(what, color)| {
            let what = div().min_w_0().truncate().text_color(color).child(what?);
            Some(
                div()
                    .flex()
                    .min_w_0()
                    .gap_2()
                    .text_color(palette.muted)
                    .child("·")
                    .child(what),
            )
        }));
    let began = workspace.jobs.read(cx).stopped_midway_at();
    Some(
        div()
            .debug_selector(|| "in-progress".to_owned())
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(34.))
            .pl_3()
            .pr_2()
            .bg(palette.panel.blend(palette.accent.opacity(0.06)))
            .border_b_1()
            .border_color(palette.border)
            .child(motion::rises(words, began))
            .children(
                (!bisecting)
                    .then(|| go_on.on_click(cx.listener(|this, _, _, cx| self::go_on(this, cx)))),
            )
            .children(can_skip.then(|| {
                Button::new("skip")
                    .debug_selector(|| "in-progress:skip".to_owned())
                    .small()
                    .label("Skip")
                    .disabled(busy)
                    .tooltip_with_action("Leave this commit out", &SkipStep, None)
                    .on_click(cx.listener(|this, click: &gpui::ClickEvent, _, cx| {
                        // git can be at the next commit by the second click of two, and that one
                        // would be left out too.
                        if click.click_count() < 2 {
                            self::skip(this, cx);
                        }
                    }))
            }))
            .child(
                Button::new("abort")
                    .debug_selector(|| "in-progress:abort".to_owned())
                    .small()
                    .label(if bisecting { "End bisect" } else { "Abort" })
                    .disabled(busy)
                    .tooltip_with_action("Give up and go back to before it", &AbortOperation, None)
                    .on_click(cx.listener(|this, _, window, cx| self::abort(this, window, cx))),
            )
            .into_any_element(),
    )
}

/// Goes on, unless a conflict is in the way, with the message git prepared.
pub fn go_on(workspace: &Workspace, cx: &gpui::App) {
    let repo = workspace.repo.read(cx);
    let can = repo
        .in_progress()
        .is_some_and(|operation| *operation != InProgress::Bisect);
    if can && repo.conflicts() == 0 && !moving_on(workspace, cx) {
        workspace
            .operations
            .write(LocalWrite::Continue { message: None });
    }
}

pub fn skip(workspace: &Workspace, cx: &gpui::App) {
    let operation = workspace.repo.read(cx).in_progress();
    if operation.is_some_and(InProgress::can_skip) && !moving_on(workspace, cx) {
        workspace.operations.write(LocalWrite::Skip);
    }
}

/// Gives up, asking first when that throws away something the user did: a change in the working
/// tree, such as a resolved conflict, or the steps of a rebase already made.
pub fn abort(workspace: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let repo = workspace.repo.read(cx);
    let Some(operation) = repo.in_progress() else {
        return;
    };
    if moving_on(workspace, cx) {
        return;
    }
    let past_steps = matches!(operation, InProgress::Rebase { step, .. } if *step > 1);
    let bisecting = *operation == InProgress::Bisect;
    let operations = workspace.operations.clone();
    // Not while the changes are still being read, or couldn't be.
    let nothing_to_lose = repo.uncommitted().is_some_and(|files| files.is_empty());
    if bisecting || (nothing_to_lose && !past_steps) {
        operations.write(LocalWrite::Abort);
        return;
    }
    let title = format!("Abort the {}?", operation.command());
    let detail = if past_steps {
        "The steps already made are undone, and conflicts you resolved in them are lost."
    } else {
        "Conflicts you resolved and other changes made since it began are lost."
    };
    let opening = Opening::default();
    window.open_alert_dialog(cx, move |alert, window, cx| {
        let operations = operations.clone();
        let alert = opening.question(alert, title.clone(), detail, window, cx);
        alert.button_props(
            DialogButtonProps::default()
                .ok_text("Abort")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Keep going")
                .show_cancel(true)
                .on_ok(move |_, _, _| {
                    operations.write(LocalWrite::Abort);
                    true
                }),
        )
    });
}
