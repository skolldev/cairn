//! What a pull request of a branch would bring, against real git.

mod common;

use cairn_repo::{Oid, first_text, outgoing};
use common::{git, tip};

fn commit(repo: &std::path::Path, message: &str) -> Oid {
    git(repo, &["commit", "--quiet", "--allow-empty", "-m", message]);
    tip(repo, "HEAD")
}

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "--quiet", "--initial-branch=main"]);
    dir
}

#[test]
fn the_commits_of_a_branch_come_oldest_first_with_the_rest_of_their_messages() {
    let dir = repository();
    let repo = dir.path();
    commit(repo, "base");
    git(repo, &["switch", "--quiet", "-c", "topic"]);
    let one = commit(repo, "one");
    let two = commit(repo, "two\n\nBecause of this.\n\n- and that");
    git(repo, &["switch", "--quiet", "main"]);
    let main = commit(repo, "only on main");

    let found = outgoing(repo, &main, &two, 10).unwrap();
    let told: Vec<_> = (found.commits.iter())
        .map(|c| (&c.summary.id, c.summary.subject.as_str(), c.body.as_str()))
        .collect();
    assert_eq!(
        told,
        [
            (&one, "one", ""),
            (&two, "two", "Because of this.\n\n- and that"),
        ]
    );
    assert!(!found.more);

    let newest = outgoing(repo, &main, &two, 1).unwrap();
    assert_eq!(newest.commits.len(), 1);
    assert_eq!(newest.commits[0].summary.id, two);
    assert!(newest.more);
    assert!(outgoing(repo, &two, &two, 10).unwrap().commits.is_empty());
}

#[test]
fn a_template_is_found_whatever_its_case_and_in_head_when_the_folder_has_none() {
    let dir = repository();
    let repo = dir.path();
    let wanted = [
        ".github/pull_request_template.md".to_owned(),
        "pull_request_template.md".to_owned(),
    ];
    commit(repo, "base");
    assert_eq!(first_text(repo, &wanted), None);

    let own = repo.join(".github/PULL_REQUEST_TEMPLATE.md");
    std::fs::create_dir(repo.join(".github")).unwrap();
    std::fs::write(&own, "committed\n").unwrap();
    git(repo, &["add", "-A"]);
    commit(repo, "a template");
    std::fs::write(&own, "changed\n").unwrap();
    assert_eq!(first_text(repo, &wanted).as_deref(), Some("changed\n"));
    std::fs::remove_file(&own).unwrap();
    assert_eq!(first_text(repo, &wanted).as_deref(), Some("committed\n"));
}

#[cfg(unix)]
#[test]
fn a_template_that_links_out_of_the_repository_isnt_read() {
    let dir = repository();
    let repo = dir.path();
    let secret = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(secret.path(), "secret\n").unwrap();
    std::os::unix::fs::symlink(secret.path(), repo.join("pull_request_template.md")).unwrap();
    commit(repo, "base");
    // Seen red: `std::fs::metadata` follows the link, and the text would be published.
    assert_eq!(
        first_text(repo, &["pull_request_template.md".to_owned()]),
        None
    );
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("template.md"), "secret\n").unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), repo.join("docs")).unwrap();
    assert_eq!(first_text(repo, &["docs/template.md".to_owned()]), None);
}
