//! Staging, unstaging and discarding, through Intents, with git's own `status` as the oracle.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use cairn_diff::Selection;
use cairn_repo::{
    DiffBody, DiffRequest, DiffSource, Head, Intent, JobState, LineKind, LocalWrite, Oid,
    PatchTarget, Refs, RepoPath, Snapshot,
};
use common::writing::{Sandbox, paths, put};
use common::{git_output, git_read, job_of, refs_of, trace};

/// Names git would read as something else than themselves: patterns, magic, options, comments.
/// Beside each is a file that a name taken for a pattern would reach too.
fn odd_names() -> Vec<RepoPath> {
    let names: &[&[u8]] = &[
        b"[ab].txt",
        b"-f",
        b"!a.txt",
        b"#1",
        b" sp ace.txt",
        "\u{fc}ml\u{e4}ut.txt".as_bytes(),
        b"dir with space/[ab]?.txt",
        // Windows has no such names.
        b"*.txt",
        b":(glob)**",
        b":!a.txt",
        b"\"quoted\"\\n.txt",
        b"new\nline",
        b"caf\xe9.txt",
    ];
    // Windows takes no such characters in a name, and macOS no bytes that aren't UTF-8.
    let possible = if cfg!(windows) {
        6
    } else if cfg!(target_os = "macos") {
        names.len() - 1
    } else {
        names.len()
    };
    let mut names: Vec<_> = names[..possible].iter().map(|n| n.to_vec()).collect();
    if cfg!(windows) {
        names.push(b"dir with space/[ab].txt".to_vec());
    }
    names.into_iter().map(RepoPath::new).collect()
}

fn on_disk(sandbox: &Sandbox, path: &RepoPath) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        sandbox
            .repo
            .join(std::ffi::OsStr::from_bytes(path.as_bytes()))
    }
    #[cfg(not(unix))]
    sandbox.repo.join(&*path.to_str_lossy())
}

