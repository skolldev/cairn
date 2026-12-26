//! What is there: the open pull requests, one of them whole, and what a new one can choose from.

use serde_json::{Value, json};

use super::GitHub;
use super::graphql::was_too_much;
use super::parse::{self, nodes};
use super::queries::{self, Part};
use crate::{
    CheckState, Choices, Details, MergeMethod, Merging, Permissions, Person, Problem, Pull,
    PullState, Verdict,
};

/// Pull requests in one answer. GitHub gives up on a query after ten seconds, so not the hundred it
/// would allow, and far fewer where even this many took too long.
const AT_ONCE: usize = 30;
const FEWER: usize = 10;
/// The most a list has: the ones somebody did something to last.
const MOST: usize = 180;
/// The most pages of commits, checks, threads or events after the first hundred.
const MORE_PAGES: usize = 4;
/// The most people to choose from, in hundreds.
const PEOPLE_PAGES: usize = 3;

impl GitHub {
    pub(super) fn read_pulls(&self, part: &dyn Fn(Vec<Pull>)) -> Result<Vec<Pull>, Problem> {
        match self.list(AT_ONCE, part) {
            Err(problem) if was_too_much(&problem) => self.list(FEWER, part),
            result => result,
        }
    }

    fn list(&self, count: usize, part: &dyn Fn(Vec<Pull>)) -> Result<Vec<Pull>, Problem> {
        let mut pulls: Vec<Pull> = Vec::new();
        let mut asked = Vec::new();
        let mut at = Value::Null;
        for page in 0..MOST / count {
            let start = page == 0;
            let variables = self.variables(json!({
                "asked": self.asked(), "start": start, "count": count, "at": at,
            }));
            let data = self.ask(queries::pulls, &variables)?;
            if start {
                asked = numbers(&data);
            }
            let viewer = data["viewer"]["login"].as_str().unwrap_or_default();
            let found = &data["repository"]["pullRequests"];
            let before = pulls.len();
            for json in nodes(found) {
                let Some(mut pull) = parse::pull(&self.repository, json, viewer, &asked) else {
                    tracing::warn!("a pull request without a number or its commits was left out");
                    continue;
                };
                pull.know_you(|who| parse::is_you(viewer, who));
                // One that changed between two pages moves to the front, and pushes another over.
                if !pulls.iter().any(|known| known.id == pull.id) {
                    pulls.push(pull);
                }
            }
            match next(found) {
                Some(next) => at = next,
                None => break,
            }
            part(pulls[before..].to_vec());
        }
        Ok(pulls)
    }

    /// The search for what the user is asked to review here.
    fn asked(&self) -> String {
        let name = self.repository.full_name();
        format!("repo:{name} is:pr is:open review-requested:@me")
    }

