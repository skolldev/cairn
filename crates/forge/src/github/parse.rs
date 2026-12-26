//! GitHub's JSON in Cairn's words. What is missing or null becomes `None`, or is left out.

use cairn_core::Oid;
use serde_json::Value;

use crate::{
    Anchor, Branch, Check, CheckState, Checks, Comment, Event, Happened, Label, LineSide, Lines,
    MergeMethod, Merging, Person, Pull, PullCommit, PullId, PullState, Repository, Reviewer, Size,
    Thread, Verdict, plain,
};

/// The nodes of a connection, without the ones the sign-in may not see.
pub fn nodes(connection: &Value) -> impl Iterator<Item = &Value> {
    let nodes = connection["nodes"].as_array();
    nodes.into_iter().flatten().filter(|node| !node.is_null())
}

fn text(json: &Value) -> Option<String> {
    json.as_str().map(str::to_owned)
}

/// Text that is empty as good as says nothing.
fn words(json: &Value) -> Option<String> {
    text(json).filter(|text| !text.trim().is_empty())
}

fn number(json: &Value) -> Option<u32> {
    json.as_u64()?.try_into().ok()
}

fn yes(json: &Value) -> bool {
    json.as_bool() == Some(true)
}

fn when(json: &Value) -> Option<i64> {
    plain::time(json.as_str()?)
}

fn oid(json: &Value) -> Option<Oid> {
    plain::oid(json.as_str()?)
}

/// An account by its login. One that is deleted is GitHub's `ghost`.
fn person(json: &Value) -> Person {
    named(json["login"].as_str().unwrap_or("ghost"))
}

pub fn named(login: &str) -> Person {
    Person {
        id: login.to_owned(),
        name: login.to_owned(),
        team: false,
        you: false,
    }
}

/// Without a sign-in nobody is.
pub fn is_you(viewer: &str, who: &Person) -> bool {
    !who.team && !viewer.is_empty() && who.id == viewer
}

/// Who a review is asked of. A team whose name the sign-in may not read is just a team.
fn requested(json: &Value) -> Person {
    if json["login"].is_string() {
        return person(json);
    }
    Person {
        id: text(&json["combinedSlug"]).unwrap_or_else(|| "team".to_owned()),
        name: text(&json["name"]).unwrap_or_else(|| "a team".to_owned()),
        team: true,
        you: false,
    }
}

fn verdict(state: &Value) -> Option<Verdict> {
    match state.as_str()? {
        "APPROVED" => Some(Verdict::Approved),
        "CHANGES_REQUESTED" => Some(Verdict::ChangesRequested),
        "COMMENTED" => Some(Verdict::Commented),
        // Dismissed ones stand no more, and pending ones not yet.
        _ => None,
    }
}

