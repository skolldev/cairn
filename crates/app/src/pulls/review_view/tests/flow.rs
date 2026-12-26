//! What the user goes through on the way from one part of a review to the next: nothing they wrote
//! is lost or lands elsewhere, and the keyboard is where they look.

use cairn_forge::fake::Merges;
use cairn_forge::{Comment, Thread};

use super::*;
use crate::selection::Page;

fn thread(id: &str, path: &str, line: u32) -> Thread {
    Thread {
        id: id.to_owned(),
        anchor: draft(path, line, "").anchor,
        commit: None,
        outdated: false,
        resolved: false,
        comments: vec![Comment {
            id: format!("{id}-first"),
            author: fake::person("mira"),
            body: "Sure?".to_owned(),
            when: 0,
            edited: false,
            mine: false,
        }],
    }
}

impl Harbor {
    /// A second pull request of the same branch.
    fn and_another(&self) -> PullId {
        let theirs = self.dir.path().join("theirs");
        git(
            &theirs,
            &["push", "--quiet", "origin", "feature:refs/pull/8/head"],
        );
        let mut other = fake::pull(&self.id.repository, 8, "Another", "mira");
        self.forge.meanwhile(7, |details| {
            other.source = details.pull.source.clone();
            other.target = details.pull.target.clone();
        });
        let id = other.id.clone();
        self.forge.add(fake::details(other));
        id
    }
}

impl App<'_> {
    fn go(&mut self, id: &PullId) {
        let id = id.clone();
        self.operate(|operations, _, cx| operations.show_pull(id, cx));
        self.until("its files are listed", |app| {
            app.draw();
            app.progress().1 > 0
        });
    }

    fn words(&mut self) -> Vec<String> {
        self.workspace.read_with(self.cx, |w, cx| {
            let drafts = w.review.read(cx).drafts().iter();
            drafts.map(|draft| draft.body.clone()).collect()
        })
    }
}

#[gpui::test]
fn the_keyboard_follows_into_a_files_blame_and_history_and_back(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.press("space");
    app.wait_for("diff-counts:+5-0");
    app.cx.dispatch_action(crate::actions::BlameFile);
    let shown = |app: &mut App| {
        app.workspace
            .read_with(app.cx, |w, cx| match w.selection.read(cx).page() {
                Some(Page::Blame(_)) => "blame",
                Some(Page::History(_)) => "history",
                None => "none",
            })
    };
    assert_eq!(shown(&mut app), "blame");
    app.draw();
    let has = |app: &mut App, what: &str| {
        let what = what.to_owned();
        app.workspace.update_in(app.cx, |w, window, cx| {
            use gpui::Focusable as _;
            let focus = match what.as_str() {
                "blame" => w.blame.focus_handle(cx),
                "history" => w.history.focus_handle(cx),
                _ => w.diff.focus_handle(cx),
            };
            focus.contains_focused(window, cx)
        })
    };
    assert!(has(&mut app, "blame"));
    app.press("escape");
    assert_eq!(shown(&mut app), "none");
    assert!(has(&mut app, "diff"));
    app.cx.dispatch_action(crate::actions::FileHistory);
    app.draw();
    assert_eq!(shown(&mut app), "history");
    assert!(has(&mut app, "history"));
    app.press("escape");
    assert_eq!(shown(&mut app), "none");
    app.wait_for("diff-counts:+5-0");
    assert!(has(&mut app, "diff"));
}

#[gpui::test]
fn a_draft_being_changed_stays_with_its_own_pull_request(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let other = harbor.and_another();
    let mut app = harbor.open(cx);
    app.go(&other);
    app.comment(draft("src/retry.rs", 2, "Of the other"));
    app.go(&harbor.id);
    app.press("space");
    app.wait_for("diff-counts:+5-0");
    app.comment(draft("src/retry.rs", 2, "Why two"));
    app.wait_for("note:draft:0");
    app.click("note-edit-draft:0");
    app.write_text(" of them");
    app.go(&other);
    assert_eq!(app.words(), ["Of the other"]);
    app.go(&harbor.id);
    assert_eq!(app.words(), ["Why two of them"]);
}

