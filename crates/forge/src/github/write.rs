//! What the user does to a pull request.

use serde_json::{Map, Value, json};

use super::graphql::taken;
use super::parse::CommentKind;
use super::{GitHub, path_in, queries};
use crate::url::encode_path;
use crate::{Anchor, Change, Draft, LineSide, MergeMethod, NewPull, Person, Problem, Verdict};

impl GitHub {
    pub(super) fn write_change(&self, number: u64, change: &Change) -> Result<(), Problem> {
        if !self.client.is_signed_in() {
            return Err(Problem::SignIn(None));
        }
        let pull = |below: &str| self.path(&format!("/pulls/{number}{below}"));
        match change {
            Change::Review {
                verdict,
                body,
                drafts,
                head,
            } => self.review(number, *verdict, body, drafts, head.as_str()),
            Change::Comment(body) => {
                let at = self.path(&format!("/issues/{number}/comments"));
                self.send("POST", &at, json!({ "body": body }))
            }
            Change::CommentOn { draft, head } => {
                let mut comment = placed(draft, ["start_line", "start_side"]);
                comment.insert("commit_id".to_owned(), json!(head.as_str()));
                if draft.anchor.lines.is_none() {
                    comment.insert("subject_type".to_owned(), json!("file"));
                }
                self.send("POST", &pull("/comments"), Value::Object(comment))
            }
            Change::Reply { thread, body } => self.input(
                "addPullRequestReviewThreadReply",
                "AddPullRequestReviewThreadReplyInput",
                json!({ "pullRequestReviewThreadId": thread, "body": body }),
            ),
            Change::Resolve { thread, resolved } => {
                let (name, input) = match resolved {
                    true => ("resolveReviewThread", "ResolveReviewThreadInput"),
                    false => ("unresolveReviewThread", "UnresolveReviewThreadInput"),
                };
                self.input(name, input, json!({ "threadId": thread }))
            }
            Change::EditComment { comment, body } => match kind(comment)? {
                (CommentKind::OnLine, id) => self.input(
                    "updatePullRequestReviewComment",
                    "UpdatePullRequestReviewCommentInput",
                    json!({ "pullRequestReviewCommentId": id, "body": body }),
                ),
                (CommentKind::OnPull, id) => self.input(
                    "updateIssueComment",
                    "UpdateIssueCommentInput",
                    json!({ "id": id, "body": body }),
                ),
            },
            Change::DeleteComment { comment } => {
                let (kind, id) = kind(comment)?;
                let (name, input) = match kind {
                    CommentKind::OnLine => (
                        "deletePullRequestReviewComment",
                        "DeletePullRequestReviewCommentInput",
                    ),
                    CommentKind::OnPull => ("deleteIssueComment", "DeleteIssueCommentInput"),
                };
                self.input(name, input, json!({ "id": id }))
            }
            Change::Edit { title, body } => {
                self.send("PATCH", &pull(""), json!({ "title": title, "body": body }))
            }
            Change::Close => self.send("PATCH", &pull(""), json!({ "state": "closed" })),
            Change::Reopen => self.send("PATCH", &pull(""), json!({ "state": "open" })),
            Change::SetDraft(draft) => {
                let handle = self.handle(number)?;
                let (name, input) = match draft {
                    true => (
                        "convertPullRequestToDraft",
                        "ConvertPullRequestToDraftInput",
                    ),
                    false => (
                        "markPullRequestReadyForReview",
                        "MarkPullRequestReadyForReviewInput",
                    ),
                };
                self.input(name, input, json!({ "pullRequestId": handle["id"] }))
            }
            Change::AskForReview(people) => self.ask_for_review(number, people),
            Change::Merge {
                method,
                message,
                delete_branch,
                head,
            } => self.merge(
                number,
                *method,
                message.as_deref(),
                *delete_branch,
                head.as_str(),
            ),
        }
    }

    pub(super) fn write_new(&self, new: &NewPull) -> Result<u64, Problem> {
        if !self.client.is_signed_in() {
            return Err(Problem::SignIn(None));
        }
        let body = json!({
            "title": new.title,
            "body": new.body,
            "head": new.source,
            "base": new.target,
            "draft": new.draft,
        });
        let opened = self.client.post(&self.path("/pulls"), &body)?;
        let number = (opened.json["number"].as_u64())
            .ok_or_else(|| Problem::Broken("it doesn't say the new number".to_owned()))?;
        // It is open. To say that it failed would have it opened again.
        if let Err(problem) = self.ask_for_review(number, &new.reviewers) {
            tracing::warn!(number, %problem, "opened, but nobody is asked for a review");
        }
        Ok(number)
    }