fn write_odd_files(sandbox: &Sandbox, content: &str) -> Vec<RepoPath> {
    let odd = odd_names();
    for path in &odd {
        let file = on_disk(sandbox, path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    odd
}

fn index(sandbox: &Sandbox) -> Vec<RepoPath> {
    git_read(&sandbox.repo, &["ls-files", "-z"])
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(RepoPath::new)
        .collect()
}

#[test]
fn oddly_named_files_are_staged_unstaged_and_discarded_and_no_others_even_before_the_first_commit()
{
    let mut s = Sandbox::unborn();
    s.put("a.txt", "neighbour\n");
    s.put("dir with space/a.txt", "neighbour\n");
    let mut odd = write_odd_files(&s, "one\n");
    odd.sort();

    // Seen red: without `--literal-pathspecs`, `[ab].txt` brings `a.txt` along.
    s.done(LocalWrite::Stage(odd.clone()));
    assert_eq!(index(&s), odd);
    assert_eq!(s.status().staged.len(), odd.len());

    write_odd_files(&s, "two\n");
    s.done(LocalWrite::Discard(odd.clone()));
    for path in &odd {
        assert_eq!(std::fs::read(on_disk(&s, path)).unwrap(), b"one\n");
    }

    // No commit yet, so there is no HEAD to take the index back to.
    s.done(LocalWrite::Unstage(odd[1..].to_vec()));
    assert_eq!(index(&s), odd[..1]);
    s.done(LocalWrite::UnstageAll);
    assert_eq!(index(&s), []);
    assert_eq!(s.status().staged, [""; 0]);

    // Untracked now, so discarding deletes them.
    s.done(LocalWrite::Discard(odd.clone()));
    for path in &odd {
        assert!(!on_disk(&s, path).exists(), "{path}");
    }
    assert_eq!(s.read("a.txt"), "neighbour\n");
    assert_eq!(s.status().untracked, ["a.txt", "dir with space/"]);
}

#[test]
fn thousands_of_files_are_staged_unstaged_and_discarded_at_once() {
    const FILES: usize = 3000;
    // Together far longer than a Windows command line may be.
    let name = |i: usize| format!("some directory/with a rather long name/file {i:04}.txt");
    let mut s = Sandbox::new(&[("keep", "")]);
    let all: Vec<RepoPath> = (0..FILES).map(|i| RepoPath::new(name(i))).collect();
    for i in 0..FILES {
        s.put(&name(i), "x\n");
    }
    s.put("some directory/with a rather long name/other", "x\n");

    s.done(LocalWrite::Stage(all.clone()));
    let status = s.status();
    assert_eq!(status.staged.len(), FILES);
    assert_eq!(
        status.untracked,
        ["some directory/with a rather long name/other"]
    );
    s.done(LocalWrite::Unstage(all.clone()));
    assert_eq!(s.status().staged.len(), 0);
    let job = s.done(LocalWrite::Discard(all));
    assert_eq!(
        s.status().untracked,
        ["some directory/"],
        "the file nobody named is left"
    );
    s.send(job.restore_discarded().unwrap());
    assert_eq!(s.read(&name(FILES - 1)), "x\n");
}

#[test]
fn deletions_and_files_that_became_directories_are_staged_as_named() {
    let mut s = Sandbox::new(&[
        ("gone", "1\n"),
        ("was file", "2\n"),
        ("was dir/inner", "3\n"),
    ]);
    std::fs::remove_file(s.repo.join("gone")).unwrap();
    std::fs::remove_file(s.repo.join("was file")).unwrap();
    s.put("was file/new", "4\n");
    std::fs::remove_dir_all(s.repo.join("was dir")).unwrap();
    s.put("was dir", "5\n");

    // Seen red: a plain `git add` of `was file` stages `was file/new` too.
    s.done(LocalWrite::Stage(paths(["gone", "was file"])));
    let status = s.status();
    assert_eq!(status.staged, ["D gone", "D was file"]);
    assert_eq!(status.untracked, ["was dir", "was file/"]);

    s.done(LocalWrite::Stage(paths([
        "was dir/inner",
        "was dir",
        "was file/",
    ])));
    let status = s.status();
    assert_eq!(status.unstaged, [""; 0]);
    assert_eq!(status.untracked, [""; 0]);
    assert_eq!(
        String::from_utf8(git_read(&s.repo, &["ls-files"])).unwrap(),
        "was dir\nwas file/new\n"
    );

    s.done(LocalWrite::UnstageAll);
    assert_eq!(
        String::from_utf8(git_read(&s.repo, &["ls-files"])).unwrap(),
        "gone\nwas dir/inner\nwas file\n"
    );
}

/// Puts a repository with one commit at `name` inside `repo`.
fn nest(repo: &std::path::Path, name: &str) {
    let nested = repo.join(name);
    std::fs::create_dir_all(&nested).unwrap();
    common::git(&nested, &["init", "--quiet", "-b", "main"]);
    put(&nested, "inside", "inside\n");
    common::git(&nested, &["add", "-A"]);
    common::git(&nested, &["commit", "--quiet", "-m", "inside"]);
}

#[test]
fn a_submodules_commit_is_staged_and_unstaged_and_never_discarded() {
    let mut s = Sandbox::with(|repo| {
        nest(repo, "sub");
        put(repo, "file", "1\n");
        // `git add` of a repository makes a submodule's index entry, all that matters here.
        common::git(repo, &["add", "-A"]);
        common::git(repo, &["commit", "--quiet", "-m", "first"]);
    });
    let sub = s.repo.join("sub");
    common::git(&sub, &["commit", "--quiet", "--allow-empty", "-m", "next"]);
    let next = common::git(&sub, &["rev-parse", "HEAD"]);
    s.put("file", "2\n");

    let error = s.fails(LocalWrite::Discard(paths(["file", "sub"])));
    assert!(error.contains("  sub: a submodule"), "{error}");
    assert_eq!(s.read("file"), "1\n", "the rest was discarded");
    assert_eq!(common::git(&sub, &["rev-parse", "HEAD"]), next);

    s.done(LocalWrite::Stage(paths(["sub"])));
    assert_eq!(s.status().staged, ["M sub"]);
    s.done(LocalWrite::Unstage(paths(["sub"])));
    let status = s.status();
    assert_eq!((status.staged.len(), status.unstaged.len()), (0, 1));
}

#[test]
fn a_rename_is_unstaged_from_both_its_paths() {
    let mut s = Sandbox::new(&[("old", "a file long enough to be recognised\n")]);
    std::fs::rename(s.repo.join("old"), s.repo.join("new")).unwrap();
    s.done(LocalWrite::StageAll);
    assert_eq!(s.status().staged, ["R100 new <- old"]);

    let staged = s.staged();
    s.done(LocalWrite::unstage(&staged));
    let status = s.status();
    assert_eq!(status.staged, [""; 0]);
    assert_eq!(status.unstaged, ["D old"]);
    assert_eq!(status.untracked, ["new"]);
}

#[test]
fn unstaging_everything_keeps_a_merge_and_its_conflicts_going() {
    let mut s = Sandbox::new(&[("both", "base\n"), ("mine", "base\n")]);
    s.git(&["switch", "--quiet", "-c", "other"]);
    s.put("both", "theirs\n");
    s.put("theirs", "new\n");
    s.git(&["add", "-A"]);
    s.git(&["commit", "--quiet", "-m", "theirs"]);
    s.git(&["switch", "--quiet", "main"]);
    s.put("both", "ours\n");
    s.git(&["commit", "--quiet", "-am", "ours"]);
    assert!(!git_output(&s.repo, &["merge", "other"]).status.success());

    // Seen red: a bare `git reset` ends the merge, and with nothing excluded `both` loses its
    // conflict.
    s.done(LocalWrite::UnstageAll);
    let status = s.status();
    assert_eq!(status.staged, ["U both"]);
    assert_eq!(status.unstaged, ["U both"]);
    assert_eq!(status.untracked, ["theirs"]);
    assert!(s.exists(".git/MERGE_HEAD"));

    // Discarding a conflicted file is git's to refuse, before anything named with it is lost.
    let error = s.fails(LocalWrite::Discard(paths(["both", "theirs"])));
    assert!(error.contains("path 'both' is unmerged"), "{error}");
    assert_eq!(s.read("theirs"), "new\n");

    s.done(LocalWrite::StageAll);
    assert_eq!(s.status().staged, ["M both", "A theirs"]);
}

#[test]
fn staging_a_file_that_is_gone_says_so_in_gits_words_and_stages_nothing() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "2\n");
    let error = s.fails(LocalWrite::Stage(paths(["file", "never there"])));
    assert_eq!(
        error,
        "fatal: pathspec 'never there' did not match any files\n"
    );
    let status = s.status();
    assert_eq!((status.staged.len(), status.unstaged.len()), (0, 1));
}

