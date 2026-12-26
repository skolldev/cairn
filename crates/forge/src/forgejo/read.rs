//! What a repository's pull requests are, read as few times as the API lets.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::Value;

use super::json::{
    author, count, is, is_me, label, list, number, oid, person, split_draft, team, text, time,
};
use super::{Forgejo, side_by_side};
use crate::url::{encode, encode_path};
use crate::*;

/// How many pull requests one request asks for. Forgejo runs git for each of them: codeberg.org
/// takes one to three seconds for one of a large repository, and its proxy gives up after thirty.
const FEW: usize = 5;
/// The most that are listed, the last updated first.
const MOST: usize = 100;
/// How many of the newest have their checks read for the list, at a request each.
const NEWEST: usize = 20;
/// The most events and commits of one pull request.
const LONGEST: usize = 1000;
/// How long the forge may still be trying a merge after a push.
const TRYING: i64 = 60;

/// Who is looking.
#[derive(Default)]
struct Looker {
    login: Option<String>,
    teams: HashSet<u64>,
}

/// What a target branch asks of a pull request, as far as anyone who can read it may know.
struct Rules {
    protected: bool,
    approvals: u32,
    /// The names of the checks it needs, with wildcards, or none for all of them.
    checks: Option<Vec<String>>,
    may_merge: bool,
}

impl Forgejo {
    pub(super) fn read_pulls(
        &self,
        part: &(dyn Fn(Vec<Pull>) + Sync),
    ) -> Result<Vec<Pull>, Problem> {
        let me = self.me()?;
        let at = self.at("/pulls?state=open&sort=recentupdate");
        // Asked for by the first page that needs them.
        let (teams, reviewed) = (OnceLock::new(), OnceLock::new());
        let read = |page: usize, mut found: Vec<Value>, more: bool| {
            // One that the server couldn't make out is `null`.
            found.retain(Value::is_object);
            let looker = self.looker(me.clone(), &found, &teams);
            let read = found.iter().filter_map(|json| self.pull(json, &looker));
            let mut pulls: Vec<Pull> = read.collect();
            if page <= NEWEST / FEW {
                self.add_checks(&mut pulls);
            }
            self.add_reviews(&found, &mut pulls, &looker, &reviewed);
            for pull in &mut pulls {
                pull.know_you(|who| is_me(looker.login.as_deref(), who));
            }
            if more {
                part(pulls.clone());
            }
            pulls
        };
        match self.pages_as(&at, FEW, MOST, read)? {
            (pulls, None) => Ok(pulls),
            // The others are handed over. That the list is whole would be a lie.
            (_, Some(problem)) => Err(problem),
        }
    }

    fn add_checks(&self, pulls: &mut [Pull]) {
        let heads: Vec<&str> = (pulls.iter())
            .map(|pull| pull.source.oid.as_str())
            .collect();
        let checks = side_by_side(&heads, |head| self.statuses(head).ok());
        for (pull, statuses) in pulls.iter_mut().zip(checks) {
            pull.checks = statuses.and_then(|statuses| count_up(&self.checks(&statuses, None)));
        }
    }

    /// Reads the reviews of the pull requests whose turn depends on them: the user's own, and those
    /// they have reviewed.
    fn add_reviews(
        &self,
        found: &[Value],
        pulls: &mut [Pull],
        looker: &Looker,
        by_me: &OnceLock<HashSet<u64>>,
    ) {
        if looker.login.is_none() {
            return;
        }
        // The number of reviews, although its name and its description say comments.
        let reviewed: HashSet<u64> = (found.iter())
            .filter(|json| number(json, "/review_comments") != Some(0))
            .filter_map(|json| number(json, "/number"))
            .collect();
        let is_wanted = |pull: &Pull| {
            reviewed.contains(&pull.id.number)
                && (pull.mine
                    || by_me
                        .get_or_init(|| self.reviewed_by_me())
                        .contains(&pull.id.number))
        };
        let mut wanted: Vec<&mut Pull> =
            (pulls.iter_mut()).filter(|pull| is_wanted(pull)).collect();
        let targets: HashSet<&str> = (wanted.iter())
            .map(|pull| pull.target.name.as_str())
            .collect();
        let targets: Vec<&str> = targets.into_iter().collect();
        let rules: HashMap<String, Rules> = side_by_side(&targets, |target| self.rules(target))
            .into_iter()
            .zip(&targets)
            .filter_map(|(rules, target)| Some(((*target).to_owned(), rules?)))
            .collect();
        let numbers: Vec<u64> = wanted.iter().map(|pull| pull.id.number).collect();
        let reviews = side_by_side(&numbers, |number| self.reviews(*number).ok());
        for (pull, reviews) in wanted.iter_mut().zip(reviews) {
            if let Some(reviews) = reviews {
                judge(pull, &reviews, rules.get(&pull.target.name), looker);
            }
        }
    }

