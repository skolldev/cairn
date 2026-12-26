//! Azure DevOps' words for a pull request, put in Cairn's.

use cairn_core::Oid;
use serde_json::Value;

use crate::{
    Anchor, Branch, Comment, Event, Happened, Label, LineSide, Lines, Merging, Person, Pull,
    PullCommit, PullId, PullState, Repository, Reviewer, Thread, Verdict, plain,
};

/// git's own word for no commit, which stands in where Azure DevOps names none.
const NO_COMMIT: &str = "0000000000000000000000000000000000000000";
const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

/// Who looks at the pull requests.
#[derive(Default)]
pub(super) struct Viewer {
    pub me: Option<Person>,
    /// The teams they are in.
    pub teams: Vec<Person>,
}

impl Viewer {
    pub fn is(&self, person: &Person) -> bool {
        self.me.as_ref().is_some_and(|me| me.id == person.id)
    }
}

/// A field with something in it.
pub(super) fn text<'a>(json: &'a Value, name: &str) -> Option<&'a str> {
    json[name].as_str().filter(|text| !text.trim().is_empty())
}

/// Seconds since 1970. An unset date is the year 1, which is no date.
pub(super) fn time(json: &Value, name: &str) -> Option<i64> {
    plain::time(text(json, name)?)
}

pub(super) fn commit(json: &Value) -> Option<Oid> {
    text(json, "commitId").and_then(plain::oid)
}

/// An enum's value, whose case differs between the API and what the service writes in threads.
fn is(json: &Value, name: &str, value: &str) -> bool {
    json[name]
        .as_str()
        .is_some_and(|text| text.eq_ignore_ascii_case(value))
}

/// A GUID the way most of the API writes it. Older threads leave the dashes out.
fn guid(id: &str) -> String {
    let id = id.to_ascii_lowercase();
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        let parts = [&id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]];
        return parts.join("-");
    }
    id
}

pub(super) fn person(json: &Value) -> Option<Person> {
    let id = guid(text(json, "id")?);
    let name = text(json, "displayName").or_else(|| text(json, "uniqueName"))?;
    let team = json["isContainer"].as_bool().unwrap_or(false);
    Some(Person {
        id,
        name: plain_name(name).to_owned(),
        team,
        you: false,
    })
}

/// `[Web Shop]\Designers` is the Designers of a project, whose name says nothing here.
fn plain_name(name: &str) -> &str {
    let team = (name.strip_prefix('[')).and_then(|rest| rest.split_once("]\\"));
    team.map_or(name, |(_, team)| team)
}

/// The user, whom their own identity describes in other words than anybody else.
pub(super) fn user(json: &Value) -> Option<Person> {
    let id = guid(text(json, "id")?);
    let name = text(json, "customDisplayName").or_else(|| text(json, "providerDisplayName"));
    Some(Person {
        name: name.unwrap_or("You").to_owned(),
        id,
        team: false,
        you: true,
    })
}

pub(super) fn team(json: &Value) -> Option<Person> {
    Some(Person {
        id: guid(text(json, "id")?),
        name: text(json, "name")?.to_owned(),
        team: true,
        you: false,
    })
}

pub(super) fn verdict(vote: i64) -> Option<Verdict> {
    Some(match vote {
        10 => Verdict::Approved,
        5 => Verdict::ApprovedWithSuggestions,
        -5 => Verdict::ChangesRequested,
        -10 => Verdict::Rejected,
        _ => return None,
    })
}

pub(super) fn vote(verdict: Verdict) -> Option<i64> {
    Some(match verdict {
        Verdict::Approved => 10,
        Verdict::ApprovedWithSuggestions => 5,
        Verdict::Commented => return None,
        Verdict::ChangesRequested => -5,
        Verdict::Rejected => -10,
    })
}

fn short(name: &str) -> String {
    name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
}

