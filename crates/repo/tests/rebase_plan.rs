//! Interactive rebases from a plan: what the plan is made from, every kind of step, what follows
//! when git stops, and the way back.

mod common;

use std::path::Path;

use cairn_repo::{
    CommitRequest, InProgress, Intent, JobState, LocalWrite, Oid, PullMode, RebaseAction,
    RebaseFrom, RebasePlan, RebaseRange, RebaseStep, Snapshot,
};
use cairn_write::Git;
use common::sandbox::{Sandbox, Session, identify, paths};
use common::{git, make_executable, slash};

use RebaseAction::{Drop, Edit, Fixup, Pick, Reword, Squash};

/// A message no part of which may be lost on the way to git: comment signs, quotes, what a shell
/// would expand, other scripts, and the line ends of a text pasted on Windows.
const HARD: &str =
    "#72 it's \"quoted\" $HOME `id` \\n\r\n\r\n# not a comment\r\nünïcode 日本 🎉\r\n#end";
const HARD_AS_COMMITTED: &str =
    "#72 it's \"quoted\" $HOME `id` \\n\n\n# not a comment\nünïcode 日本 🎉\n#end";

fn reword(message: &str) -> RebaseAction {
    Reword(message.to_owned())
}

fn squash(message: &str) -> RebaseAction {
    Squash(message.to_owned())
}

/// The plan that does this to these commits, oldest first.
fn plan(sandbox: &Sandbox, base: Option<&Oid>, steps: &[(&Oid, RebaseAction)]) -> RebasePlan {
    RebasePlan {
        base: base.cloned(),
        steps: (steps.iter())
            .map(|(commit, action)| RebaseStep {
                commit: (*commit).clone(),
                action: action.clone(),
            })
            .collect(),
        expected_head: sandbox.id("HEAD"),
        autostash: false,
        update_refs: false,
    }
}

fn rebase(sandbox: &Sandbox, base: Option<&Oid>, steps: &[(&Oid, RebaseAction)]) -> LocalWrite {
    LocalWrite::RebasePlan(plan(sandbox, base, steps))
}

fn go_on() -> LocalWrite {
    LocalWrite::Continue { message: None }
}

fn ask(session: &mut Session, from: RebaseFrom) -> Result<RebaseRange, String> {
    let answers = |seen: &common::Seen| -> Vec<Result<RebaseRange, String>> {
        let answer = |snapshot: &Snapshot| match snapshot {
            Snapshot::Rebase(range) => Some(range.result.clone()),
            _ => None,
        };
        seen.all.iter().filter_map(answer).collect()
    };
    let before = answers(&session.seen).len();
    let intent = Intent::ShowRebase(Some(from));
    session.harness.service.send(intent);
    session.until("the commits to rebase", |seen| {
        answers(seen).get(before).cloned()
    })
}

/// Runs `write`, which has to finish the rebase, and returns what it offers to undo it with.
fn undo_of(session: &mut Session, write: LocalWrite) -> LocalWrite {
    let job = session.write(write);
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert!(job.undo().is_some(), "the offer every Job makes: {job:?}");
    match job.undo_rebase() {
        Some(Intent::Write(undo)) => undo,
        other => panic!("no way back, but {other:?}: {job:?}"),
    }
}

/// `one` to `five`, each of which adds a file of its own, on `main`.
fn five() -> (Sandbox, [Oid; 5]) {
    let sandbox = Sandbox::empty();
    let ids = ["one", "two", "three", "four", "five"]
        .map(|name| sandbox.commit(&format!("{name}.txt"), &format!("{name}\n"), name));
    (sandbox, ids)
}

fn in_order(ids: &[Oid]) -> Vec<(&Oid, RebaseAction)> {
    ids.iter().map(|id| (id, Pick)).collect()
}

fn hook(sandbox: &Sandbox, name: &str, script: &str) {
    let hook = sandbox.repo.join(".git/hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{script}")).unwrap();
    make_executable(&hook);
}

fn over(session: &mut Session) {
    session.state_where("nothing in progress", |state| {
        state.in_progress.is_none() && state.editing.is_none()
    });
}

fn stopped(session: &mut Session, step: usize) {
    session.state_where(&format!("a rebase at step {step}"), |state| {
        matches!(&state.in_progress, Some(InProgress::Rebase { step: at, .. }) if *at == step)
    });
}

#[test]
fn a_plan_says_what_becomes_of_each_commit() {
    let (sandbox, [one, two, three, four, five]) = five();
    sandbox.git(&["switch", "--quiet", "-c", "other", three.as_str()]);
    sandbox.git(&[
        "commit",
        "--quiet",
        "--amend",
        "--author=Ada <ada@cairn.invalid>",
        "--date=@1700000000 -0330",
        "-m",
        "three\n\nwith a body",
    ]);
    let ada = sandbox.id("HEAD");
    sandbox.git(&["cherry-pick", four.as_str(), five.as_str()]);
    let (four, five) = (sandbox.id("HEAD~1"), sandbox.id("HEAD"));
    let mut session = Session::open(&sandbox.repo);

    let undo = undo_of(
        &mut session,
        rebase(
            &sandbox,
            Some(&one),
            &[
                (&two, Pick),
                (&five, reword("cinq")),
                (&ada, squash("three and four")),
                (&four, Drop),
            ],
        ),
    );
    over(&mut session);
    assert_eq!(sandbox.subjects(), ["three and four", "two", "one"]);
    assert_eq!(sandbox.id("HEAD^"), two, "a commit that stays keeps its id");
    assert!(!sandbox.repo.join("four.txt").exists());
    assert_eq!(sandbox.read("three.txt"), "three\n");
    assert!(sandbox.is_clean());

    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), five);
    assert_eq!(sandbox.git(&["branch", "--show-current"]), "other");

    session.succeeds(rebase(
        &sandbox,
        Some(&one),
        &[
            (&ada, reword("drei\n\nmit mehr")),
            (&two, Fixup),
            (&four, Pick),
            (&five, Pick),
        ],
    ));
    assert_eq!(sandbox.subjects(), ["five", "four", "drei", "one"]);
    let of = |format: &str| sandbox.git(&["log", "-1", format, "HEAD~2"]);
    assert_eq!(of("--format=%B"), "drei\n\nmit mehr");
    // A new message doesn't make the user the author, nor today the day it was written.
    let written =
        of("--format=%an <%ae> %ad|%cn").replace("Tue Nov 14 18:43:20 2023 -0330", "then");
    assert_eq!(written, "Ada <ada@cairn.invalid> then|Local User");
}

