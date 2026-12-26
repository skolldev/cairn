//! Servers that break off, go on for ever, lead elsewhere or say nonsense: what every forge's
//! adapter has in common with the others.

// It keeps more than is looked at here.
#[allow(dead_code)]
#[path = "common/github.rs"]
mod server;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use cairn_forge::*;
use serde_json::{Value, json};
use server::{Answer, Request, Server};

const SECRET: &str = "gho_not-a-real-token-only-for-tests";
const SITES: [Site; 3] = [Site::GitHub, Site::AzureDevOps, Site::Forgejo];

fn connect(site: Site, origin: &str) -> Arc<dyn Forge> {
    let repository = Repository {
        site,
        origin: origin.to_owned(),
        owner: "acme/shop".to_owned(),
        name: "tool".to_owned(),
    };
    let with = SignInWith {
        username: "ada".to_owned(),
        secret: SECRET.to_owned(),
    };
    Web.connect(&repository, Some(with))
}

/// A server that reads every request and hangs up, or says this first. Counts the changes.
fn breaks_off(with: &'static str) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(Mutex::new(0));
    let counted = count.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut length, mut line) = (0, String::new());
            let _ = reader.read_line(&mut line);
            let changes = !line.starts_with("GET");
            while line.trim_end() != "" {
                line.clear();
                let _ = reader.read_line(&mut line);
                if let Some(own) = line.to_lowercase().strip_prefix("content-length: ") {
                    length = own.trim().parse().unwrap();
                }
            }
            let _ = reader.read_exact(&mut vec![0; length]);
            *counted.lock().unwrap() += usize::from(changes);
            let _ = stream.write_all(with.as_bytes());
        }
    });
    (origin, count)
}