#[test]
fn staging_reads_the_status_again_and_not_the_refs() {
    trace::install();
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "2\n");
    let staging = s.done(LocalWrite::Stage(paths(["file"])));
    s.done(LocalWrite::Commit(cairn_repo::CommitRequest {
        message: "second".to_owned(),
        ..Default::default()
    }));
    let made = s.git(&["rev-parse", "HEAD"]).trim().to_owned();
    // The marker, whatever asked for it: the refs as the commit left them. A read of the refs that
    // staging had asked for would have been answered before this one.
    let shows_it = |s: &Snapshot| {
        refs_of(s).is_some_and(|refs| {
            matches!(&refs.result, Ok(Refs { head: Head::Branch { target: Some(at), .. }, .. })
                if at.as_str() == made)
        })
    };
    // They can have come before the commit's own end.
    if !s.seen.iter().any(shows_it) {
        s.seen.extend(s.harness.drain_until(shows_it));
    }
    // Seen red: with `Refresh::RefsAndStatus` for a Stage.
    assert!(
        !s.seen
            .iter()
            .any(|s| { refs_of(s).is_some_and(|refs| refs.span.id() == staging.span.id()) })
    );
}

#[test]
fn a_discard_takes_only_what_it_names_and_gives_it_back_byte_for_byte() {
    let mut s = Sandbox::with(|repo| {
        common::git(repo, &["config", "core.autocrlf", "true"]);
        std::fs::write(repo.join(".git/info/exclude"), "*.log\n").unwrap();
        for name in ["mixed", "deleted", "staged", "other"] {
            put(repo, name, "one\r\ntwo\r\n");
        }
        common::git(repo, &["add", "-A"]);
        common::git(repo, &["commit", "--quiet", "-m", "first"]);
    });
    // No checkout would write these line endings, so only a raw copy brings them back.
    let mixed = "one\nTWO\r\nthree\rno newline at the end";
    s.put("mixed", mixed);
    std::fs::remove_file(s.repo.join("deleted")).unwrap();
    s.put("staged", "in the index\r\n");
    s.git(&["add", "staged"]);
    s.put("staged", "in the worktree\r\n");
    s.put("other", "not named\r\n");
    s.put("build/new", "new\0binary");
    s.put("build/empty", "");
    s.put("build/keep.log", "ignored\n");
    s.put("not named", "x\n");
    let refs = s.git(&["for-each-ref"]);

    let job = s.done(LocalWrite::Discard(paths([
        "mixed", "deleted", "staged", "build/",
    ])));
    assert_eq!(s.read("mixed"), "one\r\ntwo\r\n");
    assert_eq!(s.read("deleted"), "one\r\ntwo\r\n");
    assert_eq!(s.read("staged"), "in the index\r\n");
    assert!(!s.exists("build/new") && !s.exists("build/empty"));
    assert_eq!(s.read("build/keep.log"), "ignored\n");
    let status = s.status();
    assert_eq!(status.unstaged, ["M other"]);
    assert_eq!(status.untracked, ["not named"]);
    // The copy is nobody's branch: the graph doesn't show it and no push sends it.
    assert_eq!(s.git(&["for-each-ref"]), refs);

    let undo = job.restore_discarded().expect("a copy was kept");
    assert_eq!(s.send(undo.clone()).state, JobState::Done(Ok(())));
    assert_eq!(s.read("mixed"), mixed);
    assert_eq!(s.read("staged"), "in the worktree\r\n");
    assert_eq!(s.read("build/new"), "new\0binary");
    assert_eq!(s.read("build/empty"), "");
    s.status();

    // Again, over a file edited since: nothing at all is written.
    s.put("mixed", "a later edit\r\n");
    std::fs::remove_file(s.repo.join("build/new")).unwrap();
    let job = s.send(undo);
    let JobState::Done(Err(error)) = &job.state else {
        panic!("{:?}", job.state);
    };
    assert_eq!(
        error,
        "Nothing was brought back, because these files have changed since:\n  mixed\n"
    );
    assert_eq!(s.read("mixed"), "a later edit\r\n");
    assert!(!s.exists("build/new"));
}

