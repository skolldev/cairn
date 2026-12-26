//! What is asked of the GraphQL API. Every field is one that GitHub Enterprise Server has too, since
//! it refuses a whole query for one field it doesn't know: 3.19 and later are checked.

/// How a team is asked for: by name, or, without the scope for that, not at all.
fn team(named: bool) -> &'static str {
    match named {
        true => "... on Team { combinedSlug name }",
        false => "",
    }
}

fn somebody(named: bool) -> String {
    format!(
        "requestedReviewer {{ __typename ... on User {{ login }} ... on Bot {{ login }}
           ... on Mannequin {{ login }} {} }}",
        team(named)
    )
}

/// What a list and the details both say of a pull request.
fn pull(named: bool) -> String {
    format!(
        "id number title state isDraft createdAt updatedAt author {{ login }}
         headRefName headRefOid isCrossRepository headRepositoryOwner {{ login }}
         baseRefName baseRefOid
         additions deletions changedFiles totalCommentsCount
         labels(first: 20) {{ nodes {{ name color }} }}
         mergeable reviewDecision isInMergeQueue autoMergeRequest {{ enabledAt }}
         reviewRequests(first: 30) {{ nodes {{ asCodeOwner {} }} }}
         latestOpinionatedReviews(first: 30) {{ nodes {{ state author {{ login }} }} }}
         latestReviews(first: 30) {{ nodes {{ state author {{ login }} }} }}
         viewerDidAuthor viewerLatestReview {{ state commit {{ oid }} }}",
        somebody(named)
    )
}

/// What the user is asked to review, also where it is a team of theirs that is asked: only the
/// search knows that without a request for each team.
const ASKED: &str = "asked: search(type: ISSUE, query: $asked, first: 100) {
    nodes { ... on PullRequest { number } }
  }";

pub fn pulls(named: bool) -> String {
    let pull = pull(named);
    let asked = ASKED.replace("first: 100)", "first: 100) @include(if: $start)");
    format!(
        "query($owner: String!, $name: String!, $asked: String!, $start: Boolean!,
               $count: Int!, $at: String) {{
  viewer {{ login }}
  repository(owner: $owner, name: $name) {{
    pullRequests(states: OPEN, first: $count, after: $at,
                 orderBy: {{ field: UPDATED_AT, direction: DESC }}) {{
      pageInfo {{ more: hasNextPage at: endCursor }}
      nodes {{
        {pull}
        reviewThreads(last: 50) {{ nodes {{ isResolved }} }}
        statusCheckRollup {{ contexts(first: 1) {{
          checkRunCountsByState {{ state count }}
          statusContextCountsByState {{ state count }}
        }} }}
      }}
    }}
  }}
  {asked}
}}"
    )
}

/// The parts of the details that can be longer than one answer. Each names its next page `more` and
/// `at`, whichever way it is read.
#[derive(Clone, Copy, Debug)]
pub enum Part {
    Commits,
    Checks,
    Threads,
    /// Read from its end, so that of a very long one the beginning is left out.
    Timeline,
}

