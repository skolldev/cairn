//! The commit message and the button that commits, with one draft for each repository opened.
//!
//! A message is the user's work, so nothing here throws one away: it stays until git has made
//! the commit, comes back with its repository, in the next Cairn too, and an amend gives it back
//! when it is switched off.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cairn_repo::{
    CommitRequest, CommitSnapshot, Head, InProgress, Intent, JobId, JobKind, JobSnapshot, JobState,
    LocalWrite, Oid,
};
use gpui::{
    Anchor, AnyElement, App, Context, Entity, Focusable as _, Hsla, IntoElement, ParentElement,
    Render, Rgba, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rems,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};
use gpui_component::label::Label;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Disableable, Icon, IconName, Sizable, h_flex, v_flex};

use super::identity::IdentityForm;
use crate::actions;
use crate::drafts::{self, DraftFile, Saved};
use crate::file_list::{CopyButton, files};
use crate::motion::Glide;
use crate::operations::{self, Operations};
use crate::theme;
use crate::theme::{ActivePalette, Palette};

/// The longest subject that `git log --oneline` and web hosts show whole.
const SUBJECT_LIMIT: usize = 72;

/// How much of what was typed last a crash can take.
const SAVED_EVERY: Duration = Duration::from_millis(500);

/// How long the Staged list may take to be read after something was staged.
const READ_AGAIN: Duration = Duration::from_secs(1);

/// How long a commit may take before the box says that it is on its way. Most are there sooner,
/// and the word would only flicker.
const PATIENCE: Duration = Duration::from_millis(200);

/// Why a commit that waited for a staging wasn't made. It stays until the user goes on.
const NOT_ALL_STAGED: &str = "Not everything could be staged, so nothing was committed.";

/// How many files each list of the panel holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub staged: usize,
    /// Untracked files among them.
    pub unstaged: usize,
    pub conflicts: usize,
    /// The lists have been read.
    pub known: bool,
}

/// What is kept for one repository.
#[derive(Default)]
struct Draft {
    /// The message, while another repository is open. The text field holds the open one's.
    text: String,
    amend: Option<Amend>,
    sign_off: bool,
    no_verify: bool,
    /// The message git prepared that was last put in the field.
    prepared: Option<String>,
    /// What `commit.template` last put in the field. Until it is changed it is no message.
    template: Option<String>,
    failure: Option<Failure>,
    sent: Option<Sent>,
    /// To be sent once the staging before it has worked, so that it holds what the user saw.
    waiting: Option<CommitRequest>,
    /// Where it is kept, once that has been read.
    file: Option<DraftFile>,
}

/// HEAD's commit is being replaced.
struct Amend {
    of: Oid,
    /// What the field held before.
    before: String,
    /// HEAD's message, once it was read and put in the field.
    message: Option<String>,
    /// It has been asked for.
    reading: bool,
}

struct Failure {
    title: &'static str,
    /// What git and its hooks wrote.
    said: String,
}

/// A commit on its way.
struct Sent {
    request: CommitRequest,
    /// Everything is being staged first.
    staging: bool,
    /// The Jobs before this one belong to something else.
    after: Option<JobId>,
    job: Option<JobId>,
    /// The last line git or a hook wrote.
    output: Option<String>,
}

impl Sent {
    fn kind(&self) -> JobKind {
        JobKind::Write(if self.staging {
            LocalWrite::StageAll
        } else {
            LocalWrite::Commit(self.request.clone())
        })
    }
}

/// What the button does if pressed now.
#[derive(Clone)]
struct Offer {
    label: String,
    /// Why it can't be pressed.
    blocked: Option<String>,
    /// Nothing is staged, so it stages everything first.
    stage_all: bool,
}

/// How much the button asks to be pressed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strength {
    /// It can't be.
    Blocked,
    /// It does more than its usual work, so the user should read it first.
    StageAll,
    Ready,
}

#[derive(Clone, Copy)]
struct Look {
    behind: Rgba,
    text: Rgba,
    border: Rgba,
}

impl Strength {
    fn look(self, palette: &Palette) -> Look {
        // All of them opaque, so that a colour on its way to another is never seen through.
        let on_panel = |color: Hsla| palette.panel.blend(color);
        let (behind, text, border) = match self {
            Self::Blocked => (palette.button, palette.muted, palette.button),
            Self::StageAll => (
                on_panel(palette.accent.opacity(0.12)),
                palette.accent,
                on_panel(palette.accent.opacity(0.4)),
            ),
            Self::Ready => (palette.accent, palette.on_accent, palette.accent),
        };
        Look {
            behind: behind.into(),
            text: text.into(),
            border: border.into(),
        }
    }
}

