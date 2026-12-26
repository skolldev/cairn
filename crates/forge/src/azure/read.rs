//! Reading pull requests: the list in a few requests, and one of them in two rounds of them.

use std::collections::HashMap;
use std::thread::scope;

use cairn_core::Oid;
use serde_json::{Value, json};

use super::words::{self, Viewer, text, time};
use super::{Azure, if_there, items, joined, policy, versioned};
use crate::url::encode;
use crate::{
    Choices, Details, Event, Happened, Permissions, Person, Problem, Pull, PullState, Turn,
    Verdict, Why,
};

/// How many pull requests a list has at most, and how many come at once.
const MOST: usize = 500;
const PAGE: usize = 100;
/// Of how many a list says what the policies want, at two requests each.
const READY: usize = 10;
/// The commits of one pull request.
const COMMITS: usize = 1000;
/// Whose teams' members are offered as reviewers.
const TEAMS: usize = 3;

impl Azure {
    pub(super) fn read_pulls(&self, part: &dyn Fn(Vec<Pull>)) -> Result<Vec<Pull>, Problem> {
        let (me, first) = scope(|at_once| {
            let me = at_once.spawn(|| self.me());
            let first = self.open_pulls(0);
            (joined(me), first)
        });
        let (me, mut page) = (me?, first?);
        let (mut all, mut read) = (Vec::new(), 0);
        loop {
            read += page.len();
            let more = page.len() >= PAGE && read < MOST;
            let pulls = self.known(&page, me.clone());
            if more {
                part(pulls.clone());
            }
            all.extend(pulls);
            if !more {
                break;
            }
            page = self.open_pulls(read)?;
        }
        all.sort_by_key(|pull| std::cmp::Reverse((pull.updated, pull.id.number)));
        Ok(all)
    }

    /// One page of the open ones, after `skip` of them.
    fn open_pulls(&self, skip: usize) -> Result<Vec<Value>, Problem> {
        self.list(&self.in_repository(&format!(
            "/pullrequests?searchCriteria.status=active&$top={PAGE}&$skip={skip}"
        )))
    }

    /// The pull requests of a page, with what it takes other requests to know of them.
    fn known(&self, page: &[Value], me: Option<Person>) -> Vec<Pull> {
        let (teams, moved) = scope(|at_once| {
            let teams = at_once.spawn(|| Ok(self.teams_of(page)));
            (joined(teams), self.committed(page))
        });
        let teams = teams.unwrap_or_default();
        let viewer = Viewer { me, teams };
        let mut pulls: Vec<Pull> = (page.iter())
            .filter_map(|json| words::pull(json, &self.repository, &viewer))
            .collect();
        for pull in &mut pulls {
            if let Some(at) = moved.get(&pull.source.oid) {
                pull.updated = pull.updated.max(*at);
            }
            pull.know_you(|who| viewer.is(who));
        }
        self.hold_back(page, &mut pulls);
        pulls
    }

    /// Asks what the policies say of the user's own that look ready to merge. The list says nothing
    /// of them, and one that they hold back would be the first the user is sent to.
    fn hold_back(&self, page: &[Value], pulls: &mut [Pull]) {
        let ready = |pull: &&mut Pull| pull.turn() == Turn::Yours(Why::Merge);
        scope(|at_once| {
            for pull in pulls.iter_mut().filter(ready).take(READY) {
                let number = pull.id.number;
                let is_it = |json: &&Value| json["pullRequestId"].as_u64() == Some(number);
                let Some(json) = page.iter().find(is_it) else {
                    continue;
                };
                at_once.spawn(move || {
                    let evaluations = if_there(self.evaluations(number, json));
                    let statuses = if_there(self.list(&self.in_pull(number, "/statuses")));
                    let (Ok(evaluations), Ok(statuses)) = (evaluations, statuses) else {
                        return;
                    };
                    let asked = policy::asked(&evaluations, &statuses, pull, &self.repository);
                    pull.checks = policy::count(&asked.checks);
                    pull.approvals_missing = asked.approvals_missing;
                    if asked.comments_open
                        && let Ok(threads) = self.list(&self.in_pull(number, "/threads"))
                    {
                        let told = words::told(&threads, json, &[], &Viewer::default());
                        let open = told.threads.iter().filter(|thread| !thread.resolved);
                        pull.unresolved = Some(open.count() as u32);
                    }
                });
            }
        });
    }