    fn send(&self, method: &str, at: &str, body: Value) -> Result<(), Problem> {
        self.client.send(method, at, Some(&body)).map(drop)
    }

    fn input(&self, name: &str, input: &str, value: Value) -> Result<(), Problem> {
        let mutation = queries::mutation(name, input);
        self.mutate(&mutation, &json!({ "input": value })).map(drop)
    }

    /// What is asked of a pull request before a change that takes more than its number.
    fn handle(&self, number: u64) -> Result<Value, Problem> {
        let variables = self.variables(json!({ "number": number }));
        let mut data = self.ask(queries::handle, &variables)?;
        match taken(&mut data, "/repository/pullRequest") {
            Value::Null => Err(Problem::NotFound),
            pull => Ok(pull),
        }
    }

    /// Adds them to those who are asked already.
    fn ask_for_review(&self, number: u64, people: &[Person]) -> Result<(), Problem> {
        if people.is_empty() {
            return Ok(());
        }
        let of = |team: bool| -> Vec<&str> {
            (people.iter())
                .filter(|person| person.team == team)
                // A team's own name is behind its organisation's.
                .map(|person| person.id.rsplit('/').next().unwrap_or(&person.id))
                .collect()
        };
        let at = self.path(&format!("/pulls/{number}/requested_reviewers"));
        let body = json!({ "reviewers": of(false), "team_reviewers": of(true) });
        self.send("POST", &at, body)
    }

    /// The whole review in one request, so that it is there with all its comments or not at all.
    fn review(
        &self,
        number: u64,
        verdict: Verdict,
        body: &str,
        drafts: &[Draft],
        head: &str,
    ) -> Result<(), Problem> {
        let event = match verdict {
            Verdict::Approved | Verdict::ApprovedWithSuggestions => "APPROVE",
            Verdict::Commented => "COMMENT",
            Verdict::ChangesRequested | Verdict::Rejected => "REQUEST_CHANGES",
        };
        let says_nothing = body.trim().is_empty();
        if says_nothing && drafts.is_empty() && event == "COMMENT" {
            return Err(Problem::Refused("There is no comment to send".to_owned()));
        }
        let (on_files, on_lines): (Vec<_>, Vec<_>) =
            (drafts.iter()).partition(|draft| draft.anchor.lines.is_none());
        if !on_files.is_empty() {
            return self.review_with_files(number, event, body, &on_files, &on_lines, head);
        }
        let comments: Vec<Value> = (on_lines.into_iter())
            .map(|draft| Value::Object(placed(draft, ["start_line", "start_side"])))
            .collect();
        let mut review = json!({ "commit_id": head, "event": event, "comments": comments });
        if !says_nothing {
            review["body"] = json!(body);
        }
        let at = self.path(&format!("/pulls/{number}/reviews"));
        self.send("POST", &at, review)
    }

    /// The same with comments on whole files, which GitHub only takes one by one. They are gathered
    /// in a review nobody else sees, and that is sent at the end, or thrown away.
    fn review_with_files(
        &self,
        number: u64,
        event: &str,
        body: &str,
        on_files: &[&Draft],
        on_lines: &[&Draft],
        head: &str,
    ) -> Result<(), Problem> {
        let handle = self.handle(number)?;
        let threads: Vec<Value> = (on_lines.iter())
            .map(|draft| Value::Object(placed(draft, ["startLine", "startSide"])))
            .collect();
        let begun = self.mutate(
            queries::BEGIN_REVIEW,
            &json!({ "input": {
                "pullRequestId": handle["id"], "commitOID": head, "threads": threads,
            }}),
        )?;
        let review = &begun["addPullRequestReview"]["pullRequestReview"]["id"];
        if !review.is_string() {
            return Err(Problem::Broken("it doesn't say the review's id".to_owned()));
        }
        let gathered = on_files.iter().try_for_each(|draft| {
            self.input(
                "addPullRequestReviewThread",
                "AddPullRequestReviewThreadInput",
                json!({
                    "pullRequestReviewId": review,
                    "path": draft.anchor.path,
                    "body": draft.body,
                    "subjectType": "FILE",
                }),
            )
        });
        let sent = gathered.and_then(|()| {
            self.input(
                "submitPullRequestReview",
                "SubmitPullRequestReviewInput",
                json!({ "pullRequestReviewId": review, "event": event, "body": body }),
            )
        });
        if sent.is_err() {
            // GitHub allows one of these at a time, so one left behind would stop the next try.
            let input = json!({ "pullRequestReviewId": review });
            let gone = self.input(
                "deletePullRequestReview",
                "DeletePullRequestReviewInput",
                input,
            );
            if let Err(problem) = gone {
                tracing::warn!(number, %problem, "a review that wasn't sent is still there");
            }
        }
        sent
    }

