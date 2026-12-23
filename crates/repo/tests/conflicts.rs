//! A conflicted file as a user resolves it: what the Snapshot shows of it, and what the Local
//! writes make of it on disk and in the index, against git.

mod common;

use std::path::Path;
use std::sync::Arc;

use cairn_repo::merge::{ChunkKind, Merge, Resolution, Source};
use cairn_repo::{
    Conflict, ConflictKind, Intent, LocalWrite, Oid, ReopenConflict, RepoPath, ResolveConflict,
    Side, SideName, SideRole, Snapshot, Whole,
};
use common::writing::{Sandbox, put};
use common::{Harness, git, git_output};

/// The conflict at `path` as it is now, from a service of its own, so that no earlier answer can
/// be taken for it.
fn conflict(repo: &Path, path: &str) -> Option<Arc<Conflict>> {
    let harness = Harness::start();
    harness.service.send(Intent::Open(repo.to_owned()));
    let path = Some(RepoPath::new(path));
    harness.service.send(Intent::ShowConflict(path));
    let whole = |s: &Snapshot| match s {
        Snapshot::Conflict(s) => {
            let conflict = s.result.as_ref().unwrap().conflict.as_deref();
            let kind = conflict.map(|conflict| &conflict.kind);
            !matches!(kind, Some(ConflictKind::Text { fresh: None, .. }))
        }
        _ => false,
    };
    let seen = harness.drain_until(whole);
    let Some(Snapshot::Conflict(last)) = seen.into_iter().rfind(whole) else {
        unreachable!("it was waited for");
    };
    last.result.as_ref().unwrap().conflict.clone()
}

fn text(conflict: &Conflict) -> (&Arc<Merge>, &[u8]) {
    match &conflict.kind {
        ConflictKind::Text { merge, fresh } => (merge, fresh.as_deref().unwrap()),
        other => panic!("not a text conflict: {other:?}"),
    }
}

fn resolution(conflict: &Conflict, content: impl Into<Vec<u8>>, stage: bool) -> LocalWrite {
    LocalWrite::ResolveConflict(Arc::new(ResolveConflict {
        path: conflict.path.clone(),
        saw: conflict.seen.clone(),
        content: content.into().into(),
        executable: None,
        stage,
    }))
}

/// Every conflict resolved with these versions.
fn taken(conflict: &Conflict, sources: &[Source]) -> Vec<u8> {
    let merge = text(conflict).0;
    let all: Vec<_> = (0..merge.conflicts())
        .map(|index| merge.take(index, sources))
        .collect();
    merge.resolve(&all)
}

fn commit(repo: &Path, message: &str) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "--quiet", "--allow-empty", "-m", message]);
}

/// `main` and `topic`, each with a commit of its own on top of one they share. `main` is checked
/// out.
fn diverged(
    config: &[(&str, &str)],
    base: impl FnOnce(&Path),
    main: impl FnOnce(&Path),
    topic: impl FnOnce(&Path),
) -> Sandbox {
    Sandbox::with(|repo| {
        for (key, value) in config {
            git(repo, &["config", key, value]);
        }
        base(repo);
        commit(repo, "Start");
        git(repo, &["switch", "--quiet", "-c", "topic"]);
        topic(repo);
        commit(repo, "Change on topic");
        git(repo, &["switch", "--quiet", "main"]);
        main(repo);
        commit(repo, "Change on main");
    })
}

/// Both sides change `file.txt` in the same two places, and each another place of its own.
fn two_conflicts(config: &[(&str, &str)], eol: &str) -> Sandbox {
    let file = |first: &str, own: &str, their: &str, last: &str| {
        [
            "top", first, "2", "3", own, "5", "6", their, "8", "9", last, "end", "",
        ]
        .join(eol)
    };
    let write = |text: String| move |repo: &Path| put(repo, "a dir/file.txt", &text);
    diverged(
        config,
        write(file("1", "4", "7", "10")),
        write(file("one", "four", "7", "ten")),
        write(file("uno", "4", "siete", "diez")),
    )
}

const FILE: &str = "a dir/file.txt";

/// Runs a git that stops at a conflict.
fn stops(sandbox: &Sandbox, args: &[&str]) {
    let out = git_output(&sandbox.repo, args);
    assert!(!out.status.success(), "git {args:?} didn't stop");
}

