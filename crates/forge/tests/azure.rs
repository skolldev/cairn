//! Azure DevOps, spoken to over HTTP by a server that answers in the shapes of Microsoft's own
//! examples (github.com/MicrosoftDocs/vsts-rest-api-specs).

#[path = "common/azure.rs"]
mod server;

use std::sync::Arc;

use cairn_core::Oid;
use cairn_forge::*;
use serde_json::{Value, json};
use server::{Answer, Server};

const NORMAL: &str = "d6245f20-2af8-44f4-9451-8107cb2767db";
const JOHNNIE: &str = "24281983-2530-4a9c-aeb7-88d60d57acfd";
const DESIGNERS: &str = "3e8a2c11-1111-4a5b-9c0d-1f2e3d4c5b6a";
const REPOSITORY: &str = "3411ebc1-d5aa-464f-9615-0b527bc66719";
const PROJECT: &str = "a7573007-bbb3-4341-b726-0c4148a07853";
const FIRST: &str = "b60280bc6e62e2f880f1b63c1e24987664d3bda3";
const SECOND: &str = "8c9396b5cf22f929767c7172e9dbbe777ddc6357";
const TARGET: &str = "f47bbc106853afe3c1b07a81754bce5f4b8dbf62";
const MERGED: &str = "39f52d24533cc712fc845ed9fd1b6c06b3942588";
const SECRET: &str = "a-very-secret-token";
/// Where the repository's API is, below the origin.
const API: &str = "/fabrikam/Web%20Shop/_apis/git/repositories/site";

fn normal() -> Value {
    json!({
        "id": NORMAL,
        "displayName": "Normal Paulk",
        "uniqueName": "fabrikamfiber16@hotmail.com",
        "url": format!("https://dev.azure.com/fabrikam/_apis/Identities/{NORMAL}"),
    })
}

fn johnnie() -> Value {
    json!({ "id": JOHNNIE, "displayName": "Johnnie McLeod", "uniqueName": "mcleod@fabrikam.com" })
}

fn with(mut json: Value, more: Value) -> Value {
    for (name, value) in more.as_object().unwrap() {
        json[name] = value.clone();
    }
    json
}

fn list(items: Value) -> Answer {
    let count = items.as_array().unwrap().len();
    Answer::json(&json!({ "value": items, "count": count }))
}

/// Pull request 22, by Normal Paulk, at its second push.
fn pull() -> Value {
    json!({
        "repository": {
            "id": REPOSITORY,
            "name": "site",
            "project": { "id": PROJECT, "name": "Web Shop", "state": "wellFormed" },
        },
        "pullRequestId": 22,
        "codeReviewId": 22,
        "status": "active",
        "createdBy": normal(),
        "creationDate": "2016-11-01T16:30:31.6655471Z",
        "title": "A new feature",
        "description": "Adding a new feature",
        "sourceRefName": "refs/heads/npaulk/my_work",
        "targetRefName": "refs/heads/main",
        "mergeStatus": "succeeded",
        "isDraft": false,
        "mergeId": "f5fc8381-3fb2-49fe-8a0d-27dcc2d6ef82",
        "lastMergeSourceCommit": { "commitId": SECOND },
        "lastMergeTargetCommit": { "commitId": TARGET },
        "lastMergeCommit": { "commitId": MERGED },
        "reviewers": [with(johnnie(), json!({ "vote": 0, "isRequired": true }))],
        "supportsIterations": true,
    })
}

fn iterations() -> Value {
    json!([
        {
            "id": 1,
            "reason": "create",
            "createdDate": "2016-11-01T16:30:31.6655471Z",
            "sourceRefCommit": { "commitId": FIRST },
        },
        {
            "id": 2,
            "reason": "push",
            "createdDate": "2016-11-01T16:40:00.1234567Z",
            "sourceRefCommit": { "commitId": SECOND },
        },
    ])
}

/// A thread the service writes itself, whose properties name people by their number.
fn system(id: u64, at: &str, properties: Value) -> Value {
    let wrapped: serde_json::Map<String, Value> = (properties.as_object().unwrap().iter())
        .map(|(name, value)| {
            let kind = if value.is_u64() {
                "System.Int32"
            } else {
                "System.String"
            };
            (name.clone(), json!({ "$type": kind, "$value": value }))
        })
        .collect();
    json!({
        "id": id,
        "publishedDate": at,
        "lastUpdatedDate": at,
        "comments": [{
            "id": 1,
            "author": {
                "id": "41113706-4320-4083-9150-925feb93fc22",
                "displayName": "[DefaultCollection]\\Project Collection Service Accounts",
                "isContainer": true,
            },
            "content": "Said by the service",
            "publishedDate": at,
            "commentType": "system",
        }],
        "threadContext": null,
        "properties": wrapped,
        "identities": { "1": normal(), "2": johnnie() },
        "isDeleted": false,
    })
}

fn said(id: u64, author: Value, content: &str, at: &str) -> Value {
    json!({
        "id": id,
        "parentCommentId": 0,
        "author": author,
        "content": content,
        "publishedDate": at,
        "lastUpdatedDate": at,
        "lastContentUpdatedDate": at,
        "commentType": "text",
    })
}

fn repository(server: &Server) -> Repository {
    Repository {
        site: Site::AzureDevOps,
        origin: server.origin.clone(),
        owner: "fabrikam/Web Shop".to_owned(),
        name: "site".to_owned(),
    }
}

