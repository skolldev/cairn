//! The lines of the list, as they are drawn.

use cairn_forge::{Reviewer, Turn, Verdict, Why};
use gpui::{
    AnyElement, App, Context, FontWeight, Hsla, IntoElement, MouseButton, ParentElement, Pixels,
    SharedString, Styled, Window, div, prelude::*, px, rems,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable as _, h_flex, v_flex};

use super::moves::Spot;
use super::order::{self, Entry, Group, Remedy};
use super::{Cursor, Dashboard, Line};
use crate::icons::IconName;
use crate::pulls::kit;
use crate::theme::{ActivePalette, Palette, figures};
use crate::when;

pub const ROW: f32 = 52.;
pub const HEADING: f32 = 32.;
/// How much further a group is from the one above it.
pub const APART: f32 = 16.;
pub const MORE: f32 = 36.;
pub const NOTICE: f32 = 60.;

/// How wide the page gets, and what it always leaves free at its sides.
const COLUMN: f32 = 1040.;
const SIDE: f32 = 20.;
/// From the edge of a row to what is in it. Everything on the page that has no edge of its own
/// starts here too, so that one line runs down all of it.
pub const INSET: f32 = 12.;

/// How far the column is from the edge of a page this wide.
pub fn margin(page: Pixels) -> Pixels {
    ((page - px(COLUMN)) / 2.).max(px(SIDE))
}

/// `inside`, in the column.
pub fn column(inside: impl IntoElement) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .px(px(SIDE))
        .child(div().w_full().max_w(px(COLUMN)).child(inside))
}

/// Below this width a row leaves out who reviews, and all but one label.
const WIDE: f32 = 860.;
const FACE: f32 = 20.;
pub const STONES: f32 = 28.;
/// How high a line of a row's title is, and one of the smaller words below it.
const TITLE: f32 = 1.4;
const ABOUT: f32 = 1.25;

impl Dashboard {
    pub(super) fn line(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = match &self.lines[ix] {
            Line::Notice(notice) => self.notice(*notice, cx),
            Line::Heading { group, count, .. } => {
                let now = cx.background_executor().now();
                let away = self.moves.away(&Spot::Heading(*group), now);
                heading(*group, *count, away, cx)
            }
            Line::Pull(pull) => {
                let pull = pull.clone();
                self.row(ix, &pull, window, cx)
            }
            Line::More { hidden } => self.more(*hidden, cx),
        };
        column(line)
            .h(px(self.lines[ix].height()))
            .into_any_element()
    }

