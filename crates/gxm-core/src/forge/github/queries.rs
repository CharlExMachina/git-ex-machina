//! What GitHub is asked about pull requests.

pub(super) const SUMMARY: &str = "fragment summary on PullRequest {
  number title state isDraft url headRefName headRefOid baseRefName
  isCrossRepository headRepository { nameWithOwner }
  mergeCommit { oid }
  author { login ... on User { name } }
}";

/// A team's name, in the places [`FULL`] asks who was asked to review. GitHub refuses the whole
/// query when the token may not read the organisation, so it can be taken out to ask again.
pub(super) const TEAM: &str = "... on Team { name }";

/// A pull request in full: its review, threads, conversation and the first page of the checks
/// on its newest commit ([`CHECK_PAGE`] and [`THREAD_PAGE`] read the rest), with the ids that let
/// a failed check run again.
///
/// Its review takes several fields, as none says it all. `latestReviews` forgets a verdict once
/// its author comments, and everyone who is asked again; `latestOpinionatedReviews` keeps the
/// verdict. `viewerLatestReview` is the viewer's own newest one, however many came since.
pub(super) const FULL: &str = "fragment full on PullRequest {
  ...summary
  id body createdAt mergeable mergeStateStatus reviewDecision
  commits { totalCount }
  reviewRequests(first: 100) { nodes { requestedReviewer {
    __typename ... on Actor { login } ... on User { name } ... on Team { name } } } }
  timelineItems(itemTypes: [REVIEW_REQUESTED_EVENT], last: 50) { nodes {
    ... on ReviewRequestedEvent { createdAt requestedReviewer {
      __typename ... on Actor { login } ... on Team { name } } } } }
  latestReviews(first: 100) { nodes { ...review } }
  latestOpinionatedReviews(first: 100) { nodes { ...review } }
  viewerLatestReview { ...review }
  reviews(first: 100) { nodes { ...review body } }
  comments(first: 100) { nodes { author { login ... on User { name } } body createdAt } }
  reviewThreads(first: 100) { nodes { id isResolved path line diffSide
    comments(first: 100) { nodes { author { login ... on User { name } } body createdAt } } }
    pageInfo { hasNextPage endCursor } }
  lastCommit: commits(last: 1) { nodes { commit { statusCheckRollup { id contexts(first: 100) { nodes {
    __typename
    ... on CheckRun { name status conclusion title startedAt completedAt databaseId
      checkSuite { workflowRun { databaseId event workflow { name } } } }
    ... on StatusContext { context state description }
  } pageInfo { hasNextPage endCursor } } } } } }
}
fragment review on PullRequestReview {
  author { login ... on User { name } } state submittedAt commit { oid }
}";

/// The checks after `$after` in the rollup `$id`, with the same fields as [`FULL`]'s first page.
/// Asked of the rollup, not of the pull request, they come from the same commit even when its
/// branch moves on between pages.
pub(super) const CHECK_PAGE: &str = "query CheckPage($id: ID!, $after: String!) {
  node(id: $id) { ... on StatusCheckRollup { contexts(first: 100, after: $after) { nodes {
    __typename
    ... on CheckRun { name status conclusion title startedAt completedAt databaseId
      checkSuite { workflowRun { databaseId event workflow { name } } } }
    ... on StatusContext { context state description }
  } pageInfo { hasNextPage endCursor } } } }
}";

/// The review threads after `$after` in the pull request `$id`, with the same fields as [`FULL`]'s
/// first page.
pub(super) const THREAD_PAGE: &str = "query ThreadPage($id: ID!, $after: String!) {
  node(id: $id) { ... on PullRequest { reviewThreads(first: 100, after: $after) { nodes {
    id isResolved path line diffSide
    comments(first: 100) { nodes { author { login ... on User { name } } body createdAt } } }
    pageInfo { hasNextPage endCursor } } } }
}";
