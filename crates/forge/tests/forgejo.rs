//! The Forgejo adapter against a server on this machine. The JSON has the shape of what
//! codeberg.org (Forgejo 17) answers, with every field it is read for.

#[path = "common/forgejo.rs"]
mod common;

use std::sync::{Arc, Mutex};

use cairn_core::Oid;
use cairn_forge::*;
use common::Server;
use serde_json::{Value, json};

const SECRET: &str = "0123456789abcdef-a-token";
const FORGEJO_17: &str = "17.0.5+gitea-1.22.0";
const FORGEJO_18: &str = "18.0.0+gitea-1.22.0";
const PULLS: &str = "/repos/harbor/crane/pulls";

fn oid(letter: char) -> Oid {
    Oid::from_hex(hex(letter))
}

fn hex(letter: char) -> String {
    letter.to_string().repeat(40)
}

fn user(login: &str) -> Value {
    json!({ "id": 7, "login": login, "login_name": "", "full_name": "", "email": "" })
}

/// Signed in as sam, with an access token in the password's place.
fn sign_in() -> Option<SignInWith> {
    Some(SignInWith {
        username: "sam".to_owned(),
        secret: SECRET.to_owned(),
    })
}

fn repository(server: &Server) -> Repository {
    Repository {
        site: Site::Forgejo,
        origin: server.origin.clone(),
        owner: "harbor".to_owned(),
        name: "crane".to_owned(),
    }
}

fn start(version: &str) -> (Server, Arc<dyn Forge>) {
    let server = Server::start();
    server.on("GET", "/user", 200, user("sam"));
    server.on("GET", "/version", 200, json!({ "version": version }));
    let forge = Web.connect(&repository(&server), sign_in());
    (server, forge)
}

/// A pull request as the list and its own endpoint have it.
fn pull(number: u64, author: &str) -> Value {
    let repo = json!({
        "id": 1,
        "name": "crane",
        "full_name": "harbor/crane",
        "owner": user("harbor"),
        "default_branch": "main",
        "archived": false,
        "permissions": { "admin": false, "push": true, "pull": true },
        "allow_merge_commits": true,
        "allow_rebase": true,
        "allow_rebase_explicit": false,
        "allow_squash_merge": true,
        "allow_fast_forward_only_merge": true,
        "default_merge_style": "squash",
    });
    json!({
        "id": 1000 + number,
        "number": number,
        "user": user(author),
        "title": format!("Change {number}"),
        "body": "Why it is **good**.",
        "labels": [],
        "requested_reviewers": [],
        "requested_reviewers_teams": [],
        "state": "open",
        "draft": false,
        "is_locked": false,
        "comments": 0,
        "review_comments": 0,
        "additions": 12,
        "deletions": 3,
        "changed_files": 2,
        "mergeable": true,
        "merged": false,
        "merged_at": null,
        "merge_commit_sha": null,
        "merged_by": null,
        "base": { "label": "main", "ref": "main", "sha": hex('b'), "repo_id": 1, "repo": repo },
        "head": {
            "label": "feature/x", "ref": "feature/x", "sha": hex('a'), "repo_id": 1, "repo": repo,
        },
        "merge_base": hex('c'),
        "created_at": "2026-11-11T18:00:00+01:00",
        "updated_at": "2026-11-12T18:00:00+01:00",
        "closed_at": null,
    })
}

fn status(context: &str, status: &str, description: &str) -> Value {
    json!({
        "id": 1,
        "context": context,
        "status": status,
        "description": description,
        "target_url": "/harbor/crane/actions/runs/9/jobs/0",
        "created_at": "2026-11-12T18:10:00+01:00",
        "updated_at": "2026-11-12T18:10:00+01:00",
    })
}

fn branch(approvals: u32, contexts: &[&str]) -> Value {
    json!({
        "name": "main",
        "protected": true,
        "required_approvals": approvals,
        "enable_status_check": !contexts.is_empty(),
        "status_check_contexts": contexts,
        "user_can_push": false,
        "user_can_merge": true,
        "effective_branch_protection_name": "",
    })
}

fn review(id: u64, who: &str, state: &str, head: char, comments: u32) -> Value {
    json!({
        "id": id,
        "user": user(who),
        "team": null,
        "state": state,
        "body": "",
        "commit_id": hex(head),
        "stale": false,
        "official": true,
        "dismissed": false,
        "comments_count": comments,
        "submitted_at": "2026-11-12T10:00:00+01:00",
        "updated_at": "2026-11-12T10:00:00+01:00",
    })
}

fn code_comment(id: u64, review: u64, who: &str, position: u32, hunk: &str) -> Value {
    json!({
        "id": id,
        "body": format!("Comment {id}"),
        "user": user(who),
        "resolver": null,
        "pull_request_review_id": review,
        "created_at": format!("2026-11-12T10:00:{:02}+01:00", id % 60),
        "updated_at": "2026-11-12T12:00:00+01:00",
        "path": "src/crane arm.rs",
        "commit_id": hex('9'),
        "original_commit_id": "",
        "diff_hunk": hunk,
        "position": position,
        "original_position": 0,
        "extra_lines_count": 0,
    })
}