    pub(super) fn read_details(&self, number: u64) -> Result<Details, Problem> {
        let variables = self.variables(json!({ "number": number, "asked": self.asked() }));
        let data = self.ask(queries::details, &variables)?;
        let repository = &data["repository"];
        let json = &repository["pullRequest"];
        if json.is_null() {
            return Err(Problem::NotFound);
        }
        // Only a very long one has more than the first answer brings.
        let [commits, checks, threads, timeline] = std::thread::scope(|scope| {
            [Part::Commits, Part::Checks, Part::Threads, Part::Timeline]
                .map(|part| scope.spawn(move || self.whole(number, part, json)))
                .map(|read| {
                    let broken = || Problem::Broken("reading it stopped".to_owned());
                    read.join().unwrap_or_else(|_| Err(broken()))
                })
        });
        let checks = parse::checks(&checks?);
        let threads: Vec<_> = threads?.iter().filter_map(parse::thread).collect();

        let viewer = data["viewer"]["login"].as_str().unwrap_or_default();
        let mut pull = parse::pull(&self.repository, json, viewer, &numbers(&data))
            .ok_or_else(|| Problem::Broken("it has no commits".to_owned()))?;
        pull.checks = parse::sum(checks.iter().map(|check| (check.state, 1)));
        pull.unresolved = Some(threads.iter().filter(|thread| !thread.resolved).count() as u32);
        pull.approvals_missing = pull.approvals_missing.map(|missing| {
            let approvals = (pull.reviewers.iter())
                .filter(|reviewer| reviewer.verdict.is_some_and(Verdict::approves))
                .count() as u64;
            let wanted = rules(json)["requiredApprovingReviewCount"].as_u64();
            // Some approvals don't count, and GitHub knows best that one is missing.
            let known = wanted.unwrap_or_default().saturating_sub(approvals);
            if missing == 0 { 0 } else { known.max(1) as u32 }
        });

        let blocked = blocked(json, &pull, &checks);
        let mut details = Details {
            body: json["body"].as_str().unwrap_or_default().to_owned(),
            commits: commits?.iter().filter_map(parse::commit).collect(),
            permissions: permissions(repository, json, &pull),
            timeline: parse::timeline(&timeline?),
            checks,
            threads,
            blocked,
            pull,
        };
        details.know_you(|who| parse::is_you(viewer, who));
        Ok(details)
    }

    /// Every node of a part of the details, whose first page is in `pull`.
    fn whole(&self, number: u64, part: Part, pull: &Value) -> Result<Vec<Value>, Problem> {
        let of = |pull: &Value| pull.pointer(part.pointer()).cloned().unwrap_or_default();
        let first = of(pull);
        let mut at = next(&first);
        let mut pages: Vec<Vec<Value>> = vec![nodes(&first).cloned().collect()];
        while let Some(from) = at.take().filter(|_| pages.len() <= MORE_PAGES) {
            let variables = self.variables(json!({ "number": number, "at": from }));
            let data = self.ask(|named| queries::more(part, named), &variables)?;
            let page = of(&data["repository"]["pullRequest"]);
            pages.push(nodes(&page).cloned().collect());
            at = next(&page);
        }
        if part.backwards() {
            pages.reverse();
        }
        Ok(pages.into_iter().flatten().collect())
    }

    pub(super) fn read_choices(&self) -> Result<Choices, Problem> {
        std::thread::scope(|scope| {
            let teams = scope.spawn(|| self.teams());
            let mut choices = self.people()?;
            // A repository of a person's has none, and not everybody may see an organisation's.
            choices.reviewers.extend(teams.join().unwrap_or_default());
            Ok(choices)
        })
    }

    fn people(&self) -> Result<Choices, Problem> {
        let mut choices = Choices::default();
        let mut at = Value::Null;
        for _ in 0..PEOPLE_PAGES {
            let variables = self.variables(json!({ "at": at }));
            let data = self.ask(queries::choices, &variables)?;
            let repository = &data["repository"];
            if let Some(name) = repository["defaultBranchRef"]["name"].as_str() {
                choices.default_branch = name.to_owned();
            }
            let people = &repository["assignableUsers"];
            choices.reviewers.extend(
                nodes(people)
                    .filter(|person| person["isViewer"] != true)
                    .filter_map(|person| Some(parse::named(person["login"].as_str()?))),
            );
            match next(people) {
                Some(next) => at = next,
                None => break,
            }
        }
        Ok(choices)
    }

    /// Through REST, which lists them without the scope that GraphQL wants for it.
    fn teams(&self) -> Vec<Person> {
        if !self.client.is_signed_in() {
            return Vec::new();
        }
        let teams = (self.client).pages(&self.path("/teams?per_page=100"), 100);
        (teams.unwrap_or_default().iter())
            .filter_map(|team| {
                let slug = team["slug"].as_str()?;
                Some(Person {
                    id: format!("{}/{slug}", self.repository.owner),
                    name: team["name"].as_str().unwrap_or(slug).to_owned(),
                    team: true,
                    you: false,
                })
            })
            .collect()
    }
}

