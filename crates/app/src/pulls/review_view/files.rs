//! The left of a review: the overview, how much of the change is left to read, and its files in the
//! order to read them.

use std::collections::HashMap;
use std::sync::Arc;

use cairn_repo::{LineStats, RepoPath};
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, Hsla, IntoElement, ParentElement,
    ScrollStrategy, Stateful, Styled, Window, div, prelude::*, px, relative, uniform_list,
};
use gpui_component::button::Button;
use gpui_component::label::Label;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Sizable as _, h_flex, v_flex};

use super::order::{Kind, Listed};
use super::{ReviewView, kit};
use crate::file_list;
use crate::icons::IconName;
use crate::pulls::review::{Files, Scope};
use crate::shortcuts::keycaps;
use crate::theme::{ActivePalette, Palette, figures};

const ROW: f32 = 28.;
/// How far a row's highlight stays from the panel's edges, and its content from the highlight's.
const INSET: f32 = 6.;

/// A row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// What the files below it are, by its name.
    Heading(&'static str),
    File(usize),
}

/// The files, with a heading above each kind that isn't the first thing to read.
fn rows(listed: &[Listed]) -> Vec<Row> {
    let mut rows = Vec::with_capacity(listed.len() + 3);
    let mut last = Kind::Source;
    for (ix, file) in listed.iter().enumerate() {
        if file.kind != last {
            rows.extend(file.kind.title().map(Row::Heading));
            last = file.kind;
        }
        rows.push(Row::File(ix));
    }
    rows
}

/// What a file's row needs to be drawn.
struct Drawn {
    file: Listed,
    /// How many characters the longest counts of the list have.
    widest: [usize; 2],
    viewed: bool,
    open: bool,
    /// The threads nobody has resolved, and the user's own drafts.
    said: (usize, usize),
}