fn line(side: LineSide, first: u32, last: u32) -> Anchor {
    Anchor {
        path: "src/crane arm.rs".to_owned(),
        lines: Some(Lines { side, first, last }),
    }
}

/// The requests beside those that ask who the user and the server are, in the order of their paths.
fn asked(server: &Server) -> Vec<String> {
    let asked = server.asked().into_iter();
    let mut asked: Vec<String> = asked
        .filter(|request| request.at != "/user" && request.at != "/version")
        .map(|request| format!("{} {}", request.method, request.at))
        .collect();
    asked.sort_unstable();
    asked
}

#[test]
fn the_list_says_whose_turn_it_is_in_a_few_requests() {
    let (server, forge) = start(FORGEJO_17);
    let mut asks_sam = pull(5, "mira");
    asks_sam["requested_reviewers"] = json!([user("sam"), user("jonas")]);
    asks_sam["labels"] = json!([{ "id": 1, "name": "ui", "color": "eb6420" }]);
    asks_sam["head"]["repo_id"] = json!(2);
    asks_sam["head"]["repo"]["owner"] = user("mira");
    let mut refused = pull(4, "sam");
    refused["review_comments"] = json!(1);
    let mut draft = pull(3, "jonas");
    draft["title"] = json!("WIP: Greater load");
    draft["draft"] = json!(true);
    draft["mergeable"] = json!(false);
    draft["review_comments"] = json!(2);
    let mut conflicts = pull(2, "sam");
    conflicts["mergeable"] = json!(false);
    // Its branch is gone.
    conflicts["head"]["ref"] = json!("refs/pull/2/head");
    // What the server can't make out is null, and what it leaves out is nothing.
    let bare = json!({
        "number": 1,
        "head": { "ref": "x", "sha": hex('a') },
        "base": { "ref": "main", "sha": hex('b') },
    });
    let list = json!([asks_sam, refused, draft, conflicts, null, bare]);
    server.on("GET", PULLS, 200, list);
    let checks = json!({
        "state": "pending",
        "total_count": 3,
        "statuses": [
            status("test", "success", "Successful in 2m"),
            status("lint", "failure", "Failing after 3s"),
            status("docs", "pending", "Has started running"),
        ],
    });
    let head = format!("/repos/harbor/crane/commits/{}/status", hex('a'));
    server.on("GET", &head, 200, checks);
    server.on(
        "GET",
        "/repos/harbor/crane/branches/main",
        200,
        branch(2, &[]),
    );
    let reviews = json!([
        review(1, "jonas", "APPROVED", 'a', 0),
        review(2, "mira", "REQUEST_CHANGES", 'a', 0),
    ]);
    server.on("GET", &format!("{PULLS}/4/reviews"), 200, reviews);

    let pulls = forge.pulls().unwrap();

    let numbers: Vec<u64> = pulls.iter().map(|pull| pull.id.number).collect();
    assert_eq!(numbers, [5, 4, 3, 2, 1]);
    let [five, four, three, two, _] = &pulls[..] else {
        panic!("five of them");
    };
    assert_eq!(five.turn(), Turn::Yours(Why::Review));
    assert_eq!(five.source.fork.as_deref(), Some("mira"));
    let you: Vec<bool> = five.reviewers.iter().map(|one| one.person.you).collect();
    assert_eq!((you, five.author.you), (vec![true, false], false));
    assert!(four.author.you);
    assert_eq!(five.labels[0].color, Some(0xeb6420));
    assert_eq!((five.created, five.updated), (1794416400, 1794502800));
    assert_eq!((five.merging, five.unresolved), (Merging::Clean, Some(0)));
    let size = Size {
        added: 12,
        removed: 3,
        files: 2,
    };
    assert_eq!(five.size, Some(size));
    let checks = Checks {
        passed: 1,
        failed: 1,
        running: 1,
    };
    assert_eq!(five.checks, Some(checks));
    assert_eq!(four.turn(), Turn::Yours(Why::Changes));
    assert_eq!(four.approvals_missing, Some(1));
    assert_eq!(three.title, "Greater load");
    assert!(three.draft);
    // A draft is never mergeable, which says nothing of conflicts.
    assert_eq!((three.merging, three.unresolved), (Merging::Unknown, None));
    assert_eq!(two.merging, Merging::Conflicts);
    assert_eq!(two.source.name, "feature/x");

    // One list, a status for each of the newest, and reviews only where they are the user's
    // business. Seen red: `add_reviews` reads everybody's.
    let list = format!("GET {PULLS}?state=open&sort=recentupdate&page=1&limit=5");
    let asked = asked(&server);
    assert_eq!(asked.iter().filter(|at| **at == list).count(), 1);
    assert_eq!(asked.iter().filter(|at| at.contains("/status?")).count(), 5);
    let reviews: Vec<_> = asked.iter().filter(|at| at.contains("/reviews")).collect();
    assert_eq!(reviews, [&format!("GET {PULLS}/4/reviews?page=1&limit=50")]);
    // "sam" and the token, as git sends them.
    let basic = "Basic c2FtOjAxMjM0NTY3ODlhYmNkZWYtYS10b2tlbg==";
    let asked = server.asked();
    assert!(
        asked
            .iter()
            .all(|r| r.authorization.as_deref() == Some(basic))
    );
}

