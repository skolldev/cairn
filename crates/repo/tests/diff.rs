//! The diff of one file, against what `git diff` prints.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_repo::{
    DiffBody, DiffRequest, DiffSource, FileDiff, Intent, LineKind, Oid, RepoPath, Snapshot,
};
use common::{Harness, Seen, git, git_read, open};

fn request(source: DiffSource, path: &str) -> DiffRequest {
    DiffRequest {
        source,
        path: RepoPath::new(path),
        from: None,
        context: 3,
        ignore_whitespace: false,
        unlimited: false,
    }
}

/// The newest answer to `request` that `wanted` accepts.
fn answer(
    seen: &mut Seen,
    harness: &Harness,
    request: &DiffRequest,
    wanted: impl Fn(Option<&FileDiff>) -> bool,
) -> Option<Arc<FileDiff>> {
    let find = |seen: &Seen| {
        seen.all.iter().rev().find_map(|s| match s {
            Snapshot::Diff(diff) => {
                let answer = diff.result.as_ref().expect("the diff is read");
                (answer.request == *request && wanted(answer.diff.as_deref()))
                    .then(|| answer.diff.clone())
            }
            _ => None,
        })
    };
    seen.until(harness, |seen| find(seen).is_some());
    find(seen).unwrap()
}

fn show(harness: &Harness, request: &DiffRequest) -> Option<Arc<FileDiff>> {
    harness
        .service
        .send(Intent::ShowDiff(Some(request.clone())));
    answer(&mut Seen::default(), harness, request, |_| true)
}

/// git's own hunks for a file, without the header above the first one.
fn hunks(repo: &Path, args: &[&str]) -> String {
    let patch = String::from_utf8(git_read(repo, args)).unwrap();
    patch[patch.find("@@").expect("git prints a hunk")..].to_owned()
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    git(dir.path(), &["init", "--quiet", repo.to_str().unwrap()]);
    let body: String = (0..60).map(|n| format!("fn f{n}() {{}}\n")).collect();
    std::fs::write(repo.join("code.rs"), body).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "base"]);
    (dir, repo)
}

fn edit(repo: &Path, from: &str, to: &str) {
    let file = repo.join("code.rs");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(from));
    std::fs::write(file, text.replacen(from, to, 1)).unwrap();
}

#[test]
fn each_source_gives_gits_own_hunks_with_colours() {
    let (_dir, repo) = repo();
    edit(&repo, "fn f5()", "fn five()");
    git(&repo, &["add", "."]);
    edit(&repo, "fn f40()", "fn forty()");
    let harness = Harness::start();
    open(&harness, &repo);
    for (source, args) in [
        (DiffSource::Unstaged, vec!["diff"]),
        (DiffSource::Staged, vec!["diff", "--cached"]),
        (
            DiffSource::Commit(Oid::from_hex(git(&repo, &["rev-parse", "HEAD"]).trim())),
            vec!["show", "--format="],
        ),
    ] {
        let request = request(source, "code.rs");
        harness
            .service
            .send(Intent::ShowDiff(Some(request.clone())));
        // The last answer of the generation has every line's colours.
        let coloured = |diff: Option<&FileDiff>| {
            let Some(FileDiff {
                body: DiffBody::Text(text),
                ..
            }) = diff
            else {
                return false;
            };
            let mut lines = text.hunks.iter().flat_map(|h| &h.lines);
            lines.all(|line| !text.spans(line).is_empty())
        };
        let diff = answer(&mut Seen::default(), &harness, &request, coloured).unwrap();
        let printed = String::from_utf8(cairn_diff::print(&diff)).unwrap();
        assert_eq!(printed[printed.find("@@").unwrap()..], hunks(&repo, &args));
    }
}

#[test]
fn an_open_diff_follows_the_file_and_ends_when_nothing_is_left() {
    let (_dir, repo) = repo();
    edit(&repo, "fn f5()", "fn five()");
    let harness = Harness::start();
    open(&harness, &repo);
    let request = request(DiffSource::Unstaged, "code.rs");
    harness
        .service
        .send(Intent::ShowDiff(Some(request.clone())));
    let mut seen = Seen::default();
    let count = |diff: Option<&FileDiff>| match diff.map(|d| &d.body) {
        Some(DiffBody::Text(text)) => text.hunks.len(),
        _ => 0,
    };
    answer(&mut seen, &harness, &request, |diff| count(diff) == 1);
    edit(&repo, "fn f40()", "fn forty()");
    answer(&mut seen, &harness, &request, |diff| count(diff) == 2);
    git(&repo, &["add", "."]);
    answer(&mut seen, &harness, &request, |diff| diff.is_none());
}

