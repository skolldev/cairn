//! Who commits: whether anyone is named, and naming them, here or for every repository.

mod common;

use std::path::Path;

use cairn_repo::{LocalWrite, RepoState};
use common::sandbox::{Sandbox, Session};

/// The state an Open of `repo` reads.
fn state_of(repo: &Path) -> RepoState {
    Session::open(repo).state_where("a state", |_| true)
}

#[test]
fn an_identity_can_be_set_and_its_absence_is_told() {
    for options in [&[][..], &["--object-format=sha256"]] {
        let sandbox = Sandbox::init(options);
        sandbox.git(&["config", "--remove-section", "user"]);
        sandbox.git(&["config", "user.email", "someone@cairn.invalid"]);
        let mut session = Session::open(&sandbox.repo);
        let state = session.state_where("no name", |s| s.user_name.is_none());
        assert!(!state.has_identity);
        // Only for one of the two git needs, and then for both.
        sandbox.git(&["config", "author.name", "Ada"]);
        assert!(!state_of(&sandbox.repo).has_identity);
        sandbox.git(&["config", "committer.name", "Grace"]);
        assert!(state_of(&sandbox.repo).has_identity);
        sandbox.git(&["config", "--remove-section", "author"]);
        sandbox.git(&["config", "--remove-section", "committer"]);

        sandbox.git(&["config", "--add", "user.email", "twice@cairn.invalid"]);
        let set = |name: &str, email: &str| LocalWrite::SetIdentity {
            name: name.to_owned(),
            email: email.to_owned(),
            global: false,
        };
        let error = session.fails(set(" <> ", "ada@cairn.invalid"));
        assert!(error.contains("needs a name"), "{error}");
        session.succeeds(set("-Ada Lovelace ", "ada@cairn.invalid"));
        let state = session.state_where("Ada", |s| {
            // A read between the two writes has only the name.
            s.user_email.as_deref() == Some("ada@cairn.invalid")
        });
        assert!(state.has_identity);
        assert_eq!(state.user_name.as_deref(), Some("-Ada Lovelace"));
        sandbox.write("file.txt", "one\n");
        session.succeeds(LocalWrite::StageAll);
        session.succeeds(LocalWrite::Commit(cairn_repo::CommitRequest {
            message: "one".to_owned(),
            ..Default::default()
        }));
        assert_eq!(
            sandbox.git(&["log", "-1", "--format=%an <%ae>"]),
            "-Ada Lovelace <ada@cairn.invalid>"
        );
    }

    // For every repository of the user's: theirs is the only thing this test changes for others,
    // so it stays the only one in this file.
    let sandbox = Sandbox::empty();
    sandbox.git(&["config", "--remove-section", "user"]);
    let mut session = Session::open(&sandbox.repo);
    session.succeeds(LocalWrite::SetIdentity {
        name: "Grace".to_owned(),
        email: "grace@cairn.invalid".to_owned(),
        global: true,
    });
    session.state_where("Grace", |s| s.user_name.as_deref() == Some("Grace"));
    let other = Sandbox::empty();
    other.git(&["config", "--remove-section", "user"]);
    assert!(state_of(&other.repo).has_identity);
}