/// Gives [`HARD`] to a commit, and to three in one, of the last four in `repo`.
fn arrives_whole(repo: &Path, how: &str) {
    let id = |name: &str| Oid::from_hex(git(repo, &["rev-parse", name]).trim());
    let step = |name: &str, action| RebaseStep {
        commit: id(name),
        action,
    };
    let mut session = Session::open(repo);
    session.succeeds(LocalWrite::RebasePlan(RebasePlan {
        base: Some(id("HEAD~4")),
        steps: vec![
            step("HEAD~3", reword(HARD)),
            step("HEAD~2", Pick),
            step("HEAD~1", Fixup),
            step("HEAD", squash(HARD)),
        ],
        expected_head: id("HEAD"),
        autostash: false,
        update_refs: false,
    }));
    for commit in ["HEAD", "HEAD^"] {
        let message = git(repo, &["log", "-1", "--format=%B", commit]);
        assert_eq!(message.trim_end(), HARD_AS_COMMITTED, "{commit} {how}");
    }
    assert_eq!(git(repo, &["rev-list", "--count", "HEAD"]).trim(), "3");
}

// Seen red: with a `reword` step in the todo list instead of a copy, every message stays as it was.
#[test]
fn a_message_arrives_as_it_was_written_whatever_is_in_it_and_wherever_the_repository_is() {
    let outer = tempfile::tempdir().unwrap();
    let main = outer.path().join("it's the $main one");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "--quiet", "-b", "main"]);
    identify(&main);
    for name in ["one", "two", "three", "four", "five"] {
        std::fs::write(main.join(name), name).unwrap();
        git(&main, &["add", "."]);
        git(&main, &["commit", "--quiet", "-m", name]);
    }
    // A linked worktree keeps its rebase in another place than the repository.
    let linked = outer.path().join("a linked  one");
    let add = ["worktree", "add", "--quiet", "-b", "linked"];
    git(&main, &[&add[..], &[&slash(&linked)]].concat());
    arrives_whole(&linked, "in a linked worktree");
    let before = git(&main, &["rev-parse", "HEAD"]);
    for (key, value) in [
        ("core.commentChar", "auto"),
        ("commit.cleanup", "strip"),
        ("rebase.instructionFormat", "%an"),
        ("rebase.missingCommitsCheck", "error"),
        ("rebase.autoSquash", "true"),
        ("rebase.rebaseMerges", "true"),
        ("rebase.updateRefs", "true"),
    ] {
        git(&main, &["config", key, value]);
        arrives_whole(&main, &format!("with {key}={value}"));
        git(&main, &["config", "--unset", key]);
        git(&main, &["reset", "--quiet", "--hard", before.trim()]);
    }
}

/// `file.txt` is written by `a`, `b` and `c` in turn, so none of them fits without the ones before
/// it. After `one`, on `main`.
fn overlapping() -> (Sandbox, [Oid; 4]) {
    let sandbox = Sandbox::new();
    let one = sandbox.id("HEAD");
    let [a, b, c] =
        ["a", "b", "c"].map(|name| sandbox.commit("file.txt", &format!("{name}\n"), name));
    (sandbox, [one, a, b, c])
}

fn resolve(sandbox: &Sandbox, session: &mut Session, text: &str) {
    sandbox.write("file.txt", text);
    session.succeeds(LocalWrite::MarkResolved(paths(&["file.txt"])));
}

#[test]
fn a_reorder_that_conflicts_stops_and_goes_on_with_the_new_message() {
    let (sandbox, [one, a, b, c]) = overlapping();
    let before = sandbox.id("HEAD");
    let mut session = Session::open(&sandbox.repo);
    let write = rebase(
        &sandbox,
        Some(&one),
        &[(&a, Pick), (&c, reword(HARD)), (&b, Pick)],
    );

    let error = session.fails(write.clone());
    assert!(error.contains("CONFLICT (content)"), "{error}");
    stopped(&mut session, 2);
    let state = session.state_where("the stopped rebase", |state| state.in_progress.is_some());
    assert_eq!(state.editing, None, "a conflict isn't a stop to edit");
    session.succeeds(LocalWrite::Abort);
    over(&mut session);
    assert_eq!(sandbox.id("HEAD"), before);
    assert!(sandbox.is_clean());

    session.fails(write);
    resolve(&sandbox, &mut session, "a and c\n");
    let error = session.fails(go_on());
    assert!(error.contains("CONFLICT (content)"), "{error}");
    stopped(&mut session, 3);
    // Seen red: git's own `rebase --continue` takes the lines that start with `#` for comments.
    assert_eq!(sandbox.message(), HARD_AS_COMMITTED);
    resolve(&sandbox, &mut session, "all\n");
    let undo = undo_of(&mut session, go_on());
    assert_eq!(sandbox.subjects()[0], "b");
    assert_eq!(sandbox.read("file.txt"), "all\n");
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), before, "back to before the first Job");
}

// Seen red: with `exec git commit --amend` after the pick, skipping gives `a` the new message.
#[test]
fn skipping_a_step_leaves_out_its_new_message_too() {
    let (sandbox, [one, a, b, c]) = overlapping();
    let mut session = Session::open(&sandbox.repo);
    session.fails(rebase(
        &sandbox,
        Some(&one),
        &[(&a, Pick), (&c, reword("never")), (&b, Pick)],
    ));
    let undo = undo_of(&mut session, LocalWrite::Skip);
    over(&mut session);
    assert_eq!(sandbox.subjects(), ["b", "a", "one"]);
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), c);
}