    /// The user's teams, if any of these pull requests asks a team.
    fn teams_of(&self, pulls: &[Value]) -> Vec<Person> {
        let reviewers = (pulls.iter()).filter_map(|pull| pull["reviewers"].as_array());
        let a_team = |json: &Value| json["isContainer"].as_bool() == Some(true);
        match reviewers.flatten().any(a_team) {
            true => self.teams(),
            false => Vec::new(),
        }
    }

    /// When each one's last commit was made. The list only says when a pull request was opened,
    /// so this is what tells one that somebody works on from one that lies there. It is worth one
    /// request, and no failure: without it they are sorted by their age.
    fn committed(&self, pulls: &[Value]) -> HashMap<Oid, i64> {
        // A fork's commits aren't in this repository.
        let own = pulls.iter().filter(|pull| !pull["forkSource"].is_object());
        let heads: Vec<&str> = own
            .filter_map(|pull| text(&pull["lastMergeSourceCommit"], "commitId"))
            .collect();
        let at = self.in_repository("/commitsbatch");
        let mut times = HashMap::new();
        for ids in heads.chunks(PAGE) {
            let answer =
                (self.client.query(&at, &json!({ "ids": ids }))).and_then(|r| items(r.json));
            for commit in answer.unwrap_or_default() {
                if let (Some(oid), Some(when)) =
                    (words::commit(&commit), time(&commit["committer"], "date"))
                {
                    times.insert(oid, when);
                }
            }
        }
        times
    }