#[test]
fn a_repository_inside_this_one_is_never_discarded() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    nest(&s.repo, "new/nested");
    nest(&s.repo, "alone");
    s.put("new/loose", "x\n");
    let error = s.fails(LocalWrite::Discard(paths(["new/", "alone/"])));
    assert_eq!(
        error,
        "Left as they are:\n  alone/: a git repository of its own\n  \
         new/nested/: a git repository of its own\n"
    );
    assert!(!s.exists("new/loose"));
    assert_eq!(s.read("new/nested/inside"), "inside\n");
    assert_eq!(s.read("alone/inside"), "inside\n");
}

#[test]
fn a_directory_in_a_files_place_goes_only_when_it_is_named_too() {
    let mut s = Sandbox::new(&[("a", "file\n"), ("d/inner", "inner\n")]);
    std::fs::remove_file(s.repo.join("a")).unwrap();
    s.put("a/untracked", "precious\n");
    std::fs::remove_dir_all(s.repo.join("d")).unwrap();
    s.put("d", "precious\n");

    // Seen red: `git restore` alone replaces both, and what was there is gone.
    let error = s.fails(LocalWrite::Discard(paths(["a", "d/inner"])));
    assert_eq!(
        error,
        "Left as they are:\n  a: a/ is in its place\n  d/inner: d is in its place\n"
    );
    assert_eq!(s.read("a/untracked"), "precious\n");
    assert_eq!(s.read("d"), "precious\n");

    s.done(LocalWrite::Discard(paths(["a", "a/", "d", "d/inner"])));
    assert_eq!(s.read("a"), "file\n");
    assert_eq!(s.read("d/inner"), "inner\n");
    let status = s.status();
    assert_eq!((status.unstaged.len(), status.untracked.len()), (0, 0));
}