impl Look {
    fn towards(self, to: Self, part: f32) -> Self {
        let mix = |from: Rgba, to: Rgba| {
            let between = |from: f32, to: f32| from + (to - from) * part;
            Rgba {
                r: between(from.r, to.r),
                g: between(from.g, to.g),
                b: between(from.b, to.b),
                a: between(from.a, to.a),
            }
        };
        Self {
            behind: mix(self.behind, to.behind),
            // Halfway between the two it could be read on neither.
            text: if part < 0.5 { self.text } else { to.text },
            border: mix(self.border, to.border),
        }
    }
}

/// The button's colours on their way from those of one strength to those of another.
struct Settling {
    from: Look,
    to: Strength,
    part: Glide,
}

impl Settling {
    fn look(&self, now: Instant, palette: &Palette) -> Look {
        self.from
            .towards(self.to.look(palette), self.part.value(now))
    }
}

/// The button as it was pressed, which it stays until [`PATIENCE`] is over.
struct Pressed {
    offer: Offer,
    at: Instant,
    _over: Task<()>,
}

pub struct CommitBox {
    operations: Operations,
    field: Entity<TextareaState>,
    /// Text to put in the field at the next draw, which has the window that takes.
    pending: Option<(String, Undo)>,
    /// The repository `draft` is for.
    workdir: Option<PathBuf>,
    draft: Draft,
    drafts: HashMap<PathBuf, Draft>,
    counts: Counts,
    identity: Entity<IdentityForm>,
    /// The form is up, and has been told so.
    asks_who: bool,
    /// Why the shortcut did nothing.
    hint: Option<String>,
    /// The newest Job seen.
    last_job: Option<JobId>,
    /// How many Jobs that stage or unstage have ended, and the newest of them.
    staged: usize,
    last_staged: Option<JobId>,
    /// One has, and the Staged list hasn't been read since. Runs out by itself, because the list
    /// can come before the news that the Job has ended.
    out_of_date: Option<Task<()>>,
    save_soon: Option<Task<()>>,
    pressed: Option<Pressed>,
    /// `None` until the button is first drawn.
    settling: Option<Settling>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Undo {
    /// The user can undo the change.
    Keep,
    /// The text belongs to another commit, so there is nothing to go back to.
    Forget,
}

impl CommitBox {
    pub fn new(operations: Operations, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Commit message")
        });
        let subscriptions = vec![
            cx.subscribe(&field, |this, _, event, cx| {
                if let InputEvent::Change = event {
                    this.hint = None;
                    this.save_soon(cx);
                    cx.notify();
                }
            }),
            cx.observe(operations.repo(), |this, _, cx| this.repo_changed(cx)),
        ];
        Self {
            identity: cx.new(|cx| IdentityForm::new(operations.clone(), window, cx)),
            asks_who: false,
            operations,
            field,
            pending: None,
            workdir: None,
            draft: Draft::default(),
            drafts: HashMap::new(),
            counts: Counts::default(),
            hint: None,
            last_job: None,
            staged: 0,
            last_staged: None,
            out_of_date: None,
            save_soon: None,
            pressed: None,
            settling: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.field.focus_handle(cx).focus(window, cx);
    }

    /// The message as it stands.
    pub fn message(&self, cx: &App) -> String {
        match &self.pending {
            Some((text, _)) => text.clone(),
            None => self.field.read(cx).value().to_string(),
        }
    }

    /// What git or a hook said when it refused.
    #[cfg(test)]
    pub fn said(&self) -> Option<String> {
        Some(self.draft.failure.as_ref()?.said.clone())
    }

    fn set_message(&mut self, text: String, undo: Undo, cx: &mut Context<Self>) {
        self.pending = Some((text, undo));
        self.save_soon(cx);
        cx.notify();
    }