/// Signed in as Johnnie, who is asked for a review of pull request 22.
fn johnnies() -> (Server, Arc<dyn Forge>) {
    signed_in_as(JOHNNIE, "Johnnie McLeod")
}

fn signed_in_as(id: &str, name: &str) -> (Server, Arc<dyn Forge>) {
    let server = Server::start();
    let me = json!({ "authenticatedUser": { "id": id, "providerDisplayName": name } });
    server.on("GET", "/_apis/connectionData", vec![Answer::json(&me)]);
    let pulls = format!("{API}/pull");
    server.on(
        "GET",
        &format!("{pulls}Requests/22?"),
        vec![Answer::json(&pull())],
    );
    server.on(
        "GET",
        &format!("{pulls}Requests/22/iterations?"),
        vec![list(iterations())],
    );
    for part in ["commits", "statuses", "threads", "reviewers"] {
        server.on(
            "GET",
            &format!("{pulls}Requests/22/{part}?"),
            vec![list(json!([]))],
        );
    }
    for part in ["policy/evaluations", "policy/configurations"] {
        server.on("GET", part, vec![list(json!([]))]);
    }
    let changes = json!({ "changeEntries": [
        { "changeTrackingId": 1, "changeId": 1, "item": { "path": "/new_feature.cpp" }, "changeType": "add" },
        { "changeTrackingId": 2, "changeId": 2, "item": { "path": "/new_feature.h" }, "changeType": "add" },
    ] });
    server.on(
        "GET",
        "/iterations/2/changes?",
        vec![Answer::json(&changes)],
    );
    let forge = connect(&server);
    (server, forge)
}

fn connect(server: &Server) -> Arc<dyn Forge> {
    let with = SignInWith {
        username: "anybody".to_owned(),
        secret: SECRET.to_owned(),
    };
    Web.connect(&repository(server), Some(with))
}

fn oid(hex: &str) -> Oid {
    Oid::from_hex(hex)
}

fn draft(line: u32, body: &str) -> Draft {
    Draft {
        anchor: Anchor {
            path: "new_feature.cpp".to_owned(),
            lines: Some(Lines {
                side: LineSide::New,
                first: line,
                last: line,
            }),
        },
        body: body.to_owned(),
    }
}

fn review(verdict: Verdict, body: &str, drafts: &[Draft]) -> Change {
    Change::Review {
        verdict,
        body: body.to_owned(),
        drafts: drafts.to_vec(),
        head: oid(SECOND),
    }
}

/// The error Azure DevOps answers with, in its own shape.
fn error(status: u16, message: &str) -> Answer {
    let body = json!({
        "$id": "1",
        "innerException": null,
        "message": message,
        "typeName": "Microsoft.TeamFoundation.Git.Server.GitPullRequestStaleException",
        "errorCode": 0,
        "eventId": 3000,
    });
    Answer::status(status, &body)
}

#[test]
fn the_list_says_who_is_asked_and_what_moved_last_in_a_few_requests() {
    let (server, forge) = johnnies();
    let team = json!({
        "id": DESIGNERS, "displayName": "[Web Shop]\\Designers", "isContainer": true, "vote": 0,
    });
    let of_team = with(
        pull(),
        json!({
            "pullRequestId": 23, "reviewers": [team], "isDraft": true, "mergeStatus": "conflicts",
            "lastMergeSourceCommit": { "commitId": FIRST },
            "labels": [{ "id": "1", "name": "ux", "active": true }],
            "autoCompleteSetBy": normal(),
        }),
    );
    let voted = json!([
        with(johnnie(), json!({ "vote": -5 })),
        with(normal(), json!({ "vote": 5 })),
    ]);
    // Years old, or half made: whatever is missing must not cost the others their place.
    let bare = json!({ "pullRequestId": 7, "reviewers": null, "createdBy": null, "labels": null });
    let all = json!([
        pull(),
        of_team,
        with(pull(), json!({ "pullRequestId": 24, "reviewers": voted })),
        bare
    ]);
    server.on("GET", "/pullrequests?", vec![list(all)]);
    server.on(
        "GET",
        "/teams?",
        vec![list(json!([{ "id": DESIGNERS, "name": "Designers" }]))],
    );
    let commits = json!([{
        "commitId": FIRST,
        "committer": { "name": "Normal Paulk", "date": "2016-11-02T08:00:00Z" },
    }]);
    server.on("POST", "/commitsbatch", vec![list(commits)]);

    let pulls = forge.pulls().unwrap();

    // Seen red: without the commits' dates, it was 24, 23, 22.
    let numbers: Vec<u64> = pulls.iter().map(|pull| pull.id.number).collect();
    assert_eq!(
        numbers,
        [23, 24, 22, 7],
        "the last one somebody worked on is first"
    );
    let of = |number| pulls.iter().find(|pull| pull.id.number == number).unwrap();
    let asked = of(22);
    assert_eq!(asked.turn(), Turn::Yours(Why::Review));
    assert_eq!(asked.source.name, "npaulk/my_work");
    assert_eq!(
        (&asked.source.oid, &asked.target.oid),
        (&oid(SECOND), &oid(TARGET))
    );
    assert_eq!(
        (asked.created, asked.merging),
        (1_478_017_831, Merging::Clean)
    );
    assert!(asked.reviewers[0].required && asked.reviewers[0].person.you);
    let team = of(23);
    // Seen red: without the teams, nobody was asked.
    assert!(
        team.asked && team.draft && team.auto_merge,
        "a team of theirs is asked"
    );
    assert_eq!(team.reviewers[0].person.name, "Designers");
    assert_eq!(
        (&*team.labels[0].name, team.merging),
        ("ux", Merging::Conflicts)
    );
    let given = of(24);
    assert!(!given.asked);
    assert_eq!(given.my_verdict, Some(Verdict::ChangesRequested));
    assert_eq!(
        given.reviewers[1].verdict,
        Some(Verdict::ApprovedWithSuggestions)
    );

    assert_eq!(
        server.count(),
        4,
        "one each for the user, the list, the teams and the commits"
    );
    let asked = &server.asked("GET", "/pullrequests?")[0];
    assert!(
        asked
            .url
            .starts_with(&format!("{API}/pullrequests?searchCriteria.status=active"))
    );
    assert!(asked.url.ends_with("&api-version=7.1"));
    // `:a-very-secret-token`, as a personal access token is sent.
    assert_eq!(
        asked.authorization.as_deref(),
        Some("Basic OmEtdmVyeS1zZWNyZXQtdG9rZW4=")
    );
    assert!(
        asked
            .headers
            .iter()
            .any(|header| header == "x-tfs-fedauthredirect: suppress")
    );
}

