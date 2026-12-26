//! The conversation, worked out from what the forge says happened: what somebody said stands on its
//! own, the rest is a line each, and many such lines in a row are one.

use cairn_forge::{Comment, Event, Happened, Person, Thread, Verdict};
use cairn_repo::Oid;

use crate::icons::IconName;
use crate::operations::count;
use crate::pulls::kit;

/// This many small events in a row are still shown one by one.
const RUN: usize = 3;
/// How long after a review a comment of it can be dated, in seconds. The forges write them one
/// after the other.
const SAME_MOMENT: i64 = 60;

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// Said on no line of the change.
    Said(Comment),
    Reviewed(Review),
    /// Said on a line, and in no review.
    Started(Thread),
    Small(Small),
    /// Small events that nobody misses, folded into one line.
    Run(Vec<Small>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub who: Person,
    pub when: i64,
    pub verdict: Verdict,
    pub body: String,
    /// The threads it brought.
    pub threads: Vec<Thread>,
}

/// Something that happened, in one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Small {
    pub when: i64,
    pub who: Person,
    pub icon: IconName,
    /// What they did, to follow their name.
    pub did: String,
    /// The commit it is about.
    pub commit: Option<Oid>,
    /// It ends or begins something, so it is never folded.
    pub weighs: bool,
}

impl Entry {
    pub fn when(&self) -> i64 {
        match self {
            Entry::Said(comment) => comment.when,
            Entry::Reviewed(review) => review.when,
            Entry::Started(thread) => thread.comments.first().map_or(0, |comment| comment.when),
            Entry::Small(small) => small.when,
            Entry::Run(run) => run.first().map_or(0, |small| small.when),
        }
    }

    /// What it is told from the others by, while more come and go around it.
    pub fn key(&self) -> String {
        match self {
            Entry::Said(comment) => format!("said:{}", comment.id),
            Entry::Reviewed(review) => format!("review:{}:{}", review.who.id, review.when),
            Entry::Started(thread) => format!("thread:{}", thread.id),
            Entry::Small(small) => format!("small:{}:{}", small.who.id, small.when),
            Entry::Run(_) => format!("run:{}", self.when()),
        }
    }
}

/// The conversation, the oldest first.
pub fn entries(timeline: &[Event], threads: &[Thread]) -> Vec<Entry> {
    let mut claimed = vec![false; threads.len()];
    let mut entries: Vec<Entry> = Vec::new();
    // Whom the last entry asks, if it does.
    let mut asked_for: Vec<String> = Vec::new();
    for event in timeline {
        match &event.what {
            Happened::Commented(comment) => entries.push(Entry::Said(comment.clone())),
            Happened::Reviewed { verdict, body, .. } => {
                let mut own = Vec::new();
                for (thread, claimed) in threads.iter().zip(&mut claimed) {
                    let began = thread.comments.first().is_some_and(|first| {
                        first.author.id == event.who.id && first.when <= event.when + SAME_MOMENT
                    });
                    if began && !*claimed {
                        *claimed = true;
                        own.push(thread.clone());
                    }
                }
                // GitHub makes such a review of each answer to a thread.
                let says_nothing =
                    *verdict == Verdict::Commented && body.trim().is_empty() && own.is_empty();
                if !says_nothing {
                    entries.push(Entry::Reviewed(Review {
                        who: event.who.clone(),
                        when: event.when,
                        verdict: *verdict,
                        body: body.clone(),
                        threads: own,
                    }));
                }
            }
            Happened::AskedForReview(person) => {
                let near = |last: &Small| {
                    last.who == event.who
                        && last.icon == IconName::Eye
                        && event.when - last.when <= SAME_MOMENT
                };
                let name = kit::name_of(person).to_string();
                match entries.last_mut() {
                    Some(Entry::Small(last)) if near(last) => {
                        asked_for.push(name);
                        last.did = asked(&asked_for);
                    }
                    _ => {
                        asked_for = vec![name];
                        entries.extend(small(event).map(Entry::Small));
                    }
                }
            }
            _ => entries.extend(small(event).map(Entry::Small)),
        }
    }
    let unclaimed = threads
        .iter()
        .zip(&claimed)
        .filter(|(_, claimed)| !**claimed);
    entries.extend(unclaimed.map(|(thread, _)| Entry::Started(thread.clone())));
    // Stable: what the forge has in one second stays in its order.
    entries.sort_by_key(Entry::when);
    fold(entries)
}