    /// The numbers of the open pull requests here that the user has reviewed. The search is over
    /// all of the owner's repositories.
    fn reviewed_by_me(&self) -> HashSet<u64> {
        let owner = encode(&self.repository.owner);
        let at = format!("/repos/issues/search?type=pulls&state=open&reviewed=true&owner={owner}");
        let found = match self.pages(&at, super::PAGE, 4 * super::PAGE) {
            Ok((found, _)) => found,
            // A token may lack the scope for it. The list is right without, and only says less.
            Err(_) => Vec::new(),
        };
        let here = self.repository.full_name();
        (found.iter())
            .filter(|issue| {
                text(issue, "/repository/full_name")
                    .is_some_and(|at| at.eq_ignore_ascii_case(&here))
            })
            .filter_map(|issue| number(issue, "/number"))
            .collect()
    }

    fn looker(
        &self,
        login: Option<String>,
        pulls: &[Value],
        teams: &OnceLock<HashSet<u64>>,
    ) -> Looker {
        let asks_teams = |pull| !list(pull, "/requested_reviewers_teams").is_empty();
        let read = || {
            // It takes the scope for organisations, which many a token won't have.
            let found = self.pages("/user/teams", super::PAGE, 4 * super::PAGE);
            let found = found.map(|(found, _)| found).unwrap_or_default();
            { found.iter() }
                .filter_map(|team| number(team, "/id"))
                .collect()
        };
        let teams = match login.is_some() && pulls.iter().any(asks_teams) {
            true => teams.get_or_init(read).clone(),
            false => HashSet::new(),
        };
        Looker { login, teams }
    }

    pub(super) fn read_details(&self, index: u64) -> Result<Details, Problem> {
        let commits_at = self.pull_at(index, "/commits?verification=false&files=false");
        let timeline_at = self.at(&format!("/issues/{index}/timeline"));
        // The three lists and the pull request itself don't need each other.
        let (json, me, reviews, commits, timeline) = std::thread::scope(|scope| {
            let me = scope.spawn(|| self.me());
            // Read beside the others, to be known by the time the threads need it.
            scope.spawn(|| self.speaks());
            let reviews = scope.spawn(|| self.reviews(index));
            let commits = scope.spawn(|| self.all(&commits_at, LONGEST));
            let timeline = scope.spawn(|| self.all(&timeline_at, LONGEST));
            let json = self.client.get(&self.pull_at(index, ""));
            (
                json,
                joined(me),
                joined(reviews),
                joined(commits),
                joined(timeline),
            )
        });
        let (json, me, reviews) = (json?.json, me?, reviews?);
        let looker = self.looker(me, std::slice::from_ref(&json), &OnceLock::new());
        let mut pull = (self.pull(&json, &looker))
            .ok_or_else(|| Problem::Broken("a pull request without its branches".to_owned()))?;

        let me = looker.login.as_deref();
        let (statuses, rules, threads) = std::thread::scope(|scope| {
            let head = pull.source.oid.clone();
            let statuses = scope.spawn(move || self.statuses(head.as_str()).unwrap_or_default());
            let rules = scope.spawn(|| self.rules(&pull.target.name));
            let threads = self.read_threads(&json, &reviews, me);
            (joined(statuses), joined(rules), threads)
        });
        let threads = threads?;
        // Checks that never reported only matter while it can still go in.
        let open = pull.state == PullState::Open;
        let checks = self.checks(&statuses, rules.as_ref().filter(|_| open));
        judge(&mut pull, &reviews, rules.as_ref(), &looker);
        pull.checks = count_up(&checks);
        let unresolved = threads.iter().filter(|thread| !thread.resolved).count();
        pull.unresolved = Some(u32::try_from(unresolved).unwrap_or(u32::MAX));
        let timeline = timeline?;
        pull.auto_merge = open && (pull.auto_merge || goes_in_by_itself(&timeline));

        let mut commits: Vec<PullCommit> = commits?.iter().filter_map(commit).collect();
        // The newest comes first.
        commits.reverse();
        let (permissions, blocked) = self.permissions(&json, &pull, rules.as_ref(), &looker);
        let mut details = Details {
            body: text(&json, "/body").unwrap_or_default().to_owned(),
            commits,
            checks,
            threads,
            timeline: events(&timeline, &reviews, &json, me),
            permissions,
            blocked,
            pull,
        };
        details.know_you(|who| is_me(me, who));
        Ok(details)
    }