#[gpui::test]
fn a_comment_begun_before_a_push_goes_to_its_own_line(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.press("space");
    app.wait_for("diff-counts:+5-0");
    app.press("c");
    app.write_text("On one");
    app.press("escape");
    app.press("j j");
    app.press("c");
    app.write_text("On three");
    let new = harbor.push(&[("src/retry.rs", "zero\none\ntwo\nthree\nfour\nfive\n")]);
    app.ask_again(&harbor.id);
    app.wait_for("review:new-commits:1");
    app.click("review:take-commits");
    app.until("the new commits are shown", |app| {
        app.draw();
        app.head_shown() == Some(new.clone())
    });
    app.wait_for("diff-counts:+6-0");
    app.wait_for("note:new:New:4");
    app.click("note-second");
    app.until("the forge has it", |_| !harbor.forge.changes().is_empty());
    let sent = Change::CommentOn {
        draft: draft("src/retry.rs", 4, "On three"),
        head: new,
    };
    assert_eq!(app.reviews(&harbor), [sent]);
    app.wait_for("note:new:New:2");
}

#[gpui::test]
fn what_was_refused_joins_what_was_written_since(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    harbor.forge.meanwhile(7, |details| {
        details.threads = vec![thread("t", "src/retry.rs", 2)];
    });
    let mut app = harbor.review(cx);
    app.press("space");
    app.wait_for("note:thread:t");
    app.press("t enter");
    app.write_text("First");
    harbor.forge.hold(true);
    harbor
        .forge
        .refuse_next(Problem::Refused("Locked.".to_owned()));
    app.press(SEND);
    app.press("enter");
    app.write_text("Second");
    harbor.forge.hold(false);
    app.until("the refusal is here", |app| {
        app.press("escape");
        app.press("enter");
        app.shown("note-problem")
    });
    app.press(SEND);
    app.until("the forge has it", |_| !harbor.forge.changes().is_empty());
    let reply = Change::Reply {
        thread: "t".to_owned(),
        body: "First\n\nSecond".to_owned(),
    };
    assert_eq!(app.reviews(&harbor), [reply]);
}

#[gpui::test]
fn a_second_window_on_it_neither_sends_twice_nor_takes_the_wrong_comment(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.comment(draft("src/retry.rs", 1, "One"));
    app.comment(draft("src/retry.rs", 2, "Two"));
    let linked = harbor.dir.path().join("linked");
    let to = linked.to_str().unwrap();
    git(
        &harbor.clone,
        &["worktree", "add", "--quiet", "--detach", to],
    );
    app.open_in_window(&linked);
    app.wait_for("graph-subject:base");
    harbor.show(&mut app);
    assert_eq!(app.words(), ["One", "Two"]);
    // In the first tab, while the second shows both.
    let second = app.workspace.clone();
    app.open_in_window(&harbor.clone);
    app.workspace.update(app.cx, |w, cx| {
        w.review
            .update(cx, |review, cx| review.edit_draft(0, None, cx));
    });
    app.draw();
    let left = second.read_with(app.cx, |w, cx| {
        let drafts = w.review.read(cx).drafts().iter();
        drafts.map(|draft| draft.body.clone()).collect::<Vec<_>>()
    });
    assert_eq!(left, ["Two"]);

    harbor.forge.hold(true);
    app.press("r");
    app.write_text("Said");
    app.press(SEND);
    let sending = second.read_with(app.cx, |w, cx| w.review.read(cx).is_sending(cx));
    assert!(sending, "the other tab could send it once more");
    app.write_text(" and more");
    harbor.forge.hold(false);
    app.until("the review is sent", |app| {
        app.draw();
        !app.shown("finish")
    });
    let summary = |app: &mut App| {
        app.workspace
            .read_with(app.cx, |w, cx| w.review.read(cx).summary().to_owned())
    };
    // Seen red: the other tab, which hadn't sent it, took it for its own.
    assert_eq!(summary(&mut app), "Said and more");
}