impl Part {
    /// Where it is below the pull request.
    pub fn pointer(self) -> &'static str {
        match self {
            Part::Commits => "/commits",
            Part::Checks => "/statusCheckRollup/contexts",
            Part::Threads => "/reviewThreads",
            Part::Timeline => "/timelineItems",
        }
    }

    pub fn backwards(self) -> bool {
        matches!(self, Part::Timeline)
    }

    /// Its fields, from the page at the variable `at` or from its start.
    fn fields(self, named: bool, at: Option<&str>) -> String {
        let after = at.map_or(String::new(), |at| match self.backwards() {
            true => format!(", before: {at}"),
            false => format!(", after: {at}"),
        });
        match self {
            Part::Commits => format!(
                "commits(first: 100{after}) {{
  pageInfo {{ more: hasNextPage at: endCursor }}
  nodes {{ commit {{ oid messageHeadline committedDate author {{ name user {{ login }} }} }} }}
}}"
            ),
            Part::Checks => format!(
                "statusCheckRollup {{ contexts(first: 100{after}) {{
  pageInfo {{ more: hasNextPage at: endCursor }}
  nodes {{
    __typename
    ... on CheckRun {{
      name status conclusion title startedAt completedAt detailsUrl url
      isRequired(pullRequestNumber: $number)
      checkSuite {{ workflowRun {{ event workflow {{ name }} }} }}
    }}
    ... on StatusContext {{
      context state description targetUrl createdAt isRequired(pullRequestNumber: $number)
    }}
  }}
}} }}"
            ),
            Part::Threads => format!(
                "reviewThreads(first: 100{after}) {{
  pageInfo {{ more: hasNextPage at: endCursor }}
  nodes {{
    id isResolved isOutdated path subjectType diffSide startDiffSide
    line startLine originalLine originalStartLine viewerCanResolve viewerCanUnresolve
    comments(first: 100) {{ nodes {{
      id state body createdAt lastEditedAt viewerDidAuthor author {{ login }}
      originalCommit {{ oid }}
    }} }}
  }}
}}"
            ),
            // A field that two kinds of event have must have the same type in both, null or not, or
            // else another name: hence `reviewed` and `mergeCommit`.
            Part::Timeline => {
                let somebody = somebody(named);
                format!(
                    "timelineItems(last: 100{after}, itemTypes: [
  ISSUE_COMMENT, PULL_REQUEST_REVIEW, PULL_REQUEST_COMMIT, HEAD_REF_FORCE_PUSHED_EVENT,
  REVIEW_REQUESTED_EVENT, RENAMED_TITLE_EVENT, READY_FOR_REVIEW_EVENT, CONVERT_TO_DRAFT_EVENT,
  MERGED_EVENT, CLOSED_EVENT, REOPENED_EVENT]) {{
  pageInfo {{ more: hasPreviousPage at: startCursor }}
  nodes {{
    __typename
    ... on IssueComment {{ id body createdAt lastEditedAt viewerDidAuthor author {{ login }} }}
    ... on PullRequestReview {{
      state body submittedAt createdAt author {{ login }} reviewed: commit {{ oid }}
      comments(first: 1) {{ nodes {{ replyTo {{ id }} }} }}
    }}
    ... on PullRequestCommit {{ commit {{ oid committedDate author {{ name user {{ login }} }} }} }}
    ... on HeadRefForcePushedEvent {{
      createdAt actor {{ login }} beforeCommit {{ oid }} afterCommit {{ oid }}
    }}
    ... on ReviewRequestedEvent {{ createdAt actor {{ login }} {somebody} }}
    ... on RenamedTitleEvent {{ createdAt actor {{ login }} previousTitle currentTitle }}
    ... on ReadyForReviewEvent {{ createdAt actor {{ login }} }}
    ... on ConvertToDraftEvent {{ createdAt actor {{ login }} }}
    ... on MergedEvent {{ createdAt actor {{ login }} mergeCommit: commit {{ oid }} }}
    ... on ClosedEvent {{ createdAt actor {{ login }} }}
    ... on ReopenedEvent {{ createdAt actor {{ login }} }}
  }}
}}"
                )
            }
        }
    }
}

pub fn details(named: bool) -> String {
    let pull = pull(named);
    let [commits, checks, threads, timeline] =
        [Part::Commits, Part::Checks, Part::Threads, Part::Timeline]
            .map(|part| part.fields(named, None));
    format!(
        "query($owner: String!, $name: String!, $number: Int!, $asked: String!) {{
  viewer {{ login }}
  repository(owner: $owner, name: $name) {{
    viewerPermission isArchived
    mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed viewerDefaultMergeMethod
    pullRequest(number: $number) {{
      {pull}
      body viewerCanUpdate mergeStateStatus
      isMergeQueueEnabled mergeQueue {{ configuration {{ mergeMethod }} }}
      headRepository {{ viewerPermission defaultBranchRef {{ name }} }}
      baseRef {{ refUpdateRule {{
        requiredApprovingReviewCount requiresConversationResolution requiresLinearHistory
      }} }}
      {commits}
      {checks}
      {threads}
      {timeline}
    }}
  }}
  {ASKED}
}}"
    )
}

/// The next page of one part.
pub fn more(part: Part, named: bool) -> String {
    let fields = part.fields(named, Some("$at"));
    format!(
        "query($owner: String!, $name: String!, $number: Int!, $at: String!) {{
  repository(owner: $owner, name: $name) {{
    pullRequest(number: $number) {{ {fields} }}
  }}
}}"
    )
}

pub fn choices(_: bool) -> String {
    "query($owner: String!, $name: String!, $at: String) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name }
    assignableUsers(first: 100, after: $at) {
      pageInfo { more: hasNextPage at: endCursor }
      nodes { login isViewer }
    }
  }
}"
    .to_owned()
}

/// What a write has to know before it: GraphQL's own id, and what to do with the branch.
pub fn handle(_: bool) -> String {
    "query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      id headRefName isMergeQueueEnabled headRepository { name owner { login } }
    }
  }
}"
    .to_owned()
}

/// A mutation of one input that answers nothing worth reading.
pub fn mutation(name: &str, input: &str) -> String {
    format!("mutation($input: {input}!) {{ {name}(input: $input) {{ clientMutationId }} }}")
}

pub const BEGIN_REVIEW: &str = "mutation($input: AddPullRequestReviewInput!) {
  addPullRequestReview(input: $input) { pullRequestReview { id } }
}";