    pub(super) fn read_choices(&self) -> Result<Choices, Problem> {
        let (repository, me, people, teams) = std::thread::scope(|scope| {
            let me = scope.spawn(|| self.me());
            let people = scope.spawn(|| match self.client.get(&self.at("/reviewers")) {
                Ok(people) => Ok(people.json),
                Err(problem @ (Problem::Offline(_) | Problem::SignIn(_))) => Err(problem),
                // Those who can be assigned can also review, but aren't all who can.
                Err(_) => Ok((self.client.get(&self.at("/assignees")))
                    .map(|reply| reply.json)
                    .unwrap_or_default()),
            });
            // Only an organisation has teams, and says so by refusing.
            let teams = scope.spawn(|| self.client.get(&self.at("/teams")).ok());
            let repository = self.client.get(&self.at(""));
            (repository, joined(me), joined(people), joined(teams))
        });
        let (repository, me, people) = (repository?.json, me?, people?);
        let teams = teams.map(|reply| reply.json).unwrap_or_default();
        let people = list(&people, "").iter().filter_map(|who| person(who, ""));
        let teams = list(&teams, "").iter().filter_map(|who| team(who, ""));
        Ok(Choices {
            default_branch: text(&repository, "/default_branch")
                .unwrap_or_default()
                .to_owned(),
            reviewers: (people.filter(|who| !is_me(me.as_deref(), who)))
                .chain(teams)
                .collect(),
        })
    }

    fn reviews(&self, index: u64) -> Result<Vec<Value>, Problem> {
        let mut reviews = self.all(&self.pull_at(index, "/reviews"), LONGEST)?;
        reviews.sort_by_key(|review| number(review, "/id"));
        Ok(reviews)
    }

    /// The last status of each check of a commit.
    fn statuses(&self, head: &str) -> Result<Vec<Value>, Problem> {
        let mut statuses = Vec::new();
        for page in 1..=4 {
            let limit = super::PAGE;
            let at = self.at(&format!("/commits/{head}/status?page={page}&limit={limit}"));
            let reply = self.client.get(&at)?.json;
            let found = list(&reply, "/statuses");
            statuses.extend_from_slice(found);
            let total = number(&reply, "/total_count").unwrap_or(0);
            if found.is_empty() || statuses.len() as u64 >= total {
                break;
            }
        }
        Ok(statuses)
    }

    /// The branch itself says what its protection asks for. `/branch_protections` says more, and
    /// only to administrators.
    fn rules(&self, target: &str) -> Option<Rules> {
        let at = self.at(&format!("/branches/{}", encode_path(target)));
        let json = self.client.get(&at).ok()?.json;
        let names = list(&json, "/status_check_contexts").iter();
        let names = names.filter_map(|name| Some(name.as_str()?.to_owned()));
        Some(Rules {
            protected: is(&json, "/protected"),
            approvals: count(&json, "/required_approvals"),
            checks: is(&json, "/enable_status_check").then(|| names.collect()),
            may_merge: is(&json, "/user_can_merge"),
        })
    }