#[gpui::test]
fn what_is_queued_has_not_landed_and_a_branch_that_stays_is_said(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    harbor.change(|pull| pull.approvals_missing = Some(0));
    harbor.forge.merges(Merges::Queued);
    let mut app = harbor.review(cx);
    app.wait_for("pull:merge:ready");
    app.click("pull:merge:ready");
    app.press(SEND);
    app.until("the forge has it", |_| !harbor.forge.changes().is_empty());
    app.until("it is in the queue", |app| {
        app.draw();
        assert!(!app.shown("pull:landed"), "it isn't in yet");
        app.shown("pull:merge:ready") && app.shown("pull:merge:says")
    });
    assert!(
        !app.jobs_seen()
            .contains(&(JobKind::Fetch, JobState::Queued))
    );

    let said = "It is merged, but its branch is still there. Not allowed";
    harbor
        .forge
        .merges(Merges::But(Problem::Refused(said.to_owned())));
    app.click("pull:merge:ready");
    app.press(SEND);
    app.wait_for("pull:landed");
    assert!(app.shown("pull:merge:problem"));
    app.until("the merge is fetched", |app| {
        let mut jobs = app.jobs_seen().into_iter();
        jobs.any(|(kind, _)| kind == JobKind::Fetch)
    });
}

#[gpui::test]
fn a_merge_is_confirmed_anew_once_there_are_other_commits(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    harbor.change(|pull| pull.approvals_missing = Some(0));
    let mut app = harbor.review(cx);
    app.wait_for("pull:merge:ready");
    app.click("pull:merge:ready");
    assert!(app.shown("pull:merge:form"));
    app.write_text("My words");
    harbor.push(&[("src/more.rs", "more\n")]);
    app.ask_again(&harbor.id);
    app.wait_for("review:new-commits:1");
    app.press(SEND);
    app.wait_for("pull:merge:problem");
    assert!(!app.shown("pull:merge:form"));
    assert_eq!(app.reviews(&harbor), []);
    app.click("pull:merge:ready");
    app.press(SEND);
    app.wait_for("pull:landed");
}

#[gpui::test]
fn whatever_was_being_written_is_there_after_a_restart(
    cx: &mut TestAppContext,
    again: &mut TestAppContext,
) {
    let harbor = Harbor::new();
    harbor.forge.meanwhile(7, |details| {
        details.permissions.edit = true;
        details.pull.approvals_missing = Some(0);
        details.threads = vec![thread("t", "src/retry.rs", 2)];
    });
    let folder = harbor.dir.path().join("reviews");
    let in_folder = |cx: &mut TestAppContext| {
        let folder = folder.clone();
        cx.update(|cx| kept::keep_in(folder, cx));
    };
    in_folder(cx);
    {
        let mut app = harbor.review(cx);
        app.wait_for("pull:composer");
        app.click("pull:composer");
        app.write_text("To all");
        app.click("pull:edit");
        app.write_text("Because");
        app.click("pull:merge:ready");
        app.write_text("Merge: ");
        app.press("escape");
        app.go(&harbor.id);
        app.press("j");
        app.press("enter");
        app.wait_for("note:thread:t");
        app.press("c");
        app.write_text("A line");
        app.press("escape");
        app.press("t enter");
        app.write_text("An answer");
    }
    crate::app_data::flush();

    in_folder(again);
    let mut app = harbor.review(again);
    app.wait_for("pull:editing");
    app.click("pull:edit:save");
    app.wait_for("pull:composer");
    app.click("pull:composer:send");
    app.until("both are sent", |_| harbor.forge.changes().len() == 2);
    let mut sent = app.reviews(&harbor);
    sent.sort_by_key(|change| matches!(change, Change::Comment(_)));
    let edit = Change::Edit {
        title: "Try again".to_owned(),
        body: "Because".to_owned(),
    };
    assert_eq!(sent, [edit, Change::Comment("To all".to_owned())]);
    app.press("escape");
    app.go(&harbor.id);
    app.press("j");
    app.press("enter");
    app.wait_for("note:thread:t");
    app.wait_for("note:new:New:1");
    app.click("note-reply:t");
    app.draw();
    app.press(SEND);
    app.until("the answer is sent", |_| harbor.forge.changes().len() == 3);
    let reply = Change::Reply {
        thread: "t".to_owned(),
        body: "An answer".to_owned(),
    };
    assert_eq!(app.reviews(&harbor)[2], reply);
}