/// What codeberg.org's proxy says of a page that takes git too long.
const TOO_LONG: &str = "The server didn't respond in time.";

#[test]
fn a_long_list_is_handed_over_page_by_page_and_never_said_to_be_whole_when_it_isnt() {
    let (server, forge) = start(FORGEJO_17);
    let mut own = pull(2, "sam");
    own["review_comments"] = json!(1);
    let page = |numbers: std::ops::Range<u64>| -> Value {
        (numbers.rev())
            .map(|number| match number {
                2 => own.clone(),
                number => pull(number, "mira"),
            })
            .collect()
    };
    let at = |number| format!("{PULLS}?state=open&sort=recentupdate&page={number}&limit=5");
    let total = [("X-Total-Count", "13")];
    server.on_with("GET", &at(1), 200, &total, page(9..14));
    server.on_with("GET", &at(2), 200, &total, page(4..9));
    server.on_with("GET", &at(3), 200, &total, page(1..4));
    let refused = json!([review(1, "mira", "REQUEST_CHANGES", 'a', 0)]);
    server.on("GET", &format!("{PULLS}/2/reviews"), 200, refused);
    let numbers = |pulls: &[Pull]| -> Vec<u64> { pulls.iter().map(|p| p.id.number).collect() };
    let in_parts = || {
        let parts = Mutex::new(Vec::new());
        let whole = forge.pulls_in_parts(&|part| parts.lock().unwrap().push(part));
        let mut parts = parts.into_inner().unwrap();
        parts.sort_by_key(|part: &Vec<Pull>| std::cmp::Reverse(part[0].id.number));
        (parts, whole)
    };
    let all: Vec<u64> = (1..14).rev().collect();

    let (parts, whole) = in_parts();
    assert_eq!(numbers(&whole.unwrap()), all);
    let found: Vec<_> = parts.iter().map(|part| numbers(part)).collect();
    assert_eq!(found, [&all[..5], &all[5..10], &all[10..]]);
    // A part is as good as the whole: its reviews are read by then.
    assert_eq!(parts[2][1].turn(), Turn::Yours(Why::Changes));

    // Seen red: the pages that came returned as if they were all.
    server.on("GET", &at(2), 504, json!(TOO_LONG));
    server.forget();
    let (parts, whole) = in_parts();
    assert!(matches!(whole, Err(Problem::Offline(_))));
    let found: Vec<_> = parts.iter().map(|part| numbers(part)).collect();
    assert_eq!(found, [&all[..5], &all[10..]]);
    // It got a second chance, alone.
    let asked = asked(&server);
    let second = format!("GET {}", at(2));
    assert_eq!(asked.iter().filter(|at| **at == second).count(), 2);

    server.on("GET", &at(1), 504, json!(TOO_LONG));
    let (parts, whole) = in_parts();
    assert!(parts.is_empty() && matches!(whole, Err(Problem::Offline(_))));
}

/// Ends on line 12 of the new version.
const HUNK: &str = "@@ -10,2 +10,3 @@ impl Arm {\n fn lift() {\n-    old\n+    let load = weigh();\n+    pull(load);";