#[test]
fn a_commit_melded_through_a_conflict_keeps_its_message() {
    let (sandbox, [one, a, b, c]) = overlapping();
    let mut session = Session::open(&sandbox.repo);
    session.fails(rebase(
        &sandbox,
        Some(&one),
        &[(&a, Pick), (&c, squash(HARD)), (&b, Fixup)],
    ));
    // Seen red: git writes `amend` here too, as it does for an `edit`.
    let state = session.state_where("the stopped rebase", |state| state.in_progress.is_some());
    assert_eq!(state.editing, None);
    resolve(&sandbox, &mut session, "a and c\n");
    session.fails(go_on());
    resolve(&sandbox, &mut session, "all\n");
    session.succeeds(go_on());
    over(&mut session);
    assert_eq!(sandbox.git(&["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(sandbox.message(), HARD_AS_COMMITTED);
    assert_eq!(sandbox.read("file.txt"), "all\n");
}

#[test]
fn an_edit_step_succeeds_and_waits_for_the_user() {
    let (sandbox, [one, two, three, four, five]) = five();
    let mut session = Session::open(&sandbox.repo);
    let job = session.write(rebase(
        &sandbox,
        Some(&one),
        &[(&two, Pick), (&three, Edit), (&four, Pick), (&five, Pick)],
    ));
    assert_eq!(job.state, JobState::Done(Ok(())));
    assert!(job.undo_rebase().is_none(), "it isn't over yet");
    let state = session.state_where("the stop", |state| state.editing.is_some());
    assert_eq!(state.editing, Some(three));

    sandbox.write("three.txt", "changed\n");
    session.succeeds(LocalWrite::StageAll);
    session.succeeds(LocalWrite::Commit(CommitRequest {
        message: "three, edited".to_owned(),
        amend: true,
        ..Default::default()
    }));
    let undo = undo_of(&mut session, go_on());
    over(&mut session);
    let subjects = ["five", "four", "three, edited", "two", "one"];
    assert_eq!(sandbox.subjects(), subjects);
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), five);
    assert_eq!(sandbox.read("three.txt"), "three\n");
}

#[test]
fn nothing_happens_once_head_has_moved() {
    let (sandbox, [one, two, three, four, five]) = five();
    let mut session = Session::open(&sandbox.repo);
    let ids = [two, three, four, five];
    let mut steps = in_order(&ids);
    steps[0].1 = Drop;
    let write = rebase(&sandbox, Some(&one), &steps);
    let later = sandbox.commit("six.txt", "six\n", "six");
    let error = session.fails(write);
    assert!(error.contains("HEAD has moved"), "{error}");
    assert_eq!(sandbox.id("HEAD"), later);

    // It moves after the Job has looked: this hook commits, and runs before git's rebase.
    hook(
        &sandbox,
        "commit-msg",
        "rm .git/hooks/commit-msg\ngit commit --quiet --allow-empty -m meanwhile\n",
    );
    steps[1].1 = reword("new");
    steps.push((&later, Pick));
    // Seen red: without the check in the sequence editor, `meanwhile` is gone.
    let error = session.fails(rebase(&sandbox, Some(&one), &steps));
    assert!(error.contains("HEAD has moved"), "{error}");
    assert_eq!(sandbox.subjects()[..2], ["meanwhile", "six"]);
    over(&mut session);
    assert!(!sandbox.repo.join(".git/cairn-rebase-todo").exists());
}

#[test]
fn a_plan_that_would_lose_a_commit_is_refused() {
    let (sandbox, [one, two, three, four, five]) = five();
    let mut session = Session::open(&sandbox.repo);
    let without_three = [(&two, Drop), (&four, Pick), (&five, Pick)];
    let twice = [
        (&two, Drop),
        (&three, Pick),
        (&three, Pick),
        (&four, Pick),
        (&five, Pick),
    ];
    for steps in [&without_three[..], &twice[..]] {
        let error = session.fails(rebase(&sandbox, Some(&one), steps));
        assert!(error.contains("doesn't name each commit once"), "{error}");
    }
    let first_melds = [(&two, Fixup), (&three, Pick), (&four, Pick), (&five, Pick)];
    let error = session.fails(rebase(&sandbox, Some(&one), &first_melds));
    assert!(error.contains("no commit before it"), "{error}");
    let ids = [one, two, three, four, five];
    let all: Vec<_> = ids.iter().map(|id| (id, Drop)).collect();
    let error = session.fails(rebase(&sandbox, None, &all));
    assert!(error.contains("no commit at all"), "{error}");
    assert_eq!(sandbox.id("HEAD"), ids[4]);
}

#[test]
fn the_first_commit_of_all_can_change_too() {
    let (sandbox, [one, two, three, four, five]) = five();
    let mut session = Session::open(&sandbox.repo);
    let range = ask(&mut session, RebaseFrom::Commit(one.clone())).unwrap();
    assert_eq!(range.base, None);
    assert_eq!(range.commits.len(), 5);

    session.succeeds(rebase(
        &sandbox,
        None,
        &[
            (&one, reword("eins")),
            (&two, Fixup),
            (&three, Pick),
            (&four, Pick),
            (&five, Pick),
        ],
    ));
    assert_eq!(sandbox.subjects(), ["five", "four", "three", "eins"]);
    assert_eq!(
        sandbox.git(&["rev-list", "--count", "--max-parents=0", "HEAD"]),
        "1"
    );

    let ids = ["HEAD~3", "HEAD~2", "HEAD~1", "HEAD"].map(|name| sandbox.id(name));
    session.succeeds(rebase(
        &sandbox,
        None,
        &[
            (&ids[2], Pick),
            (&ids[0], Pick),
            (&ids[1], Drop),
            (&ids[3], Pick),
        ],
    ));
    assert_eq!(sandbox.subjects(), ["five", "eins", "four"]);
}

#[test]
fn a_commit_left_without_changes_goes_but_one_made_empty_stays() {
    let (sandbox, [one, a, b, c]) = overlapping();
    sandbox.git(&["revert", "--no-edit", c.as_str()]);
    let undoes = sandbox.id("HEAD");
    sandbox.git(&["commit", "--quiet", "--allow-empty", "-m", "on purpose"]);
    let empty = sandbox.id("HEAD");
    let last = sandbox.commit("last.txt", "last\n", "last");
    let mut session = Session::open(&sandbox.repo);

    // The revert has nothing to take back without `c`.
    session.succeeds(rebase(
        &sandbox,
        Some(&one),
        &[
            (&a, Pick),
            (&b, Pick),
            (&c, Drop),
            (&undoes, Pick),
            (&empty, reword("still on purpose")),
            (&last, Pick),
        ],
    ));
    over(&mut session);
    assert_eq!(
        sandbox.subjects(),
        ["last", "still on purpose", "b", "a", "one"]
    );
}

#[test]
fn commits_that_cancel_out_can_be_kept_as_an_empty_one() {
    let (sandbox, [one, a, b, c]) = overlapping();
    sandbox.git(&["revert", "--no-edit", c.as_str()]);
    let undoes = sandbox.id("HEAD");
    let last = sandbox.commit("last.txt", "last\n", "last");
    let mut session = Session::open(&sandbox.repo);
    let error = session.fails(rebase(
        &sandbox,
        Some(&one),
        &[
            (&a, Pick),
            (&b, Pick),
            (&c, Pick),
            (&undoes, squash("nothing left")),
            (&last, Pick),
        ],
    ));
    assert!(error.contains("make\nit empty"), "{error}");
    // Seen red: git's own `rebase --continue` stops at the same place for ever.
    session.succeeds(go_on());
    over(&mut session);
    assert_eq!(
        sandbox.subjects(),
        ["last", "nothing left", "b", "a", "one"]
    );
}

#[test]
fn a_commit_msg_hook_has_its_say_before_anything_changes() {
    let (sandbox, [one, two, three, four, five]) = five();
    let mut session = Session::open(&sandbox.repo);
    hook(
        &sandbox,
        "commit-msg",
        "grep -q bad \"$1\" && { echo 'no bad ones'; exit 1; }\necho 'Change-Id: I1' >>\"$1\"\n",
    );
    let with = |last: &str| {
        rebase(
            &sandbox,
            Some(&one),
            &[
                (&two, reword("good")),
                (&three, reword(last)),
                (&four, Pick),
                (&five, Pick),
            ],
        )
    };
    let error = session.fails(with("bad"));
    assert!(error.contains("no bad ones"), "{error}");
    assert!(error.contains("Nothing was changed"), "{error}");
    assert_eq!(sandbox.id("HEAD"), five);
    session.succeeds(with("better"));
    let log = sandbox.git(&["log", "--format=%B", "--reverse", "HEAD~3..HEAD~1"]);
    // `four` has the hook's line only if git ran it for a pick, which it doesn't.
    assert_eq!(log, "better\nChange-Id: I1\n\nfour");
}

#[test]
fn reworded_commits_are_signed_as_the_config_says() {
    let (sandbox, [one, two, three, four, five]) = five();
    let gpg = sandbox.dir.path().join("gpg.sh");
    let script = "#!/bin/sh\ncat >/dev/null\nprintf '\\n[GNUPG:] SIG_CREATED \\n' >&2\n\
                  echo '-----BEGIN PGP SIGNATURE-----'\necho x\necho '-----END PGP SIGNATURE-----'\n";
    std::fs::write(&gpg, script).unwrap();
    make_executable(&gpg);
    sandbox.git(&["config", "gpg.program", &slash(&gpg)]);
    sandbox.git(&["config", "commit.gpgSign", "true"]);
    let mut session = Session::open(&sandbox.repo);
    session.succeeds(rebase(
        &sandbox,
        Some(&one),
        &[
            (&two, Pick),
            // Seen red: with its real parent, git takes the copy as it is, unsigned.
            (&three, reword("signed")),
            (&four, Pick),
            (&five, Pick),
        ],
    ));
    for (commit, signed) in [("HEAD~2", true), ("HEAD", true), ("HEAD~3", false)] {
        let content = sandbox.git(&["cat-file", "commit", commit]);
        assert_eq!(content.contains("gpgsig "), signed, "{commit}: {content}");
    }
}

#[test]
fn uncommitted_changes_stop_it_unless_they_are_stashed() {
    let (sandbox, [one, two, three, four, five]) = five();
    sandbox.write("one.txt", "work\n");
    let mut session = Session::open(&sandbox.repo);
    let steps = [(&two, Drop), (&three, Pick), (&four, Pick), (&five, Pick)];
    let mut plan = plan(&sandbox, Some(&one), &steps);
    let error = session.fails(LocalWrite::RebasePlan(plan.clone()));
    assert!(error.contains("You have unstaged changes"), "{error}");
    assert_eq!(sandbox.id("HEAD"), five);

    plan.autostash = true;
    let undo = undo_of(&mut session, LocalWrite::RebasePlan(plan));
    assert_eq!(sandbox.read("one.txt"), "work\n");
    assert_eq!(sandbox.git(&["stash", "list"]), "");
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), five);
    assert_eq!(sandbox.read("one.txt"), "work\n");
    assert_eq!(sandbox.read("two.txt"), "two\n");
}