#[gpui::test]
fn the_working_tree_is_never_committed_from_the_page(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    for (key, value) in [("user.name", "Test"), ("user.email", "test@cairn.invalid")] {
        git(&harbor.clone, &["config", key, value]);
    }
    std::fs::write(harbor.clone.join("file.txt"), "staged\n").unwrap();
    git(&harbor.clone, &["add", "file.txt"]);
    let before = head(&harbor.clone, "HEAD");
    let mut app = harbor.open(cx);
    app.wait_for("commit:message");
    app.click("commit:message");
    app.write_text("Not from there");
    harbor.show(&mut app);
    // On the list, in a file's diff, in the empty composer, and over all of them the dashboard.
    app.press(SEND);
    app.press("space");
    app.wait_for("diff-counts:+5-0");
    app.press(SEND);
    app.press("escape");
    app.wait_for("pull:composer");
    app.click("pull:composer");
    app.press(SEND);
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.open_dashboard(window, cx));
    app.draw();
    app.press(SEND);
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.close_dashboard(window, cx));
    app.press("escape escape");
    assert!(
        app.jobs_seen()
            .iter()
            .all(|(kind, _)| matches!(kind, JobKind::FetchPull(_)))
    );
    assert_eq!(head(&harbor.clone, "HEAD"), before);
    // The control: with the message in view, the same keys do.
    app.click("commit:message");
    app.press(SEND);
    app.until("it is committed", |_| head(&harbor.clone, "HEAD") != before);
}

#[gpui::test]
fn the_keyboard_is_on_the_page_after_every_way_to_it(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let other = harbor.and_another();
    let mut app = harbor.review(cx);
    // The first key of the page opens the first file.
    let works = |app: &mut App, way: &str| {
        app.press("o");
        assert_eq!(app.file(), None, "{way}");
        app.press("j");
        assert_eq!(app.file().as_deref(), Some("src/retry.rs"), "{way}");
    };
    works(&mut app, "from the graph");
    let dashboard = |app: &mut App| {
        app.tabs
            .update_in(app.cx, |tabs, window, cx| tabs.open_dashboard(window, cx));
        app.draw();
    };
    dashboard(&mut app);
    app.press("escape");
    app.draw();
    works(&mut app, "back from the dashboard");
    dashboard(&mut app);
    let id = other.clone();
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.open_pull(id, window, cx));
    app.until("the other is there", |app| {
        app.draw();
        app.progress().1 > 0
    });
    works(&mut app, "to another from the dashboard");
    app.cx.dispatch_action(crate::actions::GoBack);
    app.cx.dispatch_action(crate::actions::GoBack);
    app.until("the first is there", |app| {
        app.draw();
        let id = app
            .workspace
            .read_with(app.cx, |w, cx| w.review.read(cx).id().cloned());
        id == Some(harbor.id.clone()) && app.progress().1 > 0
    });
    app.press("escape");
    app.draw();
    works(&mut app, "after Back");
    app.press("r");
    app.wait_for("finish");
    app.press("escape");
    works(&mut app, "after the panel");
    app.press("o");
    app.wait_for("pull:composer");
    app.click("pull:composer");
    app.write_text("ojk");
    app.press("escape");
    works(&mut app, "after the composer");
    app.press("o");
    app.click("pull:composer");
    app.press("escape");
    app.click("review:finish");
    app.cx
        .simulate_resize(gpui::size(gpui::px(960.), gpui::px(600.)));
    app.press("escape");
    works(&mut app, "after a resize");
    let linked = harbor.dir.path().join("linked");
    let to = linked.to_str().unwrap();
    git(
        &harbor.clone,
        &["worktree", "add", "--quiet", "--detach", to],
    );
    app.open_in_window(&linked);
    app.wait_for("graph-subject:base");
    app.open_in_window(&harbor.clone);
    app.draw();
    works(&mut app, "back from another tab");
}

#[gpui::test]
fn what_somebody_else_ends_is_shown_as_ended(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    harbor.change(|pull| pull.approvals_missing = Some(0));
    let mut app = harbor.review(cx);
    app.wait_for("pull:merge:ready");
    app.click("pull:composer");
    app.write_text("One more thing");
    harbor.change(|pull| pull.state = cairn_forge::PullState::Merged);
    app.ask_again(&harbor.id);
    app.wait_for("pull:back");
    assert!(!app.shown("pull:merge:ready"));
    app.press(SEND);
    app.until("it can still be said", |_| {
        harbor.forge.changes().len() == 1
    });
    // Nobody merged it here, so there is nothing of it to fetch.
    let fetched = app.jobs_seen().into_iter();
    assert_eq!(
        fetched.filter(|(kind, _)| *kind == JobKind::Fetch).count(),
        0
    );
}

