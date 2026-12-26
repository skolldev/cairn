//! Which pull requests the dashboard shows, in which order, and in which words. Nothing here draws.

use std::ops::Deref;
use std::sync::Arc;

use cairn_forge::{Problem, Pull, Repository, Set, Site, Stone, Turn, Verdict, Wait, Why};

use crate::pulls::kit;
use crate::when;

/// "Everything else" with more than this many shows only the first [`FIRST`] until it is asked for
/// the rest, so that what nobody asked the user about never buries what somebody did.
const LONG: usize = 8;
const FIRST: usize = 5;

/// One pull request of a list, without a copy of it.
#[derive(Clone, Debug)]
pub struct Entry {
    list: Arc<Vec<Pull>>,
    ix: usize,
}

impl Entry {
    pub fn all(list: &Arc<Vec<Pull>>) -> impl Iterator<Item = Entry> + use<> {
        let list = list.clone();
        (0..list.len()).map(move |ix| Entry {
            list: list.clone(),
            ix,
        })
    }
}

impl Deref for Entry {
    type Target = Pull;

    fn deref(&self) -> &Pull {
        &self.list[self.ix]
    }
}

/// The parts of the list, from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Yours,
    Others,
    /// Nobody asked the user, or it is a draft of their own: nothing is expected of anybody yet.
    Rest,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Yours, Group::Others, Group::Rest];

    pub fn of(pull: &Pull) -> Self {
        match pull.turn() {
            Turn::Yours(_) => Group::Yours,
            Turn::Theirs(Wait::NotAsked | Wait::Draft) => Group::Rest,
            Turn::Theirs(_) => Group::Others,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Group::Yours => "Your turn",
            Group::Others => "Waiting on others",
            Group::Rest => "Everything else",
        }
    }
}

/// What comes first in a group. Of the user's turn: what somebody waits for, the longest first, and
/// then their own, those that can go in before those that need work. What waits for others is in
/// the same order, since it is the one to ask after. The rest is news, so the newest is first.
fn place(pull: &Pull) -> (u8, i64) {
    match pull.turn() {
        Turn::Yours(Why::Review | Why::LookAgain) => (0, pull.updated),
        Turn::Yours(Why::Merge) => (1, pull.updated),
        Turn::Yours(_) => (2, pull.updated),
        Turn::Theirs(Wait::Draft) => (0, -pull.updated),
        Turn::Theirs(Wait::NotAsked) => (1, -pull.updated),
        Turn::Theirs(_) => (0, pull.updated),
    }
}

/// Each group's pull requests in order. A group without any is left out.
pub fn arrange(entries: impl IntoIterator<Item = Entry>) -> Vec<(Group, Vec<Entry>)> {
    let mut groups = Group::ALL.map(|group| (group, Vec::new()));
    for entry in entries {
        let group = Group::of(&entry);
        groups[group as usize].1.push(entry);
    }
    for (_, entries) in &mut groups {
        // The id last, so that two of one second never change places.
        entries.sort_by(|a, b| place(a).cmp(&place(b)).then_with(|| a.id.cmp(&b.id)));
    }
    groups
        .into_iter()
        .filter(|(_, own)| !own.is_empty())
        .collect()
}

/// How many of a group are kept back until the user asks for them.
pub fn kept_back(group: Group, count: usize) -> usize {
    match group {
        Group::Rest if count > LONG => count - FIRST,
        _ => 0,
    }
}

/// What the user narrows the list to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Each has to be somewhere in what the row says.
    words: Vec<String>,
}

