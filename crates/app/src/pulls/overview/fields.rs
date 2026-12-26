//! What the user writes on the overview, field by field: kept with every letter, back after a
//! restart, and back where it was written when the forge doesn't take it.

use cairn_forge::{Change, Details, PullId};
use gpui::{AppContext as _, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState, TextareaState};

use super::{Overview, Page, field};
use crate::pulls::kept::{self, Words};

pub(super) struct Editing {
    /// What the forge had when this began, as somebody else can change it too.
    pub of: (String, String),
    pub title: Entity<InputState>,
    pub body: Entity<TextareaState>,
    _typed: [Subscription; 2],
}

pub(super) struct Rewording {
    pub comment: String,
    pub field: Entity<TextareaState>,
    _typed: Subscription,
}

/// The names of the fields what is written in them is kept by.
pub(super) const COMPOSER: &str = "comment";
pub(super) const TITLE: &str = "title";
pub(super) const BODY: &str = "body";
pub(super) const MESSAGE: &str = "merge";
pub(super) const REWORDING: &str = "reword ";

impl Overview {
    /// Keeps what a field says now.
    pub(super) fn keep(&self, field: &str, text: &str, cx: &mut Context<Self>) {
        self.review.update(cx, |review, cx| {
            let words = Words {
                text: text.to_owned(),
                ..Words::default()
            };
            review.set_words(field, words, cx);
        });
    }

    /// Puts what the user wrote back to where they wrote it.
    pub(super) fn give_back(
        page: &mut Page,
        pull: &PullId,
        change: &Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            // They may have begun another one, which it is in front of by now.
            Change::Comment(_) => {
                let text = kept::of(pull, cx).words(COMPOSER).to_owned();
                (page.composer).update(cx, |field, cx| field.set_value(text, window, cx));
            }
            Change::Edit { title, body } if page.editing.is_none() => {
                let of = page.drawn.as_ref().map(|drawn| said_by(&drawn.read));
                page.editing = Some(Editing::new(
                    of.unwrap_or_default(),
                    title,
                    body,
                    window,
                    cx,
                ));
            }
            Change::EditComment { comment, body } if page.rewording.is_none() => {
                page.rewording = Some(Rewording::new(comment, body, window, cx));
            }
            _ => {}
        }
    }
}

impl Page {
    /// Fills the fields with what was left in them, by an earlier Cairn or in a tab that is closed.
    pub(super) fn restore(
        &mut self,
        id: &PullId,
        details: &Details,
        window: &mut Window,
        cx: &mut Context<Overview>,
    ) {
        let kept = kept::of(id, cx);
        for (field, at) in [(&self.composer, COMPOSER), (&self.merge.message, MESSAGE)] {
            let left = kept.words(at).to_owned();
            if !left.is_empty() && field.read(cx).value().is_empty() {
                field.update(cx, |field, cx| field.set_value(left, window, cx));
            }
        }
        let rewording = (kept.words.iter())
            .find_map(|(at, words)| Some((at.strip_prefix(REWORDING)?, &words.text)));
        if let (None, Some((comment, body))) = (&self.rewording, rewording) {
            self.rewording = Some(Rewording::new(comment, body, window, cx));
        }
        // The one of the two that wasn't changed is as it is on the forge.
        let left = |at: &str| kept.words.get(at).map(|words| words.text.clone());
        let (title, body) = (left(TITLE), left(BODY));
        if self.editing.is_none() && (title.is_some() || body.is_some()) {
            let title = title.unwrap_or_else(|| details.pull.title.clone());
            let body = body.unwrap_or_else(|| details.body.clone());
            self.editing = Some(Editing::new(said_by(details), &title, &body, window, cx));
        }
    }
}

/// The title and the description.
pub(super) fn said_by(details: &Details) -> (String, String) {
    (details.pull.title.clone(), details.body.clone())
}

impl Editing {
    pub fn new(
        of: (String, String),
        title: &str,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Overview>,
    ) -> Self {
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Title")
                .default_value(title.to_owned())
        });
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(8, 28)
                .placeholder("What it changes, and why, in Markdown")
                .default_value(body.to_owned())
        });
        let typed = [
            cx.subscribe(&title, |view, field, event, cx| {
                if let InputEvent::Change = event {
                    let text = field.read(cx).value().to_string();
                    view.keep(TITLE, &text, cx);
                }
            }),
            cx.subscribe(&body, |view, field, event, cx| {
                if let InputEvent::Change = event {
                    let text = field.read(cx).value().to_string();
                    view.keep(BODY, &text, cx);
                }
            }),
        ];
        Self {
            of,
            title,
            body,
            _typed: typed,
        }
    }
}

impl Rewording {
    pub fn new(comment: &str, body: &str, window: &mut Window, cx: &mut Context<Overview>) -> Self {
        let field = field(body, "", window, cx);
        let at = format!("{REWORDING}{comment}");
        let typed = cx.subscribe(&field, move |view, field, event, cx| {
            if let InputEvent::Change = event {
                let text = field.read(cx).value().to_string();
                view.keep(&at, &text, cx);
            }
        });
        Self {
            comment: comment.to_owned(),
            field,
            _typed: typed,
        }
    }
}

/// What the user wrote for a change, by the field they wrote it in.
pub(super) fn words_of(change: &Change) -> Vec<(String, Words)> {
    let own = match change {
        Change::Comment(body) => vec![(COMPOSER.to_owned(), body)],
        Change::Edit { title, body } => vec![(TITLE.to_owned(), title), (BODY.to_owned(), body)],
        Change::EditComment { comment, body } => vec![(format!("{REWORDING}{comment}"), body)],
        _ => Vec::new(),
    };
    let words = |text: &String| Words {
        text: text.clone(),
        ..Words::default()
    };
    own.into_iter()
        .map(|(field, text)| (field, words(text)))
        .collect()
}
