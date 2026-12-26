//! Changing pull requests.
//!
//! A review is several requests here: a thread for each comment, a comment for what is said to all
//! of it, and the vote. The vote goes last, since it is what others act on: if something fails
//! before it, the author has comments and no verdict, and never a verdict without its reasons. What
//! did arrive is remembered, so that finishing the same review once more sends only the rest.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::Duration;

use cairn_core::Oid;
use serde_json::{Map, Value, json};

use super::words::{Iteration, commit, text, vote};
use super::{Azure, lock, named, policy};
use crate::url::encode;
use crate::{Change, Draft, LineSide, NewPull, Person, Problem, PullId, Verdict};

/// How long to wait before each look at whether a merge is through: twelve seconds in all.
const LOOKS: [u64; 8] = [250, 500, 750, 1000, 1500, 2000, 3000, 3000];
/// The most changed files that one answer can name.
const FILES: usize = 2000;
/// More such answers than any pull request has.
const PAGES: usize = 50;
/// How a comment's body says that it proposes other lines.
const SUGGESTION: &str = "```suggestion";

/// Something of a review that arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sent {
    Draft(Draft),
    Body(String),
}

/// What of each user's review is there already, although the whole of it failed. Not an
/// [`Azure`]'s own, since a sign-in that runs out in the middle is followed by another one.
static SENT: Mutex<BTreeMap<(PullId, String), Vec<Sent>>> = Mutex::new(BTreeMap::new());

impl Azure {
    pub(super) fn write_change(&self, number: u64, change: &Change) -> Result<(), Problem> {
        match change {
            Change::Review {
                verdict,
                body,
                drafts,
                head,
            } => self.review(number, *verdict, body, drafts, head),
            Change::Comment(body) => self.remark(number, body),
            Change::CommentOn { draft, head } => {
                let threads = self.threads(number, std::slice::from_ref(draft), head)?;
                (threads.iter()).try_for_each(|thread| self.start(number, thread))
            }
            Change::Reply { thread, body } => {
                let at = format!("/threads/{}/comments", encode(thread));
                // The first comment of a thread is always number 1.
                let reply = json!({ "content": body, "parentCommentId": 1, "commentType": "text" });
                self.post(number, &at, &reply)
            }
            Change::Resolve { thread, resolved } => {
                let status = if *resolved { "fixed" } else { "active" };
                let at = format!("/threads/{}", encode(thread));
                self.send(number, "PATCH", &at, Some(&json!({ "status": status })))
            }
            Change::EditComment { comment, body } => {
                let content = json!({ "content": body });
                self.send(number, "PATCH", &at_comment(comment)?, Some(&content))
            }
            Change::DeleteComment { comment } => {
                self.send(number, "DELETE", &at_comment(comment)?, None)
            }
            Change::Edit { title, body } => {
                self.update(number, json!({ "title": title, "description": body }))
            }
            Change::SetDraft(draft) => self.update(number, json!({ "isDraft": draft })),
            Change::AskForReview(people) => self.ask(number, people),
            Change::Merge {
                method,
                message,
                delete_branch,
                head,
            } => {
                let mut options = json!({
                    "mergeStrategy": policy::strategy(*method),
                    "deleteSourceBranch": delete_branch,
                });
                if let Some(message) = message {
                    options["mergeCommitMessage"] = json!(message);
                }
                self.merge(number, &options, head)
            }
            Change::Close => self.update(number, json!({ "status": "abandoned" })),
            Change::Reopen => self.update(number, json!({ "status": "active" })),
        }
    }

    pub(super) fn write_pull(&self, new: &NewPull) -> Result<u64, Problem> {
        let reviewers: Vec<Value> = new.reviewers.iter().map(named).collect();
        let body = json!({
            "sourceRefName": format!("refs/heads/{}", new.source),
            "targetRefName": format!("refs/heads/{}", new.target),
            "title": new.title,
            "description": new.body,
            "isDraft": new.draft,
            "reviewers": reviewers,
        });
        // So that a comment stays with its lines when more is pushed.
        let at = self.in_repository("/pullrequests?supportsIterations=true");
        let opened = self
            .client
            .post(&at, &body)
            .map_err(|problem| match problem {
                // There is one already for these branches. Nothing changed that the user looked at.
                Problem::Conflict(Some(said)) => Problem::Refused(said),
                problem => problem,
            })?;
        (opened.json["pullRequestId"].as_u64())
            .ok_or_else(|| Problem::Broken("expected the new pull request".to_owned()))
    }