    fn checks(&self, statuses: &[Value], rules: Option<&Rules>) -> Vec<Check> {
        let needed = rules.and_then(|rules| rules.checks.as_ref());
        let mut checks: Vec<Check> = (statuses.iter())
            .map(|status| {
                let name = text(status, "/context").unwrap_or("default");
                let required = needed.is_some_and(|needed| {
                    needed.is_empty() || needed.iter().any(|one| matches(one, name))
                });
                self.check(status, name, required)
            })
            .collect();
        // One that is needed and hasn't said anything holds the pull request up all the same.
        for name in needed.into_iter().flatten() {
            if !checks.iter().any(|check| matches(name, &check.name)) {
                checks.push(Check {
                    name: name.clone(),
                    state: CheckState::Waiting,
                    summary: None,
                    url: None,
                    started: None,
                    ended: None,
                    required: true,
                });
            }
        }
        checks
    }

    fn check(&self, status: &Value, name: &str, required: bool) -> Check {
        let summary = text(status, "/description");
        let state = match text(status, "/status").unwrap_or("pending") {
            "success" => CheckState::Passed,
            "error" | "failure" => CheckState::Failed,
            // Only success is enough where it is needed.
            "warning" if required => CheckState::Failed,
            "warning" => CheckState::Passed,
            "skipped" => CheckState::Skipped,
            // Forgejo Actions has one status for both, and tells them apart in these words.
            _ if summary
                .is_some_and(|said| said.starts_with("Waiting") || said.starts_with("Blocked")) =>
            {
                CheckState::Waiting
            }
            _ => CheckState::Running,
        };
        // A status is never changed, only followed by another: this is when it became so.
        let since = time(status, "/created_at");
        Check {
            name: name.to_owned(),
            state,
            summary: summary.map(str::to_owned),
            // Its own Actions leave the host out.
            url: text(status, "/target_url").map(|url| match url.starts_with('/') {
                true => format!("{}{url}", self.repository.origin),
                false => url.to_owned(),
            }),
            started: since.filter(|_| state == CheckState::Running),
            ended: since.filter(|_| !matches!(state, CheckState::Running | CheckState::Waiting)),
            required,
        }
    }

    /// A pull request as the list and its own page both have it, before its reviews are known.
    fn pull(&self, json: &Value, looker: &Looker) -> Option<Pull> {
        let index = number(json, "/number")?;
        let author = author(json, "/user");
        let me = looker.login.as_deref();
        let mine = is_me(me, &author);
        let raw_title = text(json, "/title").unwrap_or_default();
        let draft = is(json, "/draft");
        let state = match (is(json, "/merged"), text(json, "/state")) {
            (true, _) => PullState::Merged,
            (false, Some("closed")) => PullState::Closed,
            _ => PullState::Open,
        };
        let updated = time(json, "/updated_at").unwrap_or(0);
        let merging = match json.pointer("/mergeable").and_then(Value::as_bool) {
            _ if state != PullState::Open => Merging::Unknown,
            Some(true) => Merging::Clean,
            // It is also false for a draft, and until the server has tried after a push.
            Some(false) if !draft && plain::now() - updated > TRYING => Merging::Conflicts,
            _ => Merging::Unknown,
        };
        let people = list(json, "/requested_reviewers").iter();
        let people: Vec<Person> = people.filter_map(|who| person(who, "")).collect();
        let teams = list(json, "/requested_reviewers_teams");
        let asked = people.iter().any(|who| is_me(me, who))
            || (teams.iter())
                .any(|team| number(team, "/id").is_some_and(|id| looker.teams.contains(&id)));
        let size = Size {
            added: count(json, "/additions"),
            removed: count(json, "/deletions"),
            files: count(json, "/changed_files"),
        };
        Some(Pull {
            id: PullId {
                repository: self.repository.clone(),
                number: index,
            },
            title: match draft {
                true => split_draft(raw_title).1.to_owned(),
                false => raw_title.to_owned(),
            },
            author,
            state,
            draft,
            source: source(json, index)?,
            target: Branch {
                name: text(json, "/base/ref")?.to_owned(),
                // Nothing for a target that is gone.
                oid: oid(json, "/base/sha").or_else(|| oid(json, "/merge_base"))?,
                fork: None,
            },
            created: time(json, "/created_at").unwrap_or(0),
            updated,
            // All zeros is what the server says when it hasn't counted, as for one from `git push
            // refs/for/…`.
            size: Some(size).filter(|size| *size != Size::default()),
            labels: list(json, "/labels").iter().filter_map(label).collect(),
            checks: None,
            reviewers: (people.into_iter())
                .chain(teams.iter().filter_map(|who| team(who, "")))
                .map(|person| Reviewer {
                    person,
                    verdict: None,
                    required: false,
                })
                .collect(),
            approvals_missing: None,
            merging,
            // Every comment on the change came with a review.
            unresolved: (number(json, "/review_comments") == Some(0)).then_some(0),
            comments: count(json, "/comments"),
            mine,
            asked: asked && !mine,
            my_verdict: None,
            reviewed_at: None,
            // Only Gitea says so here.
            auto_merge: json.get("auto_merge").is_some_and(Value::is_object),
        })
    }