#[test]
fn an_untracked_file_is_wholly_added_as_git_add_would_store_it() {
    let (_dir, repo) = repo();
    git(&repo, &["config", "core.autocrlf", "true"]);
    std::fs::write(repo.join("new file.txt"), "one\r\ntwo\r\nlast").unwrap();
    std::fs::write(repo.join("data.bin"), [1u8, 0, 2]).unwrap();
    std::fs::write(repo.join("empty"), "").unwrap();
    let harness = Harness::start();
    open(&harness, &repo);

    let diff = show(&harness, &request(DiffSource::Untracked, "new file.txt")).unwrap();
    git(&repo, &["add", "new file.txt"]);
    let printed = String::from_utf8(cairn_diff::print(&diff)).unwrap();
    // Seen red: with the file's bytes taken as they are on disk, each line keeps its CR.
    assert_eq!(
        printed[printed.find("@@").unwrap()..],
        hunks(&repo, &["diff", "--cached", "--", "new file.txt"])
    );
    let body = |path| {
        show(&harness, &request(DiffSource::Untracked, path))
            .unwrap()
            .body
            .clone()
    };
    assert_eq!(
        body("data.bin"),
        DiffBody::Binary {
            old_size: None,
            new_size: Some(3)
        }
    );
    assert_eq!(body("empty"), DiffBody::Empty);
}

#[test]
fn a_renamed_file_is_compared_with_its_old_name_and_globs_in_names_match_themselves() {
    let (_dir, repo) = repo();
    // Windows takes no `*` in a name, but `[` is a glob too.
    git(&repo, &["mv", "code.rs", "co[d]e.rs"]);
    std::fs::write(repo.join("code.rs"), "a file the glob would match\n").unwrap();
    git(&repo, &["add", "."]);
    let file = repo.join("co[d]e.rs");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace("fn f7()", "fn seven()")).unwrap();
    git(&repo, &["add", "."]);
    let harness = Harness::start();
    open(&harness, &repo);
    let mut request = request(DiffSource::Staged, "co[d]e.rs");
    request.from = Some(RepoPath::new("code.rs"));
    let diff = show(&harness, &request).unwrap();
    assert_eq!(diff.new_path, Some(RepoPath::new("co[d]e.rs")));
    let DiffBody::Text(text) = &diff.body else {
        panic!("not text: {diff:?}")
    };
    let changed = text.hunks.iter().flat_map(|h| &h.lines);
    assert!(changed.clone().any(|l| l.kind == LineKind::Added));
}

