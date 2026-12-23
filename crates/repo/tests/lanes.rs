//! The Background lane: a long walk for the graph never takes Interactive capacity, and it stops
//! as soon as nobody wants its answer. So do a file's history and a blame.
//!
//! A walk is held the way git itself would be slow: its `git rev-list` needs a commit that
//! only a slowed promisor remote has. See [`held_walk`].

mod common;

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use cairn_repo::{
    BlameRequest, DiffRequest, DiffSource, FileHistoryRequest, GraphOptions, Head, Intent, Oid,
    RefName, RefsSnapshot, RepoPath, Snapshot,
};
use common::{
    Harness, Release, Seen, SlowRemote, git, graph, open, slow_remote, tag_needing_the_remote,
    wait_for_wrapper_runs, wrapper_runs,
};

const HELD: &str = "refs/held/walk";

/// A repository in which a walk from [`HELD`] blocks in the slow remote until `release` exists:
/// that tag needs a commit that only the slow remote has (`tag_needing_the_remote`). A grafts
/// file, which changes no history when it is empty, is what sends the walk through `git
/// rev-list`. Refs reads list only branches, tags and stashes, so they never touch the tag.
fn held_walk() -> SlowRemote {
    let f = slow_remote();
    tag_needing_the_remote(&f, HELD);
    std::fs::write(f.repo.join(".git/info/grafts"), "").unwrap();
    f
}

/// Asks for a graph whose walk blocks. Each `tags` is another question.
fn show_held(harness: &Harness, tags: bool) -> GraphOptions {
    let options = GraphOptions {
        tags,
        only: vec![RefName::new(HELD)],
        ..GraphOptions::default()
    };
    harness.service.send(Intent::ShowGraph(options.clone()));
    options
}

/// Asks for the graph, a file's history and its blame, which all block in the slow remote. One
/// after the other: a git that fetches for a partial clone first records the clone's filter in
/// the config, if none is there, and fails if another is doing the same.
fn show_everything_held(harness: &Harness, f: &SlowRemote) {
    show_held(harness, true);
    wait_for_wrapper_runs(&f.log, 1);
    let held = Oid::from_hex(git(&f.repo, &["rev-parse", HELD]).trim());
    let path = RepoPath::new("README.md");
    let history = FileHistoryRequest {
        path: path.clone(),
        from: Some(held.clone()),
    };
    harness.service.send(Intent::ShowFileHistory(Some(history)));
    wait_for_wrapper_runs(&f.log, 2);
    harness.service.send(Intent::ShowBlame(Some(BlameRequest {
        path,
        at: Some(held),
        ignore_whitespace: false,
    })));
    wait_for_wrapper_runs(&f.log, 3);
}

/// Waits long enough for what was held to have answered once released, and says how much of it
/// did for the repository at `repo`. Nothing marks an answer that never comes, so the time is
/// fixed. The control is `a_newer_walk_stops_the_running_one_instead_of_waiting_for_it`, where the
/// same release lets a walk publish well within it.
fn answers_after_the_release(harness: &Harness, f: &SlowRemote) -> usize {
    std::fs::write(&f.release, "").unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let answers = harness.service.drain().into_iter().filter(|s| match s {
        Snapshot::Graph(s) => s.workdir == f.repo,
        Snapshot::FileHistory(s) => s.workdir == f.repo,
        Snapshot::Blame(s) => s.workdir == f.repo,
        _ => false,
    });
    answers.count()
}

/// Whether a graph of these refs has been published.
fn shown(seen: &Seen, options: &GraphOptions) -> bool {
    seen.all.iter().any(|s| match s {
        Snapshot::Graph(graph) => graph.result.as_ref().is_ok_and(|h| h.options == *options),
        _ => false,
    })
}

fn on_branch(refs: &RefsSnapshot, branch: &str) -> bool {
    refs.result.as_ref().is_ok_and(|refs| {
        let name = format!("refs/heads/{branch}");
        matches!(&refs.head, Head::Branch { name: head, .. } if head.as_str() == name)
            || refs.local.iter().any(|r| r.name.as_str() == name)
    })
}

/// Installs a `core.fsmonitor` hook that, once `armed` exists, logs each run to `log` and
/// blocks until `release` exists. Then it answers that anything may have changed, so git checks
/// everything as it would without a hook.
///
/// Read-only git runs the hook only once the index carries the fsmonitor extension, which this
/// writes. Then every `diff-files`, `diff-index --cached` and `status` runs it once, and the
/// commands a CLI refs read runs (`for-each-ref`, `symbolic-ref`, `rev-parse`, `stash list`)
/// and `git branch` never do. Checked on git 2.37.0 and 2.39.3.
fn install_blocking_fsmonitor(
    repo: &Path,
    scratch: &Path,
    armed: &Path,
    log: &Path,
    release: &Path,
) {
    let hook = scratch.join("fsmonitor.sh");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\nif [ -d '{armed}' ]; then\necho run >> '{log}'\n{wait}fi\nprintf 'token\\0/\\0'\n",
            armed = common::slash(armed),
            log = common::slash(log),
            wait = common::wait_for_release(release),
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git(repo, &["config", "core.fsmonitor", &common::slash(&hook)]);
    git(repo, &["update-index", "--fsmonitor"]);
}