impl Filter {
    pub fn new(typed: &str) -> Self {
        let words = typed.split_whitespace().map(str::to_lowercase).collect();
        Self { words }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn takes(&self, pull: &Pull) -> bool {
        if self.is_empty() {
            return true;
        }
        let mut text = format!(
            "{}\n#{}\n{}\n{}\n{}\n{}",
            pull.title,
            pull.id.number,
            pull.author.name,
            pull.source.name,
            pull.id.repository.full_name(),
            why(pull),
        );
        for more in (pull.labels.iter().map(|label| &label.name))
            .chain(pull.reviewers.iter().map(|reviewer| &reviewer.person.name))
        {
            text.push('\n');
            text.push_str(more);
        }
        let text = text.to_lowercase();
        self.words.iter().all(|word| text.contains(word))
    }
}

fn count(n: u32, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

/// Why a pull request is where it is, in a few words.
pub fn why(pull: &Pull) -> String {
    let checks = pull.checks.unwrap_or_default();
    match pull.turn() {
        Turn::Yours(why) => match why {
            Why::Review => "Review".to_owned(),
            Why::LookAgain => "Look again".to_owned(),
            Why::Merge => "Ready to merge".to_owned(),
            Why::Changes => "Changes asked for".to_owned(),
            Why::Checks => count(checks.failed, "check failed", "checks failed"),
            Why::Conflicts => "Conflicts".to_owned(),
            Why::Threads => count(
                pull.unresolved.unwrap_or_default(),
                "thread to answer",
                "threads to answer",
            ),
        },
        Turn::Theirs(Wait::Draft) => "Draft".to_owned(),
        Turn::Theirs(Wait::Checks) => count(checks.running, "check running", "checks running"),
        Turn::Theirs(Wait::Author) => format!("Waits for {}", kit::name_of(&pull.author)),
        Turn::Theirs(Wait::Reviewers) => waits_for(pull),
        Turn::Theirs(Wait::NotAsked) if pull.draft => "Draft".to_owned(),
        Turn::Theirs(Wait::NotAsked) => match pull.stone(Stone::Review) {
            Set::Placed => "Approved",
            Set::Off => "Changes asked for",
            Set::Waiting => "In review",
        }
        .to_owned(),
    }
}

/// Of the user's own: whose review is still to come.
fn waits_for(pull: &Pull) -> String {
    if pull.is_ready() && pull.auto_merge {
        return "Merges by itself".to_owned();
    }
    if pull.stone(Stone::Review) == Set::Placed {
        return "Approved".to_owned();
    }
    let waited = |verdict: Option<Verdict>| !verdict.is_some_and(Verdict::approves);
    let mut missing = (pull.reviewers.iter()).filter(|reviewer| waited(reviewer.verdict));
    match (missing.next(), missing.count()) {
        (None, _) => "Waits for a review".to_owned(),
        (Some(one), 0) => format!("Waits for {}", short(&kit::name_of(&one.person))),
        (Some(_), more) => format!("Waits for {} reviews", more + 1),
    }
}

/// A team without its organisation.
fn short(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// The page's own sentence: how much there is to do.
pub fn headline(yours: usize) -> String {
    match yours {
        0 => "Nothing waits for you".to_owned(),
        1 => "1 pull request waits for you".to_owned(),
        n => format!("{n} pull requests wait for you"),
    }
}

/// Below it, everything there is.
pub fn tally(open: usize, repositories: usize) -> String {
    let places = match repositories {
        1 => "1 repository".to_owned(),
        n => format!("{n} repositories"),
    };
    match open {
        0 => format!("None open in {places}"),
        n => format!("{n} open in {places}"),
    }
}

/// What can be done about a [`Notice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remedy {
    /// A token for this remote.
    Token(String),
    Again,
    /// It passes by itself.
    Wait,
}

/// Repositories that couldn't be read for one reason, told once: thirty clones of one forge need
/// one token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub repositories: Vec<Repository>,
    pub problem: Problem,
    /// When what is still shown of them was read, the oldest. `None` if one shows nothing.
    pub read: Option<i64>,
}

/// Who gives out the tokens: a host, and on Azure DevOps one organisation.
pub fn host(repository: &Repository) -> String {
    let origin = &repository.origin;
    let host = origin.split_once("://").map_or(&**origin, |(_, host)| host);
    match repository.site {
        Site::AzureDevOps => {
            let organisation = repository.owner.split('/').next().unwrap_or_default();
            format!("{host}/{organisation}")
        }
        Site::GitHub | Site::Forgejo => host.to_owned(),
    }
}

/// Puts together what failed in the same way at the same place.
pub fn notices<'a>(
    failed: impl IntoIterator<Item = (&'a Repository, &'a Problem, Option<i64>)>,
) -> Vec<Notice> {
    let mut notices: Vec<Notice> = Vec::new();
    for (repository, problem, read) in failed {
        // What a forge says of one repository is about that one.
        let shared = matches!(
            problem,
            Problem::SignIn(_) | Problem::Limited { .. } | Problem::Offline(_)
        );
        let same = notices.iter_mut().find(|notice| {
            shared
                && std::mem::discriminant(&notice.problem) == std::mem::discriminant(problem)
                // Without a network nobody answers, and that is one thing to know.
                && (matches!(problem, Problem::Offline(_))
                    || host(&notice.repositories[0]) == host(repository))
        });
        match same {
            Some(notice) => {
                notice.repositories.push(repository.clone());
                notice.read = notice.read.zip(read).map(|(a, b)| a.min(b));
            }
            None => notices.push(Notice {
                repositories: vec![repository.clone()],
                problem: problem.clone(),
                read,
            }),
        }
    }
    notices
}