/// The list has the votes and nothing of the policies.
#[test]
fn an_own_one_that_a_policy_holds_back_isnt_ready() {
    let (server, forge) = signed_in_as(NORMAL, "Normal Paulk");
    let voted = json!([with(johnnie(), json!({ "vote": 10 }))]);
    let own = with(pull(), json!({ "reviewers": voted }));
    server.on("GET", "/pullrequests?", vec![list(json!([own]))]);
    server.on("POST", "/commitsbatch", vec![list(json!([]))]);
    let turn = || forge.pulls().unwrap()[0].turn();
    assert_eq!(turn(), Turn::Yours(Why::Merge));
    let policy = |kind: &str, status: &str, settings: Value| {
        json!([{
            "status": status,
            "configuration": {
                "isEnabled": true, "isBlocking": true, "isDeleted": false,
                "type": { "id": kind, "displayName": "Policy" }, "settings": settings,
            },
        }])
    };
    let build = policy("0609b952-1397-4640-95ec-e00a01b2c241", "running", json!({}));
    let reviewers = policy(
        "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd",
        "queued",
        json!({ "minimumApproverCount": 2 }),
    );
    let comments = policy(
        "c6a1889d-b943-4856-b76f-9e46bb6b0df2",
        "rejected",
        json!({}),
    );
    let thread = json!([{
        "id": 1, "status": "active", "threadContext": { "filePath": "/a.rs" },
        "comments": [said(1, johnnie(), "Why?", "2016-11-01T16:35:00Z")],
    }]);
    server.on("GET", "/threads?", vec![list(thread)]);
    // Seen red: ready, whatever the policies say.
    for (policies, expected) in [
        (build, Turn::Theirs(Wait::Checks)),
        (reviewers, Turn::Theirs(Wait::Reviewers)),
        (comments, Turn::Yours(Why::Threads)),
    ] {
        server.on("GET", "policy/evaluations", vec![list(policies)]);
        assert_eq!(turn(), expected);
    }
}