/// A pull request as the list has it, and as it is alone.
pub(super) fn pull(json: &Value, repository: &Repository, viewer: &Viewer) -> Option<Pull> {
    let number = json["pullRequestId"].as_u64()?;
    let author = person(&json["createdBy"]).unwrap_or_default();
    let reviewers = json["reviewers"].as_array().map_or(&[][..], Vec::as_slice);
    let mine = viewer.is(&author);
    let vote_of = |json: &Value| verdict(json["vote"].as_i64().unwrap_or(0));
    let own = (reviewers.iter()).find(|json| person(json).is_some_and(|person| viewer.is(&person)));
    let my_verdict = own.and_then(vote_of);
    let declined = |json: &Value| json["hasDeclined"].as_bool() == Some(true);
    // A team's vote is that of whoever voted in it, so it is asked for as long as nobody has.
    let asked = !mine
        && my_verdict.is_none()
        && !own.is_some_and(declined)
        && (reviewers.iter()).any(|json| {
            let theirs = |person: Person| {
                viewer.is(&person) || viewer.teams.iter().any(|team| team.id == person.id)
            };
            vote_of(json).is_none() && person(json).is_some_and(theirs)
        });
    let created = time(json, "creationDate").unwrap_or(0);
    let state = if is(json, "status", "completed") {
        PullState::Merged
    } else if is(json, "status", "abandoned") {
        PullState::Closed
    } else {
        PullState::Open
    };
    let end = |reference: &str, merged: &str| Branch {
        name: short(json[reference].as_str().unwrap_or_default()),
        oid: commit(&json[merged]).unwrap_or_else(|| Oid::from_hex(NO_COMMIT)),
        fork: None,
    };
    let from = &json["forkSource"]["repository"];
    let fork = json["forkSource"].is_object().then(|| {
        // Forks are most often in the same project, so the repository says which it is.
        let name = text(from, "name").or_else(|| text(&from["project"], "name"));
        name.unwrap_or("a fork").to_owned()
    });
    Some(Pull {
        id: PullId {
            repository: repository.clone(),
            number,
        },
        title: json["title"].as_str().unwrap_or_default().to_owned(),
        author,
        state,
        draft: json["isDraft"].as_bool().unwrap_or(false),
        source: Branch {
            fork,
            ..end("sourceRefName", "lastMergeSourceCommit")
        },
        target: end("targetRefName", "lastMergeTargetCommit"),
        created,
        updated: time(json, "closedDate").unwrap_or(created),
        size: None,
        labels: labels(&json["labels"]),
        checks: None,
        reviewers: (reviewers.iter())
            .filter_map(|json| {
                let required = json["isRequired"].as_bool().unwrap_or(false);
                let verdict = vote_of(json);
                if declined(json) && verdict.is_none() && !required {
                    return None;
                }
                Some(Reviewer {
                    person: person(json)?,
                    verdict,
                    required,
                })
            })
            .collect(),
        approvals_missing: None,
        merging: if state == PullState::Merged || is(json, "mergeStatus", "succeeded") {
            Merging::Clean
        } else if is(json, "mergeStatus", "conflicts") {
            Merging::Conflicts
        } else {
            Merging::Unknown
        },
        unresolved: None,
        comments: 0,
        mine,
        asked,
        my_verdict,
        reviewed_at: None,
        auto_merge: state == PullState::Open
            && text(&json["autoCompleteSetBy"], "id").is_some_and(|id| id != NOBODY),
    })
}

fn labels(json: &Value) -> Vec<Label> {
    let labels = json.as_array().into_iter().flatten();
    labels
        .filter(|label| label["active"].as_bool() != Some(false))
        .filter_map(|label| {
            Some(Label {
                name: text(label, "name")?.to_owned(),
                // Its labels have none.
                color: None,
            })
        })
        .collect()
}

pub(super) fn pull_commit(json: &Value) -> Option<PullCommit> {
    let author = &json["author"];
    Some(PullCommit {
        oid: commit(json)?,
        subject: (json["comment"].as_str().unwrap_or_default().lines())
            .next()
            .unwrap_or_default()
            .to_owned(),
        author: text(author, "name").unwrap_or_default().to_owned(),
        when: time(author, "date").unwrap_or(0),
    })
}

/// One push to a pull request, by which Azure DevOps says where a comment was written.
pub(super) struct Iteration {
    pub id: u64,
    pub head: Option<Oid>,
    created: Option<i64>,
    /// It isn't on top of the one before.
    rewritten: bool,
}

/// The oldest first.
pub(super) fn iterations(json: &[Value]) -> Vec<Iteration> {
    let mut all: Vec<Iteration> = (json.iter())
        .filter_map(|json| {
            Some(Iteration {
                id: json["id"].as_u64()?,
                head: commit(&json["sourceRefCommit"]),
                created: time(json, "createdDate"),
                rewritten: is(json, "reason", "forcePush") || is(json, "reason", "rebase"),
            })
        })
        .collect();
    all.sort_by_key(|iteration| iteration.id);
    all
}

/// What the threads of a pull request turn out to be.
#[derive(Default)]
pub(super) struct Told {
    pub threads: Vec<Thread>,
    /// The oldest first.
    pub timeline: Vec<Event>,
    /// The head at the time the user last voted or commented on the change.
    pub reviewed_at: Option<Oid>,
    /// When anything was last said or done.
    pub last: Option<i64>,
    /// Open threads on no file, which the policy on comments waits for too.
    pub open_remarks: usize,
}

