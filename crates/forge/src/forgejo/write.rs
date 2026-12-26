//! What the user does to a pull request.

use serde_json::{Value, json};

use super::json::{is, number, oid, split_draft, text};
use super::threads::{ThreadId, split_comment_id};
use super::{Forgejo, Speaks};
use crate::*;

/// The prefix every server knows, unless its owner took it out.
const DRAFT: &str = "WIP: ";

impl Forgejo {
    pub(super) fn write_change(&self, index: u64, change: &Change) -> Result<(), Problem> {
        let pull = self.pull_at(index, "");
        match change {
            Change::Review {
                verdict,
                body,
                drafts,
                head,
            } => self.review(index, *verdict, body, drafts, head),
            Change::Comment(body) => self.comment(index, body),
            Change::CommentOn { draft, head } if draft.anchor.lines.is_some() => {
                let drafts = std::slice::from_ref(draft);
                self.review(index, Verdict::Commented, "", drafts, head)
            }
            // There is no thread on a whole file. The words still reach everybody.
            Change::CommentOn { draft, .. } => self.comment(index, &on_the_file(draft)),
            Change::Reply { thread, body } => self.reply(index, thread, body),
            Change::Resolve { thread, resolved } => self.resolve(thread, *resolved),
            Change::EditComment { comment, body } => {
                // Comments on the change are edited where the plain ones are.
                let (_, id) = comment_named(comment)?;
                let at = self.at(&format!("/issues/comments/{id}"));
                let sent = self
                    .client
                    .send("PATCH", &at, Some(&json!({ "body": body })))?;
                // 204 and nothing done, for something that has no words to edit.
                match sent.json.is_null() {
                    true => Err(Problem::Unsupported("This can't be edited")),
                    false => Ok(()),
                }
            }
            Change::DeleteComment { comment } => self.delete_comment(index, comment),
            Change::Edit { title, body } => {
                let now = self.client.get(&pull)?.json;
                let title = format!("{}{title}", draft_prefix(&now));
                let edit = json!({ "title": title, "body": body });
                self.client.send("PATCH", &pull, Some(&edit)).map(drop)
            }
            Change::SetDraft(draft) => self.set_draft(&pull, *draft),
            Change::AskForReview(people) => {
                let at = self.pull_at(index, "/requested_reviewers");
                self.client.post(&at, &asking(people)).map(drop)
            }
            Change::Merge {
                method,
                message,
                delete_branch,
                head,
            } => self.merge(index, *method, message.as_deref(), *delete_branch, head),
            Change::Close => self.set_state(&pull, "closed"),
            Change::Reopen => self.set_state(&pull, "open"),
        }
    }

    fn set_state(&self, pull: &str, state: &str) -> Result<(), Problem> {
        let edit = json!({ "state": state });
        self.client.send("PATCH", pull, Some(&edit)).map(drop)
    }

    fn comment(&self, index: u64, body: &str) -> Result<(), Problem> {
        let at = self.at(&format!("/issues/{index}/comments"));
        self.client.post(&at, &json!({ "body": body })).map(drop)
    }

    fn review(
        &self,
        index: u64,
        verdict: Verdict,
        body: &str,
        drafts: &[Draft],
        head: &cairn_core::Oid,
    ) -> Result<(), Problem> {
        let speaks = self.speaks();
        let comments: Vec<Value> = (drafts.iter())
            .filter_map(|draft| {
                let lines = draft.anchor.lines.as_ref()?;
                Some(new_comment(&draft.anchor.path, lines, &draft.body, speaks))
            })
            .collect();
        // What is said of a whole file joins what is said of the whole change.
        let on_files = drafts.iter().filter(|draft| draft.anchor.lines.is_none());
        let parts = [body.trim().to_owned()]
            .into_iter()
            .chain(on_files.map(on_the_file));
        let parts: Vec<String> = parts.filter(|part| !part.is_empty()).collect();
        let body = parts.join("\n\n");
        let event = match verdict {
            Verdict::Approved | Verdict::ApprovedWithSuggestions => "APPROVED",
            Verdict::Commented => "COMMENT",
            Verdict::ChangesRequested | Verdict::Rejected => "REQUEST_CHANGES",
        };
        // The forge refuses these too, in words about its API.
        if event == "REQUEST_CHANGES" && body.is_empty() {
            return Err(Problem::Refused(
                "Say in a few words what should change: the forge takes no request for changes \
                 without them"
                    .to_owned(),
            ));
        }
        if event == "COMMENT" && body.is_empty() && comments.is_empty() {
            return Err(Problem::Refused("There is nothing to send yet".to_owned()));
        }
        let review = json!({
            "event": event,
            "body": body,
            "commit_id": head.as_str(),
            "comments": comments,
        });
        self.client
            .post(&self.pull_at(index, "/reviews"), &review)
            .map(drop)
    }