    pub(super) fn read_details(&self, number: u64) -> Result<Details, Problem> {
        let (me, json, iterations, commits, statuses) = scope(|at_once| {
            let me = at_once.spawn(|| self.me());
            let iterations = at_once.spawn(|| self.iterations(number));
            let commits = at_once.spawn(|| {
                let at = self.in_pull(number, &format!("/commits?$top={PAGE}"));
                if_there(self.all(&at, COMMITS))
            });
            let statuses =
                at_once.spawn(|| if_there(self.list(&self.in_pull(number, "/statuses"))));
            let json = self.client.get(&self.in_pull(number, ""));
            (
                joined(me),
                json.map(|reply| reply.json),
                joined(iterations),
                joined(commits),
                joined(statuses),
            )
        });
        // The one that says whether there is such a pull request.
        let json = json?;
        let (me, iterations, commits, statuses) = (me?, iterations?, commits?, statuses?);

        let (teams, evaluations, configurations, threads) = scope(|at_once| {
            let teams = at_once.spawn(|| Ok(self.teams_of(std::slice::from_ref(&json))));
            let evaluations = at_once.spawn(|| if_there(self.evaluations(number, &json)));
            let configurations = at_once.spawn(|| if_there(self.merge_policies(&json)));
            // As of the last push, which is what the user sees, and against where it left the
            // target. A thread then says where its lines are now.
            let at = match iterations.last() {
                Some(last) => format!("/threads?$iteration={}&$baseIteration=0", last.id),
                None => "/threads".to_owned(),
            };
            let threads = self.list(&self.in_pull(number, &at));
            (
                joined(teams),
                joined(evaluations),
                joined(configurations),
                threads,
            )
        });
        let (evaluations, configurations, threads) = (evaluations?, configurations?, threads?);
        let viewer = Viewer { me, teams: teams? };

        let mut pull = words::pull(&json, &self.repository, &viewer)
            .ok_or_else(|| Problem::Broken("expected a pull request".to_owned()))?;
        // It is there before the service has looked at how it would merge.
        if words::commit(&json["lastMergeSourceCommit"]).is_none()
            && let Some(head) = iterations.last().and_then(|last| last.head.clone())
        {
            pull.source.oid = head;
        }
        let mut told = words::told(&threads, &json, &iterations, &viewer);
        let asked = policy::asked(&evaluations, &statuses, &pull, &self.repository);
        let mut commits: Vec<_> = commits.iter().filter_map(words::pull_commit).collect();
        commits.reverse();

        pull.checks = policy::count(&asked.checks);
        pull.approvals_missing = asked.approvals_missing;
        let unresolved = told
            .threads
            .iter()
            .filter(|thread| !thread.resolved)
            .count();
        pull.unresolved = Some(unresolved as u32);
        let remarks = told
            .timeline
            .iter()
            .filter(|event| is_remark(event))
            .count();
        let replies: usize = told
            .threads
            .iter()
            .map(|thread| thread.comments.len())
            .sum();
        pull.comments = (remarks + replies) as u32;
        pull.reviewed_at = told.reviewed_at.take();
        let last = commits.iter().map(|commit| commit.when).max();
        pull.updated = pull.updated.max(last.max(told.last).unwrap_or(0));
        end(&mut told.timeline, &json, &pull);

        let open = pull.state == PullState::Open;
        let known = viewer.me.is_some();
        let permissions = Permissions {
            merge: match known && open {
                true => policy::methods(&configurations, &json),
                false => Vec::new(),
            },
            edit: known && pull.state != PullState::Merged,
            verdicts: match known && open {
                true => vec![
                    Verdict::Approved,
                    Verdict::ApprovedWithSuggestions,
                    Verdict::Commented,
                    Verdict::ChangesRequested,
                    Verdict::Rejected,
                ],
                false => Vec::new(),
            },
            resolve: known,
            delete_branch: known && pull.source.fork.is_none(),
        };
        let went_wrong = matches!(
            text(&json, "mergeStatus"),
            Some("failure" | "rejectedByPolicy")
        );
        let blocked = if !open {
            None
        } else if went_wrong {
            let said = text(&json, "mergeFailureMessage");
            Some(said.unwrap_or("Azure DevOps couldn't merge it").to_owned())
        } else if asked.comments_open && unresolved == 0 && told.open_remarks > 0 {
            // They are in the timeline, which has nothing to resolve.
            Some(match told.open_remarks {
                1 => "A comment on the pull request as a whole is still open".to_owned(),
                n => format!("{n} comments on the pull request as a whole are still open"),
            })
        } else {
            None
        };
        let mut details = Details {
            body: json["description"].as_str().unwrap_or_default().to_owned(),
            pull,
            commits,
            checks: asked.checks,
            threads: told.threads,
            timeline: told.timeline,
            permissions,
            blocked,
        };
        details.know_you(|who| viewer.is(who));
        Ok(details)
    }

    pub(super) fn iterations(&self, number: u64) -> Result<Vec<words::Iteration>, Problem> {
        let all = if_there(self.list(&self.in_pull(number, "/iterations")))?;
        Ok(words::iterations(&all))
    }

    fn evaluations(&self, number: u64, pull: &Value) -> Result<Vec<Value>, Problem> {
        let Some(project) = text(&pull["repository"]["project"], "id") else {
            return Ok(Vec::new());
        };
        let artifact = format!("vstfs:///CodeReview/CodeReviewId/{project}/{number}");
        self.list(&versioned(
            &format!(
                "/{}/_apis/policy/evaluations?artifactId={}&$top={PAGE}",
                self.project,
                encode(&artifact)
            ),
            "7.1-preview.1",
        ))
    }