#[test]
fn details_put_policies_and_statuses_where_cairn_shows_them() {
    let (server, forge) = johnnies();
    let policy = |kind: &str, name: &str, status: &str, settings: Value| {
        json!({
            "artifactId": format!("vstfs:///CodeReview/CodeReviewId/{PROJECT}/22"),
            "startedDate": "2016-11-01T16:31:00.0000000Z",
            "status": status,
            "configuration": {
                "isEnabled": true, "isBlocking": true, "isDeleted": false,
                "type": { "id": kind, "displayName": name },
                "settings": settings,
            },
        })
    };
    let build = policy(
        "0609b952-1397-4640-95ec-e00a01b2c241",
        "Build",
        "rejected",
        json!({ "buildDefinitionId": 5, "displayName": "Windows" }),
    );
    let expired = policy(
        "0609b952-1397-4640-95ec-e00a01b2c241",
        "Build",
        "approved",
        json!({ "buildDefinitionId": 6, "displayName": null }),
    );
    let evaluations = json!([
        with(
            build,
            json!({ "context": { "buildId": 17, "isExpired": false } })
        ),
        with(
            expired,
            json!({ "context": { "buildId": 9, "isExpired": true, "buildDefinitionName": "Linux" } })
        ),
        policy(
            "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd",
            "Minimum number of reviewers",
            "queued",
            json!({ "minimumApproverCount": 3, "creatorVoteCounts": false }),
        ),
        policy(
            "c6a1889d-b943-4856-b76f-9e46bb6b0df2",
            "Comment requirements",
            "rejected",
            json!({})
        ),
        policy(
            "cbdc66da-9728-4af8-aada-9a5a32e4a226",
            "Status",
            "queued",
            json!({ "statusGenre": "sonar", "statusName": "gate" }),
        ),
    ]);
    server.on("GET", "policy/evaluations", vec![list(evaluations)]);
    let status = |id: u64, name: &str, state: &str| {
        json!({
            "id": id, "state": state, "description": "Sample status",
            "context": { "name": name, "genre": "sonar" },
            "creationDate": "2017-09-19T14:50:27.064405Z",
            "targetUrl": "http://fabrikam-fiber-inc.com/CI/builds/1",
        })
    };
    let statuses = json!([
        status(1, "lint", "pending"),
        status(2, "gate", "succeeded"),
        status(3, "lint", "succeeded")
    ]);
    server.on("GET", "/statuses?", vec![list(statuses)]);
    let strategies = json!([{
        "isEnabled": true, "isBlocking": true, "isDeleted": false,
        "type": { "id": "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab" },
        "settings": { "allowSquash": true, "allowRebase": true, "allowNoFastForward": false },
    }]);
    server.on("GET", "policy/configurations", vec![list(strategies)]);
    // Johnnie approved, and so did the author, whose approval doesn't count here.
    let voted = json!([
        with(johnnie(), json!({ "vote": 10 })),
        with(normal(), json!({ "vote": 10 }))
    ]);
    server.on(
        "GET",
        "/pullRequests/22?",
        vec![Answer::json(&with(pull(), json!({ "reviewers": voted })))],
    );
    let remark = json!({
        "id": 147, "status": "active", "threadContext": null, "pullRequestThreadContext": null,
        "comments": [said(1, normal(), "Is this for the next release?", "2016-11-01T16:30:48.91Z")],
        "properties": {},
    });
    server.on("GET", "/threads?", vec![list(json!([remark]))]);

    let details = forge.details(22).unwrap();

    let checks: Vec<_> = (details.checks.iter())
        .map(|check| (&*check.name, check.state, check.required))
        .collect();
    // Seen red: with an expired build left as it was, and with a status listed beside its policy.
    assert_eq!(
        checks,
        [
            ("Windows", CheckState::Failed, true),
            // It passed once, and what it passed is gone.
            ("Linux", CheckState::Waiting, true),
            // The policy no longer takes the success that was posted before the last push.
            ("sonar/gate", CheckState::Waiting, true),
            ("sonar/lint", CheckState::Passed, false),
        ]
    );
    let build = format!(
        "{}/fabrikam/Web%20Shop/_build/results?buildId=17",
        server.origin
    );
    assert_eq!(details.checks[0].url, Some(build));
    let counts = Checks {
        passed: 1,
        failed: 1,
        running: 2,
    };
    assert_eq!(details.pull.checks, Some(counts));
    // Seen red: with the author's own approval counted, it was one.
    assert_eq!(details.pull.approvals_missing, Some(2));
    assert_eq!(
        details.permissions.merge,
        [MergeMethod::Squash, MergeMethod::Rebase]
    );
    assert_eq!(details.permissions.verdicts.len(), 5);
    assert_eq!(
        details.blocked.as_deref(),
        Some("A comment on the pull request as a whole is still open")
    );
    let evaluations = &server.asked("GET", "policy/evaluations")[0].url;
    let artifact =
        format!("artifactId=vstfs%3A%2F%2F%2FCodeReview%2FCodeReviewId%2F{PROJECT}%2F22&");
    assert!(evaluations.contains(&artifact), "{evaluations}");
    assert!(evaluations.ends_with("api-version=7.1-preview.1"));
}