fn small(event: &Event) -> Option<Small> {
    let mut weighs = false;
    let mut commit = None;
    let (icon, did) = match &event.what {
        Happened::Commented(_) | Happened::Reviewed { .. } => return None,
        Happened::Pushed { commits, head } => {
            commit = Some(head.clone());
            (IconName::GitCommitHorizontal, pushed(*commits))
        }
        Happened::ForcePushed { to, .. } => {
            commit = Some(to.clone());
            let did = "replaced the commits with a force push".to_owned();
            (IconName::GitCommitHorizontal, did)
        }
        Happened::AskedForReview(person) => {
            let name = kit::name_of(person).to_string();
            (IconName::Eye, asked(&[name]))
        }
        Happened::Renamed { from, .. } => (IconName::Pencil, format!("renamed it from “{from}”")),
        Happened::ReadyForReview => (
            IconName::GitPullRequest,
            "marked it ready for review".to_owned(),
        ),
        Happened::MadeDraft => (IconName::GitPullRequestDraft, "made it a draft".to_owned()),
        Happened::Merged { commit: into } => {
            weighs = true;
            commit.clone_from(into);
            (IconName::GitMerge, "merged it".to_owned())
        }
        Happened::Closed => {
            weighs = true;
            (IconName::GitPullRequestClosed, "closed it".to_owned())
        }
        Happened::Reopened => {
            weighs = true;
            (IconName::GitPullRequest, "opened it again".to_owned())
        }
    };
    Some(Small {
        when: event.when,
        who: event.who.clone(),
        icon,
        did,
        commit,
        weighs,
    })
}

fn pushed(commits: u32) -> String {
    match commits {
        // Some forges don't count them.
        0 => "pushed".to_owned(),
        n => format!("pushed {}", count(n as usize, "commit")),
    }
}

fn asked(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("asked {one} for a review"),
        [first @ .., last] => format!("asked {} and {last} for a review", first.join(", ")),
    }
}

/// Puts long runs of small events into one line.
fn fold(entries: Vec<Entry>) -> Vec<Entry> {
    let mut folded = Vec::with_capacity(entries.len());
    let mut run: Vec<Small> = Vec::new();
    let end = |run: &mut Vec<Small>, folded: &mut Vec<Entry>| {
        let run = std::mem::take(run);
        if run.len() > RUN {
            folded.push(Entry::Run(run));
        } else {
            folded.extend(run.into_iter().map(Entry::Small));
        }
    };
    for entry in entries {
        match entry {
            Entry::Small(small) if !small.weighs => run.push(small),
            entry => {
                end(&mut run, &mut folded);
                folded.push(entry);
            }
        }
    }
    end(&mut run, &mut folded);
    folded
}

/// What a folded run has in it: "3 pushes and 2 other events".
pub fn sum(run: &[Small]) -> String {
    let pushes = run
        .iter()
        .filter(|small| small.icon == IconName::GitCommitHorizontal)
        .count();
    let push = match pushes {
        1 => "1 push".to_owned(),
        n => format!("{n} pushes"),
    };
    match (pushes, run.len() - pushes) {
        (0, others) => count(others, "small event"),
        (_, 0) => push,
        (_, 1) => format!("{push} and 1 other event"),
        (_, others) => format!("{push} and {others} other events"),
    }
}