/// The page after this one of a connection, whose `pageInfo` is asked for in these words.
fn next(connection: &Value) -> Option<Value> {
    let page = &connection["pageInfo"];
    (page["more"] == true && page["at"].is_string()).then(|| page["at"].clone())
}

fn numbers(data: &Value) -> Vec<u64> {
    (nodes(&data["asked"]))
        .filter_map(|pull| pull["number"].as_u64())
        .collect()
}

/// What the target's rules say, as far as everybody may know.
fn rules(pull: &Value) -> &Value {
    &pull["baseRef"]["refUpdateRule"]
}

fn may_push(permission: &Value) -> bool {
    matches!(permission.as_str(), Some("ADMIN" | "MAINTAIN" | "WRITE"))
}

fn permissions(repository: &Value, json: &Value, pull: &Pull) -> Permissions {
    let archived = repository["isArchived"] == true;
    let writes = may_push(&repository["viewerPermission"]) && !archived;
    let source = &json["headRepository"];
    let is_default = source["defaultBranchRef"]["name"] == *pull.source.name;
    let resolves =
        |thread: &Value| thread["viewerCanResolve"] == true || thread["viewerCanUnresolve"] == true;
    Permissions {
        merge: match writes && pull.state == PullState::Open {
            true => methods(repository, json),
            false => Vec::new(),
        },
        edit: json["viewerCanUpdate"] == true && !archived,
        verdicts: match (archived, pull.mine) {
            (true, _) => Vec::new(),
            (false, true) => vec![Verdict::Commented],
            (false, false) => vec![
                Verdict::Commented,
                Verdict::Approved,
                Verdict::ChangesRequested,
            ],
        },
        resolve: !archived && (writes || pull.mine || nodes(&json["reviewThreads"]).any(resolves)),
        delete_branch: may_push(&source["viewerPermission"]) && !is_default && !archived,
    }
}

fn methods(repository: &Value, json: &Value) -> Vec<MergeMethod> {
    // A queue merges in its own way, and nobody passes it.
    if json["isMergeQueueEnabled"] == true {
        let own = &json["mergeQueue"]["configuration"]["mergeMethod"];
        return vec![parse::method(own).unwrap_or(MergeMethod::Merge)];
    }
    let linear = rules(json)["requiresLinearHistory"] == true;
    let mut methods = Vec::new();
    for (allowed, method) in [
        ("mergeCommitAllowed", MergeMethod::Merge),
        ("squashMergeAllowed", MergeMethod::Squash),
        ("rebaseMergeAllowed", MergeMethod::Rebase),
    ] {
        if repository[allowed] == true && !(linear && method == MergeMethod::Merge) {
            methods.push(method);
        }
    }
    let usual = parse::method(&repository["viewerDefaultMergeMethod"]);
    methods.sort_by_key(|method| Some(*method) != usual);
    methods
}

/// GitHub only says that something is in the way, not what. This is for when it is none of the
/// things a stone shows.
fn blocked(json: &Value, pull: &Pull, checks: &[crate::Check]) -> Option<String> {
    let target = &pull.target.name;
    match json["mergeStateStatus"].as_str()? {
        "BEHIND" => Some(format!(
            "The branch is behind {target}, which has to be merged into it first"
        )),
        "BLOCKED" if pull.state == PullState::Open && !pull.draft => {
            let threads = rules(json)["requiresConversationResolution"] == true
                && pull.unresolved.is_some_and(|count| count > 0);
            let checks = checks.iter().any(|check| {
                check.required
                    && matches!(
                        check.state,
                        CheckState::Failed | CheckState::Running | CheckState::Waiting
                    )
            });
            let reviews = pull.approvals_missing.is_some_and(|missing| missing > 0);
            let conflicts = pull.merging == Merging::Conflicts;
            (!threads && !checks && !reviews && !conflicts)
                .then(|| format!("The rules of {target} don't let it in yet"))
        }
        _ => None,
    }
}
