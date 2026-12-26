//! The pieces every pull request view is made of, so that a person, a check or a verdict looks the
//! same wherever it is. The signature is [`stones`]: a pull request is a cairn of four stones, and
//! whole once nothing keeps it from going in.

use cairn_forge::{
    CheckState, Label, Merging, Person, Pull, PullState, Repository, Set, Size, Stone, Verdict,
};
use gpui::{
    AnyElement, App, Div, Hsla, IntoElement, ParentElement, SharedString, Styled, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, h_flex, v_flex};

use crate::icons::IconName;
use crate::theme::{ActivePalette, Palette, figures};

/// The stones, the lowest first, in the 24 units across that `icons/cairn.svg` has: from the left,
/// from the top, how wide and how high. The welcome page's are the same.
pub const STONES: [(f32, f32, f32, f32); 4] = [
    (3., 17.5, 18., 5.),
    (7., 12.5, 12., 4.),
    (7., 7.5, 9., 4.),
    (9.8, 1.8, 4.4, 4.4),
];

/// What a stone is called, and how it lies, in words.
pub fn stone_words(pull: &Pull, stone: Stone) -> (&'static str, SharedString) {
    let count = |n: u32, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let set = pull.stone(stone);
    match stone {
        Stone::Merges => (
            "Merges cleanly",
            match (pull.merging, pull.draft) {
                (Merging::Conflicts, _) => format!("Conflicts with {}", pull.target.name),
                (_, true) => "Still a draft".to_owned(),
                (Merging::Clean, _) => format!("No conflicts with {}", pull.target.name),
                (Merging::Unknown, _) => "Not known yet".to_owned(),
            }
            .into(),
        ),
        Stone::Checks => (
            "Checks pass",
            match pull.checks {
                None => "There are none".to_owned(),
                Some(checks) if checks.failed > 0 => count(checks.failed, "failed", "failed"),
                Some(checks) if checks.running > 0 => {
                    count(checks.running, "still running", "still running")
                }
                Some(checks) => count(checks.passed, "passed", "passed"),
            }
            .into(),
        ),
        Stone::Threads => (
            "Threads resolved",
            match pull.unresolved {
                Some(open) if open > 0 => count(open, "open", "open"),
                _ => "None open".to_owned(),
            }
            .into(),
        ),
        Stone::Review => (
            "Approved",
            match (set, pull.approvals_missing) {
                (Set::Off, _) => "Changes are asked for".to_owned(),
                (Set::Placed, _) => "Yes".to_owned(),
                (Set::Waiting, Some(missing)) if missing > 0 => {
                    count(missing, "approval to go", "approvals to go")
                }
                (Set::Waiting, _) => "Not yet".to_owned(),
            }
            .into(),
        ),
    }
}

/// The colour of a stone that lies like this. A whole cairn is the accent's: it is the one to act
/// on.
pub fn stone_color(set: Set, whole: bool, palette: &Palette) -> Hsla {
    match set {
        Set::Placed if whole => palette.accent,
        Set::Placed => palette.quiet(),
        Set::Waiting => palette.muted.opacity(0.6),
        Set::Off => palette.danger,
    }
}

/// A pull request's cairn, `size` logical pixels square. A stone in place is solid, one that is
/// waited for an outline, and one with something wrong red and out of line, so that it can be told
/// without its colour. The tooltip says all four in words.
pub fn stones(pull: &Pull, size: f32, cx: &App) -> impl IntoElement + use<> {
    let palette = cx.palette().clone();
    let unit = size / 24.;
    let sets = pull.stones();
    // One that is closed is nothing to act on.
    let whole = sets.iter().all(|set| *set == Set::Placed) && pull.state != PullState::Closed;
    let words: Vec<(Set, &'static str, SharedString)> = Stone::ALL
        .iter()
        .rev()
        .map(|stone| {
            let (name, how) = stone_words(pull, *stone);
            (pull.stone(*stone), name, how)
        })
        .collect();
    let number = pull.id.number;
    div()
        .id(("stones", number))
        .debug_selector(move || format!("stones:{number}"))
        .relative()
        .flex_none()
        .size(px(size))
        .children(STONES.into_iter().zip(sets).map(|((x, y, w, h), set)| {
            let color = stone_color(set, whole, &palette);
            let slipped = if set == Set::Off { 2.5 } else { 0. };
            div()
                .absolute()
                .left(px((x + slipped) * unit))
                .top(px(y * unit))
                .w(px(w * unit))
                .h(px(h * unit))
                .rounded_full()
                .map(|stone| match set {
                    Set::Waiting => stone.border_1().border_color(color),
                    _ => stone.bg(color),
                })
        }))
        .tooltip(move |window, cx| {
            let words = words.clone();
            Tooltip::element(move |_, cx| {
                let palette = cx.palette().clone();
                v_flex()
                    .gap_1()
                    .children(words.iter().map(|(set, name, how)| {
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(10.))
                                    .h(px(5.))
                                    .rounded_full()
                                    .map(|dot| match set {
                                        Set::Waiting => dot.border_1().border_color(palette.muted),
                                        set => dot.bg(stone_color(*set, whole, &palette)),
                                    }),
                            )
                            .child(div().w(px(120.)).child(*name))
                            .child(div().text_color(palette.muted).child(how.clone()))
                    }))
            })
            .build(window, cx)
        })
}

/// A colour of the mineral lanes, always the same one for the same name.
pub fn color_of(name: &str, cx: &App) -> Hsla {
    // FNV-1a: the standard hasher promises nothing between Rust versions.
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    cx.palette().lane((hash >> 16) as u16)
}