impl Notice {
    pub fn title(&self) -> String {
        let repository = &self.repositories[0];
        let name = repository.full_name();
        let mut hosts: Vec<String> = self.repositories.iter().map(host).collect();
        hosts.dedup();
        let host = some_of(hosts.iter().map(String::as_str));
        match &self.problem {
            Problem::SignIn(_) => format!("Not signed in to {host}"),
            Problem::Forbidden(_) => format!("{host} doesn't let you read {name}"),
            Problem::NotFound => format!("{host} knows no {name}"),
            Problem::Limited { .. } => format!("{host} was asked too often"),
            Problem::Offline(_) => format!("No answer from {host}"),
            _ => format!("Couldn't read the pull requests of {name}"),
        }
    }

    /// Which repositories it is about, what the forge says, and how old what is shown is.
    pub fn detail(&self, now: i64) -> String {
        let names = some_of(self.repositories.iter().map(|own| own.name.as_str()));
        let shown = match self.read {
            Some(at) => format!("Showing {names} as read {}.", when::relative(at, now)),
            None => format!("Nothing to show of {names} yet."),
        };
        let said = |said: &Option<String>| match said {
            Some(said) => format!("{}. {shown}", said.trim_end_matches('.')),
            None => shown.clone(),
        };
        match &self.problem {
            Problem::SignIn(_) => match self.read {
                Some(_) => shown,
                None => format!("A token shows you the pull requests of {names}."),
            },
            Problem::Forbidden(words) => said(words),
            Problem::NotFound => "It may be private, and your sign-in may not reach it.".to_owned(),
            Problem::Limited { until } => match until.filter(|until| *until > now) {
                Some(until) => format!("It answers again {}. {shown}", soon(until - now)),
                None => format!("It answers again in a while. {shown}"),
            },
            Problem::Offline(_) => shown,
            problem => problem.to_string(),
        }
    }

    pub fn remedy(&self, now: i64) -> Remedy {
        match &self.problem {
            Problem::SignIn(_) | Problem::Forbidden(_) | Problem::NotFound => {
                Remedy::Token(self.repositories[0].clone_url())
            }
            Problem::Limited { until: Some(until) } if *until > now => Remedy::Wait,
            _ => Remedy::Again,
        }
    }
}

/// One or two names, or the first of more.
fn some_of<'a>(mut names: impl Iterator<Item = &'a str>) -> String {
    let (one, two) = (names.next().unwrap_or_default(), names.next());
    match (two, names.count()) {
        (None, _) => one.to_owned(),
        (Some(two), 0) => format!("{one} and {two}"),
        (Some(_), more) => format!("{one} and {} more", more + 1),
    }
}

fn soon(seconds: i64) -> String {
    match (seconds + 59) / 60 {
        1 => "in a minute".to_owned(),
        minutes if minutes < 60 => format!("in {minutes} minutes"),
        minutes if minutes < 120 => "in an hour".to_owned(),
        minutes => format!("in {} hours", minutes / 60),
    }
}