impl ReviewView {
    pub(super) fn left(
        &mut self,
        open: Option<&RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let listed = self.review.read(cx).listed();
        let rows = Arc::new(rows(&listed));
        if self.revealed.as_ref() != open {
            self.revealed = open.cloned();
            let row = rows.iter().position(|row| match row {
                Row::File(ix) => Some(&listed[*ix].path) == open,
                Row::Heading(_) => false,
            });
            if let Some(row) = row {
                (self.scroll).scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
        let files = self.review.read(cx).files();
        v_flex()
            .debug_selector(|| "review:files".to_owned())
            .size_full()
            .bg(palette.panel)
            .pt(px(6.))
            .child(self.overview_row(open.is_none(), window, cx))
            .children(self.new_commits(cx))
            .children(self.scope(cx))
            .children(self.progress(window, cx))
            .child(match files {
                Files::Failed(words) => self.not_here(words.to_string(), cx),
                Files::Reading => div()
                    .debug_selector(|| "review:reading".to_owned())
                    .px_3()
                    .pt_3()
                    .text_color(palette.muted)
                    .child("Fetching the commits…")
                    .into_any_element(),
                Files::Here if listed.is_empty() => div()
                    .debug_selector(|| "review:no-files".to_owned())
                    .px_3()
                    .pt_3()
                    .text_color(palette.muted)
                    .child("It changes no files. They may be in the target already.")
                    .into_any_element(),
                Files::Here => self.list(rows, listed, cx),
            })
    }

    fn list(
        &self,
        rows: Arc<Vec<Row>>,
        listed: Arc<Vec<Listed>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "review-files",
                    rows.len(),
                    cx.processor(move |view, range: std::ops::Range<usize>, window, cx| {
                        let palette = cx.palette().clone();
                        let widest = widest(&listed);
                        let said = view.said(cx);
                        let review = view.review.read(cx);
                        let open = review.open_file(cx);
                        let drawn: Vec<Result<Drawn, &'static str>> = (rows[range].iter())
                            .map(|row| match row {
                                Row::Heading(name) => Err(*name),
                                Row::File(ix) => {
                                    let file = listed[*ix].clone();
                                    Ok(Drawn {
                                        viewed: review.is_viewed(&file.path),
                                        open: open.as_ref() == Some(&file.path),
                                        said: (said.get(file.path.as_bytes()).copied())
                                            .unwrap_or_default(),
                                        widest,
                                        file,
                                    })
                                }
                            })
                            .collect();
                        let focused = view.focus.is_focused(window);
                        (drawn.into_iter())
                            .map(|row| match row {
                                Err(name) => heading(name, &palette),
                                Ok(row) => view.file(row, focused, &palette, cx).into_any_element(),
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    /// How many threads are open on each file, and how many drafts, by its path.
    fn said(&self, cx: &Context<Self>) -> HashMap<Vec<u8>, (usize, usize)> {
        let review = self.review.read(cx);
        let mut said: HashMap<Vec<u8>, (usize, usize)> = HashMap::new();
        let threads = review.details(cx).map_or(&[][..], |own| &own.threads);
        for thread in threads.iter().filter(|thread| !thread.resolved) {
            let path = thread.anchor.path.as_bytes().to_vec();
            said.entry(path).or_default().0 += 1;
        }
        for draft in review.drafts() {
            let path = draft.anchor.path.as_bytes().to_vec();
            said.entry(path).or_default().1 += 1;
        }
        said
    }

    /// What is common to everything in this panel that can be open: an inset row, highlighted while
    /// it is.
    fn row(
        &self,
        id: String,
        open: bool,
        focused: bool,
        palette: &Palette,
    ) -> (Stateful<Div>, Div) {
        let group = gpui::SharedString::from(id.clone());
        let hover = palette.row_hover;
        let selector = id.clone();
        let outer = div()
            .id(group.clone())
            .debug_selector(move || selector)
            .group(group.clone())
            .h(px(ROW))
            .w_full()
            .px(px(INSET));
        let inner = h_flex()
            .size_full()
            .px(px(INSET))
            .gap_2()
            .rounded(px(6.))
            .map(|row| match (open, focused) {
                (true, true) => row.bg(palette.row_selected),
                (true, false) => row.bg(palette.row_selected.opacity(0.7)),
                (false, _) => row.group_hover(group, move |style| style.bg(hover)),
            });
        (outer, inner)
    }

    fn overview_row(
        &self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let focused = self.focus.is_focused(window);
        let (outer, inner) = self.row("review:overview".to_owned(), open, focused, &palette);
        outer
            .flex_none()
            .on_click(cx.listener(|view, _, window, cx| {
                (view.review).update(cx, |review, cx| review.show_overview(cx));
                window.focus(&view.focus, cx);
            }))
            .child(
                inner
                    .child(kit::icon(IconName::GitPullRequest, palette.muted))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Overview"),
                    )
                    .children(keycaps("o", cx)),
            )
    }

    /// "2 new commits", which wait until the user takes them.
    fn new_commits(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette().clone();
        let new = self.review.read(cx).new_commits(cx)?;
        let what = match new.count {
            Some(1) => "1 new commit".to_owned(),
            Some(count) => format!("{count} new commits"),
            None => "The commits were replaced".to_owned(),
        };
        let selector = format!("review:new-commits:{}", new.count.unwrap_or(0));
        let button = Button::new("take-commits")
            .debug_selector(|| "review:take-commits".to_owned())
            .xsmall()
            .label(match (new.coming, &new.failed) {
                (true, _) => "Fetching…",
                (_, Some(_)) => "Try again",
                _ => "Show",
            })
            .loading(new.coming)
            .on_click(cx.listener(|view, _, _, cx| {
                (view.review).update(cx, |review, cx| review.take_new_commits(cx));
            }));
        Some(
            v_flex()
                .debug_selector(move || selector)
                .flex_none()
                .mx(px(INSET))
                .mt_2()
                .p(px(INSET))
                .gap_1()
                .rounded(px(6.))
                .bg(palette.text.opacity(0.05))
                .child(
                    h_flex()
                        .gap_2()
                        .child(kit::icon(IconName::GitCommitHorizontal, palette.accent))
                        .child(div().flex_1().min_w_0().truncate().child(what))
                        .child(button),
                )
                .children(new.failed.map(|words| {
                    div().text_size(px(12.)).child(
                        Label::new(words.trim().to_owned())
                            .text_color(palette.danger)
                            .selectable(true),
                    )
                })),
        )
    }

    /// Everything, or only what came since the last look, when there is such a thing.
    fn scope(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette().clone();
        let review = self.review.read(cx);
        review.since()?;
        let scope = review.scope();
        let choice = |id: &'static str, label: &'static str, own: Scope| {
            let chosen = scope == own;
            div()
                .id(id)
                .debug_selector(move || format!("review:scope:{id}"))
                .flex_1()
                .flex_basis(gpui::auto())
                .h(px(22.))
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .whitespace_nowrap()
                .rounded(px(5.))
                .text_size(px(12.))
                .map(|half| match chosen {
                    true => half.bg(palette.text.opacity(0.1)).text_color(palette.text),
                    false => (half.text_color(palette.muted).cursor_pointer())
                        .hover(|half| half.text_color(palette.text)),
                })
                .child(label)
                .on_click(cx.listener(move |view, _, _, cx| {
                    (view.review).update(cx, |review, cx| review.set_scope(own, cx));
                }))
        };
        Some(
            h_flex()
                .flex_none()
                .mx(px(2. * INSET))
                .mt_2()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(6.))
                .bg(palette.text.opacity(0.06))
                .child(choice("everything", "Everything", Scope::Everything))
                .child(choice(
                    "since",
                    "Since your last look",
                    Scope::SinceLastLook,
                )),
        )
    }

    /// "3 of 8 viewed" over a quiet bar, which takes the accent once it is full, as a whole cairn
    /// does.
    fn progress(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette().clone();
        let review = self.review.read(cx);
        let (viewed, of) = review.progress_in_scope();
        let listed = review.listed();
        if of == 0 {
            return None;
        }
        let whole = viewed == of;
        let now = cx.background_executor().now();
        let part = viewed as f32 / of as f32;
        if cx.reduce_motion() {
            self.bar.jump(part);
        }
        self.bar.go(part, now);
        if self.bar.moving(now) {
            window.request_animation_frame();
        }
        let color = if whole {
            palette.accent
        } else {
            palette.quiet()
        };
        let sum = |lines: fn(LineStats) -> u32| -> u32 {
            let counted = listed.iter().filter_map(|file| file.lines);
            counted.map(lines).fold(0, u32::saturating_add)
        };
        let size = cairn_forge::Size {
            added: sum(|lines| lines.added),
            removed: sum(|lines| lines.removed),
            files: of as u32,
        };
        Some(
            v_flex()
                .debug_selector(move || format!("review:progress:{viewed}/{of}"))
                .flex_none()
                .px(px(2. * INSET))
                .pt_3()
                .pb_2()
                .gap(px(6.))
                .child(
                    h_flex()
                        .justify_between()
                        .text_size(px(12.))
                        .text_color(palette.muted)
                        .font_features(figures())
                        .child(match whole {
                            true if of == 1 => "Viewed".to_owned(),
                            true => format!("All {of} viewed"),
                            false => format!("{viewed} of {of} viewed"),
                        })
                        .child(kit::lines(size, cx)),
                )
                .child(
                    div()
                        .h(px(3.))
                        .w_full()
                        .rounded_full()
                        .bg(palette.text.opacity(0.08))
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .w(relative(self.bar.value(now).clamp(0., 1.)))
                                .bg(color),
                        ),
                ),
        )
    }

    fn not_here(&self, words: String, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        v_flex()
            .debug_selector(|| "review:failed".to_owned())
            .px_3()
            .pt_3()
            .gap_2()
            .items_start()
            .child(div().child("The commits couldn't be fetched"))
            .child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .child(
                        Label::new(words.trim().to_owned())
                            .text_color(palette.muted)
                            .selectable(true),
                    ),
            )
            .child(self.try_again(cx))
            .into_any_element()
    }

    /// A file: whether it is viewed, what happened to it, its name, and what was said on it.
    fn file(
        &self,
        row: Drawn,
        focused: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let Drawn {
            file,
            widest,
            viewed,
            open,
            said: (threads, drafts),
        } = row;
        let path = file.path.to_string();
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
        let clipped = || div().min_w_0().overflow_hidden().whitespace_nowrap();
        let mut folder = clipped()
            .text_ellipsis_start()
            .text_size(px(12.))
            .text_color(palette.muted)
            .child(folder.to_owned());
        // The folder gives up all of its room before the name gives up any, for a name that is
        // short of a hundredth of a pixel is cut in the middle.
        folder.style().flex_shrink = Some(1e9);
        // What a tool wrote, and what is read already, is there and no more.
        let quiet = viewed || file.kind == Kind::Generated;
        let whole = match &file.from {
            Some(from) => format!("{from} → {path}"),
            None => path.clone(),
        };
        let (outer, inner) = self.row(format!("review:file:{path}"), open, focused, palette);
        let shown = file.path.clone();
        outer
            .on_click(cx.listener(move |view, _, window, cx| {
                (view.review).update(cx, |review, cx| review.show_file(&shown, cx));
                view.focus_file(window, cx);
            }))
            .tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
            .tooltip_show_delay(std::time::Duration::from_millis(900))
            .child(
                inner
                    .child(self.tick(&file.path, viewed, palette, cx))
                    .child(file_list::status_mark(
                        file.letter,
                        letter_color(file.letter, palette),
                        palette,
                    ))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.))
                            .child(
                                clipped()
                                    .text_ellipsis_middle()
                                    .map(|name| match quiet && !open {
                                        true => name.text_color(palette.muted),
                                        false => name.font_weight(FontWeight::MEDIUM),
                                    })
                                    .child(name.to_owned()),
                            )
                            .child(folder),
                    )
                    .when(threads + drafts > 0, |row| {
                        let color = match drafts {
                            0 => palette.muted,
                            _ => palette.accent,
                        };
                        row.child(
                            h_flex()
                                .debug_selector(|| format!("review:said:{path}:{threads}+{drafts}"))
                                .flex_none()
                                .gap(px(3.))
                                .text_size(px(12.))
                                .font_features(figures())
                                .text_color(palette.quiet())
                                .child(
                                    gpui_component::Icon::new(IconName::MessageSquare)
                                        .size(px(12.))
                                        .text_color(color),
                                )
                                .child((threads + drafts).to_string()),
                        )
                    })
                    .child(match file.lines {
                        Some(lines) => counts(lines, widest, palette),
                        None => div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(palette.muted)
                            .child("binary"),
                    }),
            )
    }