#[test]
fn only_a_new_message_for_heads_commit_amends_it_whatever_is_uncommitted() {
    let (sandbox, [one, two, ..]) = five();
    sandbox.git(&["reset", "--quiet", "--hard", two.as_str()]);
    sandbox.write("one.txt", "work\n");
    sandbox.write("staged.txt", "staged\n");
    sandbox.git(&["add", "staged.txt"]);
    let status = sandbox.git(&["status", "--porcelain"]);
    let mut session = Session::open(&sandbox.repo);
    let undo = undo_of(
        &mut session,
        rebase(&sandbox, Some(&one), &[(&two, reword(HARD))]),
    );
    assert_eq!(sandbox.message(), HARD_AS_COMMITTED);
    assert_eq!(sandbox.id("HEAD^"), one);
    // Seen red: without `--only`, the staged file is in the commit.
    assert_eq!(sandbox.git(&["status", "--porcelain"]), status);
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), two);
    assert_eq!(sandbox.git(&["status", "--porcelain"]), status);
}

/// `base`, `first`, then `side` with `s1` and `s2` merged behind `main`'s own `second`, and `last`.
struct Merged {
    sandbox: Sandbox,
    base: Oid,
    first: Oid,
    second: Oid,
    s1: Oid,
    s2: Oid,
    merge: Oid,
    last: Oid,
}