    fn permissions(
        &self,
        json: &Value,
        pull: &Pull,
        rules: Option<&Rules>,
        looker: &Looker,
    ) -> (Permissions, Option<String>) {
        let archived = is(json, "/base/repo/archived");
        if looker.login.is_none() || archived {
            let why = archived.then(|| "The repository is archived".to_owned());
            return (Permissions::default(), why);
        }
        let open = pull.state == PullState::Open;
        let writes = is(json, "/base/repo/permissions/push");
        let may_merge = rules.map_or(writes, |rules| rules.may_merge);
        let methods = methods(json);
        let blocked = if open && writes && !may_merge && rules.is_some_and(|rules| rules.protected)
        {
            let target = &pull.target.name;
            Some(format!(
                "The rules of {target} let only some people merge into it"
            ))
        } else if open && may_merge && methods.is_empty() {
            Some("The repository takes only fast-forwards, which Cairn can't make here".to_owned())
        } else {
            None
        };
        let source = text(json, "/head/ref");
        let is_default = source.is_some() && source == text(json, "/head/repo/default_branch");
        let permissions = Permissions {
            merge: match open && may_merge {
                true => methods,
                false => Vec::new(),
            },
            edit: pull.mine || writes,
            verdicts: match pull.mine || !open {
                true => vec![Verdict::Commented],
                false => vec![
                    Verdict::Commented,
                    Verdict::Approved,
                    Verdict::ChangesRequested,
                ],
            },
            // Whoever wrote the pull request or can write to the repository.
            resolve: self.speaks().resolves() && (pull.mine || writes),
            delete_branch: is(json, "/head/repo/permissions/push") && !is_default,
        };
        (permissions, blocked)
    }
}

fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> T {
    match thread.join() {
        Ok(answer) => answer,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

fn count_up(checks: &[Check]) -> Option<Checks> {
    let of = |test: fn(CheckState) -> bool| {
        let count = checks.iter().filter(|check| test(check.state)).count();
        u32::try_from(count).unwrap_or(u32::MAX)
    };
    (!checks.is_empty()).then(|| Checks {
        passed: of(|state| state == CheckState::Passed),
        failed: of(|state| state == CheckState::Failed),
        running: of(|state| matches!(state, CheckState::Running | CheckState::Waiting)),
    })
}

fn source(json: &Value, index: u64) -> Option<Branch> {
    // Once the branch is gone `ref` is `refs/pull/{n}/head`, and only `label` still has its name.
    let own = format!("refs/pull/{index}/head");
    let name = (text(json, "/head/ref").filter(|name| *name != own))
        .or_else(|| text(json, "/head/label"))
        .unwrap_or(&own);
    let here = number(json, "/head/repo_id") == number(json, "/base/repo_id");
    let owner = || text(json, "/head/repo/owner/login");
    Some(Branch {
        name: name.to_owned(),
        oid: oid(json, "/head/sha")?,
        // -1 and no repository for a fork that is gone, or that the user may not see.
        fork: (!here).then(|| owner().unwrap_or("unknown").to_owned()),
    })
}

/// The ways the repository lets a pull request in, its default first.
fn methods(json: &Value) -> Vec<MergeMethod> {
    let all = [
        ("allow_merge_commits", "merge", MergeMethod::Merge),
        ("allow_squash_merge", "squash", MergeMethod::Squash),
        ("allow_rebase", "rebase", MergeMethod::Rebase),
        (
            "allow_rebase_explicit",
            "rebase-merge",
            MergeMethod::RebaseMerge,
        ),
    ];
    let default = text(json, "/base/repo/default_merge_style");
    let allowed = all
        .iter()
        .filter(|(field, ..)| is(json, &format!("/base/repo/{field}")));
    let mut allowed: Vec<_> = allowed.collect();
    allowed.sort_by_key(|(_, style, _)| Some(*style) != default);
    allowed.into_iter().map(|(.., method)| *method).collect()
}

/// Works out from the reviews, the oldest first, who says what now.
fn judge(pull: &mut Pull, reviews: &[Value], rules: Option<&Rules>, looker: &Looker) {
    let me = looker.login.as_deref();
    let mut reviewers: Vec<Reviewer> = Vec::new();
    let mut approvals = 0;
    let mut comments = false;
    let mut mine_since_asked = false;
    for review in reviews {
        let state = text(review, "/state").unwrap_or_default();
        if state == "PENDING" {
            continue;
        }
        comments |= number(review, "/comments_count") != Some(0);
        let of_team = team(review, "/team");
        let Some(who) = of_team.or_else(|| person(review, "/user")) else {
            continue;
        };
        if who == pull.author {
            continue;
        }
        let by_me = is_me(me, &who);
        // A new verdict dismisses the one before it, so the last one stands.
        let dismissed = is(review, "/dismissed");
        if state == "APPROVED" && !dismissed && is(review, "/official") {
            approvals += 1;
        }
        let ix = match reviewers.iter().position(|one| one.person == who) {
            Some(ix) => ix,
            None => {
                reviewers.push(Reviewer {
                    person: who,
                    verdict: None,
                    required: false,
                });
                reviewers.len() - 1
            }
        };
        let verdict = &mut reviewers[ix].verdict;
        match state {
            "APPROVED" => *verdict = (!dismissed).then_some(Verdict::Approved),
            "REQUEST_CHANGES" => *verdict = (!dismissed).then_some(Verdict::ChangesRequested),
            "REQUEST_REVIEW" => *verdict = None,
            // A comment takes no verdict back.
            _ => *verdict = verdict.or(Some(Verdict::Commented)),
        }
        if by_me {
            mine_since_asked = state != "REQUEST_REVIEW";
            if mine_since_asked && let Some(seen) = oid(review, "/commit_id") {
                pull.reviewed_at = Some(seen);
            }
            pull.my_verdict = *verdict;
        }
    }
    // Teams that are asked have no review of their own in older versions.
    let asked = std::mem::take(&mut pull.reviewers).into_iter();
    let unheard: Vec<Reviewer> = asked
        .filter(|one| !reviewers.iter().any(|known| known.person == one.person))
        .collect();
    reviewers.extend(unheard);
    pull.reviewers = reviewers;
    // Forgejo keeps asking somebody who answered with comments only. They did look.
    pull.asked &= !mine_since_asked;
    if !comments {
        pull.unresolved = Some(0);
    }
    let needed = rules.map_or(0, |rules| rules.approvals);
    pull.approvals_missing = (needed > 0).then(|| needed.saturating_sub(approvals));
}

fn commit(json: &Value) -> Option<PullCommit> {
    let message = text(json, "/commit/message").unwrap_or_default();
    let name = text(json, "/commit/author/name").or_else(|| text(json, "/author/login"));
    Some(PullCommit {
        oid: oid(json, "/sha")?,
        subject: message.lines().next().unwrap_or_default().to_owned(),
        author: name.unwrap_or_default().to_owned(),
        when: time(json, "/commit/author/date")
            .or_else(|| time(json, "/created"))
            .unwrap_or(0),
    })
}

/// Forgejo says it only as something that happened.
fn goes_in_by_itself(timeline: &[Value]) -> bool {
    let kinds = timeline
        .iter()
        .rev()
        .filter_map(|event| text(event, "/type"));
    let last =
        { kinds }.find(|kind| kind.starts_with("pull_") && kind.ends_with("scheduled_merge"));
    last == Some("pull_scheduled_merge")
}

fn events(timeline: &[Value], reviews: &[Value], pull: &Value, me: Option<&str>) -> Vec<Event> {
    let reviews: HashMap<u64, &Value> = (reviews.iter())
        .filter_map(|review| Some((number(review, "/id")?, review)))
        .collect();
    let mut events = Vec::new();
    for json in timeline {
        let who = author(json, "/user");
        let when = time(json, "/created_at").unwrap_or(0);
        let mut add = |what| {
            events.push(Event {
                when,
                who: who.clone(),
                what,
            });
        };
        match text(json, "/type").unwrap_or_default() {
            "comment" => add(Happened::Commented(Comment {
                id: number(json, "/id").unwrap_or(0).to_string(),
                author: who.clone(),
                body: text(json, "/body").unwrap_or_default().to_owned(),
                when,
                edited: time(json, "/updated_at").is_some_and(|updated| updated > when),
                mine: is_me(me, &who),
            })),
            "review" => {
                let review = number(json, "/review_id").and_then(|id| reviews.get(&id));
                let verdict = match review.and_then(|review| text(review, "/state")) {
                    Some("APPROVED") => Verdict::Approved,
                    Some("REQUEST_CHANGES") => Verdict::ChangesRequested,
                    _ => Verdict::Commented,
                };
                add(Happened::Reviewed {
                    verdict,
                    body: text(json, "/body").unwrap_or_default().to_owned(),
                    commit: review.and_then(|review| oid(review, "/commit_id")),
                });
            }
            "pull_push" => {
                if let Some(pushed) = text(json, "/body").and_then(pushed) {
                    add(pushed);
                }
            }
            "review_request" if !is(json, "/removed_assignee") => {
                let team = || team(json, "/assignee_team");
                if let Some(asked) = person(json, "/assignee").or_else(team) {
                    add(Happened::AskedForReview(asked));
                }
            }
            "change_title" => {
                let title = |at| split_draft(text(json, at).unwrap_or_default());
                let ((was_draft, from), (is_draft, to)) =
                    (title("/old_title"), title("/new_title"));
                if from != to {
                    add(Happened::Renamed {
                        from: from.to_owned(),
                        to: to.to_owned(),
                    });
                }
                match (was_draft.is_empty(), is_draft.is_empty()) {
                    (true, false) => add(Happened::MadeDraft),
                    (false, true) => add(Happened::ReadyForReview),
                    _ => {}
                }
            }
            "merge_pull" => add(Happened::Merged {
                commit: oid(json, "/ref_commit_sha").or_else(|| oid(pull, "/merge_commit_sha")),
            }),
            "close" => add(Happened::Closed),
            "reopen" => add(Happened::Reopened),
            _ => {}
        }
    }
    events
}

/// A push is JSON inside the event's text: the commits it brought, the oldest first, or for a forced
/// one the head before and the head after.
fn pushed(body: &str) -> Option<Happened> {
    let json: Value = serde_json::from_str(body).ok()?;
    let commits = list(&json, "/commit_ids");
    let at = |commit: Option<&Value>| plain::oid(commit?.as_str()?);
    let last = at(commits.last())?;
    Some(if is(&json, "/is_force_push") {
        Happened::ForcePushed {
            from: at(commits.first()).filter(|_| commits.len() > 1),
            to: last,
        }
    } else {
        Happened::Pushed {
            commits: u32::try_from(commits.len()).unwrap_or(u32::MAX),
            head: last,
        }
    })
}

/// Whether a check's name is what a branch asks for, where `*` is anything and `?` one character.
fn matches(pattern: &str, name: &str) -> bool {
    let Some(at) = pattern.find(['*', '?']) else {
        return pattern == name;
    };
    let Some(rest) = name.strip_prefix(&pattern[..at]) else {
        return false;
    };
    let after = &pattern[at + 1..];
    let mut chars = rest.char_indices();
    if pattern[at..].starts_with('?') {
        return chars.next().is_some() && matches(after, chars.as_str());
    }
    (chars.map(|(ix, _)| ix).chain([rest.len()])).any(|ix| matches(after, &rest[ix..]))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn a_branch_names_its_checks_with_wildcards() {
        let test = "testing / test-unit (pull_request)";
        for (pattern, is) in [
            (test, true),
            ("testing / *", true),
            ("*(pull_request)", true),
            ("testing / test-????*", true),
            ("testing", false),
            ("*(push)", false),
        ] {
            assert_eq!(matches(pattern, test), is, "{pattern}");
        }
    }
}
