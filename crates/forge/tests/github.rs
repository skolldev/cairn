//! The GitHub adapter through [`Web`], against a server on this machine that answers in the shapes of
//! GitHub's own documentation: its GraphQL schema, and the examples of its REST description.

#[path = "common/github.rs"]
mod server;

use std::sync::{Arc, Mutex};

use cairn_core::Oid;
use cairn_forge::{
    Anchor, Change, CheckState, Checks, Connect, Draft, Forge, Happened, LineSide, Lines,
    MergeMethod, Merging, NewPull, Person, Problem, Pull, PullState, Repository, SignInWith, Site,
    Turn, Verdict, Wait, Web, Why,
};
use serde_json::{Value, json};
use server::{Answer, Request, Server};

const HEAD: &str = "6dcb09b5b57875f334f61aebed695e2e4193db5e";
const BASE: &str = "c5b97d5ae6c19d5c5df71a34c7fbeeda2479ccbc";
const OLD: &str = "9c48853fa3dc5c1c3d6f1f1cd1f2743e72652840";
const SECRET: &str = "gho_not-a-real-token-only-for-tests";

fn connect(server: &Server, signed_in: bool) -> Arc<dyn Forge> {
    let repository = Repository {
        site: Site::GitHub,
        origin: server.origin.clone(),
        owner: "octo".to_owned(),
        name: "hello world".to_owned(),
    };
    let with = signed_in.then(|| SignInWith {
        username: "octocat".to_owned(),
        secret: SECRET.to_owned(),
    });
    Web.connect(&repository, with)
}

/// A server that answers `answer` to everything, and the forge there.
fn answering(
    answer: impl Fn(&Request) -> Answer + Send + Sync + 'static,
) -> (Server, Arc<dyn Forge>) {
    let server = Server::start(answer);
    let forge = connect(&server, true);
    (server, forge)
}

fn ok(json: Value) -> Answer {
    Answer::new(200, json)
}

fn person(login: &str) -> Person {
    Person {
        id: login.to_owned(),
        name: login.to_owned(),
        team: false,
        you: false,
    }
}

fn oid(hex: &str) -> Oid {
    Oid::from_hex(hex)
}

fn merge(json: &mut Value, more: Value) {
    if let (Value::Object(json), Value::Object(more)) = (json, more) {
        json.extend(more);
    }
}

/// A pull request of hubot's that nobody has looked at, with `more` in place of what is here.
fn pull(number: u64, more: Value) -> Value {
    let mut pull = json!({
        "id": "PR_kwDOABCD", "number": number, "title": "Amazing new feature", "state": "OPEN",
        "isDraft": false, "createdAt": "2026-01-26T19:01:12Z", "updatedAt": "2026-01-27T19:01:12Z",
        "author": { "login": "hubot" },
        "headRefName": "new-topic", "headRefOid": HEAD, "isCrossRepository": false,
        "headRepositoryOwner": { "login": "octo" },
        "baseRefName": "main", "baseRefOid": BASE,
        "additions": 104, "deletions": 4, "changedFiles": 5, "totalCommentsCount": 10,
        "labels": { "nodes": [{ "name": "bug", "color": "f29513" }] },
        "mergeable": "MERGEABLE", "reviewDecision": null,
        "isInMergeQueue": false, "autoMergeRequest": null,
        "reviewRequests": { "nodes": [] },
        "latestOpinionatedReviews": { "nodes": [] },
        "latestReviews": { "nodes": [] },
        "viewerDidAuthor": false, "viewerLatestReview": null,
        "reviewThreads": { "nodes": [] },
        "statusCheckRollup": null,
    });
    merge(&mut pull, more);
    pull
}

fn list(pulls: Vec<Value>, next: Option<&str>, asked: &[u64]) -> Value {
    let asked: Vec<Value> = asked.iter().map(|n| json!({ "number": n })).collect();
    json!({ "data": {
        "viewer": { "login": "octocat" },
        "repository": { "pullRequests": {
            "pageInfo": { "more": next.is_some(), "at": next },
            "nodes": pulls,
        }},
        "asked": { "nodes": asked },
    }})
}

