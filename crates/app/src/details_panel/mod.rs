//! The selected commit: its message, who made it and when, its parents and the files it changed.

mod message;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::Duration;

use cairn_repo::{
    CommitDetails, CommitFile, CommitSnapshot, DiffSource, Oid, RefEntry, RefName, Signature,
};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::label::Label;
use gpui_component::menu::{ContextMenuExt, DropdownMenu};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, Sizable, h_flex, v_flex};

use crate::diff_view::states::bytes;
use crate::file_list::{self, CopyButton, FileItem, FileList, FileListEvent, files};
use crate::graph_view::{GraphView, Kind, badge_colors};
use crate::icons::IconName;
use crate::operations::Operations;
use crate::selection::{Selected, Selection};
use crate::theme;
use crate::theme::ActivePalette;
use crate::when;

/// How long the last commit stays while the next is read. Most are read sooner, and an empty
/// panel in between would only flicker.
const KEEP_LAST: Duration = Duration::from_millis(250);

/// How many files a long message leaves in view.
const FILES_SHOWN: usize = 8;

/// How many digits of a parent's id to show.
const SHORT: usize = 10;

pub struct DetailsPanel {
    operations: Operations,
    selection: Entity<Selection>,
    /// Whose lines have the colours of the badges.
    graph: Entity<GraphView>,
    files: Entity<FileList>,
    /// The commit shown. While another is being read, it is still the last one.
    commit: Option<Arc<CommitSnapshot>>,
    /// Its message's body, or the start of it.
    body: Option<message::Shown>,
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
        graph: Entity<GraphView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let files = cx.new(|cx| {
            let (operations, selection) = (operations.clone(), selection.clone());
            FileList::new("commit-files", cx).menu(move |menu, files, _, cx| {
                let at = shown_commit(&selection, cx);
                let menu = operations.file_items(menu, files, at.as_ref());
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
            graph,
            files,
            commit: None,
            body: None,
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
                self.body = Some(message::shown(&details.message, false));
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
            Selected::WorkingTree | Selected::Comparison(_) => None,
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

    /// The commit's id, and what can be done with it.
    fn id(&self, details: &CommitDetails, cx: &App) -> impl IntoElement + use<> {
        let operations = self.operations.clone();
        let commit = details.summary.id.clone();
        let id = commit.to_string();
        h_flex()
            .gap_1()
            .child(
                div()
                    .id("id")
                    .debug_selector(|| format!("details:id:{id}"))
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        Label::new(id.clone())
                            .selectable(true)
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .text_color(cx.palette().muted)
                            .whitespace_nowrap()
                            .text_ellipsis(),
                    ),
            )
            .child(CopyButton::new("details:copy-id", "Copy the full id", id))
            .child(div().flex_1())
            .child(
                Button::new("commit-menu")
                    .debug_selector(|| "details:menu".to_owned())
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .tooltip("What to do with this commit")
                    .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, cx| {
                        operations.commit_menu(menu, &commit, cx)
                    }),
            )
    }

    fn people(&self, details: &CommitDetails, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let (author, committer) = (&details.summary.author, &details.summary.committer);
        let same_person = author.name == committer.name && author.email == committer.email;
        let color = palette.lane(name_color(&author.name));
        h_flex()
            .items_start()
            .gap(px(10.))
            .child(
                // As the graph's badges are: a tint of its colour, and text that is read on it.
                div()
                    .flex_none()
                    .size(px(32.))
                    .mt(px(2.))
                    .rounded_full()
                    .bg(color.opacity(0.22))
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
                            .font_weight(FontWeight::MEDIUM)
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

    fn parents(&self, details: &CommitDetails, cx: &App) -> impl IntoElement + use<> {
        let palette = cx.palette();
        let mono = cx.theme().mono_font_family.clone();
        let parents = &details.summary.parents;
        h_flex()
            .flex_wrap()
            .gap_2()
            .text_xs()
            .child(div().text_color(palette.muted).child(match parents.len() {
                0 => "A first commit, with no parent",
                1 => "Parent",
                _ => "Parents",
            }))
            .children(parents.iter().map(|parent| {
                let selection = self.selection.clone();
                let parent = parent.clone();
                div()
                    .id(SharedString::from(format!("parent:{parent}")))
                    .debug_selector(|| format!("details:parent:{parent}"))
                    .font_family(mono.clone())
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .hover(|style| style.underline())
                    .child(parent.short(SHORT).to_owned())
                    .tooltip(|window, cx| Tooltip::new("Go to this commit").build(window, cx))
                    .on_click(move |_, _, cx| {
                        selection.update(cx, |selection, cx| {
                            selection.select(Selected::Commit(parent.clone()), cx);
                        });
                    })
            }))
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
        let mut names: Vec<(Option<RefName>, String, IconName)> = Vec::new();
        if detached {
            names.push((None, "HEAD".to_owned(), IconName::GitCommitHorizontal));
        }
        for (entries, icon) in [
            (&refs.local, IconName::GitBranch),
            (&refs.remote, IconName::Cloud),
            (&refs.tags, IconName::Tag),
        ] {
            names.extend(entries.iter().filter(at).map(|entry| {
                let name = entry.name.short().to_owned();
                (Some(entry.name.clone()), name, icon)
            }));
        }
        let is_head = |name: &Option<RefName>, short: &str| {
            name.as_ref()
                .is_none_or(|name| name.is_local_branch() && Some(short) == current)
        };
        // Stable, so the rest keep git's order.
        names.sort_by_key(|(name, short, _)| !is_head(name, short));
        if names.is_empty() {
            return None;
        }
        let line = self.graph.read(cx).line_of(id, cx);
        Some(
            h_flex()
                .flex_wrap()
                .gap_1()
                .text_xs()
                .children(names.into_iter().map(|(name, short, icon)| {
                    let operations = self.operations.clone();
                    let selector = format!("details:ref:{short}");
                    let kind = if is_head(&name, &short) {
                        Kind::Current
                    } else {
                        match &name {
                            Some(name) if name.is_remote_branch() => Kind::Remote,
                            Some(name) if name.is_local_branch() => Kind::Local,
                            _ => Kind::Tag,
                        }
                    };
                    let line = line.unwrap_or(match kind {
                        Kind::Current => palette.accent,
                        _ => palette.muted,
                    });
                    let (behind, text, mark) = badge_colors(kind, line, palette);
                    h_flex()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .max_w_full()
                        .h(px(20.))
                        .px(px(6.))
                        .gap_1()
                        .rounded(px(4.))
                        .bg(behind)
                        .text_color(text)
                        .child(Icon::new(icon).size(px(12.)).flex_none().text_color(mark))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .child(short),
                        )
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
            .h(px(32.))
            .pl_3()
            .pr_2()
            .gap_2()
            .text_xs()
            .font_features(theme::figures())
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

    /// What was left out of the message, and the way to it.
    fn rest_of_body(&self, body: &message::Shown, cx: &mut Context<Self>) -> impl IntoElement {
        let left_out = match body.expands {
            true => format!("{} more", bytes(body.more as u64)),
            false => format!("The last {} aren't shown", bytes(body.more as u64)),
        };
        h_flex()
            .gap_2()
            .text_xs()
            .text_color(cx.palette().muted)
            .child(left_out)
            .when(body.expands, |line| {
                line.child(
                    Button::new("show-all")
                        .debug_selector(|| "details:show-all".to_owned())
                        .xsmall()
                        .label("Show all")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let details = this.details();
                            this.body = details.map(|d| message::shown(&d.message, true));
                            cx.notify();
                        })),
                )
            })
            .child(
                Button::new("copy-message")
                    .debug_selector(|| "details:copy-message".to_owned())
                    .ghost()
                    .xsmall()
                    .label("Copy message")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(details) = this.details() {
                            let whole = ClipboardItem::new_string(details.message.clone());
                            cx.write_to_clipboard(whole);
                        }
                    })),
            )
    }

    fn commit(&self, details: &CommitDetails, cx: &mut Context<Self>) -> AnyElement {
        let palette = cx.palette().clone();
        let body = self.body.as_ref().filter(|body| !body.text.is_empty());
        let rest = body
            .filter(|body| body.more > 0)
            .map(|body| self.rest_of_body(body, cx).into_any_element());
        // Each part takes what it needs. Where both can't have that, a long message gives way to
        // a few files, and a long list of files to the message.
        let rows = file_list::ROW_HEIGHT * details.files.len().min(FILES_SHOWN) as f32;
        v_flex()
            .size_full()
            .child(
                div()
                    .h_auto()
                    .flex_shrink_1()
                    .max_h(relative(0.8))
                    .child(
                        // The body is last: it can be of any length, and the rest stays in view.
                        v_flex()
                            .pl_3()
                            .pr_2()
                            .pt(px(6.))
                            .pb_3()
                            .gap_3()
                            .child(
                                v_flex().gap_1().child(self.id(details, cx)).child(
                                    div().id("subject").pr_1().child(
                                        Label::new(details.summary.subject.clone())
                                            .selectable(true)
                                            .text_base()
                                            .line_height(relative(1.35))
                                            .font_weight(FontWeight::SEMIBOLD),
                                    ),
                                ),
                            )
                            .children(self.refs(details, cx))
                            .child(self.people(details, cx))
                            .child(self.parents(details, cx))
                            .children(body.map(|body| {
                                div()
                                    .id("body")
                                    .debug_selector(|| "details:body".to_owned())
                                    .pr_1()
                                    .child(Label::new(body.text.clone()).selectable(true))
                            }))
                            .children(rest),
                    )
                    .overflow_y_scrollbar()
                    // Named after the commit, so that the next one starts at its top.
                    .id(SharedString::from(format!(
                        "details:{}",
                        details.summary.id
                    ))),
            )
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(palette.border)
                    .child(self.totals(details, cx)),
            )
            .child(
                div()
                    .debug_selector(|| "details:files".to_owned())
                    .flex_grow_1()
                    .flex_shrink_0()
                    .flex_basis(rows)
                    .child(self.files.clone()),
            )
            .into_any_element()
    }
}

/// The commit whose files are listed.
fn shown_commit(selection: &Entity<Selection>, cx: &App) -> Option<Oid> {
    match selection.read(cx).selected() {
        Selected::Commit(id) => Some(id.clone()),
        _ => None,
    }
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
