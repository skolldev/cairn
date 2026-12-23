//! The selected commit: its message, who made it and when, its parents and the files it changed.

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{
    CommitDetails, CommitFile, CommitSnapshot, DiffSource, Oid, RefEntry, RefName, Signature,
};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Hsla, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::label::Label;
use gpui_component::menu::{ContextMenuExt, DropdownMenu};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, IconName, Sizable, h_flex, v_flex};

use crate::file_list::{self, FileItem, FileList, FileListEvent, files};
use crate::operations::Operations;
use crate::selection::{Selected, Selection};
use crate::theme::ActivePalette;
use crate::when;

/// How long the last commit stays while the next is read. Most are read sooner, and an empty
/// panel in between would only flicker.
const KEEP_LAST: Duration = Duration::from_millis(250);

/// How many digits of a parent's id to show.
const SHORT: usize = 10;

pub struct DetailsPanel {
    operations: Operations,
    selection: Entity<Selection>,
    files: Entity<FileList>,
    /// The commit shown. While another is being read, it is still the last one.
    commit: Option<Arc<CommitSnapshot>>,
    /// Why the selected commit couldn't be read.
    error: Option<String>,
    /// The selected commit has taken longer than [`KEEP_LAST`] to read.
    slow: bool,
    /// The commit last asked for.
    wanted: Option<Oid>,
    _waiting: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl DetailsPanel {
    pub fn new(
        operations: Operations,
        selection: Entity<Selection>,
        cx: &mut Context<Self>,
    ) -> Self {
        let files = cx.new(|cx| {
            let operations = operations.clone();
            FileList::new("commit-files", cx).menu(move |menu, files, _, cx| {
                file_list::path_menu(menu, operations.repo().read(cx).workdir(), files)
            })
        });
        let subscriptions = vec![
            cx.observe(&selection, |this, _, cx| this.selection_changed(cx)),
            cx.observe(operations.repo(), |_, _, cx| cx.notify()),
            cx.subscribe(&files, |this, _, event, cx| {
                if let FileListEvent::Show(file) = event {
                    this.show(file, cx);
                }
            }),
        ];
        Self {
            operations,
            selection,
            files,
            commit: None,
            error: None,
            slow: false,
            wanted: None,
            _waiting: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn set_commit(&mut self, commit: Arc<CommitSnapshot>, cx: &mut Context<Self>) {
        match &commit.result {
            Ok(details) if self.wanted.as_ref() == Some(&details.summary.id) => {
                let items = details.files.iter().map(FileItem::from).collect();
                self.files
                    .update(cx, |files, cx| files.replace_items(items, cx));
                self.error = None;
                self.commit = Some(commit);
            }
            // An amend reads HEAD's commit through the same Slot, for the commit panel.
            Ok(_) => return,
            Err(error) if self.shown().is_none() => self.error = Some(error.clone()),
            Err(_) => return,
        }
        self._waiting = None;
        self.mark_open(cx);
        cx.notify();
    }

    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let wanted = match self.selection.read(cx).selected() {
            Selected::Commit(id) => Some(id.clone()),
            Selected::WorkingTree => None,
        };
        if wanted.is_some() && wanted != self.wanted {
            self.wanted = wanted;
            self.error = None;
            self.slow = false;
            self._waiting = self.shown().is_none().then(|| {
                let timer = cx.background_executor().timer(KEEP_LAST);
                cx.spawn(async move |this, cx| {
                    timer.await;
                    let _ = this.update(cx, |this, cx| {
                        this.slow = true;
                        cx.notify();
                    });
                })
            });
        }
        self.mark_open(cx);
        cx.notify();
    }

    fn details(&self) -> Option<&CommitDetails> {
        self.commit.as_ref()?.result.as_ref().ok()
    }

    /// The selected commit, once it was read.
    fn shown(&self) -> Option<&CommitDetails> {
        self.details()
            .filter(|details| self.wanted.as_ref() == Some(&details.summary.id))
    }

    fn mark_open(&self, cx: &mut Context<Self>) {
        let open = self.shown().and_then(|details| {
            let file = self.selection.read(cx).file()?;
            (file.source == DiffSource::Commit(details.summary.id.clone()))
                .then(|| file.path.clone())
        });
        self.files.update(cx, |files, cx| files.set_open(open, cx));
    }

    fn show(&mut self, file: &FileItem, cx: &mut Context<Self>) {
        // The files of the last commit are still there while the next one is read.
        let Some(id) = self.shown().map(|details| details.summary.id.clone()) else {
            return;
        };
        self.selection.update(cx, |selection, cx| {
            selection.open_file(
                DiffSource::Commit(id),
                file.path.clone(),
                file.from.clone(),
                cx,
            );
        });
    }

    fn message(&self, details: &CommitDetails) -> impl IntoElement + use<> {
        let body = body(&details.message);
        v_flex()
            .gap_2()
            .child(
                div().id("subject").child(
                    Label::new(details.summary.subject.clone())
                        .selectable(true)
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD),
                ),
            )
            .when(!body.is_empty(), |message| {
                message.child(
                    div()
                        .id("body")
                        .debug_selector(|| "details:body".to_owned())
                        .child(Label::new(body.to_owned()).selectable(true)),
                )
            })
    }

    fn people(&self, details: &CommitDetails, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let (author, committer) = (&details.summary.author, &details.summary.committer);
        let same_person = author.name == committer.name && author.email == committer.email;
        let color = palette.lane(name_color(&author.name));
        h_flex()
            .items_start()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .size(px(30.))
                    .rounded_full()
                    .bg(color.opacity(0.22))
                    .text_color(color)
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(initials(&author.name)),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id("author")
                            .debug_selector(|| format!("details:author:{}", author.name))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(author.name.clone())
                            .tooltip(address(author)),
                    )
                    .child(date("authored", "", author, cx))
                    // An amend or a rebase makes a new commit of an old change.
                    .when(!same_person || committer.time != author.time, |people| {
                        let by = if same_person {
                            "Committed ".to_owned()
                        } else {
                            format!("Committed by {} ", committer.name)
                        };
                        people.child(date("committed", &by, committer, cx))
                    }),
            )
    }

    fn id_and_parents(&self, details: &CommitDetails, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let mono = cx.theme().mono_font_family.clone();
        let id = details.summary.id.to_string();
        let parents = &details.summary.parents;
        let label = |text: &'static str| {
            div()
                .flex_none()
                .w(px(52.))
                .text_color(palette.muted)
                .child(text)
        };
        v_flex()
            .text_xs()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(label("Commit"))
                    .child(
                        div()
                            .id("sha")
                            .debug_selector(|| format!("details:id:{id}"))
                            .min_w_0()
                            .overflow_hidden()
                            .font_family(mono.clone())
                            .child(
                                Label::new(id.clone())
                                    .selectable(true)
                                    .whitespace_nowrap()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(
                        Button::new("copy-id")
                            .debug_selector(|| "details:copy-id".to_owned())
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip("Copy the full id")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(id.clone()));
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(label(if parents.len() > 1 {
                        "Parents"
                    } else {
                        "Parent"
                    }))
                    .when(parents.is_empty(), |line| {
                        line.child(
                            div()
                                .text_color(palette.muted)
                                .child("None. This is a first commit."),
                        )
                    })
                    .children(parents.iter().map(|parent| {
                        let selection = self.selection.clone();
                        let parent = parent.clone();
                        div()
                            .id(SharedString::from(format!("parent:{parent}")))
                            .debug_selector(|| format!("details:parent:{parent}"))
                            .mr_1()
                            .font_family(mono.clone())
                            .text_color(palette.accent)
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .child(parent.short(SHORT).to_owned())
                            .tooltip(|window, cx| {
                                Tooltip::new("Go to this commit").build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                selection.update(cx, |selection, cx| {
                                    selection.select(Selected::Commit(parent.clone()), cx);
                                });
                            })
                    })),
            )
    }

    /// The branches and tags that point at the commit, HEAD's first.
    fn refs(&self, details: &CommitDetails, cx: &App) -> Option<impl IntoElement + use<>> {
        let palette = cx.palette();
        let id = &details.summary.id;
        let repo = self.operations.repo().read(cx);
        let refs = repo.refs()?;
        let at = |entry: &&RefEntry| {
            entry.symref.is_none() && entry.peeled.as_ref().unwrap_or(&entry.target) == id
        };
        let current = repo.branch();
        let detached = matches!(&refs.head, cairn_repo::Head::Detached { target } if target == id);
        let mut names: Vec<(Option<RefName>, String, Hsla)> = Vec::new();
        if detached {
            names.push((None, "HEAD".to_owned(), palette.accent));
        }
        for (entries, color) in [
            (&refs.local, palette.success),
            (&refs.remote, palette.muted),
            (&refs.tags, palette.warning),
        ] {
            names.extend(entries.iter().filter(at).map(|entry| {
                let name = entry.name.short().to_owned();
                (Some(entry.name.clone()), name, color)
            }));
        }
        // Stable, so the rest keep git's order.
        names.sort_by_key(|(name, short, _)| {
            !(name.as_ref().is_some_and(RefName::is_local_branch)
                && Some(short.as_str()) == current)
        });
        if names.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .flex_wrap()
                .gap_1()
                .text_xs()
                .children(names.into_iter().map(|(name, short, color)| {
                    let operations = self.operations.clone();
                    let selector = format!("details:ref:{short}");
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .max_w_full()
                        .px(px(5.))
                        .rounded_sm()
                        .border_1()
                        .border_color(color.opacity(0.5))
                        .text_color(color)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .child(short)
                        .context_menu(move |menu, _, cx| match &name {
                            Some(name) => operations.ref_menu(menu, name, cx),
                            None => menu,
                        })
                })),
        )
    }

    /// How many files changed, and how much.
    fn totals(&self, details: &CommitDetails, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let sum = |lines: fn(&CommitFile) -> u64| details.files.iter().map(lines).sum::<u64>();
        let added = sum(|file| file.lines.map_or(0, |lines| lines.added.into()));
        let removed = sum(|file| file.lines.map_or(0, |lines| lines.removed.into()));
        let count = details.files.len();
        h_flex()
            .debug_selector(move || format!("details:totals:{count}:+{added}:-{removed}"))
            .flex_none()
            .h(px(28.))
            .pl(px(10.))
            .pr_1()
            .gap(px(6.))
            .text_xs()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(match count {
                0 => "No files changed".to_owned(),
                count => format!("{} changed", files(count)),
            }))
            .when(added > 0, |line| {
                line.child(div().text_color(palette.added).child(format!("+{added}")))
            })
            .when(removed > 0, |line| {
                line.child(
                    div()
                        .text_color(palette.removed)
                        .child(format!("−{removed}")),
                )
            })
            .when(details.summary.parents.len() > 1, |line| {
                line.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(palette.muted)
                        .child("against the first parent"),
                )
            })
            .child(div().flex_1())
            .child(file_list::tree_button("commit-tree", cx))
    }

    fn commit(&self, details: &CommitDetails, cx: &App) -> AnyElement {
        let palette = cx.palette();
        let operations = self.operations.clone();
        let id = details.summary.id.clone();
        v_flex()
            .size_full()
            .child(
                div()
                    // Named after the commit, so that the next one starts at its top.
                    .id(SharedString::from(format!("details:{id}")))
                    .flex_none()
                    .max_h(relative(0.55))
                    .child(
                        v_flex()
                            .p_3()
                            .gap_3()
                            .child(
                                h_flex()
                                    .items_start()
                                    .gap_1()
                                    .child(div().flex_1().min_w_0().child(self.message(details)))
                                    .child(
                                        Button::new("commit-menu")
                                            .debug_selector(|| "details:menu".to_owned())
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Ellipsis)
                                            .tooltip("What to do with this commit")
                                            .dropdown_menu_with_anchor(
                                                gpui::Anchor::TopRight,
                                                move |menu, _, cx| {
                                                    operations.commit_menu(menu, &id, cx)
                                                },
                                            ),
                                    ),
                            )
                            .children(self.refs(details, cx))
                            .child(self.people(details, cx))
                            .child(self.id_and_parents(details, cx)),
                    )
                    .overflow_y_scrollbar(),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(self.totals(details, cx)),
            )
            .child(div().flex_1().min_h_0().child(self.files.clone()))
            .into_any_element()
    }
}