    fn send(
        &self,
        number: u64,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(), Problem> {
        (self.client.send(method, &self.in_pull(number, path), body)).map(drop)
    }

    fn post(&self, number: u64, path: &str, body: &Value) -> Result<(), Problem> {
        self.send(number, "POST", path, Some(body))
    }

    fn update(&self, number: u64, what: Value) -> Result<(), Problem> {
        self.send(number, "PATCH", "", Some(&what))
    }

    fn start(&self, number: u64, thread: &Value) -> Result<(), Problem> {
        self.post(number, "/threads", thread)
    }

    /// A comment on no file. It gets no status: with one, a branch that waits for every comment to
    /// be resolved would wait for this one, and "Looks good" would keep the change out.
    fn remark(&self, number: u64, body: &str) -> Result<(), Problem> {
        self.start(number, &json!({ "comments": [first(body)] }))
    }

    fn review(
        &self,
        number: u64,
        verdict: Verdict,
        body: &str,
        drafts: &[Draft],
        head: &Oid,
    ) -> Result<(), Problem> {
        // Everything that can go wrong without a trace goes first.
        let me = self.signed_in()?;
        if verdict.approves() {
            self.unmoved(number, head)?;
        }
        let review = (
            PullId {
                repository: self.repository.clone(),
                number,
            },
            me.id.clone(),
        );
        let before = lock(&SENT).get(&review).cloned().unwrap_or_default();
        let mut there = before.clone();
        let mut missing = |what: &Sent| match there.iter().position(|sent| sent == what) {
            Some(at) => {
                there.remove(at);
                false
            }
            None => true,
        };
        let left: Vec<Draft> = (drafts.iter())
            .filter(|draft| missing(&Sent::Draft((*draft).clone())))
            .cloned()
            .collect();
        let body = Some(body.trim()).filter(|body| !body.is_empty());
        let body = body.filter(|body| missing(&Sent::Body((*body).to_owned())));
        let threads = self.threads(number, &left, head)?;

        let mut sent = before;
        let result = (|| {
            for (draft, thread) in left.iter().zip(&threads) {
                self.start(number, thread)?;
                sent.push(Sent::Draft(draft.clone()));
            }
            if let Some(body) = body {
                self.remark(number, body)?;
                sent.push(Sent::Body(body.to_owned()));
            }
            if let Some(vote) = vote(verdict) {
                let at = format!("/reviewers/{}", encode(&me.id));
                let mine = json!({ "id": me.id, "vote": vote });
                self.send(number, "PUT", &at, Some(&mine))?;
            }
            Ok(())
        })();
        let mut all = lock(&SENT);
        match result {
            Ok(()) => {
                all.remove(&review);
                Ok(())
            }
            Err(problem) if sent.is_empty() => Err(problem),
            Err(problem) => {
                let problem = partly(problem, &sent, drafts.len());
                all.insert(review, sent);
                Err(problem)
            }
        }
    }

    /// An approval here is of whatever the pull request has by then, so it is only given to what
    /// the user looked at.
    fn unmoved(&self, number: u64, head: &Oid) -> Result<(), Problem> {
        let now = self.client.get(&self.in_pull(number, ""))?.json;
        match commit(&now["lastMergeSourceCommit"]) {
            Some(now) if now != *head => Err(Problem::Conflict(Some(
                "there are new commits, which you would approve too".to_owned(),
            ))),
            _ => Ok(()),
        }
    }

    /// The threads these drafts become, on the push the user looked at. Sends nothing yet.
    fn threads(&self, number: u64, drafts: &[Draft], head: &Oid) -> Result<Vec<Value>, Problem> {
        if drafts.is_empty() {
            return Ok(Vec::new());
        }
        let iterations = self.iterations(number)?;
        let seen =
            (iterations.iter().rev()).find(|iteration| iteration.head.as_ref() == Some(head));
        if seen.is_none() && !iterations.is_empty() {
            return Err(Problem::Conflict(Some(
                "the commit you commented on was never pushed to it".to_owned(),
            )));
        }
        let tracked = match seen {
            Some(iteration) => self.tracked(number, iteration)?,
            None => HashMap::new(),
        };
        let mut files = HashMap::new();
        let mut threads = Vec::new();
        for draft in drafts {
            let path = format!("/{}", draft.anchor.path);
            let mut thread = json!({
                "comments": [first(&draft.body)],
                "status": "active",
                "threadContext": self.place(draft, &path, head, &mut files)?,
            });
            if let (Some(iteration), Some(change)) = (seen, tracked.get(&path)) {
                // The same push on both sides stands for the whole change, from where the
                // branches parted.
                thread["pullRequestThreadContext"] = json!({
                    "changeTrackingId": change,
                    "iterationContext": {
                        "firstComparingIteration": iteration.id,
                        "secondComparingIteration": iteration.id,
                    },
                });
            }
            threads.push(thread);
        }
        Ok(threads)
    }

    /// The ids by which a push's files are followed through later ones, by their paths.
    fn tracked(&self, number: u64, at: &Iteration) -> Result<HashMap<String, u64>, Problem> {
        let mut ids = HashMap::new();
        let mut skip = 0;
        for _ in 0..PAGES {
            let at = format!("/iterations/{}/changes?$top={FILES}&$skip={skip}", at.id);
            let page = self.client.get(&self.in_pull(number, &at))?.json;
            let entries = page["changeEntries"].as_array().into_iter().flatten();
            ids.extend(entries.filter_map(|entry| {
                let path = text(&entry["item"], "path")?;
                Some((path.to_owned(), entry["changeTrackingId"].as_u64()?))
            }));
            // Zero, or left out, when there are no more.
            match page["nextSkip"].as_u64().filter(|next| *next > skip) {
                Some(next) => skip = next,
                None => break,
            }
        }
        // A file it doesn't know is commented on all the same, and only followed less well.
        Ok(ids)
    }

    fn place(
        &self,
        draft: &Draft,
        path: &str,
        head: &Oid,
        files: &mut HashMap<String, String>,
    ) -> Result<Value, Problem> {
        let mut place = Map::new();
        place.insert("filePath".to_owned(), json!(path));
        if let Some(lines) = &draft.anchor.lines {
            let side = match lines.side {
                LineSide::Old => "leftFile",
                LineSide::New => "rightFile",
            };
            // Applying a suggestion on the web replaces exactly what the thread spans, so that has
            // to reach to the end of the last line.
            let end = if lines.side == LineSide::New && draft.body.contains(SUGGESTION) {
                if !files.contains_key(path) {
                    files.insert(path.to_owned(), self.file(path, head)?);
                }
                let last = files[path].lines().nth(lines.last.max(1) as usize - 1);
                last.unwrap_or_default().encode_utf16().count() + 1
            } else {
                1
            };
            place.insert(
                format!("{side}Start"),
                json!({ "line": lines.first, "offset": 1 }),
            );
            place.insert(
                format!("{side}End"),
                json!({ "line": lines.last, "offset": end }),
            );
        }
        Ok(Value::Object(place))
    }

    /// A file's text in a commit.
    fn file(&self, path: &str, commit: &Oid) -> Result<String, Problem> {
        let at = self.in_repository(&format!(
            "/items?path={}&versionDescriptor.versionType=commit&versionDescriptor.version={commit}\
             &includeContent=true&$format=json",
            encode(path)
        ));
        let json = self.client.get(&at)?.json;
        Ok(json["content"].as_str().unwrap_or_default().to_owned())
    }

    fn ask(&self, number: u64, people: &[Person]) -> Result<(), Problem> {
        let known = self.list(&self.in_pull(number, "/reviewers"))?;
        let vote = |person: &Person| {
            let own = known.iter().find(|json| {
                text(json, "id").is_some_and(|id| id.eq_ignore_ascii_case(&person.id))
            });
            own.map(|json| json["vote"].as_i64().unwrap_or(0))
        };
        let new: Vec<Value> = (people.iter().filter(|person| vote(person).is_none()))
            .map(named)
            .collect();
        // Asking somebody again takes back what they said before.
        let again: Vec<Value> = (people.iter())
            .filter(|person| vote(person).is_some_and(|vote| vote != 0))
            .map(|person| json!({ "id": person.id, "vote": 0 }))
            .collect();
        if !new.is_empty() {
            self.post(number, "/reviewers", &Value::Array(new))?;
        }
        if !again.is_empty() {
            self.send(number, "PATCH", "/reviewers", Some(&Value::Array(again)))?;
        }
        Ok(())
    }

    /// Has it completed, and waits until it is: the service only puts it in a queue, and can still
    /// find a conflict or a policy in its way.
    fn merge(&self, number: u64, options: &Value, head: &Oid) -> Result<(), Problem> {
        let at = self.in_pull(number, "");
        // It is refused if the branch isn't at this commit any more.
        let complete = json!({
            "status": "completed",
            "lastMergeSourceCommit": { "commitId": head.as_str() },
            "completionOptions": options,
        });
        let mut now = self.client.send("PATCH", &at, Some(&complete))?.json;
        for wait in LOOKS {
            if let Some(end) = completed(&now) {
                return end;
            }
            sleep(Duration::from_millis(wait));
            // It is in the queue whether or not one look at it fails.
            if let Ok(reply) = self.client.get(&at) {
                now = reply.json;
            }
        }
        match completed(&now) {
            Some(end) => end,
            None if text(&now, "status") == Some("completed") => Ok(()),
            None => Err(Problem::Refused(
                "Azure DevOps hasn't merged it yet. It may still, or a policy may be in its way"
                    .to_owned(),
            )),
        }
    }
}

/// How completing it ended, or `None` while it hasn't.
fn completed(pull: &Value) -> Option<Result<(), Problem>> {
    let said = || text(pull, "mergeFailureMessage").map(str::to_owned);
    let refused = |plain: &str| {
        let said = said().unwrap_or_else(|| plain.to_owned());
        Some(Err(Problem::Refused(said)))
    };
    match (text(pull, "status"), text(pull, "mergeStatus")) {
        (_, Some("conflicts")) => refused("It conflicts with the branch it goes to"),
        (_, Some("rejectedByPolicy")) => refused("A policy of the branch it goes to is in its way"),
        (_, Some("failure")) => refused("Azure DevOps couldn't merge it"),
        (_, Some("queued" | "notSet")) => None,
        (Some("completed"), _) => Some(Ok(())),
        _ => None,
    }
}

fn first(body: &str) -> Value {
    json!({ "parentCommentId": 0, "content": body, "commentType": "text" })
}

/// A comment's id is its thread's too, since its own is only a number within that.
fn at_comment(id: &str) -> Result<String, Problem> {
    let (thread, comment) = id.split_once('/').ok_or(Problem::NotFound)?;
    Ok(format!(
        "/threads/{}/comments/{}",
        encode(thread),
        encode(comment)
    ))
}

/// The same problem, and what of the review is there in spite of it.
fn partly(problem: Problem, sent: &[Sent], drafts: usize) -> Problem {
    let comments = (sent.iter())
        .filter(|sent| matches!(sent, Sent::Draft(_)))
        .count();
    let summary = sent.len() > comments;
    let mut there = match (comments, summary) {
        (0, _) => "Your summary is there already".to_owned(),
        (n, true) => format!("{n} of {drafts} comments and your summary are there already"),
        (n, false) => format!("{n} of {drafts} comments are there already"),
    };
    there.push_str(", and finishing the review again sends only the rest");
    let with = |said: Option<String>| match said {
        Some(said) => format!("{}. {there}", said.trim_end_matches('.')),
        None => there.clone(),
    };
    match problem {
        Problem::SignIn(said) => Problem::SignIn(Some(with(said))),
        Problem::Forbidden(said) => Problem::Forbidden(Some(with(said))),
        Problem::Conflict(said) => Problem::Conflict(Some(with(said))),
        Problem::Refused(said) => Problem::Refused(with(Some(said))),
        Problem::Offline(said) => Problem::Offline(with(Some(said))),
        Problem::Broken(said) => Problem::Broken(with(Some(said))),
        // These have no room for words of their own.
        problem @ (Problem::NotFound | Problem::Limited { .. } | Problem::Unsupported(_)) => {
            Problem::Refused(with(Some(problem.to_string())))
        }
    }
}