#[cfg(test)]
mod tests {
    use cairn_forge::fake::pull;
    use cairn_forge::{Checks, Located, Merging, Reviewer};

    use super::*;

    fn repository(url: &str) -> Repository {
        match Repository::locate(url) {
            Some(Located::On(repository)) => repository,
            other => panic!("{url} is {other:?}"),
        }
    }

    fn harbor() -> Repository {
        repository("https://github.com/acme/harbor")
    }

    /// Somebody else's, changed at this time.
    fn at(number: u64, updated: i64, change: impl FnOnce(&mut Pull)) -> Pull {
        let mut own = pull(&harbor(), number, "Change", "mira");
        own.updated = updated;
        change(&mut own);
        own
    }

    fn reviewed(verdict: Option<Verdict>, name: &str) -> Reviewer {
        Reviewer {
            person: cairn_forge::fake::person(name),
            verdict,
            required: false,
        }
    }

    fn numbers(pulls: Vec<Pull>) -> Vec<(Group, Vec<u64>)> {
        let arranged = arrange(Entry::all(&Arc::new(pulls)));
        (arranged.into_iter())
            .map(|(group, own)| (group, own.iter().map(|pull| pull.id.number).collect()))
            .collect()
    }

    #[test]
    fn what_others_wait_for_longest_is_first_and_the_users_own_come_after_it() {
        let mine = |pull: &mut Pull| pull.mine = true;
        let pulls = vec![
            at(1, 500, |pull| pull.asked = true),
            at(2, 100, |pull| {
                mine(pull);
                pull.merging = Merging::Conflicts;
            }),
            at(3, 300, |pull| {
                pull.reviewed_at = Some(pull.target.oid.clone())
            }),
            at(4, 400, |pull| {
                mine(pull);
                pull.reviewers = vec![reviewed(Some(Verdict::Approved), "jonas")];
            }),
            at(5, 900, |_| {}),
            at(6, 950, |_| {}),
            at(7, 10, |pull| {
                mine(pull);
                pull.draft = true;
            }),
            at(8, 700, mine),
            at(9, 600, |pull| pull.my_verdict = Some(Verdict::Approved)),
        ];
        // Seen red: the newest request for a review first.
        assert_eq!(
            numbers(pulls),
            [
                (Group::Yours, vec![3, 1, 4, 2]),
                (Group::Others, vec![9, 8]),
                (Group::Rest, vec![7, 6, 5]),
            ]
        );
    }

    #[test]
    fn a_group_without_pull_requests_has_no_heading() {
        assert_eq!(numbers(vec![at(1, 0, |_| {})]), [(Group::Rest, vec![1])]);
        assert_eq!(numbers(Vec::new()), []);
    }

    #[test]
    fn only_a_long_rest_is_kept_back() {
        assert_eq!(kept_back(Group::Yours, 300), 0);
        assert_eq!(kept_back(Group::Rest, 8), 0);
        assert_eq!(kept_back(Group::Rest, 300), 295);
    }

    #[test]
    fn a_row_says_who_or_what_it_waits_for() {
        let mine = |change: fn(&mut Pull)| {
            at(1, 0, |pull| {
                pull.mine = true;
                change(pull);
            })
        };
        let checks = |failed, running| {
            Some(Checks {
                passed: 1,
                failed,
                running,
            })
        };
        let mut failed = mine(|_| {});
        failed.checks = checks(2, 0);
        let mut running = mine(|_| {});
        running.checks = checks(0, 1);
        let one = mine(|pull| {
            pull.reviewers = vec![
                reviewed(Some(Verdict::Commented), "acme/protocol"),
                reviewed(Some(Verdict::Approved), "jonas"),
            ];
            pull.approvals_missing = Some(1);
        });
        let two = mine(|pull| {
            pull.reviewers = vec![reviewed(None, "jonas"), reviewed(None, "priya")];
        });
        let by_itself = mine(|pull| {
            pull.approvals_missing = Some(0);
            pull.auto_merge = true;
        });
        for (pull, says) in [
            (at(1, 0, |pull| pull.asked = true), "Review"),
            (failed, "2 checks failed"),
            (running, "1 check running"),
            (mine(|pull| pull.unresolved = Some(1)), "1 thread to answer"),
            (mine(|_| {}), "Waits for a review"),
            (one, "Waits for protocol"),
            (two, "Waits for 2 reviews"),
            (by_itself, "Merges by itself"),
            (
                at(1, 0, |pull| pull.my_verdict = Some(Verdict::Rejected)),
                "Waits for mira",
            ),
            (at(1, 0, |pull| pull.draft = true), "Draft"),
            (at(1, 0, |_| {}), "In review"),
        ] {
            assert_eq!(why(&pull), says);
        }
    }