/// Everybody these details name, each with whether they are the user, once.
fn people(details: &Details) -> Vec<(&str, bool)> {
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
fn threads_are_where_their_lines_are_now_and_the_rest_is_the_timeline() {
    let (server, forge) = johnnies();
    let place = |line: u32| json!({ "line": line, "offset": 1 });
    let on_push = |iteration: u64, criteria: Value| {
        json!({
            "changeTrackingId": 1,
            "iterationContext": {
                "firstComparingIteration": iteration, "secondComparingIteration": iteration,
            },
            "trackingCriteria": criteria,
        })
    };
    let at = "2016-11-01T16:35:00.5Z";
    let moved = json!({
        "id": 148, "status": "active", "lastUpdatedDate": at,
        "threadContext": {
            "filePath": "/new_feature.cpp", "rightFileStart": place(12), "rightFileEnd": place(14),
        },
        "pullRequestThreadContext": on_push(1, json!({
            "firstComparingIteration": 2, "secondComparingIteration": 2,
            "origFilePath": "/new_feature.cpp",
            "origRightFileStart": place(5), "origRightFileEnd": place(7),
        })),
        "comments": [
            said(1, johnnie(), "Should we say what this means?", at),
            with(said(2, normal(), "gone", at), json!({ "content": null, "isDeleted": true })),
            with(said(3, normal(), "Good idea", at), json!({ "lastContentUpdatedDate": "2016-11-01T16:36:00Z" })),
        ],
    });
    let gone = json!({
        "id": 149, "status": "wontFix",
        "threadContext": { "filePath": "/new_feature.h", "rightFileStart": null, "rightFileEnd": null },
        "pullRequestThreadContext": on_push(1, json!({
            "firstComparingIteration": 2, "secondComparingIteration": 2,
            "origFilePath": "/old_feature.h",
            "origRightFileStart": place(3), "origRightFileEnd": place(3),
        })),
        "comments": [said(1, normal(), "Not this", at)],
    });
    let deleted = with(moved.clone(), json!({ "id": 150, "isDeleted": true }));
    let left = json!({
        "id": 151, "status": "pending",
        "threadContext": { "filePath": "/new_feature.h", "leftFileStart": place(8), "leftFileEnd": place(8) },
        "pullRequestThreadContext": null,
        "comments": [said(1, normal(), "Why did this go?", at)],
    });
    let remark = json!({
        "id": 147, "status": null, "threadContext": null,
        "comments": [said(1, normal(), "This new feature looks good!", "2016-11-01T16:45:00Z")],
    });
    let threads = json!([
        moved,
        gone,
        deleted,
        left,
        remark,
        system(
            146,
            "2016-11-01T17:00:00Z",
            json!({ "CodeReviewThreadType": "StatusUpdate", "CodeReviewStatus": "Abandoned", "CodeReviewStatusUpdatedByIdentity": "1" })
        ),
        system(
            145,
            "2016-11-01T16:40:01Z",
            json!({
                "CodeReviewThreadType": "RefUpdate", "CodeReviewRefName": "refs/heads/npaulk/my_work",
                "CodeReviewRefNewCommitsCount": 3, "CodeReviewRefNewHeadCommit": SECOND,
                "CodeReviewRefUpdatedByIdentity": "1",
            })
        ),
        // Microsoft's example names people like this instead.
        system(
            143,
            "2016-11-01T16:38:00Z",
            json!({
                "CodeReviewThreadType": "VoteUpdate", "CodeReviewVoteResult": "-10",
                "CodeReviewVotedByDisplayName": "Johnnie McLeod",
                "CodeReviewVotedByTfId": "2428198325304a9caeb788d60d57acfd",
            })
        ),
        system(
            142,
            "2016-11-01T16:30:35Z",
            json!({
                "CodeReviewThreadType": "ReviewersUpdate", "CodeReviewReviewersUpdatedNumAdded": 1,
                "CodeReviewReviewersUpdatedAddedIdentity": "2", "CodeReviewReviewersUpdatedByIdentity": "1",
            })
        ),
        system(
            141,
            "2016-11-01T16:30:32Z",
            json!({ "CodeReviewThreadType": "MergeAttempt", "CodeReviewMergeStatus": "Succeeded" })
        ),
    ]);
    server.on("GET", "/threads?", vec![list(threads)]);
    let commits = json!([
        { "commitId": SECOND, "comment": "Name it\n\nAnd say why", "author": { "name": "Normal Paulk", "date": "2016-11-01T16:39:00Z" } },
        { "commitId": FIRST, "comment": "A new feature", "author": { "name": "Normal Paulk", "date": "2016-11-01T16:29:00Z" } },
    ]);
    server.on("GET", "/commits?", vec![list(commits)]);

    let details = forge.details(22).unwrap();

    let lines = |side, first, last| Some(Lines { side, first, last });
    let threads: Vec<_> = (details.threads.iter())
        .map(|thread| {
            let Anchor { path, lines } = &thread.anchor;
            (
                &*thread.id,
                &**path,
                lines.clone(),
                thread.outdated,
                thread.resolved,
            )
        })
        .collect();
    // Seen red: with a thread that has lost its lines left as one that is still on them.
    assert_eq!(
        threads,
        [
            (
                "148",
                "new_feature.cpp",
                lines(LineSide::New, 12, 14),
                false,
                false
            ),
            (
                "149",
                "old_feature.h",
                lines(LineSide::New, 3, 3),
                true,
                true
            ),
            (
                "151",
                "new_feature.h",
                lines(LineSide::Old, 8, 8),
                false,
                false
            ),
        ]
    );
    assert_eq!(details.threads[1].commit, Some(oid(FIRST)));
    let comments = &details.threads[0].comments;
    assert_eq!(comments.len(), 2, "without the deleted one");
    assert!(comments[0].mine && !comments[0].edited && comments[1].edited);
    assert_eq!(details.pull.unresolved, Some(2));
    assert_eq!(details.pull.comments, 5);
    assert_eq!(
        details.commits[0].subject, "A new feature",
        "the oldest is first"
    );
    assert_eq!(details.commits[1].subject, "Name it");

    // Seen red: whoever wrote on a line left as they were read.
    assert_eq!(
        people(&details),
        [("Johnnie McLeod", true), ("Normal Paulk", false)]
    );

    let told: Vec<_> = (details.timeline.iter())
        .map(|event| (&*event.who.name, &event.what))
        .collect();
    let [asked, voted, pushed, commented, closed] = &told[..] else {
        panic!("{told:#?}");
    };
    let person = |json: Value| Person {
        id: json["id"].as_str().unwrap().to_owned(),
        name: json["displayName"].as_str().unwrap().to_owned(),
        team: false,
        you: false,
    };
    assert_eq!(
        *asked,
        ("Normal Paulk", &Happened::AskedForReview(person(johnnie())))
    );
    let rejected = Happened::Reviewed {
        verdict: Verdict::Rejected,
        body: String::new(),
        commit: Some(oid(FIRST)),
    };
    assert_eq!(*voted, ("Johnnie McLeod", &rejected));
    assert_eq!(
        *pushed,
        (
            "Normal Paulk",
            &Happened::Pushed {
                commits: 3,
                head: oid(SECOND)
            }
        )
    );
    assert!(matches!(commented.1, Happened::Commented(comment) if comment.id == "147/1"));
    assert_eq!(*closed, ("Normal Paulk", &Happened::Closed));
    assert_eq!(
        details.pull.reviewed_at,
        Some(oid(FIRST)),
        "it was pushed to after the vote"
    );
    // Seen red without the iteration. Asked as of the last push, or the lines would be where they once were.
    assert!(
        server
            .asked("GET", "/threads?$iteration=2&$baseIteration=0")
            .len()
            == 1
    );
}

#[test]
fn a_review_is_its_comments_then_its_summary_and_the_vote_last() {
    let (server, forge) = johnnies();
    server.on(
        "POST",
        "/threads?",
        vec![Answer::json(&json!({ "id": 150 }))],
    );
    server.on(
        "PUT",
        "/reviewers/",
        vec![Answer::json(&json!({ "vote": 5 }))],
    );
    let file = json!({ "path": "/new_feature.cpp", "content": "one\n  zwei \u{1F600}\nthree\n" });
    server.on("GET", "/items?", vec![Answer::json(&file)]);
    let mut suggestion = draft(1, "```suggestion\none\ntwo\n```");
    suggestion.anchor.lines.as_mut().unwrap().last = 2;
    let whole = Draft {
        anchor: Anchor {
            path: "new_feature.h".to_owned(),
            lines: None,
        },
        body: "Is this needed?".to_owned(),
    };

    let change = review(
        Verdict::ApprovedWithSuggestions,
        "Nearly there",
        &[suggestion, whole],
    );
    forge.change(22, &change).unwrap();

    let context = |change: u64| {
        json!({
            "changeTrackingId": change,
            "iterationContext": { "firstComparingIteration": 2, "secondComparingIteration": 2 },
        })
    };
    let comment =
        |body: &str| json!([{ "parentCommentId": 0, "content": body, "commentType": "text" }]);
    let threads = format!("{API}/pullRequests/22/threads");
    let post = "POST".to_owned();
    assert_eq!(
        server.changes(),
        [
            (
                post.clone(),
                threads.clone(),
                json!({
                    "comments": comment("```suggestion\none\ntwo\n```"),
                    "status": "active",
                    "threadContext": {
                        "filePath": "/new_feature.cpp",
                        "rightFileStart": { "line": 1, "offset": 1 },
                        // Seen red with characters counted. The whole of the second line, in UTF-16, or applying it would leave it there.
                        "rightFileEnd": { "line": 2, "offset": 10 },
                    },
                    "pullRequestThreadContext": context(1),
                })
            ),
            (
                post.clone(),
                threads.clone(),
                json!({
                    "comments": comment("Is this needed?"),
                    "status": "active",
                    "threadContext": { "filePath": "/new_feature.h" },
                    "pullRequestThreadContext": context(2),
                })
            ),
            (
                post,
                threads,
                json!({ "comments": comment("Nearly there") })
            ),
            (
                "PUT".to_owned(),
                format!("{API}/pullRequests/22/reviewers/{JOHNNIE}"),
                json!({ "id": JOHNNIE, "vote": 5 }),
            ),
        ]
    );
}

#[test]
fn a_review_that_failed_halfway_says_so_and_sends_only_the_rest() {
    let (server, forge) = johnnies();
    let sent = Answer::json(&json!({ "id": 150 }));
    let answers = vec![
        sent.clone(),
        error(500, "TF246021: An error occurred"),
        sent,
    ];
    server.on("POST", "/threads?", answers);
    server.on(
        "PUT",
        "/reviewers/",
        vec![Answer::json(&json!({ "vote": -5 }))],
    );
    let change = review(
        Verdict::ChangesRequested,
        "Two things",
        &[draft(1, "One"), draft(2, "Two")],
    );

    let problem = forge.change(22, &change).unwrap_err();
    assert_eq!(
        problem,
        Problem::Offline(
            "TF246021: An error occurred. 1 of 2 comments are there already, and finishing the \
             review again sends only the rest"
                .to_owned()
        )
    );
    assert!(
        server.asked("PUT", "/reviewers/").is_empty(),
        "no verdict without its reasons"
    );

    forge.change(22, &change).unwrap();
    // Seen red: with nothing remembered, "One" went twice.
    let bodies: Vec<_> = (server.asked("POST", "/threads?").iter())
        .map(|asked| {
            asked.body["comments"][0]["content"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(bodies, ["One", "Two", "Two", "Two things"]);
    assert_eq!(server.asked("PUT", "/reviewers/").len(), 1);
}

#[test]
fn an_approval_is_only_of_what_the_user_saw() {
    let (server, forge) = johnnies();
    server.on(
        "POST",
        "/threads?",
        vec![Answer::json(&json!({ "id": 150 }))],
    );
    server.on(
        "PUT",
        "/reviewers/",
        vec![Answer::json(&json!({ "vote": 10 }))],
    );
    let of_first = |verdict| Change::Review {
        verdict,
        body: "Fine".to_owned(),
        drafts: Vec::new(),
        head: oid(FIRST),
    };
    let problem = forge.change(22, &of_first(Verdict::Approved)).unwrap_err();
    assert!(matches!(problem, Problem::Conflict(Some(_))), "{problem:?}");
    assert!(server.changes().is_empty());
    // Seen red: without the look at the head, it was given. The control: what isn't an approval goes in.
    forge.change(22, &of_first(Verdict::Commented)).unwrap();
    assert_eq!(server.changes().len(), 1);
}

#[test]
fn conversation_goes_where_it_belongs() {
    let (server, forge) = johnnies();
    for method in ["POST", "PATCH", "DELETE"] {
        server.on(
            method,
            "/pullRequests/22",
            vec![Answer::json(&json!({ "id": 2 }))],
        );
    }
    let (thread, comment) = ("148".to_owned(), "148/2".to_owned());
    let changes = [
        Change::Reply {
            thread: thread.clone(),
            body: "Good idea".to_owned(),
        },
        Change::Resolve {
            thread: thread.clone(),
            resolved: true,
        },
        Change::Resolve {
            thread,
            resolved: false,
        },
        Change::EditComment {
            comment: comment.clone(),
            body: "Better".to_owned(),
        },
        Change::DeleteComment { comment },
        Change::Edit {
            title: "T".to_owned(),
            body: "B".to_owned(),
        },
        Change::SetDraft(true),
        Change::Close,
        Change::Reopen,
    ];
    for change in &changes {
        forge.change(22, change).unwrap();
    }
    let below = |path: &str| format!("{API}/pullRequests/22{path}");
    let expected = [
        (
            "POST",
            below("/threads/148/comments"),
            json!({ "content": "Good idea", "parentCommentId": 1, "commentType": "text" }),
        ),
        ("PATCH", below("/threads/148"), json!({ "status": "fixed" })),
        (
            "PATCH",
            below("/threads/148"),
            json!({ "status": "active" }),
        ),
        (
            "PATCH",
            below("/threads/148/comments/2"),
            json!({ "content": "Better" }),
        ),
        ("DELETE", below("/threads/148/comments/2"), Value::Null),
        (
            "PATCH",
            below(""),
            json!({ "title": "T", "description": "B" }),
        ),
        ("PATCH", below(""), json!({ "isDraft": true })),
        ("PATCH", below(""), json!({ "status": "abandoned" })),
        ("PATCH", below(""), json!({ "status": "active" })),
    ];
    let expected = expected.map(|(method, path, body)| (method.to_owned(), path, body));
    assert_eq!(server.changes(), expected);
}

#[test]
fn asking_again_takes_the_old_vote_back() {
    let (server, forge) = signed_in_as(NORMAL, "Normal Paulk");
    let known = json!([with(johnnie(), json!({ "vote": 10 }))]);
    server.on("GET", "/reviewers?", vec![list(known)]);
    server.on("POST", "/reviewers?", vec![list(json!([]))]);
    server.on("PATCH", "/reviewers?", vec![Answer::page(200, "")]);
    let person = |id: &str| Person {
        id: id.to_owned(),
        name: String::new(),
        team: false,
        you: false,
    };
    let people = vec![person(JOHNNIE), person(DESIGNERS)];
    forge.change(22, &Change::AskForReview(people)).unwrap();
    // Seen red: without the reset, only the new one was asked.
    let path = format!("{API}/pullRequests/22/reviewers");
    assert_eq!(
        server.changes(),
        [
            (
                "POST".to_owned(),
                path.clone(),
                json!([{ "id": DESIGNERS }])
            ),
            (
                "PATCH".to_owned(),
                path,
                json!([{ "id": JOHNNIE, "vote": 0 }])
            ),
        ]
    );
}

fn merge() -> Change {
    Change::Merge {
        method: MergeMethod::RebaseMerge,
        message: Some("In it goes".to_owned()),
        delete_branch: true,
        head: oid(SECOND),
    }
}

#[test]
fn a_merge_is_of_the_head_the_user_saw_and_over_when_the_queue_is_through() {
    let (server, forge) = signed_in_as(NORMAL, "Normal Paulk");
    let state = |status: &str, merge: &str| {
        Answer::json(&with(
            pull(),
            json!({ "status": status, "mergeStatus": merge }),
        ))
    };
    server.on(
        "PATCH",
        "/pullRequests/22?",
        vec![state("active", "queued")],
    );
    server.on(
        "GET",
        "/pullRequests/22?",
        vec![
            state("completed", "queued"),
            state("completed", "succeeded"),
        ],
    );
    forge.change(22, &merge()).unwrap();
    // Seen red: with "completed" taken for the end while it is still queued.
    assert_eq!(server.asked("GET", "/pullRequests/22?").len(), 2);
    let [(_, _, body)] = &server.changes()[..] else {
        panic!("one change");
    };
    let expected = json!({
        "status": "completed",
        "lastMergeSourceCommit": { "commitId": SECOND },
        "completionOptions": {
            "mergeStrategy": "rebaseMerge",
            "deleteSourceBranch": true,
            "mergeCommitMessage": "In it goes",
        },
    });
    assert_eq!(*body, expected);
}

#[test]
fn a_merge_that_doesnt_happen_says_why() {
    let (server, forge) = signed_in_as(NORMAL, "Normal Paulk");
    let stale = "TF401192: The source branch has been modified since the last merge attempt.";
    server.on(
        "PATCH",
        "/pullRequests/22?",
        vec![
            error(409, stale),
            Answer::json(&with(pull(), json!({ "mergeStatus": "queued" }))),
        ],
    );
    let problem = forge.change(22, &merge()).unwrap_err();
    assert_eq!(problem, Problem::Conflict(Some(stale.to_owned())));

    // Seen red without a word for conflicts. It took this one, and found the conflict only once it got to it.
    let conflicts = with(pull(), json!({ "mergeStatus": "conflicts" }));
    server.on("GET", "/pullRequests/22?", vec![Answer::json(&conflicts)]);
    let problem = forge.change(22, &merge()).unwrap_err();
    assert_eq!(
        problem,
        Problem::Refused("It conflicts with the branch it goes to".to_owned())
    );
}

#[test]
fn a_new_pull_request_has_its_branches_and_people() {
    let (server, forge) = signed_in_as(NORMAL, "Normal Paulk");
    let new = NewPull {
        title: "A new feature".to_owned(),
        body: "Adding a new feature".to_owned(),
        source: "npaulk/my_work".to_owned(),
        target: "main".to_owned(),
        draft: true,
        reviewers: vec![Person {
            id: JOHNNIE.to_owned(),
            ..Person::default()
        }],
    };
    let twice = "TF401179: An active pull request for the source and target branch already exists.";
    let answers = vec![Answer::status(201, &pull()), error(409, twice)];
    server.on("POST", "/pullrequests?", answers);
    assert_eq!(forge.open(&new), Ok(22));
    let expected = json!({
        "sourceRefName": "refs/heads/npaulk/my_work",
        "targetRefName": "refs/heads/main",
        "title": "A new feature",
        "description": "Adding a new feature",
        "isDraft": true,
        "reviewers": [{ "id": JOHNNIE }],
    });
    let (_, path, body) = &server.changes()[0];
    assert_eq!(
        (&**path, body),
        (&*format!("{API}/pullrequests"), &expected)
    );
    assert_eq!(forge.open(&new), Err(Problem::Refused(twice.to_owned())));
}

#[test]
fn reviewers_to_choose_from_need_no_more_than_a_token_for_code() {
    let (server, forge) = signed_in_as(NORMAL, "Normal Paulk");
    let repository =
        json!({ "id": REPOSITORY, "name": "site", "defaultBranch": "refs/heads/trunk" });
    server.on(
        "GET",
        "/repositories/site?",
        vec![Answer::json(&repository)],
    );
    let designers =
        json!({ "id": DESIGNERS, "displayName": "[Web Shop]\\Designers", "isContainer": true });
    let recent = json!([
        with(pull(), json!({ "reviewers": [designers] })),
        pull(),
        pull(),
    ]);
    server.on(
        "GET",
        "/pullrequests?searchCriteria.status=all",
        vec![list(recent)],
    );
    // The teams need a scope of their own, which this token hasn't.
    server.on("GET", "/teams?", vec![Answer::page(401, "")]);
    let choices = forge.choices().unwrap();
    assert_eq!(choices.default_branch, "trunk");
    let names: Vec<_> = choices
        .reviewers
        .iter()
        .map(|person| &*person.name)
        .collect();
    // Seen red with the user left in.
    assert_eq!(
        names,
        ["Johnnie McLeod", "Designers"],
        "who reviews most first, never the user"
    );
}

#[test]
fn a_sign_in_that_isnt_good_is_said_and_never_shown() {
    let page = "<html>Sign in</html>";
    let elsewhere = Server::start();
    elsewhere.on("GET", "/_signin", vec![Answer::page(200, page)]);
    // Another name for this machine, so another host.
    let there = elsewhere.origin.replace("127.0.0.1", "localhost");
    let away = Answer::page(302, "").with("Location", format!("{there}/_signin"));
    for answer in [Answer::page(401, ""), Answer::page(203, page), away] {
        let server = Server::start();
        let status = answer.status;
        server.on("GET", "/", vec![answer]);
        let problem = connect(&server).pulls().unwrap_err();
        assert_eq!(problem, Problem::SignIn(None), "{status}");
        assert!(!format!("{problem} {problem:?}").contains(SECRET));
        let urls = server.asked("GET", SECRET);
        assert!(urls.is_empty(), "never in a URL");
    }
    let asked = elsewhere.asked("GET", "/_signin");
    assert!(asked.is_empty(), "no other host is asked anything");
}

#[test]
fn a_limit_says_until_when() {
    let (server, forge) = johnnies();
    let blocked = error(429, "TF400733: The request has been canceled")
        .with("X-RateLimit-Remaining", "0")
        .with("X-RateLimit-Reset", "1478020000");
    server.on("GET", "/pullrequests?", vec![blocked]);
    let until = Some(1_478_020_000);
    assert_eq!(forge.pulls(), Err(Problem::Limited { until }));
}

#[test]
fn a_rewritten_branch_says_what_it_was_before() {
    let (server, forge) = johnnies();
    let mut pushes = iterations();
    pushes[1]["reason"] = json!("forcePush");
    server.on("GET", "/iterations?", vec![list(pushes)]);
    let properties = json!({
        "CodeReviewThreadType": "RefUpdate", "CodeReviewRefNewHeadCommit": SECOND,
        "CodeReviewRefUpdatedByIdentity": "1",
    });
    let thread = system(145, "2016-11-01T16:40:01Z", properties);
    server.on("GET", "/threads?", vec![list(json!([thread]))]);
    let details = forge.details(22).unwrap();
    let (from, to) = (Some(oid(FIRST)), oid(SECOND));
    assert_eq!(details.timeline[0].what, Happened::ForcePushed { from, to });
}

#[test]
fn a_long_list_is_read_to_its_end() {
    let (server, forge) = johnnies();
    let many = |from: u64, to: u64| {
        let numbered = |number| with(pull(), json!({ "pullRequestId": number }));
        list((from..to).map(numbered).collect())
    };
    server.on(
        "GET",
        "/pullrequests?",
        vec![many(100, 200), many(200, 203)],
    );
    // What it adds is worth less than the list.
    server.on(
        "POST",
        "/commitsbatch",
        vec![error(500, "TF246021: An error occurred")],
    );
    let part = std::sync::Mutex::new(0);
    let count = |some: Vec<Pull>| *part.lock().unwrap() += some.len();
    assert_eq!(forge.pulls_in_parts(&count).unwrap().len(), 103);
    assert_eq!(part.into_inner().unwrap(), 100);
    let asked = server.asked("GET", "/pullrequests?");
    assert!(asked[1].url.contains("&$top=100&$skip=100"));
}