/// `asked` are the pull requests the user is asked to review, themself or a team of theirs.
/// Without a number or its two ends, it is nothing Cairn could show.
pub fn pull(at: &Repository, json: &Value, viewer: &str, asked: &[u64]) -> Option<Pull> {
    let number_ = json["number"].as_u64()?;
    let author = person(&json["author"]);
    let mine = yes(&json["viewerDidAuthor"]);
    let decision = json["reviewDecision"].as_str();

    // What each has said: a verdict stands until the next one, whatever they comment meanwhile.
    let mut reviewers: Vec<Reviewer> = Vec::new();
    let standing = nodes(&json["latestOpinionatedReviews"]);
    for review in standing.chain(nodes(&json["latestReviews"])) {
        let person = person(&review["author"]);
        let known = reviewers.iter().any(|known| known.person.id == person.id);
        if let Some(verdict) = verdict(&review["state"])
            && !known
            // They answer in their own threads, which GitHub counts as reviews.
            && person.id != author.id
        {
            reviewers.push(Reviewer {
                person,
                verdict: Some(verdict),
                required: false,
            });
        }
    }
    let my_verdict = (reviewers.iter())
        .find(|reviewer| reviewer.person.id == viewer)
        .and_then(|reviewer| reviewer.verdict);

    let mut asks_me = false;
    let mut asks_team = false;
    for request in nodes(&json["reviewRequests"]) {
        let person = requested(&request["requestedReviewer"]);
        asks_me |= !person.team && person.id == viewer;
        asks_team |= person.team;
        // An owner of the code only has to agree where the branch's rules say so.
        let required = yes(&request["asCodeOwner"]) && decision == Some("REVIEW_REQUIRED");
        match (reviewers.iter_mut()).find(|known| known.person.id == person.id) {
            Some(known) => {
                known.verdict = None;
                known.required |= required;
            }
            None => reviewers.push(Reviewer {
                person,
                verdict: None,
                required,
            }),
        }
    }

    let seen = &json["viewerLatestReview"];
    let state = match json["state"].as_str() {
        Some("MERGED") => PullState::Merged,
        Some("CLOSED") => PullState::Closed,
        _ => PullState::Open,
    };
    let created = when(&json["createdAt"]).unwrap_or_default();
    Some(Pull {
        id: PullId {
            repository: at.clone(),
            number: number_,
        },
        title: text(&json["title"]).unwrap_or_default(),
        author,
        state,
        draft: yes(&json["isDraft"]),
        source: Branch {
            name: text(&json["headRefName"])?,
            oid: oid(&json["headRefOid"])?,
            fork: yes(&json["isCrossRepository"])
                .then(|| person(&json["headRepositoryOwner"]).name),
        },
        target: Branch {
            name: text(&json["baseRefName"])?,
            oid: oid(&json["baseRefOid"])?,
            fork: None,
        },
        created,
        updated: when(&json["updatedAt"]).unwrap_or(created),
        size: size(json),
        labels: nodes(&json["labels"]).filter_map(label).collect(),
        checks: counted(&json["statusCheckRollup"]["contexts"]),
        reviewers,
        approvals_missing: match decision {
            Some("APPROVED") => Some(0),
            // How many the rules want isn't in the list. Of a reviewer who wants changes, at least
            // theirs.
            Some("REVIEW_REQUIRED" | "CHANGES_REQUESTED") => Some(1),
            _ => None,
        },
        merging: match json["mergeable"].as_str() {
            Some("MERGEABLE") => Merging::Clean,
            Some("CONFLICTING") => Merging::Conflicts,
            _ => Merging::Unknown,
        },
        unresolved: json["reviewThreads"]["nodes"].as_array().map(|_| {
            let threads = nodes(&json["reviewThreads"]);
            threads.filter(|thread| !yes(&thread["isResolved"])).count() as u32
        }),
        comments: number(&json["totalCommentsCount"]).unwrap_or_default(),
        mine,
        // The search is some seconds behind, so it only has to say whose team it is.
        asked: asks_me || (asks_team && asked.contains(&number_)),
        my_verdict,
        reviewed_at: oid(&seen["commit"]["oid"]).filter(|_| seen["state"] != "PENDING"),
        // One in the queue goes in by itself as well.
        auto_merge: !json["autoMergeRequest"].is_null() || yes(&json["isInMergeQueue"]),
    })
}

fn size(json: &Value) -> Option<Size> {
    Some(Size {
        added: number(&json["additions"])?,
        removed: number(&json["deletions"])?,
        files: number(&json["changedFiles"])?,
    })
}

fn label(json: &Value) -> Option<Label> {
    Some(Label {
        name: text(&json["name"])?,
        color: (json["color"].as_str()).and_then(|hex| u32::from_str_radix(hex, 16).ok()),
    })
}

/// The numbers a list has in place of the checks themselves.
fn counted(contexts: &Value) -> Option<Checks> {
    let states = ["checkRunCountsByState", "statusContextCountsByState"]
        .into_iter()
        .filter_map(|counts| contexts[counts].as_array())
        .flatten();
    sum(states.filter_map(|json| {
        let state = check_state(json["state"].as_str()?);
        Some((state, number(&json["count"])?))
    }))
}

/// `None` if there are none that say anything.
pub fn sum(checks: impl Iterator<Item = (CheckState, u32)>) -> Option<Checks> {
    let mut all = Checks::default();
    for (state, count) in checks {
        match state {
            CheckState::Passed => all.passed = all.passed.saturating_add(count),
            CheckState::Failed => all.failed = all.failed.saturating_add(count),
            CheckState::Waiting | CheckState::Running => {
                all.running = all.running.saturating_add(count);
            }
            CheckState::Skipped => {}
        }
    }
    (all != Checks::default()).then_some(all)
}

/// Any of the states and conclusions of a check run, and the states of the older commit statuses.
fn check_state(state: &str) -> CheckState {
    match state {
        "SUCCESS" => CheckState::Passed,
        "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED" => {
            CheckState::Failed
        }
        "SKIPPED" | "NEUTRAL" | "CANCELLED" => CheckState::Skipped,
        "IN_PROGRESS" => CheckState::Running,
        // Expected, pending, queued, requested, stale, waiting, and whatever comes next.
        _ => CheckState::Waiting,
    }
}