pub(super) fn told(
    json: &[Value],
    pull: &Value,
    iterations: &[Iteration],
    viewer: &Viewer,
) -> Told {
    let mut told = Told::default();
    let mut reviewed = 0;
    for thread in json {
        if thread["isDeleted"].as_bool() == Some(true) {
            continue;
        }
        told.last = told.last.max(time(thread, "lastUpdatedDate"));
        if let Some(kind) = property(thread, "CodeReviewThreadType") {
            if let Some(event) = event(&kind, thread, pull, iterations) {
                if let Happened::Reviewed { commit, .. } = &event.what
                    && viewer.is(&event.who)
                {
                    let at = iterations
                        .iter()
                        .find(|iteration| iteration.head == *commit);
                    reviewed = reviewed.max(at.map_or(0, |iteration| iteration.id));
                }
                told.timeline.push(event);
            }
            continue;
        }
        let comments = comments(thread, viewer);
        if comments.is_empty() {
            continue;
        }
        let says = |status: &str| is(thread, "status", status);
        let resolved = ["fixed", "wontFix", "closed", "byDesign"]
            .into_iter()
            .any(says);
        // One without a status is only said, and nothing waits for it.
        let open = says("active") || says("pending");
        let context = &thread["pullRequestThreadContext"];
        let written = context["iterationContext"]["secondComparingIteration"].as_u64();
        let Some((anchor, outdated)) = anchor(&thread["threadContext"], context) else {
            told.open_remarks += usize::from(open);
            told.timeline
                .extend(comments.into_iter().map(|comment| Event {
                    when: comment.when,
                    who: comment.author.clone(),
                    what: Happened::Commented(comment),
                }));
            continue;
        };
        if comments.iter().any(|comment| comment.mine) {
            reviewed = reviewed.max(written.unwrap_or(0));
        }
        let written = written.and_then(|id| iterations.iter().find(|at| at.id == id));
        told.threads.push(Thread {
            id: thread["id"].as_u64().unwrap_or(0).to_string(),
            anchor,
            commit: written.and_then(|iteration| iteration.head.clone()),
            outdated,
            resolved,
            comments,
        });
    }
    told.timeline.sort_by_key(|event| event.when);
    told.reviewed_at = (iterations.iter().find(|iteration| iteration.id == reviewed))
        .and_then(|iteration| iteration.head.clone());
    told
}

fn comments(thread: &Value, viewer: &Viewer) -> Vec<Comment> {
    let comments = thread["comments"].as_array().into_iter().flatten();
    comments
        .filter(|json| {
            json["isDeleted"].as_bool() != Some(true) && !is(json, "commentType", "system")
        })
        .map(|json| {
            let author = person(&json["author"]).unwrap_or_default();
            let when = time(json, "publishedDate").unwrap_or(0);
            Comment {
                id: format!(
                    "{}/{}",
                    thread["id"].as_u64().unwrap_or(0),
                    json["id"].as_u64().unwrap_or(0)
                ),
                body: json["content"].as_str().unwrap_or_default().to_owned(),
                when,
                edited: time(json, "lastContentUpdatedDate").is_some_and(|at| at > when),
                mine: viewer.is(&author),
                author,
            }
        })
        .collect()
}

/// Where a thread is, and whether it is on no line there any more. `None` if it is on no file.
///
/// Asked for as of the last push, a thread says where its lines are now, and keeps where they were
/// among its tracking criteria. There is no word for an outdated one: it just has no line left.
fn anchor(now: &Value, context: &Value) -> Option<(Anchor, bool)> {
    let file = |path: &str| path.strip_prefix('/').unwrap_or(path).to_owned();
    let path = file(text(now, "filePath")?);
    let first = &context["trackingCriteria"];
    let (then, places) = (
        lines(first, "origRightFile", "origLeftFile"),
        lines(now, "rightFile", "leftFile"),
    );
    if let (None, Some(then)) = (&places, then) {
        let path = text(first, "origFilePath").map_or(path, file);
        let lines = Some(then);
        return Some((Anchor { path, lines }, true));
    }
    Some((
        Anchor {
            path,
            lines: places,
        },
        false,
    ))
}

fn lines(json: &Value, right: &str, left: &str) -> Option<Lines> {
    let on = |side: LineSide, name: &str| {
        let line = |end: &str| {
            let line = json[format!("{name}{end}")]["line"].as_u64()?;
            u32::try_from(line).ok().filter(|line| *line > 0)
        };
        let first = line("Start").or_else(|| line("End"))?;
        let last = line("End").unwrap_or(first).max(first);
        Some(Lines { side, first, last })
    };
    on(LineSide::New, right).or_else(|| on(LineSide::Old, left))
}