    fn row(
        &self,
        ix: usize,
        pull: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = cx.palette().clone();
        let now = cx.background_executor().now();
        let spot = Spot::Pull(pull.id.clone());
        let (away, trace) = (self.moves.away(&spot, now), self.moves.trace(&spot, now));
        let wide = window.viewport_size().width >= px(WIDE);
        let id = pull.id.clone();
        let named = format!("{}#{}", id.repository.name, id.number);
        let selected = self.cursor == Some(Cursor::Pull(id.clone()));
        let yours = Group::of(pull) == Group::Yours;
        h_flex()
            .id(SharedString::from(format!(
                "row:{}",
                id.repository.web_pull(id.number)
            )))
            .debug_selector(move || format!("dashboard:pull:{named}"))
            .relative()
            .top(px(away))
            .h(px(ROW))
            .w_full()
            .px(px(INSET))
            .gap_3()
            .rounded(px(6.))
            .cursor_pointer()
            // One on its way over others isn't mixed up with them.
            .when(away != 0. && !selected, |row| row.bg(palette.background))
            .when(trace > 0., |row| {
                row.bg(palette
                    .background
                    .blend(palette.accent.opacity(0.16 * trace)))
            })
            .when(!selected, |row| row.hover(|row| row.bg(palette.row_hover)))
            .active(|row| row.bg(palette.row_selected))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.go_to(ix, cx);
                this.activate(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    this.open_menu(ix, event.position, window, cx);
                    // Or the list takes the focus from the menu.
                    cx.stop_propagation();
                }),
            )
            .child(kit::stones(pull, STONES, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .line_height(rems(TITLE))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .when(yours, |title| title.font_weight(FontWeight::MEDIUM))
                                    .child(pull.title.clone()),
                            )
                            .children(
                                (pull.labels.iter().take(if wide { 3 } else { 1 }))
                                    .map(|label| kit::label(label, cx)),
                            ),
                    )
                    .child(self.about(pull, cx)),
            )
            .when(wide, |row| row.child(faces(pull, &palette, cx)))
            .child(
                v_flex()
                    .flex_none()
                    .w(px(136.))
                    .items_end()
                    .gap(px(2.))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .line_height(rems(TITLE))
                            .text_color(tone(pull, &palette))
                            .when(yours, |why| why.font_weight(FontWeight::MEDIUM))
                            .child(order::why(pull)),
                    )
                    .children((pull.size).map(|size| {
                        kit::lines(size, cx)
                            .text_size(rems(0.8))
                            .line_height(rems(ABOUT))
                    })),
            )
            .into_any_element()
    }

    /// Where it is, whose it is, and when it last changed.
    fn about(&self, pull: &Entry, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let id = &pull.id;
        let chip = self
            .chips
            .iter()
            .find(|chip| chip.repository == id.repository);
        let name = chip.map_or_else(|| id.repository.name.clone(), |chip| chip.name.clone());
        let author = kit::name_of(&pull.author);
        let updated = pull.updated;
        h_flex()
            .min_w_0()
            .gap(px(6.))
            .text_size(rems(0.8))
            .line_height(rems(ABOUT))
            .text_color(palette.muted)
            .child(dot(kit::repository_color(&id.repository, cx)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_features(figures())
                    .child(format!("{name} #{}", id.number)),
            )
            .child(between(palette))
            .child(div().flex_none().max_w(px(180.)).truncate().child(author))
            .child(between(palette))
            .child(
                div()
                    .id("when")
                    .flex_none()
                    .child(when::relative(updated, when::now()))
                    .tooltip(move |window, cx| {
                        let exact = format!("Last changed {}", when::exact(updated));
                        Tooltip::new(exact).build(window, cx)
                    }),
            )
    }

    fn more(&self, hidden: usize, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let selected = self.cursor == Some(Cursor::More);
        let (icon, says) = match hidden {
            0 => (IconName::ChevronUp, "Show fewer".to_owned()),
            n => (IconName::ChevronDown, format!("Show {n} more")),
        };
        h_flex()
            .id("dashboard-more")
            .debug_selector(|| "dashboard:more".to_owned())
            .h(px(MORE))
            .w_full()
            .px(px(INSET))
            .gap_3()
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(palette.quiet())
            .when(!selected, |row| row.hover(|row| row.bg(palette.row_hover)))
            .active(|row| row.bg(palette.row_selected))
            .on_click(cx.listener(|this, _, _, cx| {
                this.cursor = Some(Cursor::More);
                this.show_whole(cx);
            }))
            .child(
                div()
                    .w(px(STONES))
                    .flex()
                    .justify_center()
                    .child(kit::icon(icon, palette.muted)),
            )
            .child(says)
            .into_any_element()
    }

    /// What couldn't be read, and what to do about it.
    pub(super) fn notice(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let notice = &self.notices[ix];
        let now = when::now();
        let icon = match &notice.problem {
            cairn_forge::Problem::SignIn(_) => IconName::KeyRound,
            cairn_forge::Problem::Offline(_) => IconName::CloudOff,
            cairn_forge::Problem::Limited { .. } => IconName::Clock,
            _ => IconName::TriangleAlert,
        };
        let title = notice.title();
        let said = title.clone();
        let remedy = notice.remedy(now);
        // The one thing to do, as long as there is no pull request to look at.
        let main = ix == 0 && !self.lines.iter().any(|line| matches!(line, Line::Pull(_)));
        let button = |id: &'static str, label: &'static str| {
            Button::new((id, ix))
                .debug_selector(move || format!("dashboard:{id}:{ix}"))
                .small()
                .label(label)
        };
        // What the forge or the network said, for whoever has to find out more.
        let words = notice.problem.to_string();
        h_flex()
            .id(("notice", ix))
            .debug_selector(move || format!("dashboard:notice:{said}"))
            .h(px(NOTICE - 8.))
            .w_full()
            .px(px(INSET))
            .gap_3()
            .rounded(px(6.))
            .bg(palette.panel)
            .child(
                div()
                    .w(px(STONES))
                    .flex()
                    .justify_center()
                    .child(kit::icon(icon, palette.warning)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().truncate().line_height(rems(TITLE)).child(title))
                    .child(
                        div()
                            .truncate()
                            .text_size(rems(0.8))
                            .line_height(rems(ABOUT))
                            .text_color(palette.muted)
                            .child(notice.detail(now)),
                    ),
            )
            .tooltip(move |window, cx| Tooltip::new(words.clone()).build(window, cx))
            .children(match remedy {
                Remedy::Token(url) => Some(
                    button("token", "Add a token")
                        .when(main, |button| button.primary())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let url = url.clone();
                            this.in_tabs(window, cx, |tabs, window, cx| {
                                tabs.ask_for_token(url, window, cx);
                            });
                        })),
                ),
                Remedy::Again => Some(
                    button("again", "Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.read_again(cx))),
                ),
                Remedy::Wait => None,
            })
            .into_any_element()
    }
}

