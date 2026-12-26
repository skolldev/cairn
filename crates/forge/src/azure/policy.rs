//! What a branch's policies ask of a pull request, and what others post about it.
//!
//! Not every policy is a check. Those on reviewers, comments and ways to merge are what Cairn shows
//! in places of their own, so they become the approvals that are missing, the reason it is blocked
//! and the methods to choose from. A check for each as well would say the same thing twice, and
//! "a check failed" of a pull request that only waits for a review.

use std::collections::HashMap;

use serde_json::Value;

use super::words::{text, time};
use crate::{Check, CheckState, Checks, MergeMethod, Pull, Repository};

/// The types of policy, by the ids they have in every organisation. From Microsoft's reference and
/// the source of its command line tool.
const REVIEWERS: &str = "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd";
const REQUIRED_REVIEWERS: &str = "fd2167ab-b0be-447a-8ec8-39368250530e";
const COMMENTS: &str = "c6a1889d-b943-4856-b76f-9e46bb6b0df2";
const BUILD: &str = "0609b952-1397-4640-95ec-e00a01b2c241";
pub(super) const MERGE_STRATEGY: &str = "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab";

#[derive(Default)]
pub(super) struct Asked {
    pub checks: Vec<Check>,
    pub approvals_missing: Option<u32>,
    /// A policy waits for comments to be resolved.
    pub comments_open: bool,
}

/// `evaluations` are the policies as they are for this pull request, and `statuses` what services
/// posted, of which a policy may ask for one.
pub(super) fn asked(
    evaluations: &[Value],
    statuses: &[Value],
    pull: &Pull,
    repository: &Repository,
) -> Asked {
    let mut asked = Asked::default();
    let mut posted = latest(statuses);
    for evaluation in evaluations {
        let configuration = &evaluation["configuration"];
        let settings = &configuration["settings"];
        let off = configuration["isEnabled"].as_bool() == Some(false)
            || configuration["isDeleted"].as_bool() == Some(true);
        let status = text(evaluation, "status").unwrap_or_default();
        if off || status == "notApplicable" {
            continue;
        }
        let required = configuration["isBlocking"].as_bool().unwrap_or(false);
        let kind = text(&configuration["type"], "id").unwrap_or_default();
        let state = match status {
            "approved" => CheckState::Passed,
            "rejected" | "broken" => CheckState::Failed,
            "running" => CheckState::Running,
            _ => CheckState::Waiting,
        };
        let mut check = Check {
            name: text(settings, "displayName")
                .or_else(|| text(&configuration["type"], "displayName"))
                .unwrap_or("Policy")
                .to_owned(),
            state,
            summary: (status == "broken").then(|| "The policy itself went wrong".to_owned()),
            url: None,
            started: time(evaluation, "startedDate"),
            ended: time(evaluation, "completedDate"),
            required,
        };
        match kind {
            REVIEWERS if required => {
                let missing = if state == CheckState::Passed {
                    0
                } else {
                    missing(settings, pull)
                };
                asked.approvals_missing = asked.approvals_missing.max(Some(missing));
            }
            COMMENTS if required => asked.comments_open |= state != CheckState::Passed,
            REVIEWERS | COMMENTS | REQUIRED_REVIEWERS | MERGE_STRATEGY => {}
            BUILD => {
                build(&mut check, evaluation, settings, repository);
                asked.checks.push(check);
            }
            _ => {
                // The policy says whether the status still counts, and the status all the rest.
                if let Some(name) = text(settings, "statusName") {
                    let genre = text(settings, "statusGenre").unwrap_or_default();
                    let name = full_name(genre, name);
                    if let Some(at) = posted.iter().position(|status| status.name == name) {
                        let status = posted.remove(at);
                        check.summary = check.summary.or(status.summary);
                        (check.url, check.started, check.ended) =
                            (status.url, status.started, status.ended);
                    }
                    check.name = text(settings, "defaultDisplayName").map_or(name, str::to_owned);
                }
                asked.checks.push(check);
            }
        }
    }
    asked.checks.append(&mut posted);
    asked
}

/// How many approvals a policy still waits for. At least one, if it isn't satisfied for a reason
/// of its own, such as that whoever pushed last doesn't count.
fn missing(settings: &Value, pull: &Pull) -> u32 {
    let needed = settings["minimumApproverCount"].as_u64().unwrap_or(1);
    let own_counts = settings["creatorVoteCounts"].as_bool().unwrap_or(false);
    let given = (pull.reviewers.iter())
        // A group's vote is that of its members, who are there too.
        .filter(|reviewer| !reviewer.person.team)
        .filter(|reviewer| own_counts || reviewer.person.id != pull.author.id)
        .filter(|reviewer| reviewer.verdict.is_some_and(|verdict| verdict.approves()))
        .count();
    let missing = needed.saturating_sub(given as u64).max(1);
    u32::try_from(missing).unwrap_or(u32::MAX)
}