#[gpui::test]
fn a_last_look_that_is_gone_is_replaced_by_the_next(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    // As after a rebase of what was reviewed on the web.
    harbor.change(|pull| pull.reviewed_at = Some(Oid::from_hex("f".repeat(40))));
    let mut app = harbor.review(cx);
    app.press("space space space space space");
    assert_eq!(app.progress(), (4, 4));
    app.wait_for("diff-counts:+1-0");
    // Out of the panel that the last file led to, the file and the page.
    app.press("escape escape escape");
    harbor.push(&[("src/wait.rs", "wait\n")]);
    harbor.show(&mut app);
    // Seen red: without `nothing_since`, no look counted before a review was sent.
    app.wait_for("review:scope:since");
}

#[gpui::test]
fn it_is_read_again_only_while_somebody_looks(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let running = cairn_forge::Checks {
        running: 1,
        ..Default::default()
    };
    harbor.change(|pull| pull.checks = Some(running));
    let mut app = harbor.review(cx);
    let title = |app: &mut App| {
        app.workspace.read_with(app.cx, |w, cx| {
            w.review.read(cx).pull(cx).unwrap().title.clone()
        })
    };
    let wait = |app: &mut App, seconds: u64| {
        for _ in 0..seconds {
            let second = std::time::Duration::from_secs(1);
            app.cx.executor().advance_clock(second);
            app.cx.run_until_parked();
        }
    };
    app.cx.update(|window, _| window.activate_window());
    harbor.change(|pull| pull.title = "Seen".to_owned());
    wait(&mut app, 25);
    app.until("it is read again", |app| title(app) == "Seen");

    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.open_dashboard(window, cx));
    let asked = |app: &mut App| {
        app.workspace.read_with(app.cx, |w, cx| {
            let pulls = w.host.pulls.read(cx);
            pulls.details(&harbor.id).unwrap().reading
        })
    };
    wait(&mut app, 300);
    assert!(!asked(&mut app));
    harbor.change(|pull| pull.title = "Later".to_owned());
    wait(&mut app, 300);
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.close_dashboard(window, cx));
    assert_eq!(title(&mut app), "Seen", "nobody was there to read it");
    wait(&mut app, 25);
    app.until("somebody is again", |app| title(app) == "Later");
}

#[gpui::test]
fn a_comparison_a_review_and_a_new_one_each_keep_their_own_files(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    git(&harbor.clone, &["switch", "--quiet", "-c", "mine"]);
    std::fs::write(harbor.clone.join("mine.txt"), "mine\n").unwrap();
    git(&harbor.clone, &["add", "-A"]);
    git(&harbor.clone, &["commit", "--quiet", "-m", "mine"]);
    let mut app = harbor.open(cx);
    app.wait_for("graph-subject:mine");
    let end = |rev: &str| crate::selection::End::commit(head(&harbor.clone, rev));
    let compare = crate::selection::Compare {
        from: end("main"),
        to: end("mine"),
        since_diverged: false,
    };
    app.workspace.update(app.cx, |w, cx| {
        (w.selection).update(cx, |selection, cx| selection.compare(compare, cx));
    });
    app.wait_for("compared-files:mine.txt");
    harbor.show(&mut app);
    app.wait_for("review:progress:0/4");
    app.operate(|operations, _, cx| operations.new_pull("mine".to_owned(), cx));
    app.wait_for("new-pull-files:mine.txt");
    app.cx.dispatch_action(crate::actions::GoBack);
    app.wait_for("review:progress:0/4");
    app.cx.dispatch_action(crate::actions::GoBack);
    app.wait_for("compared-files:mine.txt");
    app.cx.dispatch_action(crate::actions::GoForward);
    app.wait_for("review:progress:0/4");
    app.cx.dispatch_action(crate::actions::GoForward);
    app.wait_for("new-pull-files:mine.txt");
    assert!(!app.shown("new-pull-files:README.md"));
}