/// Waits until `log` shows `runs` runs of a hook, each a git that is now blocked in it.
fn wait_for_runs(log: &Path, runs: usize, what: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while wrapper_runs(log) < runs {
        assert!(
            std::time::Instant::now() < deadline,
            "{what}: {} of {runs} runs",
            wrapper_runs(log)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Every Interactive worker would be needed to fail this: five Read Jobs are held, four in an
/// fsmonitor hook and one in the slow remote, and a walk that strayed from the Background lane
/// would take the sixth. An Interactive read must still answer, with the walk still blocked.
///
/// The repository is a partial clone, so every read runs the git CLI: Staged, Unstaged,
/// Untracked (`git status`) and the diff all read the index, and a refs read never does.
#[test]
fn a_long_walk_doesnt_delay_an_interactive_read_even_with_the_other_workers_busy() {
    let f = held_walk();
    common::assert_filesystem_events_available(&f.repo);
    let armed = f.dir.path().join("fsmonitor-armed");
    let hook_log = f.dir.path().join("fsmonitor.log");
    let hook_release = f.dir.path().join("fsmonitor-release");
    install_blocking_fsmonitor(&f.repo, f.dir.path(), &armed, &hook_log, &hook_release);
    let harness = Harness::start();
    let _release_walk = Release(&f.release);
    let _release_hook = Release(&hook_release);
    open(&harness, &f.repo);

    let held = show_held(&harness, true);
    wait_for_wrapper_runs(&f.log, 1);
    // The commit only the remote has: listing its files fetches it.
    let missing = Oid::from_hex(f.new.as_str());
    harness.service.send(Intent::ShowCommit(missing.clone()));
    wait_for_wrapper_runs(&f.log, 2);

    // `info/exclude` reads Staged, Unstaged and Untracked again in full, and each blocks.
    std::fs::create_dir(&armed).unwrap();
    std::fs::write(f.repo.join(".git/info/exclude"), "wake-the-watcher\n").unwrap();
    wait_for_runs(
        &hook_log,
        3,
        "Staged, Unstaged and Untracked held in the hook",
    );
    harness.service.send(Intent::ShowDiff(Some(DiffRequest {
        source: DiffSource::Unstaged,
        path: RepoPath::new("README.md"),
        from: None,
        context: 3,
        ignore_whitespace: false,
        unlimited: false,
    })));
    wait_for_runs(&hook_log, 4, "the diff held in the hook");

    git(&f.repo, &["branch", "made-while-walking"]);
    let mut seen = Seen::default();
    // Seen red twice: the refs Slot on the Background lane with one worker, which queues this
    // read behind the walk, and the graph Slot on the Interactive lane, which leaves it none.
    seen.until(&harness, |seen| {
        seen.all.iter().any(|s| match s {
            Snapshot::Refs(r) => on_branch(r, "made-while-walking"),
            _ => false,
        })
    });

    // The control: that read beat a walk that was truly still running.
    seen.drain_now(&harness);
    assert!(
        !shown(&seen, &held),
        "the walk was still blocked when the Interactive read answered"
    );

    std::fs::write(&f.release, "").unwrap();
    let history = graph(&mut seen, &harness, |h| h.options == held);
    assert!(
        history.layout.row_of(&missing).is_some(),
        "the fetched commit"
    );
}

#[test]
fn a_newer_walk_stops_the_running_one_instead_of_waiting_for_it() {
    let f = held_walk();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    let first = show_held(&harness, true);
    wait_for_wrapper_runs(&f.log, 1);

    let second = show_held(&harness, false);

    // A Slot runs one Read Job at a time, so the second walk reaching the remote is the marker
    // that the first ended, with nothing released. Seen red: `Running::Finish` for a new
    // question leaves the first blocked, and this never arrives.
    wait_for_wrapper_runs(&f.log, 2);
    std::fs::write(&f.release, "").unwrap();
    let mut seen = Seen::default();
    graph(&mut seen, &harness, |h| h.options == second);
    assert!(!shown(&seen, &first), "a Superseded walk says nothing");
}

#[test]
fn opening_another_repository_stops_what_was_read_for_the_one_before() {
    let f = held_walk();
    let (_other_dir, other) = common::small_fixture_clone();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    show_everything_held(&harness, &f);

    // Answered in full, its graph included, which waits for the walk before it in the Slot.
    // Seen red: without the `drop_jobs` in `Grapher::opened`, this waits out its timeout.
    open(&harness, &other);
    // Seen red: without the `drop_jobs` in `Reads::opened`, the history and the blame.
    assert_eq!(answers_after_the_release(&harness, &f), 0);
}

#[test]
fn a_quit_stops_the_walk_and_no_walk_starts_after_it() {
    let f = held_walk();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    show_everything_held(&harness, &f);

    harness.service.send(Intent::Quit);
    let seen = harness.drain_until(|s| matches!(s, Snapshot::Quit));
    show_held(&harness, false);

    // Seen red three times: no `drop_jobs` in `Grapher::close` or in `Reads::close`, which
    // publishes what was held, and leaving the repository open in the first, which starts the
    // second walk.
    assert!(!seen.iter().any(|s| matches!(s, Snapshot::Graph(_))));
    assert_eq!(answers_after_the_release(&harness, &f), 0);
    assert_eq!(wrapper_runs(&f.log), 3);
}

/// Closing a window mustn't wait out a walk of a large repository.
#[test]
fn dropping_the_service_stops_what_it_reads_rather_than_waiting_for_it() {
    let f = held_walk();
    let harness = Harness::start();
    let _release = Release(&f.release);
    open(&harness, &f.repo);
    show_everything_held(&harness, &f);

    let (dropped, has_dropped) = mpsc::channel();
    std::thread::spawn(move || {
        drop(harness);
        let _ = dropped.send(());
    });

    // Seen red: without the `drop_jobs` in `RepoService`'s Drop, of the graph, of the history and
    // of the blame, this times out.
    has_dropped
        .recv_timeout(Duration::from_secs(30))
        .expect("dropping the service returned with git still blocked");
}

/// The operating system's own view of the lanes: what a profiler or `spindump` would show.
#[cfg(target_os = "macos")]
mod threads {
    use std::collections::BTreeMap;
    use std::ffi::CStr;

    use super::Harness;

    /// Every thread in this process with a name starting `cairn-`, with its QoS class. Tests in
    /// this binary run side by side, so each name maps to the QoS classes of all such threads.
    // libc deprecates `mach_task_self` in favour of the mach2 crate, for this one call.
    #[allow(deprecated)]
    fn lane_threads() -> BTreeMap<String, Vec<libc::qos_class_t>> {
        let mut threads = BTreeMap::<String, Vec<libc::qos_class_t>>::new();
        // SAFETY: these calls read the thread list the kernel hands back, which stays valid
        // until the `vm_deallocate`. Each pthread lookup is checked for null: a thread can
        // exit between the list and the lookup.
        unsafe {
            let task = libc::mach_task_self();
            let mut list: libc::thread_act_array_t = std::ptr::null_mut();
            let mut count: libc::mach_msg_type_number_t = 0;
            assert_eq!(libc::task_threads(task, &mut list, &mut count), 0);
            for i in 0..count as usize {
                let thread = libc::pthread_from_mach_thread_np(*list.add(i));
                if thread == 0 as libc::pthread_t {
                    continue;
                }
                let mut name = [0 as libc::c_char; 64];
                if libc::pthread_getname_np(thread, name.as_mut_ptr(), name.len()) != 0 {
                    continue;
                }
                let name = CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned();
                if !name.starts_with("cairn-") {
                    continue;
                }
                let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
                let mut priority = 0;
                assert_eq!(
                    libc::pthread_get_qos_class_np(thread, &mut class, &mut priority),
                    0
                );
                threads.entry(name).or_default().push(class);
            }
            libc::vm_deallocate(
                task,
                list as libc::vm_address_t,
                count as usize * std::mem::size_of::<libc::thread_act_t>(),
            );
        }
        threads
    }

    /// Whether every thread of this name has this class, once its first lines have run.
    fn all_are(
        threads: &BTreeMap<String, Vec<libc::qos_class_t>>,
        name: &str,
        class: libc::qos_class_t,
    ) -> bool {
        threads
            .get(name)
            .is_some_and(|classes| classes.iter().all(|c| *c as u32 == class as u32))
    }

    #[test]
    fn each_lane_has_its_own_named_capped_threads_at_its_own_qos() {
        let _harness = Harness::start();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        // A worker sets its QoS as it starts, so give it the moment that takes.
        let threads = loop {
            let threads = lane_threads();
            let settled = (0..6).all(|i| {
                all_are(
                    &threads,
                    &format!("cairn-interactive-{i}"),
                    libc::qos_class_t::QOS_CLASS_USER_INITIATED,
                )
            }) && (0..5).all(|i| {
                all_are(
                    &threads,
                    &format!("cairn-background-{i}"),
                    libc::qos_class_t::QOS_CLASS_UTILITY,
                )
            });
            if settled {
                break threads;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the lanes never reached their QoS: {:?}",
                threads.keys().collect::<Vec<_>>()
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };

        // Seen red: `Qos::apply` doing nothing, and the Background lane at the Interactive
        // lane's class, both in the wait above. And one more Background worker, here.
        let lanes: Vec<_> = threads
            .keys()
            .filter(|name| {
                name.starts_with("cairn-interactive") || name.starts_with("cairn-background")
            })
            .map(String::as_str)
            .collect();
        // Named by index from zero, so a worker over the cap would add a name here.
        assert_eq!(
            lanes,
            [
                "cairn-background-0",
                "cairn-background-1",
                "cairn-background-2",
                "cairn-background-3",
                "cairn-background-4",
                "cairn-interactive-0",
                "cairn-interactive-1",
                "cairn-interactive-2",
                "cairn-interactive-3",
                "cairn-interactive-4",
                "cairn-interactive-5"
            ]
        );
    }
}