fn build(check: &mut Check, evaluation: &Value, settings: &Value, repository: &Repository) {
    let context = &evaluation["context"];
    if text(settings, "displayName").is_none()
        && let Some(name) = text(context, "buildDefinitionName")
    {
        check.name = name.to_owned();
    }
    let id = context["buildId"].as_u64();
    check.url = id.map(|id| {
        // The project's pages are where the repository's are.
        let page = repository.web();
        let project = page.split("/_git/").next().unwrap_or(&page);
        format!("{project}/_build/results?buildId={id}")
    });
    if context["isExpired"].as_bool() == Some(true) {
        check.state = CheckState::Waiting;
        check.summary = Some("Its last build is too old, and has to run again".to_owned());
    } else if id.is_none() && settings["manualQueueOnly"].as_bool() == Some(true) {
        check.summary = Some("Somebody has to start it".to_owned());
    }
}

/// The last status of each name. A service posts a new one as its work goes on.
fn latest(statuses: &[Value]) -> Vec<Check> {
    let mut order: Vec<String> = Vec::new();
    let mut last: HashMap<String, &Value> = HashMap::new();
    for status in statuses {
        let context = &status["context"];
        let Some(name) = text(context, "name") else {
            continue;
        };
        let name = full_name(text(context, "genre").unwrap_or_default(), name);
        let id = |status: &Value| status["id"].as_u64().unwrap_or(0);
        match last.get(&name) {
            Some(known) if id(known) > id(status) => {}
            Some(_) => {
                last.insert(name, status);
            }
            None => {
                order.push(name.clone());
                last.insert(name, status);
            }
        }
    }
    (order.into_iter())
        .filter_map(|name| {
            let status = last.get(&name)?;
            let state = match text(status, "state").unwrap_or_default() {
                "succeeded" => CheckState::Passed,
                "failed" | "error" => CheckState::Failed,
                "notApplicable" => CheckState::Skipped,
                "pending" => CheckState::Running,
                _ => CheckState::Waiting,
            };
            let over = !matches!(state, CheckState::Running | CheckState::Waiting);
            Some(Check {
                state,
                summary: text(status, "description").map(str::to_owned),
                url: text(status, "targetUrl").map(str::to_owned),
                started: time(status, "creationDate"),
                ended: time(status, "updatedDate").filter(|_| over),
                required: false,
                name,
            })
        })
        .collect()
}

fn full_name(genre: &str, name: &str) -> String {
    if genre.is_empty() {
        name.to_owned()
    } else {
        format!("{genre}/{name}")
    }
}

pub(super) fn count(checks: &[Check]) -> Option<Checks> {
    let mut count = Checks::default();
    for check in checks {
        match check.state {
            CheckState::Passed => count.passed += 1,
            CheckState::Failed => count.failed += 1,
            CheckState::Running | CheckState::Waiting => count.running += 1,
            CheckState::Skipped => {}
        }
    }
    (!checks.is_empty()).then_some(count)
}

/// The ways to merge that every policy on them allows, the one chosen for this pull request first
/// and else Azure DevOps' own default.
pub(super) fn methods(configurations: &[Value], pull: &Value) -> Vec<MergeMethod> {
    let mut all = vec![
        MergeMethod::Merge,
        MergeMethod::Squash,
        MergeMethod::Rebase,
        MergeMethod::RebaseMerge,
    ];
    for configuration in configurations {
        let stands = configuration["isBlocking"].as_bool() == Some(true)
            && configuration["isEnabled"].as_bool() != Some(false)
            && configuration["isDeleted"].as_bool() != Some(true)
            && text(&configuration["type"], "id") == Some(MERGE_STRATEGY);
        if !stands {
            continue;
        }
        let settings = &configuration["settings"];
        let says = |name: &str| settings[name].as_bool();
        // What it was before there were four ways, and still is where nobody changed it.
        let squash_only = says("useSquashMerge");
        all.retain(|method| {
            let (now, before) = match method {
                MergeMethod::Merge => ("allowNoFastForward", squash_only == Some(false)),
                MergeMethod::Squash => ("allowSquash", squash_only == Some(true)),
                MergeMethod::Rebase => ("allowRebase", false),
                MergeMethod::RebaseMerge => ("allowRebaseMerge", false),
            };
            says(now).unwrap_or(before)
        });
    }
    let chosen = text(&pull["completionOptions"], "mergeStrategy");
    all.sort_by_key(|method| Some(strategy(*method)) != chosen);
    all
}

pub(super) fn strategy(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "noFastForward",
        MergeMethod::Squash => "squash",
        MergeMethod::Rebase => "rebase",
        MergeMethod::RebaseMerge => "rebaseMerge",
    }
}