fn heading(group: Group, count: usize, away: f32, cx: &App) -> AnyElement {
    let palette = cx.palette();
    h_flex()
        .debug_selector(move || format!("dashboard:group:{}:{count}", group.title()))
        .relative()
        .top(px(away))
        .size_full()
        .items_end()
        .px(px(INSET))
        .pb(px(8.))
        .gap_2()
        .line_height(rems(1.2))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(group.title()))
        .child(
            div()
                .text_color(palette.muted)
                .font_features(figures())
                .child(count.to_string()),
        )
        .into_any_element()
}

pub fn dot(color: Hsla) -> impl IntoElement {
    div().flex_none().size(px(7.)).rounded_full().bg(color)
}

pub fn between(palette: &Palette) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .text_color(palette.muted.opacity(0.6))
        .child("·")
}

/// What is the user's to do stands out from what isn't, and what can go in has the accent of its
/// whole cairn.
fn tone(pull: &Entry, palette: &Palette) -> Hsla {
    match pull.turn() {
        Turn::Yours(Why::Merge) => palette.accent,
        Turn::Yours(_) => palette.text,
        Turn::Theirs(_) => palette.muted,
    }
}

/// Who reviews it. Those who haven't yet are an outline, as a stone that is waited for, and the
/// others have the sign of their verdict.
fn faces(pull: &Entry, palette: &Palette, cx: &App) -> impl IntoElement + use<> {
    const SHOWN: usize = 4;
    let more = pull.reviewers.len().saturating_sub(SHOWN);
    h_flex()
        .flex_none()
        .gap_1()
        .children(
            (pull.reviewers.iter().take(SHOWN).enumerate()).map(|(ix, reviewer)| {
                let says = format!(
                    "{}: {}",
                    kit::name_first(&reviewer.person),
                    kit::verdict_sign(reviewer.verdict, palette).2
                );
                div()
                    .id(("face", ix))
                    .relative()
                    .child(kit::face(&reviewer.person, FACE, cx).when(
                        reviewer.verdict.is_none(),
                        |face| {
                            face.bg(gpui::transparent_black())
                                .border_1()
                                .border_color(palette.muted.opacity(0.45))
                        },
                    ))
                    .children(mark(reviewer, palette).map(|color| {
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(9.))
                            .rounded_full()
                            .border_2()
                            .border_color(palette.background)
                            .bg(color)
                    }))
                    .tooltip(move |window, cx| Tooltip::new(says.clone()).build(window, cx))
            }),
        )
        .when(more > 0, |faces| {
            faces.child(
                div()
                    .text_size(rems(0.8))
                    .text_color(palette.muted)
                    .child(format!("+{more}")),
            )
        })
}

fn mark(reviewer: &Reviewer, palette: &Palette) -> Option<Hsla> {
    match reviewer.verdict? {
        Verdict::Commented => None,
        verdict if verdict.approves() => Some(palette.success),
        _ => Some(palette.danger),
    }
}