    /// The box that says a file is viewed, and changes it.
    fn tick(
        &self,
        path: &RepoPath,
        viewed: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let path = path.clone();
        let name = path.to_string();
        let id = gpui::SharedString::from(format!("tick:{name}"));
        div()
            .id(id)
            .debug_selector(move || {
                format!(
                    "review:tick:{name}:{}",
                    if viewed { "viewed" } else { "not-viewed" }
                )
            })
            .flex_none()
            // Larger than it looks, so that it is easy to hit.
            .p(px(4.))
            .m(px(-4.))
            .child(
                div()
                    .size(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .map(|tick| match viewed {
                        true => (tick.border_color(gpui::transparent_black()))
                            .bg(palette.text.opacity(0.12))
                            .child(
                                gpui_component::Icon::new(IconName::Check)
                                    .size(px(10.))
                                    .text_color(palette.quiet()),
                            ),
                        false => tick.border_color(palette.muted.opacity(0.6)),
                    }),
            )
            .tooltip(move |window, cx| {
                let words = if viewed {
                    "Mark as not viewed"
                } else {
                    "Mark as viewed"
                };
                Tooltip::new(words).build(window, cx)
            })
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                // The row opens its file, and this doesn't.
                cx.stop_propagation();
                (view.review).update(cx, |review, cx| review.set_viewed(&path, !viewed, cx));
            }))
    }
}