    #[test]
    fn every_typed_word_has_to_be_in_the_row_in_any_order_and_case() {
        let mut pull = at(412, 0, |pull| pull.asked = true);
        pull.title = "Try dropped chunks again".to_owned();
        for typed in ["", "  ", "CHUNKS mira", "#412", "harbor review", "acme/ha"] {
            assert!(Filter::new(typed).takes(&pull), "{typed:?}");
        }
        for typed in ["chunks jonas", "#413", "lantern"] {
            assert!(!Filter::new(typed).takes(&pull), "{typed:?}");
        }
    }

    #[test]
    fn one_missing_token_is_told_once_for_all_that_need_it() {
        let quay = repository("https://github.com/acme/quay");
        let site = repository("https://dev.azure.com/contoso/Shop/_git/site");
        let other = repository("https://dev.azure.com/fabrikam/Shop/_git/site");
        let harbor = harbor();
        let signed_out = Problem::SignIn(None);
        let told = notices([
            (&harbor, &signed_out, Some(50)),
            (&site, &signed_out, None),
            (&quay, &signed_out, Some(20)),
            (&other, &signed_out, None),
        ]);
        let titles: Vec<String> = told.iter().map(Notice::title).collect();
        assert_eq!(
            titles,
            [
                "Not signed in to github.com",
                "Not signed in to dev.azure.com/contoso",
                "Not signed in to dev.azure.com/fabrikam",
            ]
        );
        assert_eq!(told[0].read, Some(20), "as old as the oldest of them");
        let detail = told[0].detail(20 + 7200);
        assert_eq!(detail, "Showing harbor and quay as read 2 hours ago.");
        assert_eq!(told[0].remedy(0), Remedy::Token(harbor.clone_url()));
    }

    #[test]
    fn without_a_network_there_is_one_notice_and_not_one_for_each_forge() {
        let codeberg = repository("https://codeberg.org/acme/quill");
        let azure = repository("https://dev.azure.com/contoso/Shop/_git/site");
        let (harbor, gone) = (harbor(), Problem::Offline("no route to host".to_owned()));
        let told = notices([
            (&harbor, &gone, Some(10)),
            (&codeberg, &gone, Some(10)),
            (&azure, &gone, Some(10)),
        ]);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].title(), "No answer from github.com and 2 more");
        assert_eq!(told[0].remedy(0), Remedy::Again);
    }

    #[test]
    fn what_a_forge_says_of_one_repository_stays_with_that_one() {
        let quay = repository("https://github.com/acme/quay");
        let harbor = harbor();
        let told = notices([
            (&harbor, &Problem::NotFound, None),
            (&quay, &Problem::NotFound, None),
        ]);
        assert_eq!(told.len(), 2);
    }

    #[test]
    fn a_limit_is_waited_out_and_not_asked_against() {
        let harbor = harbor();
        let limited = Problem::Limited { until: Some(1000) };
        let told = notices([(&harbor, &limited, None)]).remove(0);
        assert_eq!(told.remedy(300), Remedy::Wait);
        let detail = told.detail(300);
        assert_eq!(
            detail,
            "It answers again in 12 minutes. Nothing to show of harbor yet."
        );
        assert_eq!(told.remedy(1000), Remedy::Again);
    }
}
