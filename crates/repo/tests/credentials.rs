//! No Snapshot ever shows what signs in to a remote, wherever it came from.

mod common;

use cairn_repo::{Intent, JobKind, JobState, LocalWrite};
use common::sandbox::{Sandbox, Session};

const URL: &str = "https://ada:s3cret@127.0.0.1:1/r.git";
const SHOWN: &str = "https://127.0.0.1:1/r.git";

fn assert_nothing_shows(session: &Session) {
    for snapshot in &session.seen.all {
        let shown = format!("{snapshot:?}");
        assert!(!shown.contains("s3cret"), "{shown}");
    }
}

#[test]
fn a_remotes_password_reaches_git_and_no_snapshot() {
    let sandbox = Sandbox::new();
    let mut session = Session::open(&sandbox.repo);
    let name = || "origin".to_owned();
    let add = |url: &str| LocalWrite::AddRemote {
        name: name(),
        url: url.to_owned(),
    };

    let job = session.send(Intent::Write(add(URL)));
    assert_eq!(job.kind, JobKind::Write(add(SHOWN)));
    assert_eq!(sandbox.git(&["config", "remote.origin.url"]), URL);
    let state = session.state_where("the remote", |s| !s.remotes.is_empty());
    assert_eq!(state.remotes[0].url, SHOWN);
    assert!(state.remotes[0].hides_sign_in);

    // Refused by git, for a remote it doesn't have.
    let set = |url: &str| LocalWrite::SetRemoteUrl {
        name: "nameless".to_owned(),
        url: url.to_owned(),
    };
    let job = session.send(Intent::Write(set(URL)));
    assert_eq!(job.kind, JobKind::Write(set(SHOWN)));
    assert!(matches!(job.state, JobState::Done(Err(_))), "{job:?}");

    // Nobody listens there, which git reports with the URL.
    let job = session.send(Intent::Fetch);
    let JobState::Done(Err(error)) = &job.state else {
        panic!("{job:?}");
    };
    assert!(error.contains("127.0.0.1:1"), "{error}");
    assert_nothing_shows(&session);
}

#[test]
fn what_a_hook_says_of_a_url_shows_no_password() {
    let sandbox = Sandbox::new();
    std::fs::create_dir_all(sandbox.repo.join(".git/hooks")).unwrap();
    let hook = sandbox.repo.join(".git/hooks/pre-commit");
    // In two pieces, the first of which ends inside the password.
    std::fs::write(
        &hook,
        "#!/bin/sh\nprintf 'pushing to https://ada:s3cret' >&2\nsleep 0.3\n\
         echo '@example.invalid/r.git' >&2\nexit 1\n",
    )
    .unwrap();
    common::make_executable(&hook);
    let mut session = Session::open(&sandbox.repo);
    sandbox.write("file.txt", "two\n");
    session.succeeds(LocalWrite::StageAll);

    let error = session.fails(LocalWrite::Commit(cairn_repo::CommitRequest {
        message: "two".to_owned(),
        ..Default::default()
    }));

    assert_eq!(error, "pushing to https://example.invalid/r.git\n");
    assert_nothing_shows(&session);
}