fn merged() -> Merged {
    let sandbox = Sandbox::empty();
    let commit = |name: &str| sandbox.commit(&format!("{name}.txt"), &format!("{name}\n"), name);
    let base = commit("base");
    let first = commit("first");
    sandbox.git(&["switch", "--quiet", "-c", "side"]);
    let (s1, s2) = (commit("s1"), commit("s2"));
    sandbox.git(&["switch", "--quiet", "main"]);
    let second = commit("second");
    sandbox.git(&["merge", "--quiet", "--no-ff", "-m", "merge side", "side"]);
    let merge = sandbox.id("HEAD");
    let last = commit("last");
    Merged {
        sandbox,
        base,
        first,
        second,
        s1,
        s2,
        merge,
        last,
    }
}

/// Each commit of HEAD's history as its subject and those of its parents.
fn shape(sandbox: &Sandbox) -> Vec<String> {
    let log = sandbox.git(&["log", "--topo-order", "--format=%H|%P|%s"]);
    let commits: Vec<Vec<&str>> = log.lines().map(|l| l.splitn(3, '|').collect()).collect();
    let subject = |id: &str| commits.iter().find(|c| c[0] == id).unwrap()[2];
    let mut shape: Vec<String> = commits
        .iter()
        .map(|c| {
            let parents: Vec<&str> = c[1].split_whitespace().map(subject).collect();
            format!("{} < {}", c[2], parents.join(" + "))
        })
        .collect();
    shape.sort();
    shape
}

#[test]
fn merges_are_made_again_around_what_changes() {
    let m = merged();
    let sandbox = &m.sandbox;
    let mut session = Session::open(&sandbox.repo);
    let range = ask(&mut session, RebaseFrom::Commit(m.first.clone())).unwrap();
    assert_eq!(range.base.as_ref(), Some(&m.base));
    let ids: Vec<&Oid> = range.commits.iter().map(|c| &c.summary.id).collect();
    assert_eq!(ids[0], &m.first);
    assert_eq!(ids[4..], [&m.merge, &m.last]);
    let stretch = |id: &Oid| {
        let commit = range.commits.iter().find(|c| c.summary.id == *id);
        commit.unwrap().stretch
    };
    assert_eq!(stretch(&m.s1), stretch(&m.s2));
    let alone = [&m.first, &m.s1, &m.second, &m.merge, &m.last].map(stretch);
    assert_eq!(
        alone.iter().collect::<std::collections::HashSet<_>>().len(),
        5
    );

    let with = |action: &dyn Fn(&Oid) -> RebaseAction| -> Vec<(&Oid, RebaseAction)> {
        ids.iter().map(|id| (*id, action(id))).collect()
    };
    let before = m.last.clone();
    let undo = undo_of(
        &mut session,
        rebase(
            sandbox,
            Some(&m.base),
            &with(&|id| match id {
                id if *id == m.first => reword("FIRST"),
                id if *id == m.s2 => Fixup,
                id if *id == m.merge => reword("#1 MERGE"),
                _ => Pick,
            }),
        ),
    );
    over(&mut session);
    assert_eq!(
        shape(sandbox),
        [
            "#1 MERGE < second + s1",
            "FIRST < base",
            "base < ",
            "last < #1 MERGE",
            "s1 < FIRST",
            "second < FIRST",
        ]
    );
    assert_eq!(sandbox.read("s2.txt"), "s2\n");
    assert_eq!(sandbox.git(&["for-each-ref", "refs/rewritten"]), "");
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), before);

    // What nothing changed keeps its id: here everything but the last commit.
    session.succeeds(rebase(
        sandbox,
        Some(&m.base),
        &with(&|id| if *id == m.last { Drop } else { Pick }),
    ));
    assert_eq!(sandbox.id("HEAD"), m.merge);
    sandbox.git(&["reset", "--quiet", "--hard", before.as_str()]);

    // From a commit on the side, which leaves `second` alone.
    let range = ask(&mut session, RebaseFrom::Commit(m.s1.clone())).unwrap();
    let listed: Vec<&str> = (range.commits.iter())
        .map(|c| c.summary.subject.as_str())
        .collect();
    assert_eq!(listed.len(), 5);
    let steps: Vec<_> = (range.commits.iter())
        .map(|c| {
            let id = &c.summary.id;
            (id, if *id == m.s1 { reword("S1") } else { Pick })
        })
        .collect();
    session.succeeds(rebase(sandbox, range.base.as_ref(), &steps));
    assert_eq!(sandbox.id("HEAD^^"), m.second);
    assert_eq!(sandbox.subjects().iter().filter(|s| *s == "S1").count(), 1);
}

#[test]
fn a_second_first_commit_stays_one() {
    let (sandbox, [one, ..]) = five();
    sandbox.git(&["switch", "--quiet", "--orphan", "apart"]);
    sandbox.commit("apart.txt", "apart\n", "apart");
    sandbox.git(&["switch", "--quiet", "main"]);
    let join = [
        "merge",
        "--quiet",
        "--allow-unrelated-histories",
        "-m",
        "join",
        "apart",
    ];
    sandbox.git(&join);
    let mut session = Session::open(&sandbox.repo);
    let range = ask(&mut session, RebaseFrom::Commit(one.clone())).unwrap();
    let steps: Vec<_> = (range.commits.iter())
        .map(|c| {
            let id = &c.summary.id;
            (
                id,
                if c.is_merge() {
                    Pick
                } else {
                    reword(&c.message.to_uppercase())
                },
            )
        })
        .collect();
    assert_eq!(steps.len(), 7);
    session.succeeds(rebase(&sandbox, None, &steps));
    let shape = shape(&sandbox);
    assert!(
        shape.contains(&"join < FIVE + APART".to_owned()),
        "{shape:?}"
    );
    assert!(shape.contains(&"APART < ".to_owned()), "{shape:?}");
    assert!(shape.contains(&"ONE < ".to_owned()), "{shape:?}");
}