    fn save_soon(&mut self, cx: &mut Context<Self>) {
        // Not put off by the next key, or somebody who never pauses would never be saved.
        if self.save_soon.is_none() {
            self.save_soon = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SAVED_EVERY).await;
                let _ = this.update(cx, |this, cx| {
                    this.save_soon = None;
                    this.save_draft(cx);
                });
            }));
        }
    }

    /// Keeps the message for the next Cairn, if it is the user's. What the template, git or
    /// HEAD's commit says is there anyway.
    pub fn save_draft(&mut self, cx: &App) {
        let message = self.message(cx);
        let blank = self.is_blank(&message);
        let Draft {
            prepared,
            amend,
            file: Some(file),
            ..
        } = &mut self.draft
        else {
            return;
        };
        let gits = prepared.as_deref().map(str::trim_end) == Some(message.as_str());
        let heads = amend.as_ref().and_then(|amend| amend.message.as_ref()) == Some(&message);
        file.save((!blank && !gits && !heads).then(|| Saved {
            message,
            amends: amend.as_ref().map(|amend| amend.of.clone()),
        }));
    }

    /// Finds what the last Cairn kept for this repository.
    fn read_draft(&self, workdir: PathBuf, cx: &mut Context<Self>) {
        let Some(folder) = drafts::folder(cx) else {
            return;
        };
        let at = workdir.clone();
        let read = cx
            .background_executor()
            .spawn(async move { DraftFile::open(&folder, &at) });
        cx.spawn(async move |this, cx| {
            let file = read.await;
            let _ = this.update(cx, |this, cx| this.draft_read(&workdir, file, cx));
        })
        .detach();
    }

    fn draft_read(&mut self, workdir: &Path, file: DraftFile, cx: &mut Context<Self>) {
        let saved = file.saved().cloned();
        if self.workdir.as_deref() != Some(workdir) {
            // The user has gone on to another repository, and wrote nothing here before it.
            if let Some(draft) = self.drafts.get_mut(workdir)
                && draft.file.is_none()
                && draft.text.trim().is_empty()
            {
                draft.text = saved.map(|saved| saved.message).unwrap_or_default();
                draft.file = Some(file);
            }
            return;
        }
        if self.draft.file.is_some() {
            return;
        }
        self.draft.file = Some(file);
        let Some(Saved { message, amends }) = saved else {
            self.save_soon(cx);
            return;
        };
        let typed = self.message(cx);
        let gits = self.draft.prepared.as_deref().map(str::trim_end) == Some(typed.as_str());
        let text = if self.is_blank(&typed) || gits || typed == message {
            message
        } else {
            // Typed before the disk answered.
            format!("{message}\n\n{typed}")
        };
        if let Some(of) = amends
            && self.draft.amend.is_none()
        {
            self.draft.amend = Some(Amend {
                of,
                before: text.clone(),
                message: None,
                reading: false,
            });
        }
        self.set_message(text, Undo::Forget, cx);
        self.follow_head(cx);
    }

    pub fn set_counts(&mut self, counts: Counts, cx: &mut Context<Self>) {
        if self.counts != counts {
            self.counts = counts;
            // The lists are read again right after a staging that failed.
            if self.hint.as_deref() != Some(NOT_ALL_STAGED) {
                self.hint = None;
            }
            cx.notify();
        }
    }

    /// How many Jobs that stage or unstage haven't ended yet.
    fn staging(&self) -> usize {
        self.operations.staging_sent().saturating_sub(self.staged)
    }

    pub fn staged_read(&mut self) {
        self.out_of_date = None;
    }

    /// A Job that stages or unstages has ended: sends the commit that waited for the last one, or
    /// drops it, where it would hold something else than the user saw.
    fn staging_ended(&mut self, well: bool, cx: &mut Context<Self>) {
        if well {
            self.out_of_date = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(READ_AGAIN).await;
                let _ = this.update(cx, |this, cx| {
                    this.out_of_date = None;
                    cx.notify();
                });
            }));
        }
        if !well && self.draft.waiting.take().is_some() {
            self.hint = Some(NOT_ALL_STAGED.into());
        }
        if self.staging() == 0
            && let Some(request) = self.draft.waiting.take()
        {
            self.send(request, false, cx);
        }
        cx.notify();
    }

    fn head(&self, cx: &App) -> Option<Oid> {
        match &self.operations.repo().read(cx).refs()?.head {
            Head::Branch { target, .. } => target.clone(),
            Head::Detached { target } => Some(target.clone()),
        }
    }

    fn repo_changed(&mut self, cx: &mut Context<Self>) {
        let workdir = self
            .operations
            .repo()
            .read(cx)
            .workdir()
            .map(Path::to_owned);
        // Between two repositories there is none, and the last one's draft stays in view.
        if workdir.is_some() && workdir != self.workdir {
            self.change_repo(workdir, cx);
        }
        self.follow_head(cx);
        self.follow_prepared_message(cx);
        self.follow_template(cx);
        cx.notify();
    }

    /// Whether `text` is no message yet: empty, or only what the template put there.
    fn is_blank(&self, text: &str) -> bool {
        let text = text.trim();
        text.is_empty() || self.draft.template.as_deref().map(str::trim) == Some(text)
    }

    /// Starts an empty message with the template's text, once for each template: the user may
    /// have cleared it.
    fn follow_template(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.operations.repo().read(cx).state() else {
            return;
        };
        let template = state.commit_template.as_ref();
        let text = template
            .map(|template| template.message.trim_end().to_owned())
            .filter(|text| !text.is_empty());
        if text == self.draft.template {
            return;
        }
        // The message a merge or an amend brought is in the field, and this comes after it.
        let blank = self.is_blank(&self.message(cx));
        self.draft.template = text;
        if blank && self.draft.amend.is_none() {
            self.start_over(cx);
        }
    }

    /// An empty field, or one with the template in it.
    fn start_over(&mut self, cx: &mut Context<Self>) {
        let text = self.draft.template.clone().unwrap_or_default();
        self.set_message(text, Undo::Forget, cx);
    }

    fn change_repo(&mut self, workdir: Option<PathBuf>, cx: &mut Context<Self>) {
        self.save_draft(cx);
        let text = self.message(cx);
        let next = workdir.as_ref().and_then(|dir| self.drafts.remove(dir));
        // Typed before the first repository was read, it belongs to that one.
        let next = match (&self.workdir, next) {
            (None, None) => Draft {
                text: text.clone(),
                ..Draft::default()
            },
            (_, next) => next.unwrap_or_default(),
        };
        let mut last = std::mem::replace(&mut self.draft, next);
        if let Some(dir) = std::mem::replace(&mut self.workdir, workdir) {
            last.text = text;
            // It would go to the repository that is open by then.
            last.waiting = None;
            self.drafts.insert(dir, last);
        }
        let text = std::mem::take(&mut self.draft.text);
        self.hint = None;
        self.set_message(text, Undo::Forget, cx);
        if self.draft.file.is_none()
            && let Some(workdir) = self.workdir.clone()
        {
            self.read_draft(workdir, cx);
        }
    }

    /// An amend is of one commit. When HEAD moves on, it would replace another.
    fn follow_head(&mut self, cx: &mut Context<Self>) {
        let Some(head) = self.head(cx) else { return };
        // git moves HEAD before the Job that amends it has ended.
        if self.draft.sent.is_some()
            || self
                .draft
                .amend
                .as_ref()
                .is_none_or(|amend| amend.of == head)
        {
            return;
        }
        let amend = self.draft.amend.take();
        if let Some(Amend {
            before,
            message: Some(message),
            ..
        }) = amend
            && message == self.message(cx)
        {
            self.set_message(before, Undo::Keep, cx);
        }
    }

    /// Puts the message git prepared for a merge in an empty field, and takes it out again,
    /// unless the user changed it, when the merge is over. A rebase prepares one for each step.
    fn follow_prepared_message(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.operations.repo().read(cx).state() else {
            return;
        };
        let prepared = state.prepared_message.clone();
        if prepared == self.draft.prepared {
            return;
        }
        let text = self.message(cx);
        let untouched = self.draft.prepared.as_deref().map(str::trim_end) == Some(text.as_str());
        match prepared {
            Some(message) if untouched || self.is_blank(&text) => {
                self.set_message(message.trim_end().to_owned(), Undo::Keep, cx);
            }
            None if untouched => {
                self.start_over(cx);
            }
            _ => {}
        }
        self.draft.prepared = self
            .operations
            .repo()
            .read(cx)
            .state()
            .and_then(|state| state.prepared_message.clone());
    }

    pub fn set_amend(&mut self, on: bool, cx: &mut Context<Self>) {
        self.hint = None;
        if !on {
            if let Some(amend) = self.draft.amend.take()
                && amend.before != self.message(cx)
            {
                self.set_message(amend.before, Undo::Keep, cx);
            }
        } else if let Some(head) = self.head(cx) {
            let before = self.message(cx);
            let read = self.is_blank(&before);
            self.draft.amend = Some(Amend {
                of: head.clone(),
                before,
                message: None,
                reading: read,
            });
            if read {
                self.operations.send(Intent::ShowCommit(head));
            }
        }
        cx.notify();
    }

    /// Asks again for HEAD's message, if the user selected another commit before it came.
    pub fn shown_again(&self) {
        if let Some(amend) = &self.draft.amend
            && amend.reading
        {
            self.operations.send(Intent::ShowCommit(amend.of.clone()));
        }
    }

    /// A commit was read: HEAD's, when an amend asked for its message.
    pub fn commit_read(&mut self, commit: &CommitSnapshot, cx: &mut Context<Self>) {
        let blank = self.is_blank(&self.message(cx));
        let Some(amend) = self.draft.amend.as_mut().filter(|amend| amend.reading) else {
            return;
        };
        match &commit.result {
            Ok(details) if details.summary.id == amend.of => {
                amend.reading = false;
                if blank {
                    let message = details.message.trim_end().to_owned();
                    amend.message = Some(message.clone());
                    self.set_message(message, Undo::Keep, cx);
                }
            }
            Ok(_) => {}
            Err(error) => {
                amend.reading = false;
                self.draft.failure = Some(Failure {
                    title: "Couldn't read the last commit's message",
                    said: error.clone(),
                });
                cx.notify();
            }
        }
    }

    /// Follows the Job this box started, in whichever repository it runs. Returns whether it
    /// failed and the box says so.
    pub fn record_job(&mut self, job: &JobSnapshot, cx: &mut Context<Self>) -> bool {
        self.last_job = self.last_job.max(Some(job.id));
        if let JobKind::Write(write) = &job.kind
            && operations::stages(write)
            && let JobState::Done(result) = &job.state
            && self.last_staged < Some(job.id)
        {
            self.last_staged = Some(job.id);
            self.staged += 1;
            self.staging_ended(result.is_ok(), cx);
        }
        self.identity
            .update(cx, |identity, cx| identity.record_job(job, cx));
        let open = self.workdir.as_ref() == Some(&job.workdir);
        let draft = if open {
            &mut self.draft
        } else if let Some(draft) = self.drafts.get_mut(&job.workdir) {
            draft
        } else {
            return false;
        };
        let Some(sent) = &mut draft.sent else {
            return false;
        };
        if sent.job != Some(job.id)
            && (sent.job.is_some() || sent.after >= Some(job.id) || sent.kind() != job.kind)
        {
            return false;
        }
        sent.job = Some(job.id);
        let result = match &job.state {
            JobState::Queued | JobState::Running => {
                sent.output = job.progress.clone();
                cx.notify();
                return false;
            }
            JobState::Done(result) => Some(result),
            JobState::Stopped => None,
        };
        let Some(sent) = draft.sent.take() else {
            return false;
        };
        match result {
            None => {}
            // An Intent goes to the open repository, so the commit isn't made in another.
            Some(Ok(())) if sent.staging => {
                if open {
                    self.send(sent.request, false, cx);
                }
            }
            Some(Ok(())) => {
                draft.amend = None;
                draft.failure = None;
                // Skipping the hooks is for one commit, not for every one after it.
                draft.no_verify = false;
                // What the user typed while git worked isn't in the commit.
                if !open {
                    if draft.text == sent.request.message {
                        draft.text = draft.template.clone().unwrap_or_default();
                        if let Some(file) = &mut draft.file {
                            file.save(None);
                        }
                    }
                } else if self.message(cx) == sent.request.message {
                    self.start_over(cx);
                    self.save_draft(cx);
                }
            }
            Some(Err(error)) => {
                draft.failure = Some(Failure {
                    title: if sent.staging {
                        "Couldn't stage everything, so nothing was committed"
                    } else {
                        "Nothing was committed"
                    },
                    said: error.trim_end().to_owned(),
                });
            }
        }
        cx.notify();
        open && self.draft.failure.is_some()
    }

    fn send(&mut self, request: CommitRequest, staging: bool, cx: &App) {
        let sent = Sent {
            request,
            staging,
            after: self.last_job,
            job: None,
            output: None,
        };
        if let JobKind::Write(write) = sent.kind() {
            // An amend is of one commit, and a pull under way can bring another.
            let seen = match &write {
                LocalWrite::Commit(request) if request.amend => self.operations.head_seen(cx),
                _ => Vec::new(),
            };
            self.operations.write_if_still(seen, write);
        }
        self.draft.sent = Some(sent);
    }

    fn offer(&self, cx: &App) -> Offer {
        let repo = self.operations.repo().read(cx);
        let Counts {
            staged,
            unstaged,
            conflicts,
            known,
        } = self.counts;
        let to = repo
            .branch()
            .map(|branch| format!(" to {branch}"))
            .unwrap_or_default();
        let in_progress = repo.state().and_then(|state| state.in_progress.as_ref());
        let amend = self.draft.amend.is_some();
        let merging = matches!(in_progress, Some(InProgress::Merge));
        // The counts are of before then, and git knows better.
        let settling = self.staging() > 0 || self.out_of_date.is_some();
        let stage_all =
            !settling && !amend && !merging && staged == 0 && unstaged > 0 && conflicts == 0;
        let label = match in_progress {
            _ if amend => "Amend last commit".to_owned(),
            _ if stage_all => "Stage all and commit".to_owned(),
            Some(InProgress::Merge) => "Commit merge".to_owned(),
            Some(InProgress::CherryPick { .. }) => "Commit cherry-pick".to_owned(),
            Some(InProgress::Revert { .. }) => "Commit revert".to_owned(),
            _ if staged > 0 => format!("Commit {}{to}", files(staged)),
            _ => format!("Commit{to}"),
        };
        let blocked = if self.workdir.is_none() || !known {
            Some("Still reading the working tree".to_owned())
        } else if conflicts > 0 && !settling {
            Some(format!(
                "Resolve the conflicts in {} first",
                files(conflicts)
            ))
        } else if staged == 0 && unstaged == 0 && !amend && !merging && !settling {
            Some("There is nothing to commit".to_owned())
        } else if self.identity.read(cx).is_needed(cx) {
            Some("Say who is committing first".to_owned())
        } else if self.message(cx).trim().is_empty() {
            Some("Write a commit message first".to_owned())
        } else if !amend && self.is_blank(&self.message(cx)) {
            Some("Fill in the message first: it is still the template".to_owned())
        } else {
            None
        };
        Offer {
            label,
            blocked,
            stage_all,
        }
    }

    /// The shortcut: commits what is staged. Staging everything takes the button, which says so.
    pub fn commit(&mut self, cx: &mut Context<Self>) {
        let offer = self.offer(cx);
        if offer.blocked.is_none() && offer.stage_all {
            self.hint = Some(format!(
                "Nothing is staged. The button stages {} and commits.",
                files(self.counts.unstaged)
            ));
            cx.notify();
        } else {
            self.press(cx);
        }
    }

    fn press(&mut self, cx: &mut Context<Self>) {
        if self.draft.sent.is_some() || self.draft.waiting.is_some() {
            return;
        }
        let offer = self.offer(cx);
        self.hint = offer.blocked.clone();
        if self.hint.is_none() {
            let request = CommitRequest {
                message: self.message(cx),
                amend: self.draft.amend.is_some(),
                no_verify: self.draft.no_verify,
                sign_off: self.draft.sign_off,
            };
            self.draft.failure = None;
            if self.staging() > 0 {
                self.draft.waiting = Some(request);
            } else {
                self.send(request, offer.stage_all, cx);
            }
            self.pressed = Some(Pressed {
                offer,
                at: cx.background_executor().now(),
                _over: cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(PATIENCE).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }),
            });
        }
        cx.notify();
    }

    /// The button's colours in this frame.
    fn look(&mut self, strength: Strength, window: &Window, cx: &App) -> Look {
        let now = cx.background_executor().now();
        let palette = cx.palette();
        let settling = self.settling.get_or_insert_with(|| Settling {
            from: strength.look(palette),
            to: strength,
            part: Glide::at(1.),
        });
        if settling.to != strength {
            settling.from = settling.look(now, palette);
            settling.to = strength;
            settling.part = Glide::at(0.);
            settling.part.go(1., now);
            if cx.reduce_motion() {
                settling.part.jump(1.);
            }
        }
        if settling.part.moving(now) {
            window.request_animation_frame();
        }
        settling.look(now, palette)
    }

    /// What git or a hook said when it refused, until the next try or until it is dismissed.
    fn failure(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let failure = self.draft.failure.as_ref()?;
        let palette = cx.palette().clone();
        let said = SharedString::from(failure.said.clone());
        Some(
            v_flex()
                .debug_selector(|| "commit:failure".to_owned())
                .rounded(px(6.))
                .border_1()
                .border_color(palette.danger.opacity(0.35))
                .bg(palette.danger.opacity(0.06))
                .child(
                    h_flex()
                        .pl_2()
                        .pr_1()
                        .py_1()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(palette.danger)
                                .child(failure.title),
                        )
                        .child(CopyButton::new(
                            "copy-failure",
                            "Copy the message",
                            said.clone(),
                        ))
                        .child(
                            Button::new("dismiss-failure")
                                .debug_selector(|| "commit:failure:dismiss".to_owned())
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .tooltip("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.draft.failure = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("commit-failure")
                        .max_h(px(180.))
                        .px_2()
                        .pb_2()
                        .child(
                            Label::new(said)
                                .selectable(true)
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_xs(),
                        )
                        .overflow_y_scrollbar(),
                ),
        )
    }

    /// The line under the field: the amend switch, what else is set, and the subject's length.
    fn switches(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = cx.palette().clone();
        let repo = self.operations.repo().read(cx);
        let unamendable = if self.head(cx).is_none() {
            Some("There is no commit to amend yet")
        } else {
            // git refuses in both.
            match repo.state().and_then(|state| state.in_progress.as_ref()) {
                Some(InProgress::Merge) => Some("git can't amend in the middle of a merge"),
                Some(InProgress::CherryPick { .. }) => {
                    Some("git can't amend in the middle of a cherry-pick")
                }
                _ => None,
            }
        };
        let subject = self
            .message(cx)
            .lines()
            .next()
            .map_or(0, |subject| subject.trim_end().chars().count());
        let long = subject > SUBJECT_LIMIT;
        let set = [
            (self.draft.sign_off, "Signed off"),
            (self.draft.no_verify, "Skips hooks"),
        ];
        h_flex()
            // As high as the subject's length makes it, so that the first letter moves nothing.
            .min_h(rems(1.25))
            .gap_2()
            .text_xs()
            .text_color(palette.muted)
            .child(
                div().debug_selector(|| "commit:amend".to_owned()).child(
                    Checkbox::new("amend")
                        .xsmall()
                        .label("Amend last commit")
                        .checked(self.draft.amend.is_some())
                        .disabled(unamendable.is_some() || self.draft.sent.is_some())
                        .tooltip(unamendable.unwrap_or(
                            "Replace the last commit with one that also has what is staged",
                        ))
                        .on_change(cx.listener(|this, on, _, cx| this.set_amend(*on, cx))),
                ),
            )
            .child(div().flex_1())
            .children(self.marks(cx))
            .children(set.into_iter().filter(|(on, _)| *on).map(|(_, label)| {
                div()
                    .px_1()
                    .rounded(px(4.))
                    .bg(palette.button)
                    .whitespace_nowrap()
                    .child(label)
            }))
            .when(subject > 0, |line| {
                line.child(
                    div()
                        .id("subject-length")
                        .debug_selector(move || {
                            format!("commit:subject:{}", if long { "long" } else { "fits" })
                        })
                        .font_features(theme::figures())
                        .when(long, |count| count.text_color(palette.warning))
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new(
                                "The subject's length. Many tools cut it off after 72 characters.",
                            )
                            .build(window, cx)
                        })
                        .child(format!("{subject}/{SUBJECT_LIMIT}")),
                )
            })
    }

    /// That the commit will be signed, and the template it is written after, each a mark that
    /// says more under the pointer.
    fn marks(&self, cx: &App) -> Vec<AnyElement> {
        let palette = cx.palette();
        let Some(state) = self.operations.repo().read(cx).state() else {
            return Vec::new();
        };
        let mark = |id: &'static str, icon: crate::icons::IconName| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .flex_none()
                .child(Icon::new(icon).size(px(13.)).text_color(palette.muted))
        };
        let signs = state.signs_commits.then(|| {
            mark("commit:signed", crate::icons::IconName::KeyRound)
                .tooltip(|window, cx| {
                    Tooltip::new("git signs your commits, as commit.gpgSign says").build(window, cx)
                })
                .into_any_element()
        });
        let template = state.commit_template.as_ref().map(|template| {
            let whole = SharedString::from(template.whole.trim_end().to_owned());
            mark("commit:template", crate::icons::IconName::FileText)
                .tooltip(move |window, cx| {
                    let whole = whole.clone();
                    Tooltip::element(move |_, cx| {
                        v_flex()
                            .max_w(px(420.))
                            .child("The template for messages here, commit.template:")
                            .child(
                                div()
                                    .pt_1()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_xs()
                                    .text_color(cx.palette().muted)
                                    .child(whole.clone()),
                            )
                    })
                    .build(window, cx)
                })
                .into_any_element()
        });
        template.into_iter().chain(signs).collect()
    }

    /// Whether a commit made now would be on no branch, with something there to commit.
    fn leaves_no_branch(&self, cx: &App) -> bool {
        let repo = self.operations.repo().read(cx);
        let detached = matches!(repo.refs().map(|r| &r.head), Some(Head::Detached { .. }));
        detached && repo.in_progress().is_none() && self.counts.staged + self.counts.unstaged > 0
    }

    /// Whether the upstream already has the commit an amend replaces.
    fn amends_what_is_pushed(&self, cx: &App) -> bool {
        let repo = self.operations.repo().read(cx);
        let count = repo.head_entry().and_then(|head| repo.count(head));
        self.draft.amend.is_some() && count.is_some_and(|count| count.ahead == 0)
    }

    fn options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let (sign_off, no_verify) = (self.draft.sign_off, self.draft.no_verify);
        Button::new("commit-options")
            .debug_selector(|| "commit:options".to_owned())
            .icon(IconName::Ellipsis)
            .tooltip("Commit options")
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                let option = |label: &'static str, on: bool, change: fn(&mut Draft)| {
                    let this = this.clone();
                    PopupMenuItem::new(label)
                        .checked(on)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                change(&mut this.draft);
                                cx.notify();
                            });
                        })
                };
                menu.item(option("Add Signed-off-by", sign_off, |draft| {
                    draft.sign_off = !draft.sign_off;
                }))
                .item(option("Skip hooks for this commit", no_verify, |draft| {
                    draft.no_verify = !draft.no_verify;
                }))
            })
    }
}

