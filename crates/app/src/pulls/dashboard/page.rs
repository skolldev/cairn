//! The page around the list: how much there is to do, what the list is narrowed to, and what is
//! said when there is no list.

use gpui::{
    Anchor, AnyElement, App, Context, Focusable as _, FontWeight, IntoElement, ParentElement,
    Render, SharedString, Styled, Window, anchored, canvas, deferred, div, fill, point, prelude::*,
    px, rems, size, svg,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Escape, Input, MoveDown, MoveUp};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, Selectable as _, Sizable as _, h_flex, v_flex, v_virtual_list};

use super::order;
use super::rows::{self, INSET, column};
use super::{Blank, Chip, Dashboard, Offer};
use crate::actions;
use crate::icons::{self, IconName};
use crate::jobs::Standing;
use crate::pulls::kit;
use crate::quit::TabId;
use crate::shortcuts;
use crate::theme::{ActivePalette, figures};
use crate::toolbar::face::Face;
use crate::when;

/// A window lower than this has its first row nearer to the top.
const LOW: f32 = 680.;
const FILTER: f32 = 220.;

impl Dashboard {
    /// How much waits, how old that is, and what to do on the whole page.
    fn top(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let pulls = self.pulls.read(cx);
        let places = pulls.places().unwrap_or_default();
        let lists = || {
            places
                .iter()
                .filter_map(|place| pulls.list(&place.repository))
        };
        let read = lists().filter(|list| list.pulls.is_some()).count();
        let yours = pulls.yours();
        let title = match read {
            0 => "Pull requests".to_owned(),
            _ => order::headline(yours),
        };
        let said = title.clone();
        let tally = match read {
            0 if !self.notices.is_empty() => Some("Nothing could be read yet".to_owned()),
            0 if self.slow && pulls.places().is_none() => {
                Some("Looking for your repositories".to_owned())
            }
            0 if self.slow && !places.is_empty() => Some("Reading them now".to_owned()),
            0 => None,
            _ => Some(order::tally(pulls.all().count(), read)),
        };
        // As old as the oldest of them, since that is what the user has to reckon with.
        let age = (lists().filter_map(|list| list.read).min())
            .map(|at| format!("Read {}", when::relative(at, when::now())));
        let reading = pulls.is_reading() || pulls.places().is_none();
        let offers = self.offers(cx);
        // Nothing is left to do, which is what a whole cairn stands for. An empty page has its own.
        let done = yours == 0 && pulls.all().next().is_some();
        h_flex()
            .w_full()
            .items_center()
            .gap_4()
            .px(px(INSET))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .when(done, |title| {
                        title.child(
                            svg()
                                .path(icons::CAIRN)
                                .flex_none()
                                .size(px(34.))
                                .text_color(palette.accent),
                        )
                    })
                    .child(
                        v_flex()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .debug_selector(move || format!("dashboard:says:{said}"))
                                    .truncate()
                                    .text_size(rems(1.5))
                                    .line_height(rems(1.9))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                h_flex()
                                    .h(rems(1.3))
                                    .gap(px(6.))
                                    .text_color(palette.muted)
                                    .font_features(figures())
                                    .children(tally)
                                    .when(age.is_some(), |line| line.child(rows::between(&palette)))
                                    .children(age.map(|age| {
                                        div()
                                            .debug_selector(|| "dashboard:age".to_owned())
                                            .truncate()
                                            .child(age)
                                    })),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(
                        Button::new("dashboard-refresh")
                            .debug_selector(move || format!("dashboard:refresh:{reading}"))
                            .ghost()
                            .small()
                            .w(px(28.))
                            .h(px(28.))
                            .child(Face {
                                id: "dashboard-refresh",
                                tab: TabId(0),
                                icon: IconName::RefreshCw,
                                standing: match reading {
                                    true => Standing::Busy,
                                    false => Standing::Idle,
                                },
                            })
                            .accessibility_label("Read again")
                            .tooltip_with_action(
                                "Read again",
                                &super::keys::ReadAgain,
                                Some(super::keys::CONTEXT),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.read_again(cx))),
                    )
                    .when(!offers.is_empty(), |buttons| {
                        buttons.child(self.new_pull(offers, "dashboard-new", cx))
                    }),
            )
    }

    /// The way to a new pull request, from the branch a clone is on.
    fn new_pull(
        &self,
        offers: Vec<Offer>,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pulls = self.pulls.clone();
        let this = cx.weak_entity();
        Button::new(id)
            .debug_selector(move || id.replacen('-', ":", 1))
            .small()
            .h(px(28.))
            .px(px(10.))
            .icon(IconName::GitPullRequestCreateArrow)
            .label("New pull request")
            // It hangs from the end of the button, which is the end of the column.
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu: PopupMenu, _, cx| {
                let menu = menu.label("From the branch a repository is on");
                offers.iter().fold(menu, |menu, offer| {
                    let pulls = pulls.read(cx);
                    let open = pulls.of_branch(&offer.repository, &offer.branch);
                    // A branch that others go into isn't one to make a pull request of.
                    let target = matches!(&*offer.branch, "main" | "master" | "trunk")
                        || (pulls.all()).any(|pull| {
                            pull.id.repository == offer.repository
                                && pull.target.name == offer.branch
                        });
                    let note = match open {
                        Some(pull) => format!("Open as #{}", pull.id.number),
                        None if target => "Switch to a branch first".to_owned(),
                        None => String::new(),
                    };
                    let color = kit::repository_color(&offer.repository, cx);
                    let (name, branch) = (offer.name.clone(), offer.branch.clone());
                    let said = format!("{name}, {branch}. {note}");
                    let item = PopupMenuItem::element(move |_, cx| {
                        let palette = cx.palette();
                        h_flex()
                            .flex_1()
                            .min_w(px(300.))
                            .gap_2()
                            .child(rows::dot(color))
                            .child(name.clone())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(palette.muted)
                                    .child(branch.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(palette.muted)
                                    .child(note.clone()),
                            )
                    })
                    .accessibility_label(said)
                    .disabled(target && open.is_none());
                    let (this, id) = (this.clone(), open.map(|pull| pull.id.clone()));
                    let (folder, branch) = (offer.folder.clone(), offer.branch.clone());
                    menu.item(item.on_click(move |_, window, cx| {
                        let (id, folder, branch) = (id.clone(), folder.clone(), branch.clone());
                        let _ = this.update(cx, |this, cx| match id {
                            Some(id) => this.open(id, window, cx),
                            None => this.in_tabs(window, cx, |tabs, window, cx| {
                                tabs.open_new_pull(folder, branch, window, cx);
                            }),
                        });
                    }))
                })
            })
    }

    /// What the list is narrowed to: what is typed, and one of the repositories.
    fn narrowing(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let typing = self.filter.focus_handle(cx).is_focused(window);
        let empty = self.filter.read(cx).value().is_empty();
        let field = Input::new(&self.filter)
            .small()
            .cleanable(true)
            .prefix(
                Icon::new(IconName::Search)
                    .small()
                    .text_color(palette.muted),
            )
            .map(
                |field| match shortcuts::keycaps("/", cx).filter(|_| empty && !typing) {
                    Some(key) => field.suffix(key),
                    None => field,
                },
            );
        let field = div()
            .debug_selector(|| "dashboard:filter".to_owned())
            .flex_none()
            .w(px(FILTER))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            // The field clears itself first. The next one leaves it, and only one more the page.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                window.focus(&this.focus, cx);
                cx.notify();
            }))
            .child(field);
        let room = f32::from(
            window.viewport_size().width - rows::margin(window.viewport_size().width) * 2.,
        ) - FILTER
            - 2. * INSET;
        let size = f32::from(window.rem_size());
        let widths: Vec<f32> = self.chips.iter().map(|chip| width(chip, size)).collect();
        let shown = fits(&widths, room - 110. * size / 13., 50. * size / 13.);
        // The one the list is narrowed to is always in sight.
        let mut order: Vec<usize> = (0..self.chips.len()).collect();
        let only =
            (self.chips.iter()).position(|chip| Some(&chip.repository) == self.only.as_ref());
        if let Some(only) = only.filter(|only| *only >= shown) {
            order.remove(only);
            order.insert(shown.saturating_sub(1), only);
        }
        let (front, back) = order.split_at(shown);
        let all = self.chips.iter().map(|chip| chip.open).sum();
        h_flex()
            .w_full()
            .px(px(INSET))
            .gap_3()
            .child(field)
            .when(self.chips.len() > 1, |line| {
                line.child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(self.chip(None, all, cx))
                        .children(front.iter().map(|ix| {
                            let chip = &self.chips[*ix];
                            self.chip(Some(chip), chip.open, cx)
                        }))
                        .when(!back.is_empty(), |line| line.child(self.others(back, cx))),
                )
            })
    }

    fn chip(&self, chip: Option<&Chip>, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let only = chip.map(|chip| chip.repository.clone());
        let name = chip.map_or_else(|| "All".to_owned(), |chip| chip.name.clone());
        let chosen = only == self.only;
        let named = name.clone();
        Button::new(SharedString::from(format!("chip:{name}")))
            .debug_selector(move || format!("dashboard:only:{named}"))
            .ghost()
            .small()
            .flex_none()
            .px_2()
            .selected(chosen)
            .child(
                h_flex()
                    .gap(px(6.))
                    .text_color(if chosen {
                        palette.text
                    } else {
                        palette.quiet()
                    })
                    .children(
                        chip.map(|chip| rows::dot(kit::repository_color(&chip.repository, cx))),
                    )
                    .child(name)
                    .child(
                        div()
                            .text_size(rems(0.8))
                            .text_color(palette.muted)
                            .font_features(figures())
                            .child(count.to_string()),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // A second press takes it back.
                let only = if this.only == only {
                    None
                } else {
                    only.clone()
                };
                this.narrow(only, cx);
                window.focus(&this.focus, cx);
            }))
            .into_any_element()
    }

    /// The repositories the line has no room for.
    fn others(&self, back: &[usize], cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let chips: Vec<_> = (back.iter().map(|ix| &self.chips[*ix]))
            .map(|chip| (chip.repository.clone(), chip.name.clone(), chip.open))
            .collect();
        Button::new("dashboard-others")
            .debug_selector(|| "dashboard:others".to_owned())
            .ghost()
            .small()
            .flex_none()
            .px_2()
            .text_color(cx.palette().quiet())
            .label(format!("{} more", chips.len()))
            .dropdown_caret(true)
            .dropdown_menu(move |menu: PopupMenu, _, cx| {
                let menu = menu.scrollable(true).max_h(px(420.));
                chips.iter().fold(menu, |menu, (repository, name, open)| {
                    let color = kit::repository_color(repository, cx);
                    let (shown, open) = (name.clone(), *open);
                    let (this, repository) = (this.clone(), repository.clone());
                    menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            h_flex()
                                .flex_1()
                                .min_w(px(200.))
                                .gap_2()
                                .child(rows::dot(color))
                                .child(div().flex_1().child(shown.clone()))
                                .child(
                                    div()
                                        .text_color(cx.palette().muted)
                                        .font_features(figures())
                                        .child(open.to_string()),
                                )
                        })
                        .accessibility_label(name.clone())
                        .on_click(move |_, _, cx| {
                            let only = Some(repository.clone());
                            let _ = this.update(cx, |this, cx| this.narrow(only, cx));
                        }),
                    )
                })
            })
    }

    /// The highlight behind the row the cursor is on. Its place is asked for as it is painted,
    /// because only then has the list scrolled.
    fn under(&self, cx: &App) -> impl IntoElement + use<> {
        let (highlight, scroll) = (self.highlight.clone(), self.scroll.clone());
        let height = self.at().map_or(0., |at| self.lines[at].height());
        let color = cx.palette().row_selected;
        canvas(
            |_, _, _| {},
            move |list, (), window, cx| {
                let now = cx.background_executor().now();
                let Some((top, moves)) = highlight.at(now) else {
                    return;
                };
                let margin = rows::margin(list.size.width);
                let at = point(
                    list.left() + margin,
                    list.top() + px(top) + scroll.offset().y,
                );
                let across = size(list.size.width - margin * 2., px(height));
                window.paint_quad(fill(gpui::bounds(at, across), color).corner_radii(px(6.)));
                if moves && !cx.reduce_motion() {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .size_full()
    }

    fn list_of_rows(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let scrolled = self.moves.scrolled();
        let scroll = self.scroll.clone();
        // A line where rows go under the top.
        let edge = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                if scroll.offset().y < px(0.) {
                    window.paint_quad(fill(bounds, cx.palette().border));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(1.));
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .on_scroll(move |_, _, cx| {
                scrolled.set(Some(cx.background_executor().now()));
            })
            .child(self.under(cx))
            .child(
                v_virtual_list(
                    cx.entity(),
                    "dashboard-rows",
                    self.heights.clone(),
                    |this, lines, window, cx| {
                        lines
                            .map(|ix| this.line(ix, window, cx))
                            .collect::<Vec<_>>()
                    },
                )
                .pb_4()
                .track_scroll(&self.scroll),
            )
            .child(edge)
            .child(Scrollbar::vertical(&self.scroll).id("dashboard-scroll"))
    }

    /// What is there when no row is: why, and what to do if there is something to do.
    fn nothing(&self, blank: Blank, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let notices: Vec<AnyElement> = (0..self.notices.len())
            .map(|ix| {
                let notice = self.notice(ix, cx);
                column(notice).h(px(rows::NOTICE)).into_any_element()
            })
            .collect();
        let read = self.chips.len();
        let typed = self.filter.read(cx).value().trim().to_owned();
        let (title, help) = match blank {
            Blank::Looking if self.slow => {
                return v_flex()
                    .children(notices)
                    .child(ghosts(cx))
                    .into_any_element();
            }
            Blank::Looking | Blank::Unread => {
                return v_flex().children(notices).into_any_element();
            }
            Blank::NoForge => (
                "None of your repositories is on a forge",
                "Cairn finds pull requests through the remotes of the repositories you open here. \
                 It knows GitHub, Azure DevOps and Forgejo."
                    .to_owned(),
            ),
            Blank::Nothing => (
                "No pull request is open",
                "When somebody opens one, or asks for your review, it is here.".to_owned(),
            ),
            Blank::NoHit if typed.is_empty() => (
                "No pull request is open here",
                "The other repositories have some.".to_owned(),
            ),
            Blank::NoHit => match &self.only {
                Some(only) if read > 1 => (
                    "Nothing like that here",
                    format!("No open pull request of {} has “{typed}” in it.", only.name),
                ),
                _ => (
                    "Nothing like that here",
                    format!("No open pull request has “{typed}” in it."),
                ),
            },
        };
        let actions: Option<AnyElement> = match blank {
            Blank::NoForge => Some(
                h_flex()
                    .gap_2()
                    .child(self.command("Open a repository", actions::OpenRepository, cx))
                    .child(self.command("Clone one", actions::CloneRepository, cx))
                    .into_any_element(),
            ),
            Blank::NoHit => Some(
                Button::new("dashboard-clear")
                    .debug_selector(|| "dashboard:clear".to_owned())
                    .small()
                    .h(px(28.))
                    .px(px(12.))
                    .label("Show all of them")
                    .on_click(cx.listener(|this, _, window, cx| this.clear_filter(window, cx)))
                    .into_any_element(),
            ),
            _ => None,
        };
        v_flex()
            .children(notices)
            .child(
                v_flex()
                    .debug_selector(move || format!("dashboard:blank:{blank:?}"))
                    .items_center()
                    .text_center()
                    .gap_2()
                    .pt(px(72.))
                    .px_6()
                    .child(
                        svg()
                            .path(icons::CAIRN)
                            .size(px(if blank == Blank::Nothing { 48. } else { 32. }))
                            .mb_2()
                            .text_color(match blank {
                                Blank::Nothing => palette.accent,
                                _ => palette.muted.opacity(0.6),
                            }),
                    )
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().max_w(px(440.)).text_color(palette.muted).child(help))
                    .children(actions.map(|actions| div().pt_3().child(actions))),
            )
            .into_any_element()
    }

    /// A command of the window, as a button.
    fn command(
        &self,
        label: &'static str,
        action: impl gpui::Action + Clone,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(label)
            .debug_selector(move || format!("dashboard:{label}"))
            .small()
            .h(px(28.))
            .px(px(12.))
            .label(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                let action = action.boxed_clone();
                this.in_tabs(window, cx, |tabs, window, cx| tabs.run(action, window, cx));
            }))
    }

    /// The keys, where the eye ends up when it looks for them.
    fn hints(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let hint = |keys: &[&str], does: &'static str| {
            h_flex()
                .flex_none()
                .gap_1()
                .child(shortcuts::keycaps_of(keys, cx))
                .child(does)
        };
        let wide = window.viewport_size().width >= px(860.);
        div()
            .flex_none()
            .border_t_1()
            .border_color(palette.border)
            .child(column(
                h_flex()
                    .h(px(30.))
                    .px(px(INSET))
                    .gap_4()
                    .overflow_hidden()
                    .text_size(rems(0.8))
                    .text_color(palette.muted)
                    .child(hint(&["j", "k"], "Move"))
                    .child(hint(&["enter"], "Review"))
                    .child(hint(&["o"], "Open in the browser"))
                    .child(hint(&["m"], "Menu"))
                    .child(hint(&["/"], "Filter"))
                    .when(wide && self.chips.len() > 1, |hints| {
                        hints.child(hint(&["left", "right"], "Repository"))
                    }),
            ))
    }
}