/// The message without its subject: what follows the first blank line.
fn body(message: &str) -> &str {
    let message = message.trim_start_matches(['\n', '\r']);
    let mut at = 0;
    for line in message.split_inclusive('\n') {
        at += line.len();
        if line.trim().is_empty() {
            return message[at..].trim_matches(['\n', '\r']).trim_end();
        }
    }
    ""
}

/// The first letters of the first and the last name.
fn initials(name: &str) -> String {
    let mut words = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_alphanumeric()));
    let first = words.next();
    let letters: String = first.into_iter().chain(words.next_back()).collect();
    letters.to_uppercase()
}

/// Always the same colour for the same name.
fn name_color(name: &str) -> u16 {
    // FNV-1a: the standard hasher promises nothing between Rust versions.
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    (hash >> 16) as u16
}

type BuildTooltip = Box<dyn Fn(&mut Window, &mut App) -> gpui::AnyView>;

fn address(who: &Signature) -> BuildTooltip {
    let address = SharedString::from(format!("{} <{}>", who.name, who.email));
    Box::new(move |window, cx| Tooltip::new(address.clone()).build(window, cx))
}

/// `Committed by Ada 3 hours ago`, with the exact time under the pointer.
fn date(id: &'static str, by: &str, who: &Signature, cx: &App) -> impl IntoElement + use<> {
    let exact = SharedString::from(when::exact(who.time));
    div()
        .id(id)
        .debug_selector(|| format!("details:{id}"))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_xs()
        .text_color(cx.palette().muted)
        .child(format!("{by}{}", when::relative(who.time, when::now())))
        .tooltip(move |window, cx| Tooltip::new(exact.clone()).build(window, cx))
}

impl Render for DetailsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.palette().clone();
        let content = if let Some(error) = &self.error {
            let id = self.wanted.as_ref().map_or("", |id| id.short(SHORT));
            v_flex()
                .debug_selector(|| "details:error".to_owned())
                .p_3()
                .gap_1()
                .child(
                    div()
                        .text_color(palette.danger)
                        .child(format!("Couldn't read commit {id}")),
                )
                .child(Label::new(error.trim().to_owned()).selectable(true))
                .into_any_element()
        } else if let Some(details) = self
            .details()
            .filter(|_| self.shown().is_some() || !self.slow)
        {
            self.commit(details, cx)
        } else {
            div()
                .p_3()
                .text_color(palette.muted)
                .when(self.slow, |line| line.child("Reading the commit…"))
                .into_any_element()
        };
        div()
            .id("details")
            .debug_selector(|| "details".to_owned())
            .size_full()
            .bg(palette.panel)
            .child(content)
    }
}