    /// An answer belongs to the review of what it answers. Newer servers have a request for it;
    /// before, a comment is added to that review on exactly the same line, which is all that an
    /// answer from Forgejo's own page is.
    fn reply(&self, index: u64, thread: &str, body: &str) -> Result<(), Problem> {
        let id = ThreadId::read(thread).ok_or(Problem::NotFound)?;
        let speaks = self.speaks();
        if speaks.replies() {
            let at = self.pull_at(index, &format!("/comments/{}/replies", id.comment));
            return self.client.post(&at, &json!({ "body": body })).map(drop);
        }
        let mut comment = json!({
            "path": id.path,
            "body": body,
            "new_position": id.line.max(0),
            "old_position": id.line.min(0).saturating_abs(),
        });
        if speaks.ranges() {
            comment["extra_lines_count"] = json!(id.extra);
        }
        if speaks.forgejo {
            let at = self.pull_at(index, &format!("/reviews/{}/comments", id.review));
            match self.client.post(&at, &comment) {
                // Before Forgejo 7 there was no such request.
                Err(Problem::NotFound) => {}
                sent => return sent.map(drop),
            }
        }
        // Older Gitea shows all comments on a line as one thread, so a review of one comment
        // on that line is an answer.
        let review = json!({ "event": "COMMENT", "body": "", "comments": [comment] });
        self.client
            .post(&self.pull_at(index, "/reviews"), &review)
            .map(drop)
    }

    fn resolve(&self, thread: &str, resolved: bool) -> Result<(), Problem> {
        if !self.speaks().resolves() {
            return Err(Problem::Unsupported(
                "Threads can only be resolved on the web here: it takes Forgejo 18 or Gitea 1.26",
            ));
        }
        let id = ThreadId::read(thread).ok_or(Problem::NotFound)?.comment;
        let what = if resolved { "resolve" } else { "unresolve" };
        let at = self.at(&format!("/pulls/comments/{id}/{what}"));
        self.client.send("POST", &at, None).map(drop)
    }

    fn delete_comment(&self, index: u64, comment: &str) -> Result<(), Problem> {
        let (review, id) = comment_named(comment)?;
        let plain = self.at(&format!("/issues/comments/{id}"));
        match review {
            // Where plain comments are deleted, one on the change is left alone, without a word.
            Some(review) if self.speaks().forgejo => {
                let at = self.pull_at(index, &format!("/reviews/{review}/comments/{id}"));
                self.client.send("DELETE", &at, None).map(drop)
            }
            // Newer Gitea does delete it there, and older Gitea leaves it alone the same way.
            Some(_) => {
                self.client.send("DELETE", &plain, None)?;
                match self.client.get(&plain) {
                    Err(Problem::NotFound) => Ok(()),
                    _ => Err(Problem::Unsupported(
                        "This Gitea deletes comments on the change only on its page",
                    )),
                }
            }
            None => self.client.send("DELETE", &plain, None).map(drop),
        }
    }

    /// A draft is one by its title.
    fn set_draft(&self, pull: &str, draft: bool) -> Result<(), Problem> {
        let now = self.client.get(pull)?.json;
        if is(&now, "/draft") == draft {
            return Ok(());
        }
        let title = text(&now, "/title").unwrap_or_default();
        let retitle = |title: &str| {
            let edit = json!({ "title": title });
            self.client.send("PATCH", pull, Some(&edit))
        };
        let changed = match draft {
            true => format!("{DRAFT}{title}"),
            false => split_draft(title).1.to_owned(),
        };
        if changed != title && is(&retitle(&changed)?.json, "/draft") == draft {
            return Ok(());
        }
        if changed != title {
            retitle(title)?;
        }
        Err(Problem::Unsupported(
            "This server marks drafts with a prefix of its own. Change the title on its page",
        ))
    }