    fn merge(
        &self,
        number: u64,
        method: MergeMethod,
        message: Option<&str>,
        delete_branch: bool,
        head: &str,
    ) -> Result<(), Problem> {
        let handle = self.handle(number)?;
        if handle["isMergeQueueEnabled"] == true {
            // The queue merges when its turn comes, in its own way, and needs the branch until then.
            return self.input(
                "enqueuePullRequest",
                "EnqueuePullRequestInput",
                json!({ "pullRequestId": handle["id"], "expectedHeadOid": head }),
            );
        }
        let mut merge = json!({
            "sha": head,
            "merge_method": match method {
                MergeMethod::Merge => "merge",
                MergeMethod::Squash => "squash",
                MergeMethod::Rebase => "rebase",
                MergeMethod::RebaseMerge => {
                    return Err(Problem::Unsupported("GitHub can't rebase and merge at once"));
                }
            },
        });
        if let Some(message) = message.filter(|_| method != MergeMethod::Rebase) {
            let (title, rest) = message
                .trim()
                .split_once('\n')
                .unwrap_or((message.trim(), ""));
            merge["commit_title"] = json!(title.trim_end());
            merge["commit_message"] = json!(rest.trim_start_matches(['\r', '\n']));
        }
        let at = self.path(&format!("/pulls/{number}/merge"));
        self.send("PUT", &at, merge)?;
        if delete_branch {
            return self.delete_branch(&handle).map_err(|problem| {
                Problem::Refused(format!(
                    "It is merged, but its branch is still there. {problem}"
                ))
            });
        }
        Ok(())
    }

    /// The source branch, which can be in a fork.
    fn delete_branch(&self, handle: &Value) -> Result<(), Problem> {
        let at = &handle["headRepository"];
        let (Some(owner), Some(name), Some(branch)) = (
            at["owner"]["login"].as_str(),
            at["name"].as_str(),
            handle["headRefName"].as_str(),
        ) else {
            // The fork is gone, and the branch with it.
            return Ok(());
        };
        let below = format!("/git/refs/heads/{}", encode_path(branch));
        let gone = self
            .client
            .send("DELETE", &path_in(self.rest, owner, name, &below), None);
        match gone {
            // A repository can be set to do this by itself, and was faster.
            Err(Problem::Refused(said)) if said.contains("does not exist") => Ok(()),
            gone => gone.map(drop),
        }
    }
}

fn kind(comment: &str) -> Result<(CommentKind, &str), Problem> {
    CommentKind::of(comment).ok_or(Problem::NotFound)
}

/// A draft in GitHub's words, which are the same in both of its APIs but for how the start of a
/// range is written.
fn placed(draft: &Draft, [start_line, start_side]: [&str; 2]) -> Map<String, Value> {
    let Anchor { path, lines } = &draft.anchor;
    let mut comment = Map::new();
    comment.insert("path".to_owned(), json!(path));
    comment.insert("body".to_owned(), json!(draft.body));
    if let Some(lines) = lines {
        let side = match lines.side {
            LineSide::Old => "LEFT",
            LineSide::New => "RIGHT",
        };
        comment.insert("line".to_owned(), json!(lines.last));
        comment.insert("side".to_owned(), json!(side));
        // GitHub refuses a range of one line.
        if lines.first < lines.last {
            comment.insert(start_line.to_owned(), json!(lines.first));
            comment.insert(start_side.to_owned(), json!(side));
        }
    }
    comment
}