fn with_details(server: &Server) {
    let mut json = pull(4, "mira");
    json["review_comments"] = json!(3);
    json["requested_reviewers"] = json!([user("priya")]);
    server.on("GET", &format!("{PULLS}/4"), 200, json);
    server.on(
        "GET",
        &format!("{PULLS}/4/reviews"),
        200,
        json!([
            review(1, "sam", "REQUEST_CHANGES", '1', 2),
            review(2, "jonas", "COMMENT", 'a', 2),
            review(3, "jonas", "APPROVED", 'a', 0),
            review(4, "sam", "PENDING", 'a', 1),
            review(5, "priya", "REQUEST_REVIEW", 'a', 0),
        ]),
    );
    // On an older head: one whose line is still there further down, and one whose line is gone.
    let gone = HUNK.replace("pull(load)", "heave(load)");
    let mut resolved = code_comment(12, 1, "sam", 12, &gone);
    resolved["path"] = json!("src/hook.rs");
    resolved["resolver"] = user("mira");
    let older = json!([resolved, code_comment(11, 1, "sam", 12, HUNK)]);
    server.on("GET", &format!("{PULLS}/4/reviews/1/comments"), 200, older);
    // On this head and on the same line, which Forgejo's page keeps apart: another review.
    let mut answer = code_comment(23, 2, "mira", 7, HUNK);
    answer["body"] = json!("Done.");
    let newer = json!([answer, code_comment(22, 2, "jonas", 7, HUNK)]);
    server.on("GET", &format!("{PULLS}/4/reviews/2/comments"), 200, newer);
    // `fn hoist() {}`, and then the lines of the hunk with their line on 14.
    let file = "\n\nfn hoist() {}\n\n\n\n\n\n\n\n\nfn lift() {\n    let load = weigh();\n    pull(load);\n}\n";
    let contents = |text: &str| json!({ "type": "file", "encoding": "base64", "content": text });
    let ref_ = hex('a');
    server.on(
        "GET",
        &format!("/repos/harbor/crane/contents/src/crane%20arm.rs?ref={ref_}"),
        200,
        contents(&base64(file)),
    );
    server.on(
        "GET",
        &format!("/repos/harbor/crane/contents/src/hook.rs?ref={ref_}"),
        200,
        contents(&base64(file)),
    );
    server.on(
        "GET",
        &format!("/repos/harbor/crane/commits/{}/status", hex('a')),
        200,
        json!({
            "state": "pending",
            "total_count": 2,
            "statuses": [
                status("ci / test (pull_request)", "success", "Successful in 2m"),
                status("ci / docs (pull_request)", "pending", "Waiting to run"),
            ],
        }),
    );
    server.on(
        "GET",
        "/repos/harbor/crane/branches/main",
        200,
        branch(1, &["ci / test*", "deploy"]),
    );
    server.on(
        "GET",
        &format!("{PULLS}/4/commits"),
        200,
        json!([
            {
                "sha": hex('a'),
                "commit": {
                    "message": "Weigh the load\n\nBefore it is lifted.\n",
                    "author": { "name": "Mira", "date": "2026-11-12T17:00:00+01:00" },
                },
            },
            { "sha": hex('1'), "commit": { "message": "Lift", "author": null } },
        ]),
    );
    let event = |id: u64, kind: &str, who: &str, more: Value| {
        let mut event = json!({
            "id": id,
            "type": kind,
            "user": user(who),
            "body": "",
            "created_at": "2026-11-12T10:00:00+01:00",
            "updated_at": "2026-11-12T10:00:00+01:00",
            "old_title": "",
            "new_title": "",
            "assignee": null,
            "assignee_team": null,
            "removed_assignee": false,
            "review_id": 0,
        });
        for (name, value) in more.as_object().unwrap() {
            event[name] = value.clone();
        }
        event
    };
    let push = |forced: bool, ids: Vec<String>| json!({ "body": json!({ "is_force_push": forced, "commit_ids": ids }).to_string() });
    server.on(
        "GET",
        "/repos/harbor/crane/issues/4/timeline",
        200,
        json!([
            event(
                1,
                "pull_push",
                "mira",
                push(false, vec![hex('0'), hex('1')])
            ),
            event(2, "label", "mira", json!({ "body": "1" })),
            event(
                3,
                "change_title",
                "mira",
                json!({ "old_title": "WIP: Change 4", "new_title": "Change 4" }),
            ),
            event(
                4,
                "review_request",
                "mira",
                json!({ "assignee": user("jonas") })
            ),
            event(5, "comment", "sam", json!({ "body": "Hello" })),
            event(
                6,
                "review",
                "sam",
                json!({ "body": "Not yet.", "review_id": 1 })
            ),
            event(7, "pull_push", "mira", push(true, vec![hex('1'), hex('a')])),
            event(8, "pull_scheduled_merge", "mira", json!({})),
        ]),
    );
}

fn base64(text: &str) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let mut all = [0; 3];
        all[..chunk.len()].copy_from_slice(chunk);
        let all = u32::from_be_bytes([0, all[0], all[1], all[2]]);
        for ix in 0..4 {
            out.push(match ix <= chunk.len() {
                true => char::from(LETTERS[(all >> (18 - 6 * ix) & 63) as usize]),
                false => '=',
            });
        }
    }
    out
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
fn the_details_have_the_threads_as_forgejos_own_page_shows_them() {
    let (server, forge) = start(FORGEJO_17);
    with_details(&server);

    let details = forge.details(4).unwrap();

    let says = |thread: &Thread| -> Vec<String> {
        let comments = thread.comments.iter();
        comments
            .map(|c| format!("{}: {}", c.author.name, c.body))
            .collect()
    };
    let [older, gone, newer] = &details.threads[..] else {
        panic!("three threads: {:?}", details.threads);
    };
    // Two lines have come above it since the head it was written on. Seen red: `is_on_head` always
    // true.
    assert_eq!(older.anchor, line(LineSide::New, 14, 14));
    assert!(!older.outdated && !older.resolved);
    assert_eq!(older.commit, Some(oid('1')));
    assert!(older.comments[0].mine);
    // This one's text is nowhere, so it stays where it was: 12, as its piece of the diff counts.
    let lines = gone.anchor.lines.as_ref().unwrap();
    assert_eq!((lines.first, lines.last), (12, 12));
    assert!(gone.outdated && gone.resolved);
    // `position` is a line of the commit it was blamed on, and not of the head. Seen red: `place`
    // takes `position` over the hunk's last line.
    assert_eq!(newer.anchor, line(LineSide::New, 12, 12));
    assert!(!newer.outdated);
    assert_eq!(says(newer), ["jonas: Comment 22", "mira: Done."]);
    assert_eq!(details.pull.unresolved, Some(2));

    assert_eq!(details.body, "Why it is **good**.");
    let subjects: Vec<&str> = details.commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["Lift", "Weigh the load"]);
    let checks = details.checks.iter();
    let checks: Vec<_> = checks
        .map(|c| (c.name.as_str(), c.state, c.required))
        .collect();
    assert_eq!(
        checks,
        [
            ("ci / test (pull_request)", CheckState::Passed, true),
            ("ci / docs (pull_request)", CheckState::Waiting, false),
            // Needed, and never heard of.
            ("deploy", CheckState::Waiting, true),
        ]
    );
    let page = format!("{}/harbor/crane/actions/runs/9/jobs/0", server.origin);
    assert_eq!(details.checks[0].url.as_deref(), Some(page.as_str()));

    let pull = &details.pull;
    let reviewers = pull.reviewers.iter();
    let reviewers: Vec<_> = reviewers
        .map(|r| (r.person.name.as_str(), r.verdict))
        .collect();
    assert_eq!(
        reviewers,
        [
            ("sam", Some(Verdict::ChangesRequested)),
            ("jonas", Some(Verdict::Approved)),
            ("priya", None),
        ]
    );
    assert_eq!(pull.approvals_missing, Some(0));
    assert_eq!(pull.reviewed_at, Some(oid('1')));
    assert_eq!(pull.turn(), Turn::Yours(Why::LookAgain));
    assert!(pull.auto_merge);
    let permissions = &details.permissions;
    // The repository's default comes first, and fast-forwards aren't among Cairn's.
    let methods = [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase];
    assert_eq!(permissions.merge, methods);
    assert!(permissions.edit && permissions.delete_branch);
    assert!(!permissions.resolve, "Forgejo 17 has no way to");

    let sam = || details.threads[0].comments[0].author.clone();
    let what: Vec<&Happened> = details.timeline.iter().map(|event| &event.what).collect();
    let [pushed, ready, asked, said, reviewed, forced] = what[..] else {
        panic!("six events: {what:?}");
    };
    let two = Happened::Pushed {
        commits: 2,
        head: oid('1'),
    };
    assert_eq!(*pushed, two);
    assert_eq!(*ready, Happened::ReadyForReview);
    assert!(matches!(asked, Happened::AskedForReview(who) if who.name == "jonas"));
    let comment = Comment {
        id: "5".to_owned(),
        author: sam(),
        body: "Hello".to_owned(),
        when: 1794474000,
        edited: false,
        mine: true,
    };
    assert_eq!(*said, Happened::Commented(comment));
    let review = Happened::Reviewed {
        verdict: Verdict::ChangesRequested,
        body: "Not yet.".to_owned(),
        commit: Some(oid('1')),
    };
    assert_eq!(*reviewed, review);
    let force = Happened::ForcePushed {
        from: Some(oid('1')),
        to: oid('a'),
    };
    assert_eq!(*forced, force);
    let others = ["jonas", "mira", "priya"].map(|name| (name, false));
    let everybody: Vec<_> = others.into_iter().chain([("sam", true)]).collect();
    assert_eq!(people(&details), everybody);
}