/// What kind of files follow.
fn heading(name: &'static str, palette: &Palette) -> AnyElement {
    div()
        .debug_selector(move || format!("review:heading:{name}"))
        .h(px(ROW))
        .px(px(2. * INSET))
        .flex()
        .items_end()
        .pb(px(4.))
        .text_size(px(12.))
        .text_color(palette.muted)
        .child(name)
        .into_any_element()
}

/// How many characters the longest `+12` and `−3` of the list have, and none where there is none.
fn widest(listed: &[Listed]) -> [usize; 2] {
    let chars = |lines: u32| lines.checked_ilog10().map_or(0, |log| log as usize + 2);
    let counted = listed.iter().filter_map(|file| file.lines);
    counted.fold([0, 0], |[added, removed], lines| {
        [
            added.max(chars(lines.added)),
            removed.max(chars(lines.removed)),
        ]
    })
}

/// `+12 −3`, each in a column of its own.
fn counts(lines: LineStats, widest: [usize; 2], palette: &Palette) -> Div {
    let column = |sign: char, count: u32, chars: usize, color: Hsla| {
        (chars > 0).then(|| {
            div()
                .min_w(px(8. * chars as f32))
                .text_right()
                .text_color(color)
                .when(count > 0, |column| column.child(format!("{sign}{count}")))
        })
    };
    h_flex()
        .flex_none()
        .gap_1()
        .text_size(px(12.))
        .font_features(figures())
        .children(column('+', lines.added, widest[0], palette.added))
        .children(column('−', lines.removed, widest[1], palette.removed))
}

fn letter_color(letter: char, palette: &Palette) -> Hsla {
    match letter {
        'A' => palette.added,
        'D' => palette.removed,
        'R' => palette.renamed,
        _ => palette.modified,
    }
}
