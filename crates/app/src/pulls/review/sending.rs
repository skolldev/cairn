//! The comments the user hasn't sent, and sending them with a verdict. A comment is never lost: one
//! that didn't arrive stays, and one whose lines are gone after a push is sent with the summary.

use cairn_forge::{Anchor, Change, Draft, LineSide, Lines, Verdict};
use gpui::{App, Context, SharedString};

use super::{Review, ReviewEvent};
use crate::pulls::Done;
use crate::pulls::kept::{Held, Words, Written};

impl Review {
    /// The comments the user hasn't sent.
    pub fn drafts(&self) -> &[Draft] {
        self.open
            .as_ref()
            .map_or(&[], |open| open.kept.drafts.all())
    }

    pub fn add_draft(&mut self, draft: Draft, cx: &mut Context<Self>) {
        let written = self.written_now(&draft.anchor);
        self.add_written(draft, written, cx);
    }

    /// The same of one that was begun on what its lines were then.
    pub fn add_written(&mut self, draft: Draft, written: Written, cx: &mut Context<Self>) {
        self.keep(cx, |kept| kept.drafts.push(draft, written));
    }

    /// What a comment there is written on now.
    pub fn written_now(&self, anchor: &Anchor) -> Written {
        Written {
            on: (self.open.as_ref()).and_then(|open| open.version_of(anchor)),
            text: None,
        }
    }

    /// Changes a draft's words, or takes it away without any.
    pub fn edit_draft(&mut self, ix: usize, body: Option<String>, cx: &mut Context<Self>) {
        self.keep(cx, |kept| match body {
            Some(body) => {
                if let Some((draft, _)) = kept.drafts.written_mut(ix) {
                    draft.body = body;
                }
            }
            None => {
                kept.drafts.remove(ix);
            }
        });
    }