/// Rows whose words are still on their way: still, and faint, for nothing is known yet.
fn ghosts(cx: &App) -> impl IntoElement + use<> {
    let palette = cx.palette();
    let color = palette.text.opacity(0.05);
    let bar = |width: f32| div().h(px(10.)).w(px(width)).rounded_full().bg(color);
    v_flex()
        .debug_selector(|| "dashboard:looking".to_owned())
        .pt(px(rows::HEADING))
        .children(
            [(320., 190.), (240., 220.), (380., 170.), (290., 200.)].map(|(title, about)| {
                column(
                    h_flex()
                        .h(px(rows::ROW))
                        .px(px(INSET))
                        .gap_3()
                        .child(
                            svg()
                                .path(icons::CAIRN)
                                .flex_none()
                                .size(px(rows::STONES))
                                .text_color(palette.text.opacity(0.08)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_2()
                                .child(bar(title))
                                .child(bar(about)),
                        )
                        .child(bar(72.)),
                )
            }),
        )
}

/// About how wide a repository's button is, at this size of the text.
fn width(chip: &Chip, text: f32) -> f32 {
    let letters = chip.name.chars().count() + chip.open.to_string().len();
    letters as f32 * text * 0.56 + 40.
}

/// How many of these fit, one after the other, with room left for the button of the others unless
/// all of them do.
fn fits(widths: &[f32], room: f32, others: f32) -> usize {
    if widths.iter().sum::<f32>() <= room {
        return widths.len();
    }
    let mut left = room - others;
    (widths.iter())
        .take_while(|width| {
            left -= **width;
            left >= 0.
        })
        .count()
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let now = cx.background_executor().now();
        if cx.reduce_motion() {
            self.moves.stop();
        }
        if self.moves.moving(now) {
            window.request_animation_frame();
        }
        let blank = self.blank(cx);
        let has_rows = blank.is_none();
        let narrows = has_rows || blank == Some(Blank::NoHit);
        let low = window.viewport_size().height < px(LOW);
        let list = match blank {
            None => self.list_of_rows(cx).into_any_element(),
            Some(blank) => div()
                .id("dashboard-blank")
                .size_full()
                .overflow_y_scroll()
                .child(self.nothing(blank, cx))
                .into_any_element(),
        };
        let menu = self.menu.as_ref().map(|open| {
            deferred(
                anchored()
                    .position(open.at)
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(open.menu.clone()),
            )
            .with_priority(1)
        });
        let top = v_flex()
            .w_full()
            .gap(px(if low { 12. } else { 20. }))
            .pt(px(if low { 16. } else { 28. }))
            .pb_3()
            .child(self.top(cx))
            .when(narrows, |top| top.child(self.narrowing(window, cx)));
        div()
            .key_context("Cairn")
            .debug_selector(|| "dashboard".to_owned())
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.background)
            .child(column(top).flex_none())
            .child(
                self.on_keys(div().id("dashboard-list"), cx)
                    .flex_1()
                    .min_h_0()
                    .child(list),
            )
            .when(has_rows, |page| page.child(self.hints(window, cx)))
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::fits;

    #[test]
    fn the_button_of_the_others_takes_room_only_if_there_are_others() {
        assert_eq!(fits(&[100., 100., 100.], 300., 60.), 3);
        assert_eq!(fits(&[100., 100., 100.], 299., 60.), 2);
        assert_eq!(fits(&[100., 100., 100.], 250., 60.), 1);
        assert_eq!(fits(&[400.], 300., 60.), 0);
        assert_eq!(fits(&[], 300., 60.), 0);
    }
}