#[test]
fn threads_that_cant_be_read_are_a_problem_and_never_none() {
    let (server, forge) = start(FORGEJO_17);
    with_details(&server);
    let scope = json!({ "message": "token does not have at least one of required scope(s)" });
    server.on("GET", &format!("{PULLS}/4/reviews/2/comments"), 403, scope);
    // Seen red: `read_threads` takes them for none.
    assert!(matches!(forge.details(4), Err(Problem::Forbidden(Some(_)))));
}

#[test]
fn a_review_goes_out_whole_with_its_comments_on_lines_of_the_files() {
    let review = |forge: &Arc<dyn Forge>| {
        let draft = |anchor, body: &str| Draft {
            anchor,
            body: body.to_owned(),
        };
        let whole_file = Anchor {
            path: "README".to_owned(),
            lines: None,
        };
        let change = Change::Review {
            verdict: Verdict::ChangesRequested,
            body: "Nearly.".to_owned(),
            drafts: vec![
                draft(line(LineSide::New, 12, 12), "One"),
                draft(line(LineSide::Old, 5, 5), "Two"),
                draft(line(LineSide::New, 20, 23), "Three"),
                draft(whole_file, "Four"),
            ],
            head: oid('a'),
        };
        forge.change(4, &change).unwrap();
    };
    let at = format!("{PULLS}/4/reviews");
    let path = "src/crane arm.rs";
    let sent = |version| {
        let (server, forge) = start(version);
        server.on("POST", &at, 200, json!({ "id": 9 }));
        review(&forge);
        server.sent("POST", &at).remove(0)
    };
    let one = json!({ "path": path, "body": "One", "new_position": 12, "old_position": 0 });
    let two = json!({ "path": path, "body": "Two", "new_position": 0, "old_position": 5 });

    let forgejo = sent(FORGEJO_17);
    // From the first line on, as many more.
    let three = json!({
        "path": path, "body": "Three", "new_position": 20, "old_position": 0,
        "extra_lines_count": 3,
    });
    assert_eq!(
        forgejo,
        json!({
            "event": "REQUEST_CHANGES",
            "body": "Nearly.\n\nOn `README`:\n\nFour",
            "commit_id": hex('a'),
            "comments": [one, two, three],
        })
    );
    // Before 16 a comment is on one line, so the words have to say which others.
    let three = json!({
        "path": path, "body": "Lines 20 to 23:\n\nThree", "new_position": 23, "old_position": 0,
    });
    assert_eq!(sent("15.0.15+gitea-1.22.0")["comments"][2], three);
    let three = json!({
        "path": path, "body": "Three", "start_line": 20, "line": 23, "side": "RIGHT",
    });
    assert_eq!(sent("28.5.0")["comments"][2], three);
}