    /// Takes a draft away, for [`put_back`](Self::put_back) to bring it back as it was.
    pub fn take_draft(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<(Draft, Written)> {
        let mut taken = None;
        self.keep(cx, |kept| taken = kept.drafts.remove(ix));
        taken
    }

    pub fn put_back(&mut self, ix: usize, taken: (Draft, Written), cx: &mut Context<Self>) {
        self.keep(cx, |kept| kept.drafts.insert(ix, taken.0, taken.1));
    }

    /// Whether the lines a draft is on are still what they were when it was written. One of which
    /// they aren't is on no line: it is sent with the summary, unless the diff finds its lines again.
    pub fn is_placed(&self, ix: usize) -> bool {
        let (draft, written) = (self.drafts().get(ix), self.written(ix));
        (draft.zip(written)).is_none_or(|(draft, written)| self.is_there(&draft.anchor, written))
    }

    /// The same of anything that was written on lines.
    pub fn is_there(&self, anchor: &Anchor, written: &Written) -> bool {
        let there = || {
            let open = self.open.as_ref()?;
            open.all.as_ref()?;
            let now = open.version_of(anchor);
            let then = &written.on;
            // A comment on the whole file needs only the file.
            Some(now.is_some() && (anchor.lines.is_none() || then.is_none() || now == *then))
        };
        there().unwrap_or(true)
    }

    /// What a draft was written on.
    pub fn written(&self, ix: usize) -> Option<&Written> {
        self.open.as_ref()?.kept.drafts.written(ix)
    }

    /// The diff shows the lines a draft is on, from `first` on, and they say `text`.
    pub fn place_draft(&mut self, ix: usize, first: u32, text: String, cx: &mut Context<Self>) {
        let anchor = self.drafts().get(ix).map(|draft| draft.anchor.clone());
        let Some(anchor) = anchor else {
            return;
        };
        let anchor = moved(anchor, first);
        let on = self.written_now(&anchor).on;
        let text = Some(text);
        self.keep(cx, |kept| {
            if let Some((draft, written)) = kept.drafts.written_mut(ix) {
                draft.anchor = anchor;
                *written = Written { on, text };
            }
        });
    }

    /// The same of a comment that is being written, or was left unfinished.
    pub fn place_words(
        &mut self,
        field: &str,
        from: Anchor,
        first: u32,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(words) = self.words(field).cloned() else {
            return;
        };
        let to = moved(from.clone(), first);
        let written = Written {
            text: Some(text),
            ..self.written_now(&to)
        };
        let field_there = field_of(&to);
        self.keep(cx, |kept| {
            kept.words.remove(field);
            kept.put(
                &field_there,
                Words {
                    text: words.text,
                    written,
                },
            );
        });
        if to != from {
            cx.emit(ReviewEvent::Moved { from, to });
        }
    }

    pub fn summary(&self) -> &str {
        self.open.as_ref().map_or("", |open| &open.kept.summary)
    }

    pub fn set_summary(&mut self, summary: String, cx: &mut Context<Self>) {
        if self.summary() != summary {
            self.keep(cx, |kept| kept.summary = summary);
        }
    }

    /// Whether a review of the open pull request is on its way, from this tab or another.
    pub fn is_sending(&self, cx: &App) -> bool {
        (self.id()).is_some_and(|id| self.pulls.read(cx).is_reviewing(id))
    }

    /// Why the last one didn't arrive, in the forge's words. Gone with the next try.
    pub fn send_failed(&self, cx: &App) -> Option<SharedString> {
        let problem = self.pulls.read(cx).review_refused(self.id()?)?;
        Some(problem.to_string().into())
    }

    /// Sends the verdict with the summary and every draft. Those on no line go with the summary.
    pub fn send(&mut self, verdict: Verdict, cx: &mut Context<Self>) {
        if self.is_sending(cx) {
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let head = match &open.all {
            Some(all) => all.compared.comparison.to.clone(),
            None => match self.pull(cx) {
                Some(pull) => pull.source.oid.clone(),
                None => return,
            },
        };
        let (pull, summary) = (open.id.clone(), open.kept.summary.clone());
        let drafts = self.drafts().to_vec();
        let mut body = summary.trim_end().to_owned();
        let mut on_lines = Vec::new();
        for (ix, draft) in drafts.iter().enumerate() {
            if self.is_placed(ix) {
                on_lines.push(draft.clone());
            } else {
                if !body.is_empty() {
                    body += "\n\n";
                }
                let text = self.written(ix).and_then(|written| written.text.as_deref());
                body += &on_no_line(draft, text);
            }
        }
        let change = Change::Review {
            verdict,
            body,
            drafts: on_lines,
            head,
        };
        let held = Held {
            drafts,
            summary: Some(summary),
            ..Held::default()
        };
        (self.pulls).update(cx, |pulls, cx| pulls.change(&pull, change, held, cx));
        cx.notify();
    }

    pub(super) fn done(&mut self, done: &Done, cx: &mut Context<Self>) {
        if let Done::Changed {
            pull,
            change: Change::Review { verdict, .. },
            result: Ok(()),
            ..
        } = done
            && self.id() == Some(pull)
        {
            cx.emit(ReviewEvent::Sent(*verdict));
        }
        if let Done::Changed {
            pull,
            change: Change::Merge { .. },
            result: Err(problem),
            ..
        } = done
            && !problem.is_merged()
        {
            self.merging.remove(pull);
        }
        cx.notify();
    }
}

/// The same lines, from this one on.
fn moved(mut anchor: Anchor, first: u32) -> Anchor {
    if let Some(lines) = &mut anchor.lines {
        lines.last = first + (lines.last - lines.first);
        lines.first = first;
    }
    anchor
}

/// The field of a comment that is being written there. [`anchor_of`] reads it.
pub fn field_of(anchor: &Anchor) -> String {
    let path = &anchor.path;
    match &anchor.lines {
        None => format!("new file 0 0 {path}"),
        Some(Lines { side, first, last }) => {
            let side = match side {
                LineSide::Old => "old",
                LineSide::New => "new",
            };
            format!("new {side} {first} {last} {path}")
        }
    }
}

pub fn anchor_of(field: &str) -> Option<Anchor> {
    let mut parts = field.strip_prefix("new ")?.splitn(4, ' ');
    let (side, first, last, path) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let side = match side {
        "old" => Some(LineSide::Old),
        "new" => Some(LineSide::New),
        _ => None,
    };
    let (first, last) = (first.parse().ok()?, last.parse().ok()?);
    Some(Anchor {
        path: path.to_owned(),
        lines: side.map(|side| Lines { side, first, last }),
    })
}

/// A comment whose lines are gone, for the summary: where it was, what was there, and the comment.
fn on_no_line(draft: &Draft, text: Option<&str>) -> String {
    let path = &draft.anchor.path;
    let place = match &draft.anchor.lines {
        None => format!("**{path}**"),
        Some(lines) if lines.first == lines.last => {
            format!("**{path}**, line {} before the last push", lines.first)
        }
        Some(lines) => {
            let (first, last) = (lines.first, lines.last);
            format!("**{path}**, lines {first} to {last} before the last push")
        }
    };
    let quoted: String = (text.into_iter().flat_map(str::lines))
        .map(|line| format!("> `{}`  \n", line.replace('`', "'")))
        .collect();
    let gap = if quoted.is_empty() { "" } else { "\n" };
    format!("{place}:\n\n{quoted}{gap}{}", draft.body)
}