/// The checks, each once: of one that ran again only the last run counts.
pub fn checks(contexts: &[Value]) -> Vec<Check> {
    let mut found: Vec<(String, Check)> = Vec::new();
    for json in contexts {
        let Some((key, check)) = check(json) else {
            continue;
        };
        match found.iter_mut().find(|(known, _)| *known == key) {
            Some((_, known)) if known.started <= check.started => *known = check,
            Some(_) => {}
            None => found.push((key, check)),
        }
    }
    found.into_iter().map(|(_, check)| check).collect()
}

/// A check, and what tells it from the others: the same name in another workflow, or after another
/// event, is another.
fn check(json: &Value) -> Option<(String, Check)> {
    let required = yes(&json["isRequired"]);
    if json["__typename"] == "StatusContext" {
        let name = text(&json["context"])?;
        let check = Check {
            name: name.clone(),
            state: check_state(json["state"].as_str()?),
            summary: words(&json["description"]),
            url: words(&json["targetUrl"]),
            started: when(&json["createdAt"]),
            ended: None,
            required,
        };
        return Some((format!("status {name}"), check));
    }
    let own = text(&json["name"])?;
    let run = &json["checkSuite"]["workflowRun"];
    let name = match run["workflow"]["name"].as_str() {
        Some(workflow) => format!("{workflow} / {own}"),
        None => own,
    };
    let state = match json["status"].as_str() {
        Some("COMPLETED") => json["conclusion"].as_str(),
        status => status,
    };
    let event = run["event"].as_str().unwrap_or_default();
    let key = format!("run {event} {name}");
    let check = Check {
        name,
        state: check_state(state.unwrap_or_default()),
        summary: words(&json["title"]),
        url: words(&json["detailsUrl"]).or_else(|| words(&json["url"])),
        started: when(&json["startedAt"]),
        ended: when(&json["completedAt"]),
        required,
    };
    Some((key, check))
}

pub fn commit(json: &Value) -> Option<PullCommit> {
    let json = &json["commit"];
    Some(PullCommit {
        oid: oid(&json["oid"])?,
        subject: text(&json["messageHeadline"]).unwrap_or_default(),
        author: text(&json["author"]["name"]).unwrap_or_default(),
        when: when(&json["committedDate"]).unwrap_or_default(),
    })
}

/// Which of the two kinds of comment an id is of, since each has mutations of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentKind {
    OnLine,
    OnPull,
}

impl CommentKind {
    const ALL: [(Self, &str); 2] = [(Self::OnLine, "line "), (Self::OnPull, "pull ")];

    fn id(self, node: &str) -> String {
        let mark = Self::ALL.iter().find(|(kind, _)| *kind == self);
        format!("{}{node}", mark.map_or("", |(_, mark)| mark))
    }

    /// The kind, and GitHub's own id.
    pub fn of(id: &str) -> Option<(Self, &str)> {
        Self::ALL
            .iter()
            .find_map(|(kind, mark)| Some((*kind, id.strip_prefix(mark)?)))
    }
}

fn comment(json: &Value, kind: CommentKind) -> Option<Comment> {
    Some(Comment {
        id: kind.id(json["id"].as_str()?),
        author: person(&json["author"]),
        body: text(&json["body"]).unwrap_or_default(),
        when: when(&json["createdAt"]).unwrap_or_default(),
        edited: !json["lastEditedAt"].is_null(),
        mine: yes(&json["viewerDidAuthor"]),
    })
}

pub fn thread(json: &Value) -> Option<Thread> {
    let all: Vec<&Value> = nodes(&json["comments"])
        // The user's own, in a review they began on github.com and haven't sent.
        .filter(|comment| comment["state"] != "PENDING")
        .collect();
    let first = all.first()?;
    let whole_file = json["subjectType"] == "FILE";
    let now = number(&json["line"]);
    let outdated = yes(&json["isOutdated"]) || (now.is_none() && !whole_file);
    let (last, start) = match outdated {
        true => (&json["originalLine"], &json["originalStartLine"]),
        false => (&json["line"], &json["startLine"]),
    };
    let side = match json["diffSide"].as_str() {
        Some("LEFT") => LineSide::Old,
        _ => LineSide::New,
    };
    // A range can begin on the other side, where the first line's number counts something else.
    let one_side = json["startDiffSide"].is_null() || json["startDiffSide"] == json["diffSide"];
    let lines = number(last).filter(|_| !whole_file).map(|last| Lines {
        side,
        first: (number(start))
            .filter(|first| one_side && *first <= last)
            .unwrap_or(last),
        last,
    });
    Some(Thread {
        id: text(&json["id"])?,
        anchor: Anchor {
            path: text(&json["path"])?,
            lines,
        },
        commit: oid(&first["originalCommit"]["oid"]),
        outdated,
        resolved: yes(&json["isResolved"]),
        comments: (all.into_iter())
            .filter_map(|json| comment(json, CommentKind::OnLine))
            .collect(),
    })
}