    /// The policies on ways to merge that apply to the branch it goes to.
    fn merge_policies(&self, pull: &Value) -> Result<Vec<Value>, Problem> {
        let (Some(repository), Some(target)) =
            (text(&pull["repository"], "id"), text(pull, "targetRefName"))
        else {
            return Ok(Vec::new());
        };
        self.list(&self.in_project(&format!(
            "/git/policy/configurations?repositoryId={}&refName={}&policyType={}",
            encode(repository),
            encode(target),
            policy::MERGE_STRATEGY
        )))
    }

    pub(super) fn read_choices(&self) -> Result<Choices, Problem> {
        let (me, repository, recent, members) = scope(|at_once| {
            let me = at_once.spawn(|| self.me());
            let recent = at_once.spawn(|| {
                let at = format!("/pullrequests?searchCriteria.status=all&$top={PAGE}");
                self.list(&self.in_repository(&at))
            });
            let members = at_once.spawn(|| Ok(self.colleagues()));
            let repository = self.client.get(&self.in_repository(""));
            (joined(me), repository, joined(recent), joined(members))
        });
        let (me, repository) = (me?, repository?.json);
        // Whoever reviewed most of late first, then the teams.
        let mut people: Vec<(Person, usize)> = Vec::new();
        let mut add = |person: Option<Person>, weight: usize| {
            let Some(person) =
                person.filter(|person| Some(&person.id) != me.as_ref().map(|me| &me.id))
            else {
                return;
            };
            match people.iter_mut().find(|(known, _)| known.id == person.id) {
                Some((_, count)) => *count += weight,
                None => people.push((person, weight)),
            }
        };
        for pull in recent.unwrap_or_default() {
            for reviewer in pull["reviewers"].as_array().into_iter().flatten() {
                add(words::person(reviewer), 2);
            }
            add(words::person(&pull["createdBy"]), 1);
        }
        for member in members.unwrap_or_default() {
            add(Some(member), 0);
        }
        people.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let default = repository["defaultBranch"].as_str().unwrap_or_default();
        Ok(Choices {
            default_branch: (default.strip_prefix("refs/heads/"))
                .unwrap_or(default)
                .to_owned(),
            reviewers: people.into_iter().map(|(person, _)| person).collect(),
        })
    }

    /// The user's teams and who is in them, as far as the sign-in may ask.
    fn colleagues(&self) -> Vec<Person> {
        let teams = self.teams();
        let members = scope(|at_once| {
            let asked: Vec<_> = (teams.iter().take(TEAMS))
                .map(|team| {
                    let path = format!(
                        "/_apis/projects/{}/teams/{}/members",
                        self.project,
                        encode(&team.id)
                    );
                    at_once.spawn(move || self.list(&versioned(&path, "7.1")))
                })
                .collect();
            let answers = asked
                .into_iter()
                .map(|asked| joined(asked).unwrap_or_default());
            answers.flatten().collect::<Vec<_>>()
        });
        let members = (members.iter()).filter_map(|member| words::person(&member["identity"]));
        teams.iter().cloned().chain(members).collect()
    }
}

fn is_remark(event: &Event) -> bool {
    matches!(event.what, Happened::Commented(_))
}

/// Has the timeline end as the pull request did, whether or not a thread tells of it.
fn end(timeline: &mut Vec<Event>, json: &Value, pull: &Pull) {
    let what = match pull.state {
        PullState::Open => return,
        PullState::Merged => Happened::Merged {
            commit: words::commit(&json["lastMergeCommit"]),
        },
        PullState::Closed => Happened::Closed,
    };
    let same = |event: &Event| std::mem::discriminant(&event.what) == std::mem::discriminant(&what);
    if timeline.iter().any(same) {
        return;
    }
    if let Some(when) = time(json, "closedDate") {
        let who = words::person(&json["closedBy"]).unwrap_or_default();
        timeline.push(Event { when, who, what });
        timeline.sort_by_key(|event| event.when);
    }
}