/// A thread's property, `{"$type": "System.String", "$value": "10"}`.
fn property(thread: &Value, name: &str) -> Option<String> {
    let property = &thread["properties"][name];
    let value = property.get("$value").unwrap_or(property);
    match value {
        Value::String(value) => Some(value.clone()).filter(|value| !value.is_empty()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

/// Whom a property names, such as `CodeReviewVotedBy`. Today it is a key into the thread's
/// identities; Microsoft's examples have the id and the name as properties of their own.
fn whom(thread: &Value, name: &str) -> Option<Person> {
    let key = property(thread, &format!("{name}Identity"));
    let known = key.and_then(|key| person(&thread["identities"][key]));
    known.or_else(|| {
        let called = property(thread, &format!("{name}DisplayName"))
            .or_else(|| property(thread, &format!("{name}Displayname")))?;
        Some(Person {
            id: guid(&property(thread, &format!("{name}TfId")).unwrap_or_default()),
            name: plain_name(&called).to_owned(),
            team: false,
            you: false,
        })
    })
}

/// What a thread the service wrote itself says that happened. Many say nothing of interest, such as
/// that a merge was tried.
fn event(kind: &str, thread: &Value, pull: &Value, iterations: &[Iteration]) -> Option<Event> {
    let note = &thread["comments"][0];
    let when = time(thread, "publishedDate").or_else(|| time(note, "publishedDate"))?;
    // The service signs these itself, as a group.
    let signed = || person(&note["author"]).filter(|author| !author.team);
    let by = |name: &str| whom(thread, name).or_else(signed).unwrap_or_default();
    let (who, what) = match kind {
        "VoteUpdate" => {
            let vote = property(thread, "CodeReviewVoteResult")?.parse().ok()?;
            let then = |iteration: &&Iteration| iteration.created.is_some_and(|at| at <= when);
            let head = iterations.iter().rev().find(then);
            let what = Happened::Reviewed {
                // A vote that was taken back is none.
                verdict: verdict(vote)?,
                body: String::new(),
                commit: head.and_then(|iteration| iteration.head.clone()),
            };
            (by("CodeReviewVotedBy"), what)
        }
        "RefUpdate" => {
            let branch = property(thread, "CodeReviewRefName");
            if branch.is_some_and(|branch| Some(&*branch) != pull["sourceRefName"].as_str()) {
                return None;
            }
            let head = plain::oid(&property(thread, "CodeReviewRefNewHeadCommit")?)?;
            let at = iterations
                .iter()
                .position(|at| at.head.as_ref() == Some(&head));
            let what = match at.filter(|at| iterations[*at].rewritten) {
                Some(at) => Happened::ForcePushed {
                    from: at.checked_sub(1).and_then(|at| iterations[at].head.clone()),
                    to: head,
                },
                None => {
                    let commits = property(thread, "CodeReviewRefNewCommitsCount");
                    Happened::Pushed {
                        commits: commits.and_then(|count| count.parse().ok()).unwrap_or(1),
                        head,
                    }
                }
            };
            (by("CodeReviewRefUpdatedBy"), what)
        }
        "ReviewersUpdate" => {
            let added = whom(thread, "CodeReviewReviewersUpdatedAdded")?;
            let who = by("CodeReviewReviewersUpdatedBy");
            // Whoever votes unasked is added too.
            if added.name == who.name {
                return None;
            }
            (who, Happened::AskedForReview(added))
        }
        "StatusUpdate" => {
            let status = property(thread, "CodeReviewStatus")?.to_ascii_lowercase();
            let what = match status.as_str() {
                "completed" => Happened::Merged {
                    commit: commit(&pull["lastMergeCommit"]),
                },
                "abandoned" => Happened::Closed,
                "active" => Happened::Reopened,
                _ => return None,
            };
            (by("CodeReviewStatusUpdatedBy"), what)
        }
        _ => return None,
    };
    Some(Event { when, who, what })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_have_seven_digits_and_an_unset_one_is_none() {
        let json = serde_json::json!({
            "set": "2016-11-01T16:30:31.6655471Z",
            "unset": "0001-01-01T00:00:00",
            "null": null,
        });
        assert_eq!(time(&json, "set"), Some(1_478_017_831));
        for none in ["unset", "null", "missing"] {
            assert_eq!(time(&json, none), None, "{none}");
        }
    }

    #[test]
    fn one_person_has_one_id_however_it_is_written() {
        let dashed = "24281983-2530-4a9c-aeb7-88d60d57acfd";
        assert_eq!(guid("2428198325304A9CAEB788D60D57ACFD"), dashed);
        assert_eq!(guid(dashed), dashed);
    }
}