/// The colour a repository has in every list.
pub fn repository_color(repository: &Repository, cx: &App) -> Hsla {
    color_of(&repository.full_name().to_lowercase(), cx)
}

/// What somebody is called in a sentence.
pub fn name_of(person: &Person) -> SharedString {
    match person.you {
        true => "you".into(),
        false => person.name.clone().into(),
    }
}

/// The same at the start of a line or a sentence.
pub fn name_first(person: &Person) -> SharedString {
    match person.you {
        true => "You".into(),
        false => person.name.clone().into(),
    }
}

/// Up to two letters somebody can be told by: of their names, or of the parts of a login.
pub fn initials(name: &str) -> String {
    let mut parts = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .split([' ', '-', '_', '.'])
        .filter_map(|part| part.chars().find(|c| c.is_alphanumeric()));
    let first = parts.next().unwrap_or('?');
    let last = parts.next_back();
    first
        .to_uppercase()
        .chain(last.into_iter().flat_map(char::to_uppercase))
        .collect()
}

/// Somebody, as their initials on a colour of their own. Cairn asks no server for a picture of
/// them.
pub fn face(person: &Person, size: f32, cx: &App) -> Div {
    let palette = cx.palette();
    // git has "Sam Rivera" where a forge has "sam-rivera".
    let letters: String = (person.name.chars())
        .filter(|letter| letter.is_alphanumeric())
        .collect();
    let color = color_of(&letters, cx);
    div()
        .flex_none()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .map(|face| match person.team {
            true => face.rounded(px(size * 0.3)),
            false => face.rounded_full(),
        })
        .bg(color.opacity(if palette.dark { 0.24 } else { 0.16 }))
        .text_color(color.blend(palette.text.opacity(0.4)))
        .text_size(px((size * 0.42).max(8.)))
        .line_height(px(size))
        .child(initials(&person.name))
}

/// A sign for a verdict: which icon, its colour, and what it says.
pub fn verdict_sign(verdict: Option<Verdict>, palette: &Palette) -> (IconName, Hsla, &'static str) {
    match verdict {
        Some(Verdict::Approved) => (IconName::Check, palette.success, "Approved"),
        Some(Verdict::ApprovedWithSuggestions) => (
            IconName::Check,
            palette.success,
            "Approved with suggestions",
        ),
        Some(Verdict::Commented) => (IconName::MessageSquare, palette.muted, "Commented"),
        Some(Verdict::ChangesRequested) => {
            (IconName::CircleAlert, palette.warning, "Asked for changes")
        }
        Some(Verdict::Rejected) => (IconName::CircleX, palette.danger, "Rejected"),
        None => (IconName::Clock, palette.muted, "Not reviewed yet"),
    }
}

/// The same for a check.
pub fn check_sign(state: CheckState, palette: &Palette) -> (IconName, Hsla, &'static str) {
    match state {
        CheckState::Waiting => (IconName::CircleDashed, palette.muted, "Waiting"),
        CheckState::Running => (IconName::CircleDot, palette.accent, "Running"),
        CheckState::Passed => (IconName::CircleCheck, palette.success, "Passed"),
        CheckState::Failed => (IconName::CircleX, palette.danger, "Failed"),
        CheckState::Skipped => (IconName::CircleSlash, palette.muted, "Skipped"),
    }
}

/// The icon and colour of a pull request's state.
pub fn state_sign(pull: &Pull, palette: &Palette) -> (IconName, Hsla, &'static str) {
    match (pull.state, pull.draft) {
        (PullState::Merged, _) => (IconName::GitMerge, palette.accent, "Merged"),
        (PullState::Closed, _) => (IconName::GitPullRequestClosed, palette.muted, "Closed"),
        (PullState::Open, true) => (IconName::GitPullRequestDraft, palette.muted, "Draft"),
        (PullState::Open, false) => (IconName::GitPullRequest, palette.quiet(), "Open"),
    }
}

/// How many lines come and go, in figures of one width. A side without any is left out, unless
/// both are.
pub fn lines(size: Size, cx: &App) -> Div {
    let palette = cx.palette();
    let side = |sign: char, count: u32, color: Hsla| {
        div().text_color(color).child(format!("{sign}{count}"))
    };
    h_flex()
        .flex_none()
        .gap(px(6.))
        .font_features(figures())
        .when(size.added > 0 || size.removed == 0, |lines| {
            lines.child(side('+', size.added, palette.added))
        })
        .when(size.removed > 0, |lines| {
            lines.child(side('−', size.removed, palette.removed))
        })
}

/// A label, in its own colour as far as that can be read here.
pub fn label(label: &Label, cx: &App) -> Div {
    let palette = cx.palette();
    let own: Hsla = label.color.map_or(palette.muted, |color| rgb(color).into());
    // Any lightness the forge has, brought to one that shows on this theme. Green and yellow are
    // brighter than they are light.
    let color = Hsla {
        l: match palette.dark {
            true => 0.72,
            false if (0.1..0.55).contains(&own.h) => 0.24,
            false => 0.36,
        },
        s: own.s.min(0.6),
        ..own
    };
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(5.))
        .bg(color.opacity(0.14))
        .text_color(color)
        .text_size(px(11.))
        .line_height(px(18.))
        .child(label.name.clone())
}

/// An icon at the size text beside it has.
pub fn icon(name: IconName, color: Hsla) -> Icon {
    Icon::new(name).size(px(14.)).text_color(color).flex_none()
}

/// Markdown that somebody wrote on a forge. Its links open in the browser. Its pictures aren't
/// fetched, because they can be on any server.
pub fn markdown(
    id: impl Into<gpui::ElementId>,
    text: &str,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    super::markdown::view(id, text, cx)
}