#[gpui::test]
fn changes_reach_the_forge_in_the_order_they_were_made(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    harbor.forge.slow(std::time::Duration::from_millis(5));
    let said: Vec<Change> = (0..12).map(|n| Change::Comment(n.to_string())).collect();
    let pulls = app.workspace.read_with(app.cx, |w, _| w.host.pulls.clone());
    pulls.update(app.cx, |pulls, cx| {
        for change in &said {
            pulls.change(&harbor.id, change.clone(), kept::Held::default(), cx);
        }
    });
    app.until("all are there", |_| harbor.forge.changes().len() == 12);
    assert_eq!(app.reviews(&harbor), said);
}

#[gpui::test]
fn a_forge_that_wants_words_with_a_request_for_changes_gets_them(cx: &mut TestAppContext) {
    let harbor = Harbor::on("https://codeberg.org/acme/harbor.git");
    let mut app = harbor.review(cx);
    app.comment(draft("src/retry.rs", 2, "Why two?"));
    app.press("r");
    app.wait_for("finish:verdict:ChangesRequested");
    app.click("finish:verdict:ChangesRequested");
    app.press(SEND);
    app.click("finish:summary");
    app.write_text("Only that");
    app.press(SEND);
    app.until("the review is sent", |app| {
        app.draw();
        !app.shown("finish")
    });
    // Seen red: a comment on a line taken for words, which sent the first press.
    let reviews = app.reviews(&harbor);
    assert!(matches!(&reviews[..], [Change::Review { body, .. }] if body == "Only that"));
}

#[gpui::test]
fn the_panel_never_speaks_for_another_pull_request(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let other = harbor.and_another();
    let mut app = harbor.review(cx);
    app.press("r");
    app.write_text("Of the first");
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.open_dashboard(window, cx));
    app.draw();
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.open_pull(other, window, cx));
    app.until("the other is there", |app| {
        app.draw();
        app.progress().1 > 0
    });
    if !app.shown("finish") {
        app.press("r");
    }
    app.wait_for("finish");
    app.write_text("Of the second");
    app.press(SEND);
    app.until("it is sent", |_| !harbor.forge.changes().is_empty());
    let sent = harbor.forge.changes();
    assert!(
        matches!(&sent[..], [(8, Change::Review { body, .. })] if body == "Of the second"),
        "{sent:?}"
    );
}

#[gpui::test]
fn a_description_somebody_changed_meanwhile_isnt_replaced_unasked(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    harbor
        .forge
        .meanwhile(7, |details| details.permissions.edit = true);
    let mut app = harbor.review(cx);
    app.wait_for("pull:edit");
    app.click("pull:edit");
    app.write_text("Mine");
    harbor
        .forge
        .meanwhile(7, |details| details.body = "Theirs".to_owned());
    app.ask_again(&harbor.id);
    app.until("theirs is known", |app| {
        app.workspace.read_with(app.cx, |w, cx| {
            w.review.read(cx).details(cx).unwrap().body == "Theirs"
        })
    });
    app.press(SEND);
    app.wait_for("pull:edit:problem");
    assert_eq!(app.reviews(&harbor), []);
    // Said once, it is the user's to decide.
    app.click("pull:edit:save");
    app.until("it is saved", |_| !harbor.forge.changes().is_empty());
}

#[gpui::test]
fn news_of_the_graph_never_take_the_keyboard(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    // As when a fetch ends, or a file is saved.
    let news = |app: &mut App| {
        app.workspace
            .update(app.cx, |w, cx| w.graph.update(cx, |_, cx| cx.notify()));
    };
    // Before the panel is drawn for the first time.
    app.workspace.update_in(app.cx, |w, window, cx| {
        w.review_view
            .update(cx, |view, cx| view.open_finish(window, cx));
        w.graph.update(cx, |_, cx| cx.notify());
    });
    app.draw();
    app.write_text("joker");
    let summary = app
        .workspace
        .read_with(app.cx, |w, cx| w.review.read(cx).summary().to_owned());
    // Seen red: the page took the keyboard, and the letters were its keys.
    assert_eq!(summary, "joker");
    app.press("escape");
    app.tabs
        .update_in(app.cx, |tabs, window, cx| tabs.open_dashboard(window, cx));
    app.draw();
    news(&mut app);
    app.draw();
    app.press("escape");
    let open = |app: &mut App| app.tabs.read_with(app.cx, |tabs, _| tabs.dashboard_open());
    assert!(!open(&mut app), "the dashboard has the keys");
    app.press("j");
    assert_eq!(app.file().as_deref(), Some("src/retry.rs"));
}