#[test]
fn a_commit_stays_between_its_merges() {
    let m = merged();
    let sandbox = &m.sandbox;
    let mut session = Session::open(&sandbox.repo);
    let range = ask(&mut session, RebaseFrom::Commit(m.first.clone())).unwrap();
    let ids: Vec<&Oid> = range.commits.iter().map(|c| &c.summary.id).collect();
    let mut steps: Vec<_> = ids.iter().map(|id| (*id, Pick)).collect();
    steps.swap(4, 5);
    let error = session.fails(rebase(sandbox, Some(&m.base), &steps));
    assert!(error.contains("can't move past a merge"), "{error}");
    steps.swap(4, 5);
    steps[4].1 = Drop;
    let error = session.fails(rebase(sandbox, Some(&m.base), &steps));
    assert!(error.contains("only be kept or reworded"), "{error}");
    steps[4].1 = Pick;
    steps[5].1 = Fixup;
    let error = session.fails(rebase(sandbox, Some(&m.base), &steps));
    assert!(error.contains("no commit before it"), "{error}");
    assert_eq!(sandbox.id("HEAD"), m.last);
}

#[test]
fn onto_another_branch_it_leaves_out_merges_and_says_what_is_there_already() {
    let m = merged();
    let sandbox = &m.sandbox;
    sandbox.git(&["switch", "--quiet", "-c", "target", m.base.as_str()]);
    sandbox.commit("target.txt", "target\n", "target");
    sandbox.git(&["cherry-pick", m.second.as_str()]);
    let target = sandbox.id("HEAD");
    sandbox.git(&["switch", "--quiet", "main"]);
    let mut session = Session::open(&sandbox.repo);
    let onto = RebaseFrom::Onto("refs/heads/target".to_owned());
    let range = ask(&mut session, onto).unwrap();
    assert_eq!(range.base.as_ref(), Some(&target));
    assert_eq!(range.merges_left_out, 1);
    let there: Vec<&Oid> = (range.commits.iter())
        .filter(|c| c.already_there)
        .map(|c| &c.summary.id)
        .collect();
    assert_eq!(there, [&m.second]);
    let steps: Vec<_> = (range.commits.iter())
        .map(|c| (&c.summary.id, if c.already_there { Drop } else { Pick }))
        .collect();
    session.succeeds(rebase(sandbox, Some(&target), &steps));
    assert_eq!(
        sandbox.git(&["log", "--format=%s", "--reverse", "target..HEAD"]),
        "first\ns1\ns2\nlast"
    );
    assert_eq!(sandbox.git(&["rev-list", "--merges", "HEAD"]), "");
}

#[test]
fn the_range_says_what_is_pushed_and_which_branches_point_into_it() {
    let (sandbox, [one, two, three, four, five]) = five();
    let origin = sandbox.dir.path().join("origin.git");
    let url = slash(&origin);
    sandbox.git(&["init", "--quiet", "--bare", &url]);
    sandbox.git(&["remote", "add", "origin", &url]);
    sandbox.git(&[
        "push",
        "--quiet",
        "origin",
        &format!("{three}:refs/heads/main"),
    ]);
    sandbox.git(&["branch", "lower", three.as_str()]);
    sandbox.git(&["branch", "elsewhere", four.as_str()]);
    let linked = slash(&sandbox.dir.path().join("linked"));
    sandbox.git(&["worktree", "add", "--quiet", &linked, "elsewhere"]);
    let mut session = Session::open(&sandbox.repo);

    let range = ask(&mut session, RebaseFrom::Commit(two.clone())).unwrap();
    assert_eq!(range.base, Some(one.clone()));
    assert_eq!(range.head, five);
    let pushed: Vec<bool> = range.commits.iter().map(|c| c.pushed).collect();
    assert_eq!(pushed, [true, true, false, false]);
    let branches: Vec<Vec<&str>> = (range.commits.iter())
        .map(|c| c.branches.iter().map(|b| b.short()).collect())
        .collect();
    let none: Vec<&str> = Vec::new();
    // Neither HEAD's own branch nor one that is checked out elsewhere, which git doesn't move.
    assert_eq!(
        branches,
        [none.clone(), vec!["lower"], none.clone(), none.clone()]
    );
    assert_eq!(range.commits[1].message, "three");
    assert_eq!(range.base_subject, "one");
    let from = |from| (from, one.clone());
    for (from, first) in [
        from(RebaseFrom::Parent(two.clone())),
        from(RebaseFrom::Parent(one.clone())),
    ] {
        let range = ask(&mut session, from).unwrap();
        assert_eq!((range.base, &range.commits[0].summary.id), (None, &first));
    }

    let error = ask(&mut session, RebaseFrom::Unpushed).unwrap_err();
    assert!(error.contains("no upstream"), "{error}");
    sandbox.git(&["branch", "--quiet", "--set-upstream-to=origin/main"]);
    let range = ask(&mut session, RebaseFrom::Unpushed).unwrap();
    assert_eq!(range.base, Some(three));
    assert_eq!(range.commits.len(), 2);

    sandbox.git(&["switch", "--quiet", "--detach", one.as_str()]);
    let error = ask(&mut session, RebaseFrom::Commit(two)).unwrap_err();
    assert!(error.contains("isn't in the history of HEAD"), "{error}");
}