fn porcelain(sandbox: &Sandbox) -> String {
    sandbox.git(&["status", "--porcelain", "--untracked-files=all"])
}

fn name(side: &SideName) -> (SideRole, Option<&str>, Option<&str>) {
    let subject = side.commit.as_ref().map(|(_, subject)| subject.as_str());
    (side.role, side.branch.as_deref(), subject)
}

#[test]
fn a_merge_is_resolved_one_conflict_at_a_time() {
    let mut sandbox = two_conflicts(&[], "\n");
    stops(&sandbox, &["merge", "topic"]);

    let first = conflict(&sandbox.repo, FILE).unwrap();
    let (merge, fresh) = text(&first);
    assert_eq!(merge.conflicts(), 2);
    assert_eq!(**merge.file.content(), *fresh);
    let kinds: Vec<_> = merge.chunks.iter().map(|chunk| chunk.kind).collect();
    use ChunkKind::{Conflict, Ours, Same, Theirs};
    assert_eq!(
        kinds,
        [
            Same, Conflict, Same, Ours, Same, Theirs, Same, Conflict, Same
        ]
    );
    assert_eq!(
        name(&first.ours),
        (SideRole::Here, Some("main"), Some("Change on main"))
    );
    assert_eq!(
        name(&first.theirs),
        (SideRole::Merged, Some("topic"), Some("Change on topic"))
    );

    // Half of it: the file is saved, and stays in conflict.
    let half = merge.resolve(&[merge.take(0, &[Source::Theirs]), Resolution::Open]);
    sandbox.done(resolution(&first, half.clone(), false));
    assert_eq!(sandbox.read(FILE).into_bytes(), half);
    assert_eq!(porcelain(&sandbox), "UU \"a dir/file.txt\"\n");

    let second = conflict(&sandbox.repo, FILE).unwrap();
    assert_eq!(text(&second).0.conflicts(), 1);
    let whole = taken(&second, &[Source::Ours, Source::Theirs]);
    sandbox.done(resolution(&second, whole, true));
    let expected = "top\nuno\n2\n3\nfour\n5\n6\nsiete\n8\n9\nten\ndiez\nend\n";
    assert_eq!(sandbox.read(FILE), expected);
    assert_eq!(sandbox.git(&["show", &format!(":{FILE}")]), expected);
    assert_eq!(porcelain(&sandbox), "M  \"a dir/file.txt\"\n");
    assert!(conflict(&sandbox.repo, FILE).is_none());
    sandbox.done(LocalWrite::Continue { message: None });
    assert_eq!(porcelain(&sandbox), "");
}