/// A rename undone in a terminal leaves the old name with changes of its own.
#[test]
fn another_files_diff_never_answers_for_the_one_asked_about() {
    let (_dir, repo) = repo();
    std::fs::write(repo.join("other.rs"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "other"]);
    edit(&repo, "fn f5()", "fn five()");
    git(&repo, &["add", "."]);
    let harness = Harness::start();
    open(&harness, &repo);
    let mut asked = request(DiffSource::Staged, "other.rs");
    asked.from = Some(RepoPath::new("code.rs"));
    // Seen red: taking git's first answer when none has the name showed the lines of `code.rs`.
    assert_eq!(show(&harness, &asked), None);

    // Nor does a file in a directory that has the name now.
    std::fs::remove_file(repo.join("other.rs")).unwrap();
    std::fs::create_dir(repo.join("other.rs")).unwrap();
    std::fs::write(repo.join("other.rs/inside"), "nothing alike\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "a directory"]);
    let last = Oid::from_hex(git(&repo, &["rev-parse", "HEAD"]).trim());
    let diff = show(&harness, &request(DiffSource::Commit(last), "other.rs")).unwrap();
    assert_eq!(
        (diff.old_path.clone(), diff.new_path.clone()),
        (Some(RepoPath::new("other.rs")), None)
    );
}

#[test]
fn a_merge_is_compared_with_its_first_parent() {
    let (_dir, repo) = repo();
    let start = git(&repo, &["symbolic-ref", "--short", "HEAD"]);
    git(&repo, &["switch", "--quiet", "-c", "side"]);
    edit(&repo, "fn f5()", "fn five()");
    git(&repo, &["commit", "--quiet", "-am", "side"]);
    git(&repo, &["switch", "--quiet", start.trim()]);
    edit(&repo, "fn f40()", "fn forty()");
    git(&repo, &["commit", "--quiet", "-am", "main"]);
    git(&repo, &["merge", "--quiet", "--no-edit", "side"]);
    let harness = Harness::start();
    open(&harness, &repo);
    let merge = Oid::from_hex(git(&repo, &["rev-parse", "HEAD"]).trim());
    let diff = show(&harness, &request(DiffSource::Commit(merge), "code.rs")).unwrap();
    let printed = String::from_utf8(cairn_diff::print(&diff)).unwrap();
    assert_eq!(
        printed[printed.find("@@").unwrap()..],
        hunks(&repo, &["diff", "HEAD^1", "HEAD"])
    );
}

/// The newest answer to `request`, whole.
fn whole_answer(harness: &Harness, request: &DiffRequest) -> cairn_repo::DiffAnswer {
    harness
        .service
        .send(Intent::ShowDiff(Some(request.clone())));
    let mut seen = Seen::default();
    let find = |seen: &Seen| {
        seen.all.iter().rev().find_map(|s| match s {
            Snapshot::Diff(diff) => {
                let answer = diff.result.as_ref().expect("the diff is read");
                (answer.request == *request).then(|| answer.clone())
            }
            _ => None,
        })
    };
    seen.until(harness, |seen| find(seen).is_some());
    find(&seen).unwrap()
}

#[test]
fn a_diff_too_large_to_show_is_shown_when_asked_for_all_the_same() {
    let (_dir, repo) = repo();
    let long: String = (0..100_001).map(|n| format!("{n}\n")).collect();
    std::fs::write(repo.join("new.txt"), &long).unwrap();
    std::fs::write(repo.join("code.rs"), &long).unwrap();
    let harness = Harness::start();
    open(&harness, &repo);
    for (source, path) in [
        (DiffSource::Untracked, "new.txt"),
        (DiffSource::Unstaged, "code.rs"),
    ] {
        let mut request = request(source, path);
        let short = show(&harness, &request).expect("it differs");
        assert!(
            matches!(short.body, DiffBody::TooLarge { lines } if lines >= 100_001),
            "{path}"
        );
        request.unlimited = true;
        let all = show(&harness, &request).expect("it differs");
        let DiffBody::Text(text) = &all.body else {
            panic!("{path} isn't shown");
        };
        let added = text.hunks[0].lines.iter();
        let added = added.filter(|line| line.kind == LineKind::Added).count();
        assert_eq!(added, 100_001, "{path}");
    }
}

#[test]
fn a_changed_picture_comes_with_both_its_sides_and_another_binary_file_with_none() {
    let (_dir, repo) = repo();
    // Only its name says that it is a picture: whether it can be decoded is for `app` to find out.
    std::fs::write(repo.join("Logo.PNG"), b"old\0").unwrap();
    std::fs::write(repo.join("data.bin"), b"old\0").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "--quiet", "-m", "binaries"]);
    let head = String::from_utf8(git_read(&repo, &["rev-parse", "HEAD"])).unwrap();
    std::fs::write(repo.join("Logo.PNG"), b"new\0").unwrap();
    std::fs::write(repo.join("data.bin"), b"new\0").unwrap();
    std::fs::write(repo.join("new.gif"), b"gif\0").unwrap();
    let harness = Harness::start();
    open(&harness, &repo);
    let sides = |source, path| {
        let picture = whole_answer(&harness, &request(source, path)).picture;
        picture.map(|sides| {
            let text = |side: Option<Arc<[u8]>>| {
                side.map(|content| String::from_utf8(content.to_vec()).unwrap())
            };
            (text(sides.old), text(sides.new))
        })
    };
    let some = |text: &str| Some(text.to_owned());
    let commit = DiffSource::Commit(Oid::from_hex(head.trim()));
    assert_eq!(
        sides(DiffSource::Unstaged, "Logo.PNG"),
        Some((some("old\0"), some("new\0")))
    );
    assert_eq!(
        sides(commit, "Logo.PNG"),
        Some((None, some("old\0"))),
        "the commit that added it"
    );
    assert_eq!(
        sides(DiffSource::Untracked, "new.gif"),
        Some((None, some("gif\0")))
    );
    assert_eq!(sides(DiffSource::Unstaged, "data.bin"), None);
}