#[test]
fn branches_move_along_and_back() {
    let (sandbox, [one, two, three, four, five]) = five();
    for (name, at) in [("at-two", &two), ("at-three", &three), ("at-four", &four)] {
        sandbox.git(&["branch", name, at.as_str()]);
    }
    let mut session = Session::open(&sandbox.repo);
    let range = ask(&mut session, RebaseFrom::Commit(two.clone())).unwrap();
    let new_enough = (Git::shared().unwrap().version())
        >= cairn_write::GitVersion {
            major: 2,
            minor: 38,
            patch: 0,
        };
    assert_eq!(range.update_refs, new_enough.then_some(false));
    if !new_enough {
        return;
    }
    let mut plan = plan(
        &sandbox,
        Some(&one),
        &[
            (&two, reword("zwei")),
            (&three, Drop),
            (&four, Fixup),
            (&five, Pick),
        ],
    );
    let write = LocalWrite::RebasePlan(plan.clone());
    session.succeeds(write);
    assert_eq!(sandbox.id("at-two"), two, "not asked for");
    sandbox.git(&["reset", "--quiet", "--hard", five.as_str()]);

    plan.update_refs = true;
    let undo = undo_of(&mut session, LocalWrite::RebasePlan(plan));
    let new = sandbox.id("HEAD^");
    let ids = ["at-two", "at-three", "at-four"].map(|name| sandbox.id(name));
    assert_eq!(ids, [new.clone(), new.clone(), new]);
    assert_eq!(sandbox.read("four.txt"), "four\n");
    assert!(!sandbox.repo.join("three.txt").exists());

    session.succeeds(undo.clone());
    let ids = ["at-two", "at-three", "at-four", "HEAD"].map(|name| sandbox.id(name));
    assert_eq!(ids, [two, three, four, five]);
    let error = session.fails(undo);
    assert!(error.contains("has moved since"), "{error}");
}

#[test]
fn an_undo_never_loses_what_came_after() {
    let (sandbox, [one, two, three, four, five]) = five();
    let mut session = Session::open(&sandbox.repo);
    let steps = [(&two, Drop), (&three, Pick), (&four, Pick), (&five, Pick)];
    let undo = undo_of(&mut session, rebase(&sandbox, Some(&one), &steps));
    let rebased = sandbox.id("HEAD");

    // In the way of `two.txt`, which the undo brings back.
    sandbox.write("two.txt", "mine\n");
    let error = session.fails(undo.clone());
    assert!(error.contains("two.txt"), "{error}");
    assert_eq!(sandbox.read("two.txt"), "mine\n");
    std::fs::remove_file(sandbox.repo.join("two.txt")).unwrap();

    sandbox.write("one.txt", "staged\n");
    sandbox.git(&["add", "one.txt"]);
    let error = session.fails(undo.clone());
    assert!(error.contains("staged changes"), "{error}");
    assert_eq!(sandbox.id("HEAD"), rebased);

    sandbox.git(&["commit", "--quiet", "-m", "later"]);
    let error = session.fails(undo);
    assert!(error.contains("has moved since"), "{error}");
    assert_eq!(sandbox.subjects()[0], "later");
}

#[test]
fn what_is_staged_can_go_into_an_older_commit() {
    let (sandbox, [_, two, _, _, five]) = five();
    sandbox.write("two.txt", "two and more\n");
    sandbox.git(&["add", "two.txt"]);
    sandbox.write("one.txt", "not staged\n");
    let status = sandbox.git(&["status", "--porcelain"]);
    let mut session = Session::open(&sandbox.repo);
    let fixup = LocalWrite::FixupStaged {
        into: two.clone(),
        head: five.clone(),
    };
    let undo = undo_of(&mut session, fixup.clone());
    assert_eq!(sandbox.subjects(), ["five", "four", "three", "two", "one"]);
    assert_eq!(sandbox.git(&["show", "HEAD~3:two.txt"]), "two and more");
    assert_eq!(sandbox.read("one.txt"), "not staged\n");
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "M one.txt");

    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), five);
    assert_eq!(sandbox.git(&["status", "--porcelain"]), status);

    sandbox.git(&["reset", "--quiet"]);
    let error = session.fails(fixup);
    assert!(error.contains("Nothing is staged"), "{error}");
}

#[test]
fn what_is_staged_can_go_into_heads_commit() {
    let (sandbox, [.., four, five]) = five();
    sandbox.write("five.txt", "five and more\n");
    sandbox.git(&["add", "five.txt"]);
    let mut session = Session::open(&sandbox.repo);
    let undo = undo_of(
        &mut session,
        LocalWrite::FixupStaged {
            into: five.clone(),
            head: five.clone(),
        },
    );
    assert_eq!(sandbox.message(), "five");
    assert_eq!(sandbox.id("HEAD^"), four);
    assert!(sandbox.is_clean());
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), five);
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "M  five.txt");
}

#[test]
fn aborting_a_fixup_that_conflicts_stages_it_again() {
    let (sandbox, [_, a, _, c]) = overlapping();
    sandbox.write("file.txt", "c and more\n");
    sandbox.git(&["add", "file.txt"]);
    let mut session = Session::open(&sandbox.repo);
    let error = session.fails(LocalWrite::FixupStaged {
        into: a,
        head: c.clone(),
    });
    assert!(error.contains("CONFLICT"), "{error}");
    session.succeeds(LocalWrite::Abort);
    over(&mut session);
    assert_eq!(sandbox.id("HEAD"), c, "the fixup commit is gone");
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "M  file.txt");
    assert_eq!(sandbox.read("file.txt"), "c and more\n");
}

#[test]
fn a_detached_head_can_be_rebased_and_undone() {
    let (sandbox, [one, two, three, ..]) = five();
    sandbox.git(&["switch", "--quiet", "--detach", three.as_str()]);
    let mut session = Session::open(&sandbox.repo);
    let steps = [(&two, Drop), (&three, Pick)];
    let undo = undo_of(&mut session, rebase(&sandbox, Some(&one), &steps));
    assert_eq!(sandbox.subjects(), ["three", "one"]);
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), three);
    assert_eq!(sandbox.git(&["branch", "--show-current"]), "");
}