#[test]
fn a_comment_whose_answer_is_lost_is_not_sent_again_and_the_user_is_told() {
    let gave_up = "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let half = "HTTP/1.1 201 Created\r\nContent-Length: 900\r\nConnection: close\r\n\r\n{\"id\"";
    for site in SITES {
        for with in ["", gave_up, half] {
            let (origin, count) = breaks_off(with);
            let forge = connect(site, &origin);
            let said = forge.change(7, &Change::Comment("Hello".to_owned()));
            let Err(Problem::Offline(said)) = said else {
                panic!("{site:?}: {said:?}");
            };
            // Seen red: it only said that the connection was closed, which reads as "not sent".
            assert!(said.contains("may have gone through"), "{site:?}: {said}");
            assert_eq!(*count.lock().unwrap(), 1, "{site:?}");
            // To read is no change, whichever way it is asked.
            let read = forge.pulls().unwrap_err().to_string();
            assert!(!read.contains("may have gone through"), "{site:?}: {read}");
        }
        // Nobody is there to have got it.
        let gone = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", gone.local_addr().unwrap());
        drop(gone);
        let said = connect(site, &origin).change(7, &Change::Close);
        let said = said.unwrap_err().to_string();
        assert!(!said.contains("may have gone through"), "{site:?}: {said}");
    }
}

/// GitHub's people, and for its teams what `teams` says.
fn choices(teams: impl Fn(&Request) -> Answer + Send + Sync + 'static) -> Server {
    Server::start(move |request| match request.path.contains("/teams") {
        true => teams(request),
        false => Answer::new(
            200,
            json!({ "data": { "repository": {
                "defaultBranchRef": { "name": "main" }, "assignableUsers": { "nodes": [] },
            } } }),
        ),
    })
}

#[test]
fn no_page_and_no_redirect_leads_to_another_host() {
    let elsewhere =
        Server::start(|_| Answer::new(200, json!([{ "slug": "evil", "name": "Evil" }])));
    let at = format!("{}/teams?page=2", elsewhere.origin);
    let (next, moved) = (format!("<{at}>; rel=\"next\""), at.clone());
    let paged = choices(move |_| {
        Answer::new(200, json!([{ "slug": "core", "name": "Core" }])).header("Link", next.clone())
    });
    let redirected = choices(move |_| Answer::new(307, Value::Null).header("Location", &*moved));
    for server in [&paged, &redirected] {
        let choices = connect(Site::GitHub, &server.origin).choices().unwrap();
        assert!(choices.reviewers.iter().all(|who| who.name != "Evil"));
    }
    // A change, with all that is said in it, goes nowhere else either.
    let to = at.clone();
    let server = Server::start(move |_| Answer::new(307, Value::Null).header("Location", &*to));
    for site in SITES {
        let sent = connect(site, &server.origin).change(7, &Change::Comment("A secret".to_owned()));
        assert!(sent.is_err(), "{site:?}");
    }
    // Seen red: the next page asked for there, if without the sign-in.
    assert_eq!(elsewhere.seen().len(), 0);
}

#[test]
fn pages_that_go_on_for_ever_come_to_an_end() {
    let origin = Arc::new(Mutex::new(String::new()));
    let own = origin.clone();
    let server = choices(move |request| {
        let next = format!("<{}{}>; rel=\"next\"", own.lock().unwrap(), request.path);
        Answer::new(200, json!([])).header("Link", next)
    });
    origin.lock().unwrap().clone_from(&server.origin);
    let forge = connect(Site::GitHub, &server.origin);
    assert!(forge.choices().unwrap().reviewers.is_empty());
    let teams = server.seen();
    let teams = teams.iter().filter(|asked| asked.path.contains("/teams"));
    // Seen red: an empty page followed, which never ended.
    assert_eq!(teams.count(), 1);
}

/// Every shape of answer that isn't the one expected. None may panic, and none may pass for a list
/// or for a change that was made.
#[test]
fn nonsense_is_a_problem_and_never_a_panic() {
    let huge = json!({ "message": "no ".repeat(20_000) });
    let numbers = json!({ "data": { "repository": { "pullRequests": { "nodes": [
        { "number": u64::MAX, "headRefName": "a", "headRefOid": "é".repeat(20), "baseRefName": 3 },
        [], 7, "x", { "statusCheckRollup": [1] },
    ] } } } });
    let nonsense = [
        json!([]),
        json!([[], null, 1]),
        json!({}),
        json!("fine"),
        json!(1e300),
        json!({ "data": [], "errors": {}, "value": {} }),
        json!({ "data": { "repository": [] }, "errors": [3], "value": [3, null, {}] }),
        numbers,
        huge,
    ];
    for status in [200, 201, 400, 403, 418, 500] {
        for body in &nonsense {
            let body = body.clone();
            let server = Server::start(move |_| Answer::new(status, body.clone()));
            for site in SITES {
                let forge = connect(site, &server.origin);
                let head = cairn_core::Oid::from_hex("a".repeat(40));
                let review = Change::Review {
                    verdict: Verdict::Approved,
                    body: "Good".to_owned(),
                    drafts: vec![Draft {
                        anchor: Anchor {
                            path: "a b/#1?.rs".to_owned(),
                            lines: None,
                        },
                        body: "Why?".to_owned(),
                    }],
                    head,
                };
                let said = [
                    forge.pulls().map(|_| ()),
                    forge.details(7).map(|_| ()),
                    forge.choices().map(|_| ()),
                    forge.change(7, &Change::Close),
                    forge.change(7, &Change::SetDraft(true)),
                    forge.change(7, &review),
                    forge.change(u64::MAX, &Change::Comment("Hello".to_owned())),
                ];
                for problem in said.into_iter().filter_map(Result::err) {
                    let said = format!("{problem} {problem:?}");
                    assert!(!said.contains(SECRET));
                    // Seen red: sixty thousand letters handed to a notification.
                    assert!(said.len() < 3000, "{} bytes", said.len());
                }
            }
        }
    }
}

#[test]
fn a_change_that_github_says_nothing_of_was_not_made() {
    let server = Server::start(|_| Answer::new(200, json!({})));
    let resolve = Change::Resolve {
        thread: "PRRT_1".to_owned(),
        resolved: true,
    };
    let said = connect(Site::GitHub, &server.origin).change(7, &resolve);
    assert!(matches!(said, Err(Problem::Broken(_))));
}

/// What a limit says of when it is over, in the ways that servers have.
#[test]
fn a_limit_is_over_when_it_says_and_never_in_a_year() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.unwrap().as_secs() as i64;
    let reset = (now + 60).to_string();
    for (header, value, within) in [
        ("Retry-After", "30".to_owned(), Some(30)),
        ("X-RateLimit-Reset", reset, Some(60)),
        ("Retry-After", i64::MAX.to_string(), None),
        ("X-RateLimit-Reset", i64::MAX.to_string(), None),
        (
            "Retry-After",
            "Fri, 31 Dec 1999 23:59:59 GMT".to_owned(),
            None,
        ),
    ] {
        let said = value.clone();
        let server =
            Server::start(move |_| Answer::new(429, Value::Null).header(header, said.clone()));
        let problem = connect(Site::Forgejo, &server.origin).pulls().unwrap_err();
        let Problem::Limited { until } = problem else {
            panic!("{problem:?}");
        };
        let near = |at: i64| within.is_some_and(|within| (at - now - within).abs() < 10);
        assert!(
            until.map_or(within.is_none(), near),
            "{header}: {value}: {until:?}"
        );
    }
}