/// In a rebase the user's own commit is git's "theirs".
#[test]
fn the_sides_of_a_rebase_a_pick_a_revert_and_a_stash_have_their_own_names() {
    let sandbox = two_conflicts(&[], "\n");
    git(&sandbox.repo, &["switch", "--quiet", "topic"]);
    stops(&sandbox, &["rebase", "main"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    assert_eq!(
        name(&found.ours),
        (SideRole::Onto, Some("main"), Some("Change on main"))
    );
    assert_eq!(
        name(&found.theirs),
        (SideRole::Moved, Some("topic"), Some("Change on topic"))
    );
    assert!(taken(&found, &[Source::Theirs]).starts_with(b"top\nuno\n"));
    git(&sandbox.repo, &["rebase", "--abort"]);

    git(&sandbox.repo, &["switch", "--quiet", "main"]);
    stops(&sandbox, &["cherry-pick", "topic"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    assert_eq!(name(&found.ours).1, Some("main"));
    assert_eq!(
        name(&found.theirs),
        (SideRole::Picked, None, Some("Change on topic"))
    );
    let topic = git(&sandbox.repo, &["rev-parse", "topic"]);
    assert_eq!(
        found.theirs.label(),
        format!("{} (Change on topic)", &topic[..7])
    );
    git(&sandbox.repo, &["cherry-pick", "--abort"]);

    sandbox.put(FILE, &sandbox.read(FILE).replace("one", "eins"));
    git(&sandbox.repo, &["commit", "--quiet", "-am", "Later"]);
    stops(&sandbox, &["revert", "HEAD~1"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    assert_eq!(
        name(&found.theirs),
        (SideRole::BeforeReverted, None, Some("Change on main"))
    );
    assert!(taken(&found, &[Source::Theirs]).starts_with(b"top\n1\n"));
    git(&sandbox.repo, &["revert", "--abort"]);

    sandbox.put(FILE, &sandbox.read(FILE).replace("eins", "stashed"));
    git(&sandbox.repo, &["stash"]);
    sandbox.put(FILE, &sandbox.read(FILE).replace("eins", "committed"));
    git(&sandbox.repo, &["commit", "--quiet", "-am", "Last"]);
    stops(&sandbox, &["stash", "pop"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    assert_eq!(
        name(&found.ours),
        (SideRole::Here, Some("main"), Some("Last"))
    );
    assert_eq!(name(&found.theirs), (SideRole::Stashed, None, None));
    assert!(taken(&found, &[Source::Theirs]).starts_with(b"top\nstashed\n"));
}

/// With `core.autocrlf` the file on disk ends its lines with `\r\n` and the index with `\n`, and
/// without it a file can have `\r\n` in both.
#[test]
fn line_endings_stay_as_they_are() {
    for (autocrlf, stored) in [("true", "\n"), ("false", "\r\n")] {
        let mut sandbox = two_conflicts(&[("core.autocrlf", autocrlf)], "\r\n");
        stops(&sandbox, &["merge", "topic"]);
        let found = conflict(&sandbox.repo, FILE).unwrap();
        let (merge, fresh) = text(&found);
        assert_eq!(**merge.file.content(), *fresh);
        sandbox.done(resolution(&found, taken(&found, &[Source::Theirs]), true));
        let lines = "top uno 2 3 four 5 6 siete 8 9 diez end ".split(' ');
        let lines: Vec<_> = lines.collect();
        assert_eq!(
            sandbox.read(FILE),
            lines.join("\r\n"),
            "autocrlf={autocrlf}"
        );
        // Seen red: the sides read with `cat-file blob`, without `--filters`.
        let index = sandbox.git(&["show", &format!(":{FILE}")]);
        assert_eq!(index, lines.join(stored), "autocrlf={autocrlf}");
        assert_eq!(porcelain(&sandbox), "M  \"a dir/file.txt\"\n");
    }
}

#[test]
fn a_file_someone_else_changed_is_left_alone() {
    let mut sandbox = two_conflicts(&[], "\n");
    stops(&sandbox, &["merge", "topic"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    let whole = taken(&found, &[Source::Ours]);

    let edited = sandbox.read(FILE) + "from an editor\n";
    sandbox.put(FILE, &edited);
    // Seen red: `replace` without its look at what is on disk.
    let error = sandbox.fails(resolution(&found, whole.clone(), true));
    assert!(error.contains("has changed since"), "{error}");
    assert_eq!(sandbox.read(FILE), edited);
    assert_eq!(porcelain(&sandbox), "UU \"a dir/file.txt\"\n");

    // The control: with what is there now it goes through.
    let found = conflict(&sandbox.repo, FILE).unwrap();
    assert!(found.seen.worktree.as_deref().unwrap() == edited.as_bytes());
    sandbox.done(resolution(&found, whole.clone(), true));
    let error = sandbox.fails(resolution(&found, whole, true));
    assert!(error.contains("no longer in conflict"), "{error}");
}

/// The same file, but in conflict with another commit by now.
#[test]
fn another_conflict_in_the_same_file_is_left_alone() {
    let mut sandbox = two_conflicts(&[], "\n");
    stops(&sandbox, &["merge", "topic"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    let before = sandbox.read(FILE);
    let id = sandbox.git(&["hash-object", "-w", "--stdin", "--path", "x"]);
    let entry = format!("100644 {} 3\t{FILE}\n", id.trim());
    let input = sandbox.dir.path().join("entry");
    std::fs::write(&input, entry).unwrap();
    let input = common::slash(&input);
    sandbox.git(&[
        "-c",
        &format!("alias.set=!git update-index --index-info < '{input}'"),
        "set",
    ]);
    assert_eq!(sandbox.read(FILE), before);
    // Seen red: `resolve` without comparing the stages.
    let error = sandbox.fails(resolution(&found, "x\n", true));
    assert!(error.contains("has changed since"), "{error}");
    assert_eq!(sandbox.read(FILE), before);
}

#[test]
fn a_resolution_can_be_taken_back_until_the_merge_goes_on() {
    let mut sandbox = two_conflicts(&[], "\n");
    stops(&sandbox, &["merge", "topic"]);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    let (before, index) = (sandbox.read(FILE), sandbox.git(&["ls-files", "-s"]));
    let content: Arc<[u8]> = taken(&found, &[Source::Ours]).into();
    let head = Oid::from_hex(sandbox.git(&["rev-parse", "HEAD"]).trim());
    let reopen = LocalWrite::ReopenConflict(Arc::new(ReopenConflict {
        path: found.path.clone(),
        saw: found.seen.clone(),
        content: content.clone(),
        head: Some(head),
    }));
    sandbox.done(resolution(&found, &content[..], true));
    sandbox.done(reopen.clone());
    assert_eq!(sandbox.read(FILE), before);
    assert_eq!(sandbox.git(&["ls-files", "-s"]), index);
    assert_eq!(conflict(&sandbox.repo, FILE), Some(found.clone()));

    sandbox.done(resolution(&found, &content[..], true));
    sandbox.done(LocalWrite::Continue { message: None });
    // Seen red: `reopen` without its look at HEAD.
    let error = sandbox.fails(reopen);
    assert!(error.contains("has gone on"), "{error}");
    assert_eq!(porcelain(&sandbox), "");
}

#[test]
fn what_was_resolved_by_hand_stays_and_git_s_own_merge_is_there_to_start_over() {
    let sandbox = two_conflicts(&[], "\n");
    stops(&sandbox, &["merge", "topic"]);
    let git_s = sandbox.read(FILE);
    let by_hand = "top\nmine\n2\n3\nfour\n5\n6\nsiete\n8\n9\nmine too\nend\n";
    sandbox.put(FILE, by_hand);
    let found = conflict(&sandbox.repo, FILE).unwrap();
    let (merge, fresh) = text(&found);
    assert_eq!(merge.conflicts(), 0);
    assert_eq!(merge.resolve(&[]), by_hand.as_bytes());
    assert_eq!(String::from_utf8_lossy(fresh), git_s);

    // A file that is gone is shown as git merged it.
    std::fs::remove_file(sandbox.repo.join(FILE)).unwrap();
    let found = conflict(&sandbox.repo, FILE).unwrap();
    assert_eq!(text(&found).0.conflicts(), 2);
    assert_eq!(found.seen.worktree, None);
    let mut sandbox = sandbox;
    sandbox.done(resolution(&found, taken(&found, &[Source::Theirs]), true));
    assert_eq!(porcelain(&sandbox), "M  \"a dir/file.txt\"\n");
}

#[test]
fn a_file_with_its_own_marker_size_and_diff3_shows_the_base() {
    let mut sandbox = two_conflicts(&[("merge.conflictStyle", "diff3")], "\n");
    std::fs::write(
        sandbox.repo.join(".git/info/attributes"),
        "*.txt conflict-marker-size=12\n",
    )
    .unwrap();
    stops(&sandbox, &["merge", "topic"]);
    assert!(sandbox.read(FILE).contains("\n|||||||||||| "));
    let found = conflict(&sandbox.repo, FILE).unwrap();
    let merge = text(&found).0;
    // Seen red: the default size whatever `conflict-marker-size` says.
    assert_eq!((merge.conflicts(), merge.marker_size()), (2, 12));
    assert_eq!(merge.base.slice(merge.base_of(1)), b"10\n");
    sandbox.done(resolution(&found, taken(&found, &[Source::Base]), true));
    assert!(sandbox.read(FILE).starts_with("top\n1\n2\n"));
}

#[test]
fn a_file_one_side_deleted_shows_what_the_other_changed() {
    let sandbox = diverged(
        &[],
        |repo| {
            put(repo, "gone here", "a\nb\n");
            put(repo, "gone there", "a\nb\n");
        },
        |repo| {
            std::fs::remove_file(repo.join("gone here")).unwrap();
            put(repo, "gone there", "a\nB\n");
        },
        |repo| {
            put(repo, "gone here", "a\nB\n");
            std::fs::remove_file(repo.join("gone there")).unwrap();
        },
    );
    stops(&sandbox, &["merge", "topic"]);
    for (path, by) in [("gone here", Side::Ours), ("gone there", Side::Theirs)] {
        let found = conflict(&sandbox.repo, path).unwrap();
        let ConflictKind::Deleted {
            by: side,
            change: Some((before, after)),
            edited: false,
        } = &found.kind
        else {
            panic!("{:?}", found.kind);
        };
        assert_eq!(*side, by);
        assert_eq!(
            (&**before.content(), &**after.content()),
            (&b"a\nb\n"[..], &b"a\nB\n"[..])
        );
    }
    sandbox.put("gone there", "edited\n");
    let found = conflict(&sandbox.repo, "gone there").unwrap();
    assert!(matches!(
        found.kind,
        ConflictKind::Deleted { edited: true, .. }
    ));
}

#[test]
fn a_file_both_sides_added_is_resolved_line_by_line() {
    let mut sandbox = diverged(
        &[],
        |_| {},
        |repo| put(repo, "new.txt", "same\nmain\nlast"),
        |repo| put(repo, "new.txt", "same\ntopic\nlast"),
    );
    stops(&sandbox, &["merge", "topic"]);
    let found = conflict(&sandbox.repo, "new.txt").unwrap();
    let merge = text(&found).0;
    assert!(merge.base.is_empty() && found.seen.base.is_none());
    assert_eq!(merge.conflicts(), 1);
    sandbox.done(resolution(&found, taken(&found, &[Source::Theirs]), true));
    assert_eq!(sandbox.read("new.txt"), "same\ntopic\nlast");
}

/// The three paths of a rename that differs are one conflict, and are settled together.
#[test]
fn a_file_renamed_on_both_sides_is_one_conflict_of_three_paths() {
    for (keep, left) in [
        // As on main already.
        (Some(Side::Ours), ""),
        (Some(Side::Theirs), "R  on main -> on topic\n"),
        (None, "A  on topic\n"),
    ] {
        let mut sandbox = diverged(
            &[],
            |repo| put(repo, "old", "a\nb\nc\nd\ne\n"),
            |repo| {
                git(repo, &["mv", "old", "on main"]);
            },
            |repo| {
                git(repo, &["mv", "old", "on topic"]);
            },
        );
        stops(&sandbox, &["merge", "topic"]);
        let paths = ["old", "on main", "on topic"].map(RepoPath::new).to_vec();
        for path in &paths {
            let found = conflict(&sandbox.repo, &path.to_string()).unwrap();
            let ConflictKind::Renamed { from, ours, theirs } = &found.kind else {
                panic!("{:?}", found.kind);
            };
            assert_eq!([from, ours, theirs], [&paths[0], &paths[1], &paths[2]]);
        }
        sandbox.done(match keep {
            Some(side) => LocalWrite::TakeSide { paths, side },
            None => LocalWrite::MarkResolved(paths),
        });
        assert_eq!(porcelain(&sandbox).replace('"', ""), left);
        assert!(!sandbox.exists("old"));
    }
}

#[test]
fn what_has_no_lines_is_taken_whole() {
    let entry = |repo: &Path, mode: &str, id: &str, path: &str| {
        let info = format!("{mode},{id},{path}");
        git(repo, &["update-index", "--add", "--cacheinfo", &info]);
    };
    // A commit is any id to the index, and a link is its target, so that this needs neither a
    // submodule nor a file system with links.
    let side = |n: &'static str| {
        move |repo: &Path| {
            std::fs::write(repo.join("image.bin"), format!("\0{}", n.repeat(5))).unwrap();
            put(
                repo,
                "big.lfs",
                &format!("version x\noid {n}\nsize {n}00\n"),
            );
            put(repo, "link", &format!("target-{n}"));
            git(repo, &["add", "-A"]);
            let link = git(repo, &["hash-object", "-w", "link"]);
            entry(repo, "120000", link.trim(), "link");
            entry(repo, "160000", &n.repeat(40), "module");
            git(repo, &["commit", "--quiet", "-m", n]);
            git(repo, &["reset", "--quiet", "--hard"]);
        }
    };
    let sandbox = Sandbox::with(|repo| {
        std::fs::write(repo.join(".git/info/attributes"), "*.lfs filter=lfs\n").unwrap();
        git(repo, &["config", "core.symlinks", "false"]);
        side("1")(repo);
        git(repo, &["switch", "--quiet", "-c", "topic"]);
        side("2")(repo);
        git(repo, &["switch", "--quiet", "main"]);
        side("3")(repo);
    });
    stops(&sandbox, &["merge", "topic"]);
    let kind = |path: &str| conflict(&sandbox.repo, path).unwrap().kind.clone();
    assert_eq!(
        kind("image.bin"),
        ConflictKind::Whole {
            why: Whole::Binary,
            ours: Some(6),
            theirs: Some(6)
        }
    );
    assert_eq!(
        kind("big.lfs"),
        ConflictKind::Whole {
            why: Whole::Lfs,
            ours: Some(300),
            theirs: Some(200)
        }
    );
    assert_eq!(
        kind("link"),
        ConflictKind::Symlink {
            ours: "target-3".to_owned(),
            theirs: "target-2".to_owned()
        }
    );
    let commit = |n: &str| Some((Oid::from_hex(n.repeat(40)), None));
    assert_eq!(
        kind("module"),
        ConflictKind::Submodule {
            ours: commit("3"),
            theirs: commit("2")
        }
    );
}

/// Only theirs made the file a program, so the merged one is, also where the file system can't
/// say so. Where the sides disagree with no base, the user says it.
#[test]
fn the_merged_file_can_be_run_when_one_side_made_it_so() {
    let mode = |repo: &Path, path: &str, text: &str, mode: &str| {
        put(repo, path, text);
        git(repo, &["add", path]);
        git(repo, &["update-index", mode, path]);
        // Where the file system has modes, `git add` reads them from it.
        #[cfg(unix)]
        if mode == "--chmod=+x" {
            common::make_executable(&repo.join(path));
        }
    };
    let mut sandbox = diverged(
        &[],
        |repo| mode(repo, "run", "0\n", "--chmod=-x"),
        |repo| {
            mode(repo, "run", "1\n", "--chmod=-x");
            mode(repo, "added", "1\n", "--chmod=-x");
        },
        |repo| {
            mode(repo, "run", "2\n", "--chmod=+x");
            mode(repo, "added", "2\n", "--chmod=+x");
        },
    );
    stops(&sandbox, &["merge", "topic"]);
    let staged = |sandbox: &Sandbox, path| sandbox.git(&["ls-files", "-s", path])[..6].to_owned();
    let found = conflict(&sandbox.repo, "run").unwrap();
    assert_eq!(found.executable, Some(true));
    sandbox.done(resolution(&found, "both\n", true));
    // Seen red on Windows: without `update-index --chmod`.
    assert_eq!(staged(&sandbox, "run"), "100755");

    let found = conflict(&sandbox.repo, "added").unwrap();
    assert_eq!(found.executable, None);
    sandbox.done(LocalWrite::ResolveConflict(Arc::new(ResolveConflict {
        path: found.path.clone(),
        saw: found.seen.clone(),
        content: b"both\n"[..].into(),
        executable: Some(true),
        stage: true,
    })));
    assert_eq!(staged(&sandbox, "added"), "100755");
}

/// The Snapshot follows the file, as an edit in another program or the user's own save changes
/// it, and says when the conflict is over.
#[test]
fn the_conflict_shown_follows_the_file() {
    let mut sandbox = two_conflicts(&[], "\n");
    stops(&sandbox, &["merge", "topic"]);
    let shows = |sandbox: &mut Sandbox, what: &dyn Fn(Option<&Conflict>) -> bool| {
        let is = |s: &Snapshot| match s {
            Snapshot::Conflict(s) => what(s.result.as_ref().unwrap().conflict.as_deref()),
            _ => false,
        };
        sandbox.harness.drain_until(is);
    };
    let path = Some(RepoPath::new(FILE));
    sandbox.harness.service.send(Intent::ShowConflict(path));
    let has = |conflicts| {
        move |c: Option<&Conflict>| match c.map(|c| &c.kind) {
            Some(ConflictKind::Text { merge, .. }) => merge.conflicts() == conflicts,
            _ => false,
        }
    };
    shows(&mut sandbox, &has(2));
    let first = conflict(&sandbox.repo, FILE).unwrap();
    let half = text(&first).0.resolve(&[Resolution::Text(b"x\n".to_vec())]);
    sandbox.put(FILE, std::str::from_utf8(&half).unwrap());
    // Seen red: `refresh_conflict` leaving out a change to the worktree alone.
    shows(&mut sandbox, &has(1));
    sandbox.write(LocalWrite::MarkResolved(vec![RepoPath::new(FILE)]));
    let last = sandbox.seen.iter().rev().find_map(|s| match s {
        Snapshot::Conflict(s) => Some(s.result.as_ref().unwrap().conflict.is_none()),
        _ => None,
    });
    if last != Some(true) {
        shows(&mut sandbox, &|c| c.is_none());
    }
}