#[test]
fn a_review_without_a_word_is_refused_before_it_is_sent() {
    let (server, forge) = start(FORGEJO_17);
    for verdict in [Verdict::ChangesRequested, Verdict::Commented] {
        let empty = Change::Review {
            verdict,
            body: " ".to_owned(),
            drafts: Vec::new(),
            head: oid('a'),
        };
        assert!(matches!(forge.change(4, &empty), Err(Problem::Refused(_))));
    }
    assert_eq!(asked(&server), [""; 0]);
    // The control: an approval needs none.
    server.on(
        "POST",
        &format!("{PULLS}/4/reviews"),
        200,
        json!({ "id": 9 }),
    );
    let approval = Change::Review {
        verdict: Verdict::Approved,
        body: String::new(),
        drafts: Vec::new(),
        head: oid('a'),
    };
    forge.change(4, &approval).unwrap();
}

/// The id of the last thread, which is on line 12 of the head and which the API calls line 7.
fn a_thread(server: &Server, forge: &Arc<dyn Forge>) -> String {
    with_details(server);
    let thread = forge.details(4).unwrap().threads.pop().unwrap().id;
    server.forget();
    thread
}

#[test]
fn an_answer_joins_the_review_of_its_thread() {
    let (server, forge) = start(FORGEJO_17);
    let thread = a_thread(&server, &forge);
    let reply = Change::Reply {
        thread,
        body: "Thanks".to_owned(),
    };
    let at = format!("{PULLS}/4/reviews/2/comments");
    server.on("POST", &at, 200, code_comment(24, 2, "sam", 7, HUNK));
    forge.change(4, &reply).unwrap();
    // Exactly the first comment's place, or the server begins another thread. Seen red:
    // `reply` sends no `new_position`.
    let sent = json!({
        "path": "src/crane arm.rs", "body": "Thanks", "new_position": 7, "old_position": 0,
        "extra_lines_count": 0,
    });
    assert_eq!(server.sent("POST", &at), [sent]);

    let (server, forge) = start(FORGEJO_18);
    a_thread(&server, &forge);
    let at = format!("{PULLS}/4/comments/22/replies");
    server.on("POST", &at, 201, code_comment(24, 2, "sam", 7, HUNK));
    forge.change(4, &reply).unwrap();
    assert_eq!(server.sent("POST", &at), [json!({ "body": "Thanks" })]);
}

#[test]
fn a_thread_is_resolved_where_the_api_can() {
    let (server, forge) = start(FORGEJO_17);
    let thread = a_thread(&server, &forge);
    let resolve = |resolved| Change::Resolve {
        thread: thread.clone(),
        resolved,
    };
    let refused = forge.change(4, &resolve(true));
    assert!(matches!(refused, Err(Problem::Unsupported(_))));
    assert_eq!(asked(&server), [""; 0]);

    let (server, forge) = start(FORGEJO_18);
    with_details(&server);
    assert!(forge.details(4).unwrap().permissions.resolve);
    server.forget();
    for (resolved, what) in [(true, "resolve"), (false, "unresolve")] {
        let at = format!("{PULLS}/comments/22/{what}");
        server.on("POST", &at, 200, code_comment(22, 2, "jonas", 7, HUNK));
        forge.change(4, &resolve(resolved)).unwrap();
        assert_eq!(server.sent("POST", &at).len(), 1);
    }
}

#[test]
fn newer_gitea_says_itself_where_its_threads_are() {
    let (server, forge) = start("28.5.0");
    with_details(&server);
    let comment = |id: u64, began: u64, now: Value| {
        let mut comment = code_comment(id, 1, "jonas", 7, HUNK);
        comment["line"] = now;
        comment["side"] = json!("LEFT");
        comment["start_line"] = json!(null);
        comment["original_line"] = json!(8);
        comment["original_commit_id"] = json!(hex('1'));
        comment["in_reply_to_id"] = json!(began);
        comment
    };
    let comments = json!([
        comment(31, 0, json!(9)),
        comment(32, 0, json!(null)),
        comment(33, 31, json!(9)),
    ]);
    server.on("GET", &format!("{PULLS}/4/comments"), 200, comments);
    let threads = forge.details(4).unwrap().threads;
    let found: Vec<_> = (threads.iter())
        .map(|thread| {
            (
                thread.anchor.clone(),
                thread.outdated,
                thread.comments.len(),
            )
        })
        .collect();
    let old = |at| line(LineSide::Old, at, at);
    assert_eq!(found, [(old(9), false, 2), (old(8), true, 1)]);
}

#[test]
fn a_comment_on_the_change_is_deleted_in_its_review_and_edited_with_the_plain_ones() {
    let (server, forge) = start(FORGEJO_17);
    with_details(&server);
    let comment = forge.details(4).unwrap().threads[0].comments[0].id.clone();
    let delete = |comment: &str| Change::DeleteComment {
        comment: comment.to_owned(),
    };
    let in_review = format!("{PULLS}/4/reviews/1/comments/11");
    let plain = "/repos/harbor/crane/issues/comments";
    server.on("DELETE", &in_review, 204, Value::Null);
    server.on("DELETE", &format!("{plain}/5"), 204, Value::Null);
    let edited = json!({ "id": 11, "body": "Better" });
    server.on("PATCH", &format!("{plain}/11"), 200, edited);
    server.forget();
    let edit = Change::EditComment {
        comment: comment.clone(),
        body: "Better".to_owned(),
    };
    forge.change(4, &edit).unwrap();
    forge.change(4, &delete(&comment)).unwrap();
    forge.change(4, &delete("5")).unwrap();
    // Seen red: `delete_comment` sends both to the plain ones, which delete nothing on the change.
    assert_eq!(
        asked(&server),
        [
            format!("DELETE {plain}/5"),
            format!("DELETE {in_review}"),
            format!("PATCH {plain}/11"),
        ]
    );
}