    fn merge(
        &self,
        index: u64,
        method: MergeMethod,
        message: Option<&str>,
        delete_branch: bool,
        head: &cairn_core::Oid,
    ) -> Result<(), Problem> {
        let mut merge = json!({
            "Do": match method {
                MergeMethod::Merge => "merge",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase",
                MergeMethod::RebaseMerge => "rebase-merge",
            },
            "head_commit_id": head.as_str(),
            "delete_branch_after_merge": delete_branch,
        });
        if let Some(message) = message.map(str::trim).filter(|message| !message.is_empty()) {
            let (title, rest) = message.split_once('\n').unwrap_or((message, ""));
            merge["MergeTitleField"] = json!(title.trim());
            merge["MergeMessageField"] = json!(rest.trim());
        }
        let Err(problem) = self.client.post(&self.pull_at(index, "/merge"), &merge) else {
            return Ok(());
        };
        // Conflicts, somebody else's merge and a head that moved can all be a bare 409 or 405.
        // What the pull request is now tells them apart.
        let unclear = matches!(
            problem,
            Problem::Conflict(_) | Problem::Refused(_) | Problem::Forbidden(_)
        );
        let Some(now) = unclear
            .then(|| self.client.get(&self.pull_at(index, "")).ok())
            .flatten()
        else {
            return Err(problem);
        };
        let now = now.json;
        Err(match problem {
            // It is merged first and its branch deleted after, and only that is forbidden.
            Problem::Forbidden(why) if delete_branch && is(&now, "/merged") => {
                let why = why.map(|why| format!(": {why}")).unwrap_or_default();
                Problem::Refused(format!("It is merged, but its branch is still there{why}"))
            }
            _ if is(&now, "/merged") => {
                Problem::Conflict(Some("somebody has merged it already".to_owned()))
            }
            _ if oid(&now, "/head/sha").is_some_and(|now| now != *head) => {
                Problem::Conflict(Some("somebody has pushed to it".to_owned()))
            }
            Problem::Conflict(None) => Problem::Refused(format!(
                "It conflicts with {}",
                text(&now, "/base/ref").unwrap_or("its target")
            )),
            problem => problem,
        })
    }

    pub(super) fn write_new(&self, new: &NewPull) -> Result<u64, Problem> {
        let title = match new.draft && split_draft(&new.title).0.is_empty() {
            true => format!("{DRAFT}{}", new.title),
            false => new.title.clone(),
        };
        let opened = self.client.post(
            &self.at("/pulls"),
            &json!({
                "head": new.source,
                "base": new.target,
                "title": title,
                "body": new.body,
            }),
        );
        let opened = opened.map_err(|problem| match problem {
            Problem::Conflict(_) => {
                let (source, target) = (&new.source, &new.target);
                let said = format!("There is a pull request from {source} into {target} already");
                Problem::Refused(said)
            }
            problem => problem,
        })?;
        let index = number(&opened.json, "/number")
            .ok_or_else(|| Problem::Broken("a pull request without a number".to_owned()))?;
        if !new.reviewers.is_empty() {
            let at = self.pull_at(index, "/requested_reviewers");
            // It is open by now: a failure here would have the user open it again. All are refused
            // for one who can't review it, so then each is asked alone.
            if self.client.post(&at, &asking(&new.reviewers)).is_err() {
                for one in &new.reviewers {
                    if let Err(problem) = self.client.post(&at, &asking(std::slice::from_ref(one)))
                    {
                        tracing::warn!(%problem, "a reviewer couldn't be asked");
                    }
                }
            }
        }
        Ok(index)
    }
}

fn asking(people: &[Person]) -> Value {
    let of = |team| -> Vec<&str> {
        let people = people.iter().filter(|who| who.team == team);
        people.map(|who| who.id.as_str()).collect()
    };
    json!({ "reviewers": of(false), "team_reviewers": of(true) })
}

fn comment_named(id: &str) -> Result<(Option<u64>, u64), Problem> {
    split_comment_id(id).ok_or(Problem::NotFound)
}

/// What the title of a draft starts with, to keep when the rest changes.
fn draft_prefix(pull: &Value) -> &str {
    let title = text(pull, "/title").unwrap_or_default();
    match is(pull, "/draft") {
        true => split_draft(title).0,
        false => "",
    }
}

fn on_the_file(draft: &Draft) -> String {
    format!("On `{}`:\n\n{}", draft.anchor.path, draft.body)
}

/// `new_position` and `old_position` are line numbers in the file, not positions in the diff: the
/// server hands them to `git blame` as they are.
fn new_comment(path: &str, lines: &Lines, body: &str, speaks: Speaks) -> Value {
    let (first, last) = (lines.first.min(lines.last), lines.first.max(lines.last));
    let on = |line: u32, body: &str| {
        let (old, new) = match lines.side {
            LineSide::Old => (line, 0),
            LineSide::New => (0, line),
        };
        json!({ "path": path, "body": body, "old_position": old, "new_position": new })
    };
    if first == last {
        return on(last, body);
    }
    if !speaks.ranges() {
        return on(last, &format!("Lines {first} to {last}:\n\n{body}"));
    }
    if speaks.forgejo {
        let mut comment = on(first, body);
        comment["extra_lines_count"] = json!(last - first);
        return comment;
    }
    let side = match lines.side {
        LineSide::Old => "LEFT",
        LineSide::New => "RIGHT",
    };
    json!({ "path": path, "body": body, "start_line": first, "line": last, "side": side })
}