#[test]
fn a_list_says_whose_turn_each_is_in_one_request() {
    let reviewed = |state: &str, commit: &str| {
        json!({
            "latestReviews": { "nodes": [{ "state": state, "author": { "login": "octocat" } }] },
            "viewerLatestReview": { "state": state, "commit": { "oid": commit } },
        })
    };
    let team = json!({ "asCodeOwner": true, "requestedReviewer": {
        "__typename": "Team", "combinedSlug": "octo/core", "name": "Core" } });
    let mut opinion = reviewed("COMMENTED", HEAD);
    // Wanted changes, and only commented since: the first still stands.
    merge(
        &mut opinion,
        json!({ "latestOpinionatedReviews": { "nodes": [
            { "state": "CHANGES_REQUESTED", "author": { "login": "octocat" } }] } }),
    );
    let pulls = vec![
        pull(
            1,
            json!({ "reviewRequests": { "nodes": [
                { "asCodeOwner": false, "requestedReviewer": { "__typename": "User", "login": "octocat" } }] } }),
        ),
        pull(
            2,
            json!({ "reviewRequests": { "nodes": [team.clone()] }, "reviewDecision": "REVIEW_REQUIRED" }),
        ),
        // The search still has it, but nobody is asked any more.
        pull(3, reviewed("COMMENTED", OLD)),
        pull(4, opinion),
        pull(
            5,
            json!({
                "author": { "login": "octocat" }, "viewerDidAuthor": true, "reviewDecision": "APPROVED",
                "latestOpinionatedReviews": { "nodes": [
                    { "state": "APPROVED", "author": { "login": "hubot" } }] },
                "statusCheckRollup": { "contexts": {
                    "checkRunCountsByState": [
                        { "state": "SUCCESS", "count": 3 }, { "state": "SKIPPED", "count": 2 }],
                    "statusContextCountsByState": [{ "state": "SUCCESS", "count": 1 }] } },
            }),
        ),
        // Somebody else's team, by a sign-in that may not read its name.
        pull(
            6,
            json!({ "reviewRequests": { "nodes": [{ "asCodeOwner": false, "requestedReviewer": null }] },
                "author": null, "isCrossRepository": true, "headRepositoryOwner": null,
                "mergeable": "CONFLICTING" }),
        ),
    ];
    let (server, forge) = answering(move |_| ok(list(pulls.clone(), None, &[1, 2, 3])));
    let pulls = forge.pulls().expect("the list");

    // Seen red: a comment read before the verdict it follows, and the search believed alone.
    let turns: Vec<Turn> = pulls.iter().map(|pull| pull.turn()).collect();
    assert_eq!(
        turns,
        [
            Turn::Yours(Why::Review),
            Turn::Yours(Why::Review),
            Turn::Yours(Why::LookAgain),
            Turn::Theirs(Wait::Author),
            Turn::Yours(Why::Merge),
            Turn::Theirs(Wait::NotAsked),
        ]
    );
    assert_eq!(pulls[3].my_verdict, Some(Verdict::ChangesRequested));

    let first = &pulls[0];
    assert_eq!(first.title, "Amazing new feature");
    assert_eq!((first.created, first.updated), (1769454072, 1769540472));
    assert_eq!(first.source.oid, oid(HEAD));
    assert_eq!(first.labels[0].color, Some(0xf29513));
    assert_eq!(first.merging, Merging::Clean);
    assert_eq!((first.checks, first.approvals_missing), (None, None));

    assert!(first.reviewers[0].person.you && !first.author.you && pulls[4].author.you);
    let core = &pulls[1].reviewers[0];
    assert_eq!(
        (core.person.name.as_str(), core.person.team),
        ("Core", true)
    );
    assert!(core.required);
    let ran = Checks {
        passed: 4,
        failed: 0,
        running: 0,
    };
    assert_eq!(pulls[4].checks, Some(ran));
    assert_eq!(pulls[5].author.name, "ghost");
    assert_eq!(pulls[5].source.fork.as_deref(), Some("ghost"));
    assert_eq!(pulls[5].merging, Merging::Conflicts);

    let [asked] = &server.seen()[..] else {
        panic!("one request, not {}", server.seen().len());
    };
    assert!(asked.is("POST", "/api/graphql"));
    assert_eq!(asked.sign_in, Some(format!("Bearer {SECRET}")));
    assert_eq!(
        asked.json["variables"]["asked"],
        "repo:octo/hello world is:pr is:open review-requested:@me"
    );
}

#[test]
fn a_long_list_is_read_page_by_page_and_an_odd_pull_request_is_left_out() {
    let (server, forge) = answering(|request| {
        ok(match request.json["variables"]["at"].as_str() {
            None => {
                let odd = pull(8, json!({ "headRefOid": null, "title": null }));
                list(
                    vec![pull(9, json!({})), Value::Null, odd],
                    Some("Y3Vyc29y"),
                    &[],
                )
            }
            // The first moved over to the next page meanwhile.
            Some(at) => {
                assert_eq!(at, "Y3Vyc29y");
                list(
                    vec![pull(9, json!({})), pull(7, json!({ "labels": null }))],
                    None,
                    &[],
                )
            }
        })
    });
    let parts = Mutex::new(Vec::new());
    let part = |some: Vec<Pull>| parts.lock().unwrap().extend(some);
    let pulls = forge.pulls_in_parts(&part).expect("the list");
    let numbers: Vec<u64> = pulls.iter().map(|pull| pull.id.number).collect();
    // Seen red: without the check for one that is listed already.
    assert_eq!(numbers, [9, 7]);
    assert_eq!(parts.into_inner().unwrap(), pulls[..1]);
    assert_eq!(server.seen().len(), 2);
}