fn merge(message: Option<&str>) -> Change {
    Change::Merge {
        method: MergeMethod::Squash,
        message: message.map(str::to_owned),
        delete_branch: true,
        head: oid('a'),
    }
}

#[test]
fn a_merge_names_the_head_the_user_saw() {
    let (server, forge) = start(FORGEJO_17);
    let at = format!("{PULLS}/4/merge");
    server.on("POST", &at, 200, Value::Null);
    let message = "Weigh the load (#4)\n\nBefore it is lifted.";
    forge.change(4, &merge(Some(message))).unwrap();
    forge.change(4, &merge(None)).unwrap();
    let plain = json!({
        "Do": "squash",
        "head_commit_id": hex('a'),
        "delete_branch_after_merge": true,
    });
    let mut worded = plain.clone();
    worded["MergeTitleField"] = json!("Weigh the load (#4)");
    worded["MergeMessageField"] = json!("Before it is lifted.");
    // Seen red: `head_commit_id` left out.
    assert_eq!(server.sent("POST", &at), [worded, plain]);
}

#[test]
fn a_merge_that_fails_says_what_has_happened_to_the_pull_request() {
    let (server, forge) = start(FORGEJO_17);
    let refused = |status, body: Value, now: Value| {
        server.on("POST", &format!("{PULLS}/4/merge"), status, body);
        server.on("GET", &format!("{PULLS}/4"), 200, now);
        forge.change(4, &merge(None)).unwrap_err()
    };
    let message = |text: &str| json!({ "message": text, "url": "" });
    let same = || pull(4, "mira");
    let with = |name: &str, value: Value| {
        let mut json = same();
        json[name] = value;
        json
    };
    let mut pushed = same();
    pushed["head"]["sha"] = json!(hex('d'));

    // Seen red: `merge` returns the problem as it came.
    let moved = refused(409, message("head out of date"), pushed);
    let why = |why: &str| Problem::Conflict(Some(why.to_owned()));
    assert_eq!(moved, why("somebody has pushed to it"));
    let done = refused(405, message(""), with("merged", json!(true)));
    assert_eq!(done, why("somebody has merged it already"));
    // A conflict's answer has none of the fields an error has.
    let conflict = json!({ "Style": "squash", "StdOut": "CONFLICT", "StdErr": "", "Err": {} });
    let conflict = refused(409, conflict, same());
    let said = |said: &str| Problem::Refused(said.to_owned());
    assert_eq!(conflict, said("It conflicts with main"));
    let rules = refused(405, message("Not enough approvals"), same());
    assert_eq!(rules, said("Not enough approvals"));
    let kept = refused(
        403,
        message("the head branch is protected"),
        with("merged", json!(true)),
    );
    let still = "It is merged, but its branch is still there: the head branch is protected";
    assert_eq!(kept, said(still));
}

#[test]
fn a_draft_is_a_prefix_of_the_title_that_nobody_sees() {
    let (server, forge) = start(FORGEJO_17);
    let at = format!("{PULLS}/4");
    let titled = |title: &str, draft: bool| {
        let mut json = pull(4, "sam");
        json["title"] = json!(title);
        json["draft"] = json!(draft);
        json
    };
    server.on("GET", &at, 200, titled("[WIP] Lift", true));
    server.on("PATCH", &at, 201, titled("Lift", false));
    let edit = Change::Edit {
        title: "Hoist".to_owned(),
        body: String::new(),
    };
    forge.change(4, &edit).unwrap();
    forge.change(4, &Change::SetDraft(false)).unwrap();
    server.on("GET", &at, 200, titled("Lift", false));
    server.on("PATCH", &at, 201, titled("WIP: Lift", true));
    forge.change(4, &Change::SetDraft(true)).unwrap();
    assert_eq!(
        server.sent("PATCH", &at),
        [
            json!({ "title": "[WIP] Hoist", "body": "" }),
            json!({ "title": "Lift" }),
            json!({ "title": "WIP: Lift" }),
        ]
    );

    // A server whose owner took the usual prefix away gets its title back.
    server.forget();
    server.on("PATCH", &at, 201, titled("WIP: Lift", false));
    let unknown = forge.change(4, &Change::SetDraft(true));
    assert!(matches!(unknown, Err(Problem::Unsupported(_))));
    let titles = server.sent("PATCH", &at);
    assert_eq!(titles.last(), Some(&json!({ "title": "Lift" })));
}