#[test]
fn discarding_a_file_only_marked_for_adding_deletes_it_and_keeps_a_copy() {
    let mut s = Sandbox::new(&[("empty", "")]);
    s.put("empty", "filled\n");
    s.put("intended", "content\n");
    s.git(&["add", "--intent-to-add", "intended"]);

    // Seen red: `git restore` leaves `intended` there, empty.
    let job = s.done(LocalWrite::Discard(paths(["empty", "intended"])));
    assert!(!s.exists("intended"));
    assert_eq!(s.read("empty"), "");
    let status = s.status();
    assert_eq!((status.unstaged.len(), status.untracked.len()), (0, 0));
    s.send(job.restore_discarded().unwrap());
    assert_eq!(s.read("intended"), "content\n");
    assert_eq!(s.read("empty"), "filled\n");
}

#[test]
fn a_file_too_large_to_copy_is_named_in_the_output() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    let large = std::fs::File::create(s.repo.join("large")).unwrap();
    large.set_len(33 << 20).unwrap();
    drop(large);
    s.put("small", "x\n");
    let refused = s.write(LocalWrite::Discard(paths(["large", "small"])));
    let job = s.done(refused.too_large_to_keep().unwrap().anyway);
    assert!(
        job.output
            .contains("Too large to keep a copy of, and gone for good:\n  large\n"),
        "{}",
        job.output
    );
    s.send(job.restore_discarded().unwrap());
    assert!(s.exists("small") && !s.exists("large"));
}

#[cfg(unix)]
#[test]
fn a_discarded_script_and_a_discarded_symlink_come_back_as_what_they_were() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut s = Sandbox::new(&[("script", "#!/bin/sh\n"), ("elsewhere", "untouched\n")]);
    common::make_executable(&s.repo.join("script"));
    s.put("new script", "#!/bin/sh\n");
    common::make_executable(&s.repo.join("new script"));
    std::os::unix::fs::symlink("elsewhere", s.repo.join("link")).unwrap();
    let job = s.done(LocalWrite::Discard(paths(["script", "new script", "link"])));
    assert!(!s.exists("link") && s.exists("elsewhere"));
    s.send(job.restore_discarded().unwrap());
    let mode = |name| {
        let meta = s.repo.join(name).symlink_metadata().unwrap();
        meta.permissions().mode() & 0o100
    };
    assert_eq!((mode("script"), mode("new script")), (0o100, 0o100));
    assert_eq!(
        std::fs::read_link(s.repo.join("link")).unwrap(),
        std::path::Path::new("elsewhere")
    );
    assert_eq!(s.read("elsewhere"), "untouched\n");
}

#[test]
fn only_a_discard_that_ended_offers_to_undo_it() {
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("file", "2\n");
    let staged = s.done(LocalWrite::Stage(paths(["file"])));
    assert!(staged.restore_discarded().is_none());
    s.put("file", "3\n");
    s.done(LocalWrite::Discard(paths(["file"])));
    let offers: Vec<_> = s
        .seen
        .iter()
        .filter_map(job_of)
        .filter(|job| job.restore_discarded().is_some())
        .collect();
    assert_eq!(offers.len(), 1);
    assert!(matches!(
        offers[0].restore_discarded(),
        Some(Intent::Write(LocalWrite::RestoreDiscarded(_)))
    ));
}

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

/// The changed lines of `path`'s diff whose text is in `lines`, to do `to` with.
fn part(
    s: &Sandbox,
    source: DiffSource,
    path: &str,
    lines: &[&str],
    to: PatchTarget,
) -> LocalWrite {
    let request = request(source, path);
    let saw = s.diff(&request);
    let DiffBody::Text(text) = &saw.body else {
        panic!("{saw:?}");
    };
    let mut part = BTreeMap::<usize, BTreeSet<usize>>::new();
    for (h, hunk) in text.hunks.iter().enumerate() {
        for (l, line) in hunk.lines.iter().enumerate() {
            let content = String::from_utf8_lossy(&line.content);
            if line.kind != LineKind::Context && lines.contains(&content.trim_end()) {
                part.entry(h).or_default().insert(l);
            }
        }
    }
    LocalWrite::ApplyPart {
        request,
        saw,
        part: Selection::Lines(part),
        to,
    }
}