/// GitHub refuses a query whole for the name of a team, if the sign-in has no `read:org`.
#[test]
fn without_the_scope_for_teams_the_list_comes_without_their_names() {
    let (server, forge) = answering(|request| {
        ok(if request.query().contains("... on Team") {
            json!({ "errors": [{
                "type": "INSUFFICIENT_SCOPES",
                "message": "Your token has not been granted the required scopes to execute this query. \
                            The 'name' field requires one of the following scopes: ['read:org']",
            }]})
        } else {
            let team =
                json!({ "asCodeOwner": false, "requestedReviewer": { "__typename": "Team" } });
            list(
                vec![pull(1, json!({ "reviewRequests": { "nodes": [team] } }))],
                None,
                &[1],
            )
        })
    });
    for _ in 0..2 {
        let pulls = forge.pulls().expect("the list");
        assert!(pulls[0].asked && pulls[0].reviewers[0].person.team);
    }
    // Once refused, it isn't tried again.
    assert_eq!(server.seen().len(), 3);
}

/// What GitHub left out of an answer it gave up on is missing without a word, so that a part of a
/// list must not pass for all of it.
#[test]
fn a_list_that_is_too_much_at_once_is_read_in_smaller_parts() {
    let (server, forge) = answering(|request| {
        let mut json = list(vec![pull(1, json!({}))], None, &[]);
        if request.json["variables"]["count"] != 10 {
            json["errors"] = json!([{ "message": "Resource limits for this query exceeded." }]);
        }
        ok(json)
    });
    // Seen red: the error is only looked for by its type.
    assert_eq!(forge.pulls().expect("the list").len(), 1);
    assert_eq!(server.seen().len(), 2);
}

fn connection(nodes: Vec<Value>) -> Value {
    json!({ "pageInfo": { "more": false, "at": null }, "nodes": nodes })
}

fn comment(id: &str, author: &str) -> Value {
    json!({
        "id": id, "state": "SUBMITTED", "body": "Great stuff!", "createdAt": "2026-01-27T10:00:00Z",
        "lastEditedAt": null, "viewerDidAuthor": author == "octocat",
        "author": { "login": author }, "originalCommit": { "oid": OLD },
    })
}

fn thread(id: &str, more: Value) -> Value {
    let mut thread = json!({
        "id": id, "isResolved": false, "isOutdated": false, "path": "src/a.rs",
        "subjectType": "LINE", "diffSide": "RIGHT", "startDiffSide": null,
        "line": 12, "startLine": null, "originalLine": 10, "originalStartLine": null,
        "viewerCanResolve": true, "viewerCanUnresolve": false,
        "comments": { "nodes": [comment("PRRC_1", "hubot")] },
    });
    merge(&mut thread, more);
    thread
}

fn details(pull_request: Value, repository: Value) -> Value {
    let mut all = json!({
        "body": "Please pull these **awesome** changes in!", "viewerCanUpdate": false,
        "mergeStateStatus": "CLEAN", "isMergeQueueEnabled": false, "mergeQueue": null,
        "headRepository": { "viewerPermission": "WRITE", "defaultBranchRef": { "name": "main" } },
        "baseRef": { "refUpdateRule": null },
        "commits": connection(vec![]), "reviewThreads": connection(vec![]),
        "timelineItems": connection(vec![]),
    });
    merge(&mut all, pull_request);
    let mut around = json!({
        "viewerPermission": "WRITE", "isArchived": false, "mergeCommitAllowed": true,
        "squashMergeAllowed": true, "rebaseMergeAllowed": true, "viewerDefaultMergeMethod": "SQUASH",
        "pullRequest": pull(7, all),
    });
    merge(&mut around, repository);
    json!({ "data": {
        "viewer": { "login": "octocat" }, "repository": around, "asked": { "nodes": [] } }})
}