/// What happened, in GitHub's order. Commits that were pushed one after the other are one event.
pub fn timeline(items: &[Value]) -> Vec<Event> {
    let mut events: Vec<Event> = Vec::new();
    for json in items {
        let Some(event) = event(json) else {
            continue;
        };
        match (events.last_mut(), &event.what) {
            (Some(last), Happened::Pushed { head, .. }) if last.who == event.who => {
                if let Happened::Pushed { commits, head: tip } = &mut last.what {
                    *commits += 1;
                    *tip = head.clone();
                    last.when = event.when;
                    continue;
                }
            }
            // A merge closes it too, which goes without saying.
            (Some(last), Happened::Closed) if matches!(last.what, Happened::Merged { .. }) => {
                continue;
            }
            _ => {}
        }
        events.push(event);
    }
    events
}

fn event(json: &Value) -> Option<Event> {
    let mut who = person(match json["author"].is_null() {
        true => &json["actor"],
        false => &json["author"],
    });
    let mut at = when(&json["createdAt"]);
    let what = match json["__typename"].as_str()? {
        "IssueComment" => Happened::Commented(comment(json, CommentKind::OnPull)?),
        "PullRequestReview" => {
            let body = text(&json["body"]).unwrap_or_default();
            let verdict = match json["state"].as_str()? {
                "PENDING" => return None,
                // GitHub doesn't say what it was before.
                "DISMISSED" => Verdict::Commented,
                _ => verdict(&json["state"])?,
            };
            // It makes a review of every answer in a thread.
            let answers = nodes(&json["comments"]).any(|comment| !comment["replyTo"].is_null());
            if verdict == Verdict::Commented && body.trim().is_empty() && answers {
                return None;
            }
            at = when(&json["submittedAt"]).or(at);
            Happened::Reviewed {
                verdict,
                body,
                commit: oid(&json["reviewed"]["oid"]),
            }
        }
        "PullRequestCommit" => {
            let commit = &json["commit"];
            at = when(&commit["committedDate"]);
            let author = &commit["author"];
            who = match (author["user"]["login"].as_str(), author["name"].as_str()) {
                (Some(login), _) => named(login),
                // What git was told to write, which can be anybody's login.
                (None, Some(name)) => Person {
                    name: name.to_owned(),
                    ..Person::default()
                },
                (None, None) => person(author),
            };
            Happened::Pushed {
                commits: 1,
                head: oid(&commit["oid"])?,
            }
        }
        "HeadRefForcePushedEvent" => Happened::ForcePushed {
            from: oid(&json["beforeCommit"]["oid"]),
            to: oid(&json["afterCommit"]["oid"])?,
        },
        "ReviewRequestedEvent" => Happened::AskedForReview(requested(&json["requestedReviewer"])),
        "RenamedTitleEvent" => Happened::Renamed {
            from: text(&json["previousTitle"])?,
            to: text(&json["currentTitle"])?,
        },
        "ReadyForReviewEvent" => Happened::ReadyForReview,
        "ConvertToDraftEvent" => Happened::MadeDraft,
        "MergedEvent" => Happened::Merged {
            commit: oid(&json["mergeCommit"]["oid"]),
        },
        "ClosedEvent" => Happened::Closed,
        "ReopenedEvent" => Happened::Reopened,
        _ => return None,
    };
    Some(Event {
        when: at?,
        who,
        what,
    })
}

pub fn method(json: &Value) -> Option<MergeMethod> {
    match json.as_str()? {
        "MERGE" => Some(MergeMethod::Merge),
        "SQUASH" => Some(MergeMethod::Squash),
        "REBASE" => Some(MergeMethod::Rebase),
        _ => None,
    }
}