#[test]
fn chosen_lines_are_staged_unstaged_and_discarded_and_the_others_stay() {
    use DiffSource::{Staged, Unstaged};
    let mut s = Sandbox::with(|repo| {
        common::git(repo, &["config", "core.autocrlf", "true"]);
        put(repo, "sp ace.txt", "a\r\nb\r\nc\r\n");
        common::git(repo, &["add", "-A"]);
        common::git(repo, &["commit", "--quiet", "-m", "first"]);
    });
    let edited = "a\r\none\r\nb\r\ntwo\r\nc\r\nthree\r\n";
    s.put("sp ace.txt", edited);
    let staged = |s: &Sandbox| s.git(&["show", ":sp ace.txt"]);

    let write = part(
        &s,
        Unstaged,
        "sp ace.txt",
        &["one", "three"],
        PatchTarget::Stage,
    );
    s.done(write);
    assert_eq!(staged(&s), "a\none\nb\nc\nthree\n");
    assert_eq!(s.read("sp ace.txt"), edited);
    let status = s.status();
    assert_eq!((status.staged.len(), status.unstaged.len()), (1, 1));

    let write = part(&s, Staged, "sp ace.txt", &["three"], PatchTarget::Unstage);
    s.done(write);
    assert_eq!(staged(&s), "a\none\nb\nc\n");

    let write = part(&s, Unstaged, "sp ace.txt", &["two"], PatchTarget::Discard);
    let job = s.done(write);
    assert_eq!(s.read("sp ace.txt"), "a\r\none\r\nb\r\nc\r\nthree\r\n");
    assert_eq!(staged(&s), "a\none\nb\nc\n");
    s.status();

    // `three` is unstaged still, which isn't an edit made since. Seen red: with only the copy
    // from before the discard to go by.
    let undo = job.restore_discarded().expect("a copy was kept");
    assert_eq!(s.send(undo.clone()).state, JobState::Done(Ok(())));
    assert_eq!(s.read("sp ace.txt"), edited);
    s.put("sp ace.txt", "a later edit\r\n");
    assert!(matches!(s.send(undo).state, JobState::Done(Err(_))));
    assert_eq!(s.read("sp ace.txt"), "a later edit\r\n");
}

#[test]
fn an_untracked_file_is_staged_in_part_and_the_rest_shows_as_unstaged() {
    use DiffSource::Untracked;
    let mut s = Sandbox::new(&[("file", "1\n")]);
    s.put("new", "one\ntwo\n");
    s.done(part(&s, Untracked, "new", &["two"], PatchTarget::Stage));
    assert_eq!(s.git(&["show", ":new"]), "two\n");
    assert_eq!(s.read("new"), "one\ntwo\n");
    let status = s.status();
    assert_eq!(status.staged, ["A new"]);
    assert_eq!(status.unstaged, ["M new"]);

    s.put("other", "one\ntwo\n");
    s.done(part(&s, Untracked, "other", &["one"], PatchTarget::Discard));
    assert_eq!(s.read("other"), "two\n");
    s.done(part(&s, Untracked, "other", &["two"], PatchTarget::Discard));
    assert!(!s.exists("other"));
}

#[test]
fn a_part_of_a_diff_that_is_out_of_date_is_refused_and_changes_nothing() {
    let block = "same\nsame\nsame\n";
    let mut s = Sandbox::new(&[("file", &format!("{block}{block}{block}"))]);
    s.put("file", &format!("{block}new\n{block}{block}"));
    let old = part(
        &s,
        DiffSource::Unstaged,
        "file",
        &["new"],
        PatchTarget::Stage,
    );
    // The control: as long as nothing changed, the same Job works.
    s.done(old.clone());
    s.done(LocalWrite::UnstageAll);

    // The line moved. Seen red: without the comparison, git stages it where it was, without a
    // word, because its surroundings look the same.
    s.put("file", &format!("{block}{block}new\n{block}"));
    let error = s.fails(old.clone());
    assert_eq!(
        error,
        "file has changed since this diff was shown, so nothing was done. Look at it again."
    );
    assert_eq!(s.status().staged, [""; 0]);

    // The same lines, but no longer a change at all.
    s.git(&["checkout", "--quiet", "--", "file"]);
    assert!(s.fails(old).contains("has changed since"));
}