/// Everybody these details name, each with whether they are the user, once.
fn people(details: &cairn_forge::Details) -> Vec<(&str, bool)> {
    let pull = &details.pull;
    let comments = details.threads.iter().flat_map(|thread| &thread.comments);
    let mut all: Vec<_> = (pull.reviewers.iter().map(|one| &one.person))
        .chain([&pull.author])
        .chain(comments.map(|comment| &comment.author))
        .chain(details.timeline.iter().flat_map(|event| {
            let about = match &event.what {
                Happened::Commented(comment) => Some(&comment.author),
                Happened::AskedForReview(person) => Some(person),
                _ => None,
            };
            [&event.who].into_iter().chain(about)
        }))
        .map(|person| (person.name.as_str(), person.you))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

#[test]
fn the_details_hold_the_checks_the_threads_and_what_happened() {
    let run = |name: &str, status: &str, conclusion: Value, started: &str| {
        json!({
            "__typename": "CheckRun", "name": name, "status": status, "conclusion": conclusion,
            "title": "Build", "startedAt": started, "completedAt": null, "isRequired": true,
            "detailsUrl": "https://example.com/builds/1", "url": "https://github.com/x",
            "checkSuite": { "workflowRun": { "event": "push", "workflow": { "name": "CI" } } },
        })
    };
    let checks = connection(vec![
        run(
            "test",
            "COMPLETED",
            json!("FAILURE"),
            "2026-01-27T09:00:00Z",
        ),
        run(
            "test",
            "COMPLETED",
            json!("SUCCESS"),
            "2026-01-27T09:30:00Z",
        ),
        run("lint", "IN_PROGRESS", Value::Null, "2026-01-27T09:00:00Z"),
        json!({ "__typename": "StatusContext", "context": "deploy", "state": "ERROR",
            "description": "It broke", "targetUrl": null, "createdAt": "2026-01-27T09:00:00Z",
            "isRequired": false }),
    ]);
    let mut unsent = comment("PRRC_9", "octocat");
    unsent["state"] = json!("PENDING");
    let threads = connection(vec![
        thread(
            "PRRT_now",
            json!({ "startLine": 9, "startDiffSide": "RIGHT" }),
        ),
        thread(
            "PRRT_old",
            json!({ "isOutdated": true, "line": null, "originalStartLine": 8, "startDiffSide": "LEFT",
                "diffSide": "LEFT", "isResolved": true }),
        ),
        thread(
            "PRRT_file",
            json!({ "subjectType": "FILE", "line": null, "originalLine": null }),
        ),
        thread("PRRT_unsent", json!({ "comments": { "nodes": [unsent] } })),
    ]);
    let commit = |oid: &str, at: &str| {
        json!({ "__typename": "PullRequestCommit", "commit": {
            "oid": oid, "messageHeadline": "Fix all the bugs", "committedDate": at,
            "author": { "name": "Monalisa Octocat", "user": { "login": "hubot" } } } })
    };
    let review = |state: &str, body: &str, reply: Value| {
        json!({
            "__typename": "PullRequestReview", "state": state, "body": body,
            "submittedAt": "2026-01-27T11:00:00Z", "createdAt": "2026-01-27T10:00:00Z",
            "author": { "login": "octocat" }, "reviewed": { "oid": OLD },
            "comments": { "nodes": [{ "replyTo": reply }] },
        })
    };
    let happened = |kind: &str| {
        json!({ "__typename": kind, "createdAt": "2026-01-27T12:00:00Z", "actor": { "login": "hubot" },
            "mergeCommit": { "oid": BASE } })
    };
    let mut said = comment("IC_1", "octocat");
    merge(
        &mut said,
        json!({ "__typename": "IssueComment", "lastEditedAt": "2026-01-27T13:00:00Z" }),
    );
    let commits = vec![
        commit(OLD, "2026-01-26T19:00:00Z"),
        commit(HEAD, "2026-01-27T08:00:00Z"),
    ];
    let mut timeline = commits.clone();
    timeline.extend([
        said,
        review(
            "CHANGES_REQUESTED",
            "This is close to perfect!",
            Value::Null,
        ),
        // An answer in a thread, and the review it was begun in: neither is news.
        review("COMMENTED", "", json!({ "id": "PRRC_1" })),
        review("PENDING", "Not sent", Value::Null),
        happened("MergedEvent"),
        happened("ClosedEvent"),
        happened("LabeledEvent"),
    ]);
    let answer = details(
        json!({
            "statusCheckRollup": { "contexts": checks }, "reviewThreads": threads,
            "commits": connection(commits), "timelineItems": connection(timeline),
        }),
        json!({}),
    );
    let (server, forge) = answering(move |_| ok(answer.clone()));
    let details = forge.details(7).expect("the details");

    let checks: Vec<(&str, CheckState)> = (details.checks.iter())
        .map(|check| (check.name.as_str(), check.state))
        .collect();
    assert_eq!(
        checks,
        [
            ("CI / test", CheckState::Passed),
            ("CI / lint", CheckState::Running),
            ("deploy", CheckState::Failed),
        ]
    );
    assert_eq!(details.checks[2].summary.as_deref(), Some("It broke"));
    // Seen red: an earlier run of a check kept beside the last.
    let counted = Checks {
        passed: 1,
        failed: 1,
        running: 1,
    };
    assert_eq!(details.pull.checks, Some(counted));

    let lines = |side, first, last| Some(Lines { side, first, last });
    let threads: Vec<_> = (details.threads.iter())
        .map(|thread| {
            (
                thread.anchor.lines.clone(),
                thread.outdated,
                thread.resolved,
            )
        })
        .collect();
    assert_eq!(
        threads,
        [
            (lines(LineSide::New, 9, 12), false, false),
            (lines(LineSide::Old, 8, 10), true, true),
            (None, false, false),
        ]
    );
    assert_eq!(details.threads[0].commit, Some(oid(OLD)));
    assert_eq!(details.pull.unresolved, Some(2));

    let [pushed, commented, reviewed, merged] = &details.timeline[..] else {
        panic!("{:?}", details.timeline);
    };
    let tip = Happened::Pushed {
        commits: 2,
        head: oid(HEAD),
    };
    assert_eq!((&pushed.what, pushed.who.name.as_str()), (&tip, "hubot"));
    assert!(
        matches!(&commented.what, Happened::Commented(comment) if comment.edited && comment.mine)
    );
    assert_eq!(
        reviewed.what,
        Happened::Reviewed {
            verdict: Verdict::ChangesRequested,
            body: "This is close to perfect!".to_owned(),
            commit: Some(oid(OLD)),
        }
    );
    assert_eq!(
        merged.what,
        Happened::Merged {
            commit: Some(oid(BASE))
        }
    );

    // Seen red: whoever did something left as they were read.
    assert_eq!(people(&details), [("hubot", false), ("octocat", true)]);

    assert_eq!(details.commits[1].author, "Monalisa Octocat");
    let may = &details.permissions;
    assert_eq!(
        may.merge,
        [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase]
    );
    assert!(may.verdicts.contains(&Verdict::Approved) && may.resolve && may.delete_branch);
    assert!(!may.edit);
    assert_eq!(server.seen().len(), 1);
}

#[test]
fn the_rules_of_the_repository_limit_what_the_user_may_do() {
    let own = json!({
        "viewerDidAuthor": true, "viewerCanUpdate": true, "mergeStateStatus": "BLOCKED",
        "author": { "login": "octocat" }, "headRefName": "main",
        "baseRef": { "refUpdateRule": {
            "requiresLinearHistory": true, "requiredApprovingReviewCount": 3 } },
    });
    let (_server, forge) = answering(move |_| ok(details(own.clone(), json!({}))));
    let mine = forge.details(7).expect("the details");
    // Nobody approves their own.
    assert_eq!(mine.permissions.verdicts, [Verdict::Commented]);
    assert_eq!(
        mine.permissions.merge,
        [MergeMethod::Squash, MergeMethod::Rebase]
    );
    assert!(mine.permissions.edit && !mine.permissions.delete_branch);
    assert!(
        mine.blocked.is_some(),
        "nothing else says why it is blocked"
    );

    let theirs = json!({
        "mergeStateStatus": "BLOCKED", "reviewDecision": "REVIEW_REQUIRED",
        "baseRef": { "refUpdateRule": { "requiredApprovingReviewCount": 3 } },
        "latestOpinionatedReviews": { "nodes": [
            { "state": "APPROVED", "author": { "login": "mona" } }] },
    });
    let reader = json!({ "viewerPermission": "READ" });
    let (_server, forge) = answering(move |_| ok(details(theirs.clone(), reader.clone())));
    let read = forge.details(7).expect("the details");
    assert_eq!(read.pull.approvals_missing, Some(2));
    assert_eq!(read.permissions.merge, []);
    // The review's stone says so already.
    assert_eq!(read.blocked, None);
}

#[test]
fn what_doesnt_fit_the_first_answer_is_read_after_it() {
    let (server, forge) = answering(|request| {
        let event = |login: &str| {
            json!({ "__typename": "ReopenedEvent", "createdAt": "2026-01-27T12:00:00Z",
                "actor": { "login": login } })
        };
        let page = |nodes: Vec<Value>, at: Option<&str>| json!({ "pageInfo": { "more": at.is_some(), "at": at }, "nodes": nodes });
        let thread = |id: &str| thread(id, json!({}));
        let commit = |oid: &str| json!({ "commit": { "oid": oid, "messageHeadline": "Fix" } });
        let status = |name: &str| json!({ "__typename": "StatusContext", "context": name, "state": "SUCCESS" });
        ok(match request.json["variables"]["at"].as_str() {
            None => details(
                json!({
                    "reviewThreads": page(vec![thread("PRRT_1")], Some("threads")),
                    "timelineItems": page(vec![event("late")], Some("events")),
                    "commits": page(vec![commit(OLD)], Some("commits")),
                    "statusCheckRollup": { "contexts": page(vec![status("a")], Some("checks")) },
                }),
                json!({}),
            ),
            Some("threads") => json!({ "data": { "repository": { "pullRequest": {
                "reviewThreads": page(vec![thread("PRRT_2")], None) } } } }),
            Some("events") => json!({ "data": { "repository": { "pullRequest": {
                "timelineItems": page(vec![event("early")], None) } } } }),
            Some("commits") => json!({ "data": { "repository": { "pullRequest": {
                "commits": page(vec![commit(HEAD)], None) } } } }),
            Some("checks") => json!({ "data": { "repository": { "pullRequest": {
                "statusCheckRollup": { "contexts": page(vec![status("b")], None) } } } } }),
            Some(other) => panic!("no page {other}"),
        })
    });
    let details = forge.details(7).expect("the details");
    let threads: Vec<&str> = details
        .threads
        .iter()
        .map(|thread| thread.id.as_str())
        .collect();
    // Seen red: the pages of the timeline not turned round.
    assert_eq!(threads, ["PRRT_1", "PRRT_2"]);
    // The timeline is read from its end.
    let who: Vec<&str> = (details.timeline.iter())
        .map(|event| event.who.name.as_str())
        .collect();
    assert_eq!(who, ["early", "late"]);
    assert_eq!(details.commits.len(), 2);
    assert_eq!(details.pull.checks.map(|checks| checks.passed), Some(2));
    assert_eq!(server.seen().len(), 5);
}

fn draft(path: &str, lines: Option<(LineSide, u32, u32)>, body: &str) -> Draft {
    Draft {
        anchor: Anchor {
            path: path.to_owned(),
            lines: lines.map(|(side, first, last)| Lines { side, first, last }),
        },
        body: body.to_owned(),
    }
}

#[test]
fn a_review_goes_out_in_one_request_with_its_comments() {
    let (server, forge) = answering(|_| ok(json!({ "id": 80, "state": "COMMENTED" })));
    let review = |drafts| Change::Review {
        verdict: Verdict::Commented,
        body: String::new(),
        drafts,
        head: oid(HEAD),
    };
    let drafts = vec![
        draft(
            "file.md",
            Some((LineSide::New, 26, 28)),
            "```suggestion\nx\n```",
        ),
        draft("gone.md", Some((LineSide::Old, 6, 6)), "Why?"),
    ];
    forge.change(7, &review(drafts)).expect("the review");
    let [sent] = &server.seen()[..] else {
        panic!("one request, not {}", server.seen().len());
    };
    assert!(sent.is("POST", "/api/v3/repos/octo/hello%20world/pulls/7/reviews"));
    assert_eq!(
        sent.json,
        json!({
            "commit_id": HEAD, "event": "COMMENT",
            "comments": [
                { "path": "file.md", "body": "```suggestion\nx\n```", "line": 28, "side": "RIGHT",
                  "start_line": 26, "start_side": "RIGHT" },
                { "path": "gone.md", "body": "Why?", "line": 6, "side": "LEFT" },
            ],
        })
    );
    // One without a word is nothing to send.
    let refused = forge.change(7, &review(Vec::new()));
    assert!(matches!(refused, Err(Problem::Refused(_))), "{refused:?}");
    assert_eq!(server.seen().len(), 1);
}

fn handle(more: Value) -> Value {
    let mut pull = json!({
        "id": "PR_kwDOABCD", "headRefName": "fix/a b", "isMergeQueueEnabled": false,
        "headRepository": { "name": "hello-fork", "owner": { "login": "hubot" } },
    });
    merge(&mut pull, more);
    json!({ "data": { "repository": { "pullRequest": pull } } })
}

/// GitHub takes a comment on a whole file only into a review that is begun already. If one is
/// refused, nothing of the review may be left.
#[test]
fn a_review_with_a_comment_on_a_file_is_sent_whole_or_not_at_all() {
    for refuses in [false, true] {
        let (server, forge) = answering(move |request| {
            let query = request.query();
            ok(if query.starts_with("query") {
                handle(json!({}))
            } else if query.contains("addPullRequestReview(") {
                json!({ "data": { "addPullRequestReview": { "pullRequestReview": { "id": "PRR_1" } } } })
            } else if refuses && query.contains("addPullRequestReviewThread(") {
                json!({ "data": { "addPullRequestReviewThread": null }, "errors": [{
                    "type": "UNPROCESSABLE", "path": ["addPullRequestReviewThread"],
                    "message": "Path is invalid" }] })
            } else {
                json!({ "data": {} })
            })
        });
        let result = forge.change(
            7,
            &Change::Review {
                verdict: Verdict::ChangesRequested,
                body: "No".to_owned(),
                drafts: vec![
                    draft("a.rs", None, "Is this file needed?"),
                    draft("b.rs", Some((LineSide::New, 2, 3)), "Hm"),
                ],
                head: oid(HEAD),
            },
        );
        let seen = server.seen();
        let begun = &seen[1].json["variables"]["input"];
        assert_eq!(begun["commitOID"], HEAD);
        assert_eq!(begun["threads"][0]["startLine"], 2);
        assert!(begun["event"].is_null(), "it would be sent at once");
        assert_eq!(seen[2].json["variables"]["input"]["subjectType"], "FILE");
        let last = seen.last().expect("a request");
        let input = &last.json["variables"]["input"];
        assert_eq!(input["pullRequestReviewId"], "PRR_1");
        if refuses {
            assert_eq!(result, Err(Problem::Refused("Path is invalid".to_owned())));
            // Seen red: nothing done after a refusal.
            assert!(last.query().contains("deletePullRequestReview("));
        } else {
            assert_eq!(result, Ok(()));
            assert!(last.query().contains("submitPullRequestReview("));
            assert_eq!(input["event"], "REQUEST_CHANGES");
        }
    }
}

#[test]
fn answers_and_edits_go_to_what_they_are_about() {
    let (server, forge) = answering(|request| {
        ok(if request.query().starts_with("query") {
            let mut mine = comment("IC_1", "octocat");
            merge(&mut mine, json!({ "__typename": "IssueComment" }));
            let timeline = connection(vec![mine]);
            let threads = connection(vec![thread("PRRT_1", json!({}))]);
            details(
                json!({ "timelineItems": timeline, "reviewThreads": threads }),
                json!({}),
            )
        } else {
            json!({ "data": {} })
        })
    });
    let read = forge.details(7).expect("the details");
    let thread = read.threads[0].id.clone();
    let on_line = read.threads[0].comments[0].id.clone();
    let Happened::Commented(on_pull) = &read.timeline[0].what else {
        panic!("a comment");
    };
    let body = "Yes".to_owned();
    for (change, mutation, input) in [
        (
            Change::Reply {
                thread: thread.clone(),
                body: body.clone(),
            },
            "addPullRequestReviewThreadReply(",
            json!({ "pullRequestReviewThreadId": "PRRT_1", "body": "Yes" }),
        ),
        (
            Change::Resolve {
                thread: thread.clone(),
                resolved: true,
            },
            " resolveReviewThread(",
            json!({ "threadId": "PRRT_1" }),
        ),
        (
            Change::Resolve {
                thread,
                resolved: false,
            },
            " unresolveReviewThread(",
            json!({ "threadId": "PRRT_1" }),
        ),
        (
            Change::EditComment {
                comment: on_line.clone(),
                body: body.clone(),
            },
            "updatePullRequestReviewComment(",
            json!({ "pullRequestReviewCommentId": "PRRC_1", "body": "Yes" }),
        ),
        (
            Change::DeleteComment { comment: on_line },
            "deletePullRequestReviewComment(",
            json!({ "id": "PRRC_1" }),
        ),
        (
            Change::EditComment {
                comment: on_pull.id.clone(),
                body,
            },
            "updateIssueComment(",
            json!({ "id": "IC_1", "body": "Yes" }),
        ),
        (
            Change::DeleteComment {
                comment: on_pull.id.clone(),
            },
            "deleteIssueComment(",
            json!({ "id": "IC_1" }),
        ),
        (
            Change::SetDraft(true),
            "convertPullRequestToDraft(",
            json!({ "pullRequestId": "PR_kwDOABCD" }),
        ),
        (
            Change::SetDraft(false),
            "markPullRequestReadyForReview(",
            json!({ "pullRequestId": "PR_kwDOABCD" }),
        ),
    ] {
        forge.change(7, &change).expect("the change");
        let sent = server.seen().pop().expect("a request");
        assert!(sent.query().contains(mutation), "{}", sent.query());
        assert_eq!(sent.json["variables"]["input"], input);
    }
}

#[test]
fn a_merge_is_of_the_head_the_user_saw_and_may_take_the_branch_with_it() {
    let merge = Change::Merge {
        method: MergeMethod::Squash,
        message: Some("Add a feature (#7)\n\nIt is amazing.\n".to_owned()),
        delete_branch: true,
        head: oid(HEAD),
    };
    let (server, forge) = answering(|request| match request.method.as_str() {
        "POST" => ok(handle(json!({}))),
        "PUT" => ok(
            json!({ "sha": BASE, "merged": true, "message": "Pull Request successfully merged" }),
        ),
        _ => Answer::new(204, Value::Null),
    });
    forge.change(7, &merge).expect("the merge");
    let seen = server.seen();
    assert!(seen[1].is("PUT", "/api/v3/repos/octo/hello%20world/pulls/7/merge"));
    assert_eq!(
        seen[1].json,
        json!({ "sha": HEAD, "merge_method": "squash", "commit_title": "Add a feature (#7)",
            "commit_message": "It is amazing." })
    );
    // Seen red: deleted from the repository it was merged into.
    // The branch is in hubot's fork.
    assert!(seen[2].is(
        "DELETE",
        "/api/v3/repos/hubot/hello-fork/git/refs/heads/fix/a%20b"
    ));

    let (server, forge) = answering(|request| match request.method.as_str() {
        "POST" => ok(handle(json!({}))),
        _ => Answer::new(
            409,
            json!({ "message": "Head branch was modified. Review and try the merge again." }),
        ),
    });
    let moved = forge.change(7, &merge);
    assert!(
        matches!(moved, Err(Problem::Conflict(Some(_)))),
        "{moved:?}"
    );
    assert_eq!(server.seen().len(), 2, "the branch stays");

    // With a queue, it goes there, and its branch is still needed.
    let (server, forge) = answering(|_| ok(handle(json!({ "isMergeQueueEnabled": true }))));
    forge.change(7, &merge).expect("in the queue");
    let queued = &server.seen()[1];
    assert!(queued.query().contains("enqueuePullRequest("));
    assert_eq!(queued.json["variables"]["input"]["expectedHeadOid"], HEAD);
    assert_eq!(server.seen().len(), 2);
}

#[test]
fn a_new_pull_request_asks_people_and_teams_for_their_review() {
    let new = NewPull {
        title: "Amazing new feature".to_owned(),
        body: "Please pull".to_owned(),
        source: "new-topic".to_owned(),
        target: "main".to_owned(),
        draft: true,
        reviewers: vec![
            person("hubot"),
            Person {
                id: "octo/core".to_owned(),
                name: "Core".to_owned(),
                team: true,
                you: false,
            },
        ],
    };
    let (server, forge) = answering(|request| match request.path.ends_with("/pulls") {
        true => Answer::new(201, json!({ "number": 1347, "state": "open" })),
        // That it is open counts, even if nobody can be asked.
        false => Answer::new(
            422,
            json!({ "message": "Reviews may only be requested from collaborators." }),
        ),
    });
    assert_eq!(forge.open(&new), Ok(1347));
    let seen = server.seen();
    assert_eq!(
        seen[0].json,
        json!({ "title": "Amazing new feature", "body": "Please pull", "head": "new-topic",
            "base": "main", "draft": true })
    );
    assert!(seen[1].is(
        "POST",
        "/api/v3/repos/octo/hello%20world/pulls/1347/requested_reviewers"
    ));
    assert_eq!(
        seen[1].json,
        json!({ "reviewers": ["hubot"], "team_reviewers": ["core"] })
    );

    let (_server, forge) = answering(|_| {
        Answer::new(
            422,
            json!({ "message": "Validation Failed", "errors": [{ "resource": "PullRequest",
                "code": "custom", "message": "A pull request already exists for octo:new-topic." }] }),
        )
    });
    let again = forge.open(&new);
    let said = "Validation Failed: A pull request already exists for octo:new-topic.";
    assert_eq!(again, Err(Problem::Refused(said.to_owned())));
}

#[test]
fn the_choices_are_the_people_and_the_teams_but_not_the_user() {
    let (_server, forge) = answering(|request| match request.method.as_str() {
        "GET" => ok(json!([{ "id": 1, "name": "Justice League", "slug": "justice-league" }])),
        _ => ok(json!({ "data": { "repository": {
            "defaultBranchRef": { "name": "trunk" },
            "assignableUsers": connection(vec![
                json!({ "login": "octocat", "isViewer": true }),
                json!({ "login": "hubot", "isViewer": false }),
            ]),
        } } })),
    });
    let choices = forge.choices().expect("the choices");
    assert_eq!(choices.default_branch, "trunk");
    let league = Person {
        id: "octo/justice-league".to_owned(),
        name: "Justice League".to_owned(),
        team: true,
        you: false,
    };
    assert_eq!(choices.reviewers, [person("hubot"), league]);
}

#[test]
fn a_refusal_says_what_to_do_about_it_and_never_the_sign_in() {
    let graphql = |kind: &str, said: &str| json!({ "data": { "repository": null }, "errors": [{ "type": kind, "message": said }] });
    let saml = "Resource protected by organization SAML enforcement.";
    for (answer, problem) in [
        (
            Answer::new(
                401,
                json!({ "message": "Bad credentials", "status": "401" }),
            ),
            Problem::SignIn(Some("Bad credentials".to_owned())),
        ),
        (
            ok(graphql("NOT_FOUND", "Could not resolve to a Repository.")),
            Problem::NotFound,
        ),
        (
            ok(graphql("FORBIDDEN", saml)),
            Problem::Forbidden(Some(saml.to_owned())),
        ),
        // GraphQL says it with a 200.
        (
            ok(graphql(
                "RATE_LIMITED",
                "API rate limit exceeded for user ID 1.",
            ))
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", "1769540472"),
            Problem::Limited {
                until: Some(1769540472),
            },
        ),
        (
            Answer::new(
                403,
                json!({ "message": "You have exceeded a secondary rate limit." }),
            ),
            Problem::Limited { until: None },
        ),
        (
            ok(json!(["not GitHub"])),
            Problem::Broken("there is nothing in it".to_owned()),
        ),
    ] {
        let answer = Arc::new(answer);
        let (_server, forge) = answering(move |_| Answer {
            status: answer.status,
            headers: answer.headers.clone(),
            json: answer.json.clone(),
        });
        let said = forge.pulls().expect_err("a refusal");
        assert_eq!(said, problem);
        assert!(!format!("{said:?} {said}").contains(SECRET));
    }

    // Nobody signed in: GraphQL answers nothing then, so it isn't asked.
    let server = Server::start(|_| ok(json!({})));
    let forge = connect(&server, false);
    assert_eq!(forge.pulls(), Err(Problem::SignIn(None)));
    assert_eq!(forge.change(7, &Change::Close), Err(Problem::SignIn(None)));
    assert!(server.seen().is_empty());
}

#[test]
fn a_closed_one_is_still_read_and_reopened() {
    let (server, forge) = answering(|request| {
        ok(match request.method.as_str() {
            "POST" => details(json!({ "state": "CLOSED" }), json!({})),
            _ => json!({ "number": 7, "state": "open" }),
        })
    });
    let closed = forge.details(7).expect("the details");
    assert_eq!(closed.pull.state, PullState::Closed);
    assert_eq!(closed.permissions.merge, []);
    forge.change(7, &Change::Reopen).expect("the change");
    let sent = server.seen().pop().expect("a request");
    assert!(sent.is("PATCH", "/api/v3/repos/octo/hello%20world/pulls/7"));
    assert_eq!(sent.json, json!({ "state": "open" }));
}
