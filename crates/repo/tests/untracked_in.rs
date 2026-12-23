//! The files in an untracked directory, which the Untracked list shows as one row: listed on
//! demand, kept up to date, and each its own to stage, view or discard.

mod common;

use cairn_repo::{
    DiffRequest, DiffSource, Intent, LocalWrite, RepoPath, Snapshot, UntrackedDirectory,
};
use common::sandbox::{Sandbox, Session, paths};
use common::{assert_filesystem_events_available, git_read};

fn asked(session: &Session, directories: &[&str]) {
    let directories = paths(directories);
    session
        .harness
        .service
        .send(Intent::ShowUntrackedIn(directories));
}

/// Waits until the newest answer is `expected`: each directory with its files.
fn shows(session: &mut Session, expected: &[(&str, &[&str])]) -> Vec<UntrackedDirectory> {
    session.until(&format!("{expected:?}"), |seen| {
        let newest = seen.all.iter().rev().find_map(|s| match s {
            Snapshot::UntrackedIn(list) => list.result.as_ref().ok(),
            _ => None,
        })?;
        let expected = expected
            .iter()
            .map(|(dir, files)| (RepoPath::new(*dir), paths(files)));
        newest
            .iter()
            .map(|dir| (dir.path.clone(), dir.files.clone()))
            .eq(expected)
            .then(|| newest.clone())
    })
}

fn untracked_list(session: &mut Session, expected: &[&str]) {
    let expected = paths(expected);
    session.until("the Untracked list", |seen| {
        let newest = seen.all.iter().rev().find_map(|s| match s {
            Snapshot::Untracked(list) => list.result.as_ref().ok(),
            _ => None,
        })?;
        (*newest == expected).then_some(())
    });
}

fn prepared() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.commit(".gitignore", "*.log\n", "ignore");
    for file in ["new/b", "new/a.log", "new/deep/er/c", "new [x]/d", "newer"] {
        sandbox.write(file, "x\n");
    }
    sandbox
}

// `core.safecrlf` has Cairn ask git for these lists instead of gix.
fn follow_a_directory(by_git: bool) {
    let sandbox = prepared();
    assert_filesystem_events_available(&sandbox.repo);
    if by_git {
        sandbox.git(&["config", "core.safecrlf", "true"]);
        sandbox.git(&["config", "core.autocrlf", "false"]);
    }
    let mut session = Session::open(&sandbox.repo);
    untracked_list(&mut session, &["new [x]/", "new/", "newer"]);

    asked(&session, &["new/", "new [x]/"]);
    let files = ["new/b", "new/deep/er/c"];
    let listed = shows(
        &mut session,
        &[("new/", &files), ("new [x]/", &["new [x]/d"])],
    );
    assert!(listed.iter().all(|dir| !dir.more && !dir.is_repository));
    // git as the oracle.
    let git = git_read(
        &sandbox.repo,
        &["status", "--porcelain", "-z", "-uall", "--", "new/"],
    );
    assert_eq!(git, b"?? new/b\0?? new/deep/er/c\0");

    // A file saved in it shows, and so does one ignored from now on.
    sandbox.write("new/a", "x\n");
    asked(&session, &["new/"]);
    shows(
        &mut session,
        &[("new/", &["new/a", "new/b", "new/deep/er/c"])],
    );
    sandbox.write("new/deep/.gitignore", "c\n");
    shows(
        &mut session,
        &[("new/", &["new/a", "new/b", "new/deep/.gitignore"])],
    );

    // One of its files staged leaves the others, listed as git lists them then.
    session.succeeds(LocalWrite::Stage(paths(&["new/b"])));
    shows(&mut session, &[("new/", &["new/a", "new/deep/.gitignore"])]);
    untracked_list(&mut session, &["new [x]/", "new/a", "new/deep/", "newer"]);

    session.succeeds(LocalWrite::Discard(paths(&["new/a"])));
    shows(&mut session, &[("new/", &["new/deep/.gitignore"])]);

    // Gone, all of it at once.
    std::fs::rename(
        sandbox.repo.join("new"),
        sandbox.dir.path().join("elsewhere"),
    )
    .unwrap();
    shows(&mut session, &[("new/", &[])]);
}

#[test]
fn the_files_of_a_directory_are_listed_and_followed() {
    follow_a_directory(false);
}

#[test]
fn git_lists_the_same_where_it_answers_for_gix() {
    follow_a_directory(true);
}

#[test]
fn one_file_inside_an_untracked_directory_has_its_own_diff() {
    let sandbox = prepared();
    let mut session = Session::open(&sandbox.repo);
    let request = DiffRequest {
        source: DiffSource::Untracked,
        path: RepoPath::new("new/deep/er/c"),
        from: None,
        context: 3,
        ignore_whitespace: false,
        unlimited: false,
    };
    let ask = Intent::ShowDiff(Some(request.clone()));
    session.harness.service.send(ask);
    session.until("the file's diff", |seen| {
        seen.all.iter().find_map(|s| match s {
            Snapshot::Diff(d) if d.result.as_ref().is_ok_and(|d| d.diff.is_some()) => Some(()),
            _ => None,
        })
    });
}

#[test]
fn a_huge_directory_lists_its_first_files_and_a_repository_none() {
    for by_git in [false, true] {
        let sandbox = Sandbox::new();
        if by_git {
            sandbox.git(&["config", "core.safecrlf", "true"]);
        }
        let huge = sandbox.repo.join("huge");
        std::fs::create_dir(&huge).unwrap();
        for n in 0..5001 {
            std::fs::write(huge.join(n.to_string()), "").unwrap();
        }
        sandbox.write("repo/file", "x\n");
        common::git(&sandbox.repo.join("repo"), &["init", "--quiet"]);
        let mut session = Session::open(&sandbox.repo);
        asked(&session, &["huge/", "repo/"]);
        let listed = session.until("the answer", |seen| {
            seen.all.iter().find_map(|s| match s {
                Snapshot::UntrackedIn(list) => list.result.clone().ok(),
                _ => None,
            })
        });
        assert_eq!((listed[0].files.len(), listed[0].more), (5000, true));
        assert!(!listed[0].is_repository && listed[1].is_repository);
        assert_eq!((listed[1].files.len(), listed[1].more), (0, false));

        // Exactly as many as are listed is all of them.
        std::fs::remove_file(huge.join("0")).unwrap();
        session.until("all of it", |seen| {
            let newest = seen.all.iter().rev().find_map(|s| match s {
                Snapshot::UntrackedIn(list) => list.result.as_ref().ok(),
                _ => None,
            })?;
            (newest[0].files.len() == 5000 && !newest[0].more).then_some(())
        });
    }
}