#[test]
fn a_part_no_patch_can_be_cut_for_is_refused() {
    let mut s = Sandbox::new(&[("file", "a  b\n")]);
    s.put("file", "a b\nnew\n");
    let LocalWrite::ApplyPart {
        request, saw, part, ..
    } = part(
        &s,
        DiffSource::Unstaged,
        "file",
        &["new"],
        PatchTarget::Stage,
    )
    else {
        unreachable!()
    };
    let write = |request: &DiffRequest, part: &Selection, to| LocalWrite::ApplyPart {
        request: request.clone(),
        saw: saw.clone(),
        part: part.clone(),
        to,
    };
    let ignoring = DiffRequest {
        ignore_whitespace: true,
        ..request.clone()
    };
    let error = s.fails(write(&ignoring, &part, PatchTarget::Stage));
    assert!(error.contains("ignores whitespace"), "{error}");
    let error = s.fails(write(&request, &part, PatchTarget::Unstage));
    assert!(error.contains("no such part"), "{error}");
    let nothing = Selection::Hunks(BTreeSet::new());
    let error = s.fails(write(&request, &nothing, PatchTarget::Stage));
    assert!(error.contains("Select a changed line"), "{error}");
    assert_eq!(s.status().staged, [""; 0]);
}

#[test]
fn a_file_is_restored_from_an_older_commit_and_what_was_there_comes_back() {
    let mut s = Sandbox::with(|repo| {
        common::git(repo, &["config", "core.autocrlf", "true"]);
        put(repo, "dir with space/[ab].txt", "one\r\n");
        put(repo, "dir with space/a.txt", "not named\r\n");
        common::git(repo, &["add", "-A"]);
        common::git(repo, &["commit", "--quiet", "-m", "first"]);
        put(repo, "dir with space/[ab].txt", "two\r\n");
        put(repo, "dir with space/a.txt", "not named either\r\n");
        common::git(repo, &["commit", "--quiet", "-am", "second"]);
    });
    let name = "dir with space/[ab].txt";
    let first = Oid::from_hex(s.git(&["rev-parse", "HEAD~1"]).trim().to_owned());
    let restore = |from: &Oid| LocalWrite::RestoreFile {
        path: RepoPath::new(name),
        from: from.clone(),
    };
    s.put(name, "staged\r\n");
    s.git(&["add", "-A"]);
    // Which only a raw copy brings back.
    s.put(name, "not\nstaged\r\n");

    let job = s.done(restore(&first));
    assert_eq!(s.read(name), "one\r\n");
    // Seen red: without `--literal-pathspecs`, which `git_on` adds, the name is a pattern.
    assert_eq!(s.read("dir with space/a.txt"), "not named either\r\n");
    assert_eq!(s.git(&["show", &format!(":{name}")]), "staged\n");

    let undo = job.restore_discarded().expect("a copy was kept");
    assert_eq!(s.send(undo).state, JobState::Done(Ok(())));
    // Seen red: with `keep` instead of `keep_around`, the undo refuses, because the restored file
    // isn't as the index has it.
    assert_eq!(s.read(name), "not\nstaged\r\n");
}

#[test]
fn a_restore_the_commit_or_the_disk_has_no_place_for_changes_nothing() {
    let mut s = Sandbox::with(|repo| {
        put(repo, "file", "1\n");
        put(repo, "gone", "1\n");
        common::git(repo, &["add", "-A"]);
        common::git(repo, &["commit", "--quiet", "-m", "first"]);
        std::fs::remove_file(repo.join("gone")).unwrap();
        put(repo, "gone/keep", "mine\n");
    });
    let head = Oid::from_hex(s.git(&["rev-parse", "HEAD"]).trim().to_owned());
    let restore = |path: &str| LocalWrite::RestoreFile {
        path: RepoPath::new(path),
        from: head.clone(),
    };
    s.put("later", "not in the commit\n");
    let JobState::Done(Err(error)) = s.send(Intent::Write(restore("later"))).state.clone() else {
        panic!("git has no such file to restore");
    };
    assert!(error.contains("did not match any file"), "{error}");
    assert_eq!(s.read("later"), "not in the commit\n");

    let JobState::Done(Err(error)) = s.send(Intent::Write(restore("gone"))).state.clone() else {
        panic!("a directory is in its place");
    };
    assert_eq!(error, "gone wasn't restored: gone/ is in its place\n");
    assert_eq!(s.read("gone/keep"), "mine\n");
}