#[test]
fn opening_one_asks_its_reviewers_and_says_its_number() {
    let (server, forge) = start(FORGEJO_17);
    let person = |name: &str, team| Person {
        id: name.to_owned(),
        name: name.to_owned(),
        team,
        you: false,
    };
    let new = NewPull {
        title: "Lift".to_owned(),
        body: "All of it".to_owned(),
        source: "feature/x".to_owned(),
        target: "main".to_owned(),
        draft: true,
        reviewers: vec![person("mira", false), person("riggers", true)],
    };
    server.on("POST", PULLS, 201, pull(6, "sam"));
    // Nobody may ask for these two. The pull request is open all the same.
    let asking = format!("{PULLS}/6/requested_reviewers");
    let no = json!({ "message": "can't be a reviewer" });
    server.on("POST", &asking, 422, no);
    assert_eq!(forge.open(&new), Ok(6));
    let opened = json!({
        "title": "WIP: Lift", "body": "All of it", "head": "feature/x", "base": "main",
    });
    assert_eq!(server.sent("POST", PULLS), [opened]);
    let both = json!({ "reviewers": ["mira"], "team_reviewers": ["riggers"] });
    assert_eq!(server.sent("POST", &asking)[0], both);

    let message = "pull request already exists for these targets [id: 1, issue_id: 6]";
    server.on("POST", PULLS, 409, json!({ "message": message }));
    let twice = "There is a pull request from feature/x into main already";
    assert_eq!(forge.open(&new), Err(Problem::Refused(twice.to_owned())));
}

#[test]
fn the_choices_are_the_people_and_teams_that_can_review_without_the_user() {
    let (server, forge) = start(FORGEJO_17);
    let at = |rest: &str| format!("/repos/harbor/crane{rest}");
    server.on("GET", &at(""), 200, json!({ "default_branch": "trunk" }));
    let people = json!([user("mira"), user("sam")]);
    server.on("GET", &at("/reviewers"), 200, people);
    server.on(
        "GET",
        &at("/teams"),
        200,
        json!([{ "id": 3, "name": "riggers" }]),
    );
    let names = |choices: &Choices| -> Vec<String> {
        let all = choices.reviewers.iter();
        all.map(|who| format!("{} {}", who.name, who.team))
            .collect()
    };
    let choices = forge.choices().unwrap();
    assert_eq!(choices.default_branch, "trunk");
    assert_eq!(names(&choices), ["mira false", "riggers true"]);

    server.on("GET", &at("/reviewers"), 404, json!({ "message": "" }));
    server.on("GET", &at("/assignees"), 200, json!([user("jonas")]));
    // A repository of a person's has no teams.
    let no = json!({ "message": "repo is not owned by an organization" });
    server.on("GET", &at("/teams"), 405, no);
    assert_eq!(names(&forge.choices().unwrap()), ["jonas false"]);
}

#[test]
fn a_token_that_may_not_ask_for_its_owner_is_the_user_git_signs_in_as() {
    let (server, forge) = start(FORGEJO_17);
    let scope = "token does not have at least one of required scope(s): [read:user]";
    server.on("GET", "/user", 403, json!({ "message": scope }));
    server.on("GET", PULLS, 200, json!([pull(1, "Sam"), pull(2, "mira")]));
    let pulls = forge.pulls().unwrap();
    // Seen red: `is_me` compares capitals.
    assert_eq!([pulls[0].mine, pulls[1].mine], [true, false]);
}

#[test]
fn a_public_repository_is_read_without_signing_in() {
    let (server, _) = start(FORGEJO_17);
    with_details(&server);
    let forge = Web.connect(&repository(&server), None);
    let details = forge.details(4).unwrap();
    assert_eq!(details.permissions, Permissions::default());
    assert_eq!(details.threads.len(), 3);
    let asked = server.asked();
    assert!(asked.iter().all(|request| request.authorization.is_none()));
    assert!(asked.iter().all(|request| request.at != "/user"));
}

#[test]
fn a_refusal_says_why_and_never_with_what_the_user_signed_in() {
    let (server, forge) = start(FORGEJO_17);
    let mut said = Vec::new();
    let mut refused = |status, headers: &[(&'static str, &str)], message: &str| {
        server.on_with("GET", PULLS, status, headers, json!({ "message": message }));
        let problem = forge.pulls().unwrap_err();
        said.push(format!("{problem} {problem:?}"));
        problem
    };
    let otp = "invalid provided OTP";
    let two_factor = Problem::SignIn(Some(otp.to_owned()));
    assert_eq!(refused(401, &[], otp), two_factor);
    let reset = [("X-RateLimit-Reset", "1794502800")];
    let limited = Problem::Limited {
        until: Some(1794502800),
    };
    assert_eq!(refused(429, &reset, "slow down"), limited);
    let scope = "token does not have at least one of required scope(s): [read:repository]";
    let forbidden = Problem::Forbidden(Some(scope.to_owned()));
    assert_eq!(refused(403, &[], scope), forbidden);
    assert_eq!(refused(404, &[], "gone"), Problem::NotFound);
    assert!(said.iter().all(|said| !said.contains(SECRET)));

    // Nobody listens there any more.
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut nowhere = repository(&server);
    nowhere.origin = format!("http://{}", gone.local_addr().unwrap());
    drop(gone);
    let offline = Web.connect(&nowhere, sign_in()).pulls();
    assert!(matches!(offline, Err(Problem::Offline(_))));
}