impl Render for CommitBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((text, undo)) = self.pending.take() {
            self.field.update(cx, |field, cx| match undo {
                Undo::Keep => field.replace_all(text, window, cx),
                Undo::Forget => field.set_value(text, window, cx),
            });
        }
        let asks_who = self.identity.read(cx).is_needed(cx);
        if asks_who != std::mem::replace(&mut self.asks_who, asks_who) && asks_who {
            self.identity
                .update(cx, |identity, cx| identity.show(window, cx));
        }
        let palette = cx.palette().clone();
        let busy = self.draft.sent.is_some() || self.draft.waiting.is_some();
        let pressed = self
            .pressed
            .as_ref()
            .filter(|pressed| busy && cx.background_executor().now() - pressed.at < PATIENCE);
        let held = pressed.map(|pressed| pressed.offer.clone());
        let slow = busy && held.is_none();
        let offer = held.unwrap_or_else(|| self.offer(cx));
        let strength = if slow {
            self.settling
                .as_ref()
                .map_or(Strength::Ready, |settling| settling.to)
        } else if offer.blocked.is_some() {
            Strength::Blocked
        } else if offer.stage_all {
            Strength::StageAll
        } else {
            Strength::Ready
        };
        let look = self.look(strength, window, cx);
        let sent = self.draft.sent.as_ref().filter(|_| slow);
        let field = self.field.clone();
        let label = match sent {
            Some(sent) if sent.staging => "Staging everything…".to_owned(),
            Some(sent) if sent.request.amend => "Amending…".to_owned(),
            Some(_) => "Committing…".to_owned(),
            None if slow => "Staging first…".to_owned(),
            None => offer.label,
        };
        let output = sent.map(|sent| {
            sent.output
                .clone()
                .unwrap_or_else(|| "Waiting for git…".to_owned())
        });
        let line = |text: String| {
            div()
                .w_full()
                .text_xs()
                .text_color(palette.muted)
                .child(text)
        };
        v_flex()
            .key_context("CommitBox")
            .on_action(cx.listener(|this, _: &actions::Commit, _, cx| this.commit(cx)))
            // Tab goes on to the next control. A message has little use for one.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .p_3()
            .gap_2()
            .children(self.failure(cx))
            .child(
                div().debug_selector(|| "commit:message".to_owned()).child(
                    Textarea::new(&self.field)
                        .small()
                        .on_paste(move |clipboard, window, cx| {
                            // The field keeps a `\r` as a character of its own.
                            let Some(text) = clipboard.text().filter(|text| text.contains('\r'))
                            else {
                                return false;
                            };
                            let text = text.replace("\r\n", "\n").replace('\r', "\n");
                            field.update(cx, |field, cx| field.replace(text, window, cx));
                            true
                        }),
                ),
            )
            .child(self.switches(cx))
            .children(asks_who.then(|| self.identity.clone()))
            .when(self.leaves_no_branch(cx), |this| {
                this.child(
                    line(
                        "HEAD is detached: no branch will have this commit until you create one."
                            .to_owned(),
                    )
                    .debug_selector(|| "commit:detached".to_owned()),
                )
            })
            .when(self.amends_what_is_pushed(cx), |this| {
                this.child(
                    line("This commit is pushed. Amended, it takes a force push.".to_owned())
                        .debug_selector(|| "commit:amend-pushed".to_owned()),
                )
            })
            .children(self.hint.clone().map(|hint| {
                line(hint)
                    .debug_selector(|| "commit:hint".to_owned())
                    .text_color(palette.warning)
            }))
            .children(output.map(|output| {
                line(output)
                    .debug_selector(|| "commit:output".to_owned())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
            }))
            .child(
                h_flex()
                    .gap_2()
                    .child({
                        let selector = format!("commit:button:{label}");
                        let blocked = offer.blocked.is_some();
                        let button = Button::new("commit")
                            .debug_selector(move || selector)
                            .primary()
                            .when(strength == Strength::StageAll, |button| button.outline())
                            .flex_1()
                            .min_w_0()
                            // A border of its own colour would hide the one that shows the focus.
                            .when(strength == Strength::StageAll, |button| {
                                button.border_1().border_color(look.border)
                            })
                            .bg(look.behind)
                            .text_color(look.text)
                            // The spinner takes its place, so the label moves no more than it must.
                            .icon(if self.draft.amend.is_some() {
                                crate::icons::IconName::Pencil
                            } else if offer.stage_all {
                                crate::icons::IconName::Plus
                            } else {
                                crate::icons::IconName::GitCommitHorizontal
                            })
                            .label(label)
                            .loading(slow)
                            .disabled(blocked && !slow)
                            .on_click(cx.listener(|this, _, _, cx| this.press(cx)));
                        match offer.blocked {
                            Some(reason) => button.tooltip(reason),
                            None if offer.stage_all => button.tooltip(format!(
                                "Stages {} and commits all of it",
                                files(self.counts.unstaged)
                            )),
                            None => button.tooltip_with_action(
                                "Commit what is staged",
                                &actions::Commit,
                                None,
                            ),
                        }
                    })
                    .child(self.options(cx)),
            )
    }
}