/// The first line of what somebody wrote that says something, without Markdown's marks.
pub fn gist(body: &str) -> String {
    let mut fenced = false;
    let line = body.lines().map(str::trim).find(|line| {
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            return false;
        }
        !fenced && !line.is_empty() && !line.starts_with('>')
    });
    match line {
        Some(line) => line
            .trim_start_matches(['#', '-', '*', ' '])
            .replace(['`', '*'], ""),
        None if body.contains("```suggestion") => "A suggestion".to_owned(),
        None => "Code".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use cairn_forge::Anchor;

    use super::*;

    fn person(name: &str) -> Person {
        Person {
            id: name.to_owned(),
            name: name.to_owned(),
            ..Default::default()
        }
    }

    fn oid() -> Oid {
        Oid::from_hex("a".repeat(40))
    }

    fn event(who: &str, when: i64, what: Happened) -> Event {
        Event {
            when,
            who: person(who),
            what,
        }
    }

    fn comment(who: &str, when: i64) -> Comment {
        Comment {
            id: format!("{who}{when}"),
            author: person(who),
            body: "Hm.".to_owned(),
            when,
            edited: false,
            mine: false,
        }
    }

    fn thread(who: &str, when: i64) -> Thread {
        Thread {
            id: format!("t{when}"),
            anchor: Anchor {
                path: "a.rs".to_owned(),
                lines: None,
            },
            commit: None,
            outdated: false,
            resolved: false,
            comments: vec![comment(who, when), comment("else", when + 5)],
        }
    }

    fn review(who: &str, when: i64, verdict: Verdict) -> Event {
        let what = Happened::Reviewed {
            verdict,
            body: String::new(),
            commit: None,
        };
        event(who, when, what)
    }

    fn keys(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(Entry::key).collect()
    }

    #[test]
    fn a_review_has_the_threads_its_author_began_up_to_it_and_the_rest_stand_alone() {
        let threads = [
            thread("mira", 10),
            thread("jonas", 11),
            thread("mira", 95),
            thread("mira", 500),
        ];
        let timeline = [
            review("mira", 20, Verdict::Commented),
            review("mira", 90, Verdict::Approved),
            // An answer to a thread, which GitHub calls a review.
            review("jonas", 300, Verdict::Commented),
            review("jonas", 301, Verdict::Commented),
        ];
        let entries = entries(&timeline, &threads);
        assert_eq!(
            keys(&entries),
            [
                "review:mira:20",
                "review:mira:90",
                "review:jonas:300",
                "thread:t500"
            ]
        );
        let of = |ix: usize| match &entries[ix] {
            Entry::Reviewed(review) => review.threads.iter().map(|t| t.id.as_str()).collect(),
            _ => Vec::new(),
        };
        assert_eq!(
            (of(0), of(1), of(2)),
            (vec!["t10"], vec!["t95"], vec!["t11"])
        );
    }

    #[test]
    fn only_a_long_run_of_small_events_folds_and_an_end_never_does() {
        let push = |when| {
            event(
                "mira",
                when,
                Happened::Pushed {
                    commits: 2,
                    head: oid(),
                },
            )
        };
        let mut timeline = vec![push(1), push(2), push(3)];
        assert_eq!(entries(&timeline, &[]).len(), 3);

        timeline.push(event("mira", 4, Happened::AskedForReview(person("jonas"))));
        timeline.push(event("mira", 5, Happened::Commented(comment("mira", 5))));
        timeline.push(push(6));
        timeline.push(event("mira", 7, Happened::Merged { commit: None }));
        let entries = entries(&timeline, &[]);
        assert_eq!(
            keys(&entries),
            ["run:1", "said:mira5", "small:mira:6", "small:mira:7"]
        );
        let Entry::Run(run) = &entries[0] else {
            panic!("{entries:?}");
        };
        assert_eq!(sum(run), "3 pushes and 1 other event");
        assert_eq!(run[0].did, "pushed 2 commits");
    }

    #[test]
    fn those_asked_at_once_are_in_one_line() {
        let ask = |when, whom| event("mira", when, Happened::AskedForReview(person(whom)));
        let timeline = [
            ask(1, "jonas"),
            ask(2, "priya"),
            ask(2, "sam"),
            ask(900, "ada"),
        ];
        let entries = entries(&timeline, &[]);
        let did = |entry: &Entry| match entry {
            Entry::Small(small) => small.did.clone(),
            _ => String::new(),
        };
        let did: Vec<String> = entries.iter().map(did).collect();
        assert_eq!(
            did,
            [
                "asked jonas, priya and sam for a review",
                "asked ada for a review"
            ]
        );
    }

    #[test]
    fn a_thread_is_told_by_the_first_line_that_says_something() {
        assert_eq!(
            gist("> quoted\n\nWhy `x`, **really**?\nMore."),
            "Why x, really?"
        );
        assert_eq!(gist("```suggestion\nlet x;\n```"), "A suggestion");
        assert_eq!(gist("```rust\nlet x;\n```\n- And then"), "And then");
    }
}