#[gpui::test]
fn a_quit_waits_for_what_is_on_its_way_to_the_forge(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.wait_for("pull:composer");
    app.click("pull:composer");
    app.write_text("One last thing");
    harbor.forge.hold(true);
    app.click("pull:composer:send");
    assert!(!app.cx.simulate_close(), "the window closed by itself");
    // The Repo service has quit by the time this is all that is waited for.
    app.wait_for("quit-anyway");
    assert_eq!(app.cx.pending_prompt(), None);
    // Asking again doesn't speak of git, which isn't running.
    app.cx.simulate_close();
    app.cx.run_until_parked();
    let (asked, _) = app.cx.pending_prompt().expect("a question");
    assert_eq!(asked, "Quit before the server has answered?");
    app.cx.simulate_prompt_answer("Keep waiting");
    app.cx.run_until_parked();
    // Seen red: exiting as soon as the services have quit.
    assert!(!app.exited.get());
    harbor.forge.hold(false);
    app.until("the app exits", |app| app.exited.get());
    assert_eq!(harbor.forge.changes().len(), 1);
}

#[gpui::test]
fn who_wont_wait_for_the_forge_can_leave_and_keeps_the_words(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let mut app = harbor.review(cx);
    app.wait_for("pull:composer");
    app.click("pull:composer");
    app.write_text("One last thing");
    harbor.forge.hold(true);
    app.click("pull:composer:send");
    app.cx.simulate_close();
    app.wait_for("quit-anyway");
    app.click("quit-anyway");
    app.cx.simulate_prompt_answer("Quit anyway");
    app.until("the app exits", |app| app.exited.get());
    let kept = app.cx.update(|_, cx| kept::of(&harbor.id, cx));
    assert!((kept.words.values()).any(|own| own.text == "One last thing"));
    harbor.forge.hold(false);
}

#[gpui::test]
fn who_has_reviewed_it_comes_back_to_what_is_new(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let reviewed = harbor.push(&[("src/more.rs", "more\n")]);
    harbor.change(|pull| pull.reviewed_at = Some(reviewed));
    harbor.push(&[("src/wait.rs", "wait\n")]);
    let mut app = harbor.review(cx);
    // Seen red: everything, whoever comes.
    app.wait_for("review:progress:0/1");
    assert!(app.shown("review:file:src/wait.rs"));
    assert!(!app.shown("review:file:src/more.rs"));
    app.press("l");
    app.wait_for("review:progress:0/6");
    // From inside the diff too.
    app.press("space");
    app.wait_for("diff-counts:+1-0");
    assert_eq!(app.file().as_deref(), Some("src/more.rs"));
    app.press("l");
    app.wait_for("review:progress:0/1");
}

#[gpui::test]
fn no_key_of_the_page_is_missing_from_a_comment(cx: &mut TestAppContext) {
    let harbor = Harbor::new();
    let reviewed = harbor.push(&[("src/more.rs", "more\n")]);
    harbor.change(|pull| pull.reviewed_at = Some(reviewed));
    harbor.push(&[("src/wait.rs", "wait\n")]);
    let mut app = harbor.review(cx);
    app.wait_for("review:progress:0/1");
    app.press("space");
    app.wait_for("diff-counts:+1-0");
    app.press("c");
    app.draw();
    // Seen red: `PullReview > Diff && !Input`, which took the Shift+Space.
    app.press("a b c d e f g h i j k l m n o p q r s t u v w x y z");
    app.press("[ ] space shift-space x");
    app.press("escape");
    let kept = app.cx.update(|_, cx| kept::of(&harbor.id, cx));
    let words: Vec<&str> = kept.words.values().map(|own| own.text.as_str()).collect();
    assert_eq!(words, ["abcdefghijklmnopqrstuvwxyz[]  x"]);
    assert_eq!(app.progress(), (0, 1));
}