#[test]
fn a_plain_rebase_can_be_undone_too() {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["switch", "--quiet", "topic"]);
    let before = sandbox.id("HEAD");
    let mut session = Session::open(&sandbox.repo);
    session.fails(LocalWrite::Rebase {
        onto: "main".to_owned(),
    });
    resolve(&sandbox, &mut session, "both\n");
    let undo = undo_of(&mut session, go_on());
    assert_eq!(sandbox.id("HEAD^"), sandbox.id("main"));
    session.succeeds(undo);
    assert_eq!(sandbox.id("HEAD"), before);
}

/// Ctrl+Z takes what a Job offers first, whatever kind of undo that is.
#[test]
fn the_first_undo_offered_brings_back_all_that_a_rebase_moved() {
    let undo = |session: &mut Session, write: LocalWrite| {
        let job = session.write(write);
        assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
        let Some(Intent::Write(undo)) = job.undo().map(|undo| undo.intent) else {
            panic!("no way back: {job:?}");
        };
        session.succeeds(undo);
    };

    let sandbox = Sandbox::diverged();
    sandbox.git(&["switch", "--quiet", "topic"]);
    sandbox.commit("more.txt", "more\n", "more");
    sandbox.git(&["branch", "below", "HEAD^"]);
    sandbox.git(&["config", "rebase.updateRefs", "true"]);
    let before = ["topic", "below"].map(|name| sandbox.id(name));
    let mut session = Session::open(&sandbox.repo);
    session.fails(LocalWrite::Rebase {
        onto: "main".to_owned(),
    });
    resolve(&sandbox, &mut session, "both\n");
    undo(&mut session, go_on());
    // Seen red: HEAD's branch went back alone.
    assert_eq!(["topic", "below"].map(|name| sandbox.id(name)), before);

    // Stopped by a conflict, so another Job than the first ends it.
    let (sandbox, [_, a, _, c]) = overlapping();
    sandbox.write("file.txt", "c and more\n");
    sandbox.git(&["add", "file.txt"]);
    let mut session = Session::open(&sandbox.repo);
    session.fails(LocalWrite::FixupStaged {
        into: a,
        head: c.clone(),
    });
    // The next commit doesn't fit what this is resolved to, and the last one does.
    resolve(&sandbox, &mut session, "a and more\n");
    session.fails(go_on());
    resolve(&sandbox, &mut session, "b\n");
    undo(&mut session, go_on());
    // Seen red: HEAD was at the fixup commit Cairn had made, with nothing staged.
    assert_eq!(sandbox.id("HEAD"), c);
    assert_eq!(sandbox.git(&["status", "--porcelain"]), "M  file.txt");
}

#[test]
fn an_undo_moves_no_branch_that_another_worktree_is_on() {
    let (sandbox, [one, two, three, ..]) = five();
    sandbox.git(&["branch", "other", two.as_str()]);
    sandbox.git(&["reset", "--quiet", "--hard", three.as_str()]);
    let mut session = Session::open(&sandbox.repo);
    let mut plan = plan(
        &sandbox,
        Some(&one),
        &[(&two, reword("zwei")), (&three, Pick)],
    );
    plan.update_refs = true;
    if ask(&mut session, RebaseFrom::Commit(two))
        .unwrap()
        .update_refs
        .is_none()
    {
        return;
    }
    let undo = undo_of(&mut session, LocalWrite::RebasePlan(plan));
    let beside = sandbox.dir.path().join("beside");
    let beside = beside.to_str().unwrap();
    sandbox.git(&["worktree", "add", "--quiet", beside, "other"]);
    let ids = || ["HEAD", "other"].map(|name| sandbox.id(name));
    let before = ids();
    // Seen red: `other` moved, and its worktree showed the difference as changes to commit.
    let error = session.fails(undo);
    assert!(error.contains("other is checked out"), "{error}");
    assert_eq!(ids(), before);
}

#[test]
fn changes_that_no_longer_fit_after_a_rebase_are_said_to_be_in_the_stash() {
    let (sandbox, [one, two, three, ..]) = five();
    sandbox.git(&["reset", "--quiet", "--hard", three.as_str()]);
    sandbox.write("two.txt", "mine, and not committed\n");
    let mut session = Session::open(&sandbox.repo);
    let mut plan = plan(&sandbox, Some(&one), &[(&two, Drop), (&three, Pick)]);
    plan.autostash = true;
    let error = session.fails(LocalWrite::RebasePlan(plan));
    assert_eq!(sandbox.subjects(), ["three", "one"]);
    // Seen red: "HEAD has moved since these commits were shown. Nothing was changed."
    assert!(error.contains("safe in the stash"), "{error}");
    let stashed = sandbox.git(&["show", "stash@{0}:two.txt"]);
    assert_eq!(stashed, "mine, and not committed");
}

#[test]
fn the_undo_of_a_pull_brings_back_the_branches_its_rebase_moved() {
    let sandbox = Sandbox::diverged();
    sandbox.git(&["switch", "--quiet", "topic"]);
    sandbox.git(&["reset", "--quiet", "--hard", "HEAD^"]);
    for name in ["lower", "upper"] {
        sandbox.commit(&format!("{name}.txt"), "new\n", name);
    }
    sandbox.git(&["branch", "below", "HEAD^"]);
    sandbox.git(&["branch", "--quiet", "--set-upstream-to=main"]);
    sandbox.git(&["config", "rebase.updateRefs", "true"]);
    let ids = || ["topic", "below"].map(|name| sandbox.id(name));
    let before = ids();
    let mut session = Session::open(&sandbox.repo);
    let job = session.write(LocalWrite::IntegrateUpstream(PullMode::Rebase));
    assert_eq!(job.state, JobState::Done(Ok(())), "{job:?}");
    assert_ne!(ids()[0], before[0]);
    let Some(Intent::Write(undo)) = job.undo().map(|undo| undo.intent) else {
        panic!("no way back: {job:?}");
    };
    session.succeeds(undo);
    // Seen red: `below` stayed at its copy.
    assert_eq!(ids(), before);
}
