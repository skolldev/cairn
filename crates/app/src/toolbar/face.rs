//! What moves on the toolbar's buttons: the icon, which shows how the button's Job gets on, and the
//! count beside Pull and Push. Both keep to the width they need, whatever the Job does.

use std::time::Instant;

use gpui::{
    AnimationExt as _, App, Hsla, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Svg, Transformation, Window, div, point, prelude::*, px, svg,
};

use crate::icons::IconName;
use crate::jobs::Standing;
use crate::jobs::signs::{self, Turn};
use crate::motion;
use crate::motion::{Glide, QUICK};
use crate::quit::TabId;
use crate::theme;
use crate::theme::ActivePalette;

const ACROSS: f32 = 14.;

/// How far the arrow of a Pull or a Push goes.
const REACH: f32 = 3.;

/// The two parts of the icons of Pull and Push, `arrow-down-to-line` and `arrow-up-from-line`, so
/// that the arrow moves and its line stays.
const PULL_ARROW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17V3"/><path d="m6 11 6 6 6-6"/></svg>"#;
const PUSH_ARROW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m18 9-6-6-6 6"/><path d="M12 3v14"/></svg>"#;
const LINE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 21h14"/></svg>"#;

fn part(data: &[u8], color: Hsla) -> Svg {
    svg()
        .data(data)
        .absolute()
        .inset_0()
        .size(px(ACROSS))
        .text_color(color)
}

#[derive(IntoElement)]
pub struct Face {
    pub id: &'static str,
    pub tab: TabId,
    pub icon: IconName,
    pub standing: Standing,
}

impl Face {
    /// While the Job runs. `turn` is where a turning icon is by now.
    fn busy(self, color: Hsla, turned: f32, cx: &App) -> gpui::AnyElement {
        // Without motion a ring says more than the button's own icon would.
        if cx.reduce_motion() {
            return signs::running(px(ACROSS), color).into_any_element();
        }
        let arrow = |arrow, from: f32| {
            let far = Transformation::translate(point(px(0.), px(from)));
            div()
                .relative()
                .size(px(ACROSS))
                .child(part(arrow, color).with_timed_transformation(signs::arriving_from(far)))
                .child(part(LINE, color))
                .into_any_element()
        };
        match self.icon {
            IconName::RefreshCw => signs::picture(self.icon, px(ACROSS), color)
                // The app's clock is somewhere in a turn already, and this one begins at rest.
                .with_animation("clock", signs::clock(), move |icon, clock| {
                    icon.with_timed_transformation(signs::turning_from(Turn::by(turned - clock)))
                })
                .into_any_element(),
            IconName::ArrowDownToLine => arrow(PULL_ARROW, -REACH),
            IconName::ArrowUpFromLine => arrow(PUSH_ARROW, REACH),
            _ => signs::running(px(ACROSS), color).into_any_element(),
        }
    }
}

impl RenderOnce for Face {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = window.text_style().color;
        let id = self.id;
        // Only for as long as the button is on screen: another tab's icons begin at rest.
        let turn = window.use_keyed_state((id, self.tab.0), cx, |_, _| None::<Turn>);
        let now: Instant = cx.background_executor().now();
        let turn = turn.update(cx, |turn, _| {
            match self.standing {
                Standing::Busy => {
                    if turn.is_none_or(|turn| turn.is_stopped()) {
                        *turn = Some(Turn::start(now));
                    }
                }
                // The check has taken the icon's place.
                Standing::Landed(_) => *turn = None,
                Standing::Idle | Standing::Told(_) => {
                    if let Some(turn) = turn {
                        turn.stop(now);
                    }
                }
            }
            *turn
        });
        let turned = turn.map_or(0., |turn| turn.made(now));
        match self.standing {
            Standing::Busy => self.busy(color, turned, cx),
            Standing::Landed(at) => div()
                .debug_selector(move || format!("toolbar:{id}:landed"))
                .child(signs::Landing {
                    icon: IconName::Check,
                    across: px(ACROSS),
                    color: cx.palette().success,
                    at,
                })
                .into_any_element(),
            Standing::Told(at) => {
                let part = motion::settled(at, QUICK, window, cx);
                signs::picture(self.icon, px(ACROSS), color)
                    .with_transformation(Transformation::alpha(part))
                    .into_any_element()
            }
            Standing::Idle => {
                let icon = signs::picture(self.icon, px(ACROSS), color);
                let turns = matches!(self.icon, IconName::RefreshCw) && !cx.reduce_motion();
                match turn.filter(|turn| turns && turn.moving(now)) {
                    Some(_) => {
                        window.request_animation_frame();
                        icon.with_transformation(Turn::by(turned))
                    }
                    None => icon,
                }
                .into_any_element()
            }
        }
    }
}

/// How many commits there are to pull or to push. Its room opens and closes, so that the buttons
/// after it slide and don't jump.
#[derive(IntoElement)]
pub struct Count {
    pub id: &'static str,
    pub tab: TabId,
    pub arrow: char,
    pub count: Option<usize>,
}

/// Between the label and the count, as between the icon and the label.
const GAP: f32 = 4.;

impl RenderOnce for Count {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut style = window.text_style();
        style.font_features = theme::figures();
        let text = match self.count {
            None | Some(0) => SharedString::default(),
            Some(count) => format!("{}{count}", self.arrow).into(),
        };
        let needs = if text.is_empty() {
            0.
        } else {
            let size = style.font_size.to_pixels(window.rem_size());
            let run = style.to_run(text.len());
            let line = window
                .text_system()
                .shape_line(text.clone(), size, &[run], None);
            GAP + f32::from(line.width).ceil()
        };
        let known = self.count.is_some();
        let room =
            window.use_keyed_state((self.id, self.tab.0), cx, |_, _| (Glide::at(needs), known));
        let now: Instant = cx.background_executor().now();
        let still = cx.reduce_motion();
        let room = room.update(cx, |(room, was_known), _| {
            // The first count is no change: a window that opens doesn't assemble itself.
            let first = !std::mem::replace(was_known, known);
            if still || first {
                room.jump(needs);
            } else {
                room.go(needs, now);
            }
            *room
        });
        if room.moving(now) {
            window.request_animation_frame();
        }
        div()
            .flex_none()
            .w(px(room.value(now)))
            // The button puts as much between all its parts, and this one can be nothing at all.
            .ml(px(-GAP))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(cx.palette().muted)
            .font_features(theme::figures())
            .child(div().ml(px(GAP)).child(text))
    }
}
