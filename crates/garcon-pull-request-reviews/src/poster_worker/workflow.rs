use garcon_contract::{
    gh::{
        CreatePullRequestCommentRequest, GetPullRequestReviewTargetRequest, GhActorIdentity,
        PullRequestCommentExpectation, PullRequestCommentRef, PullRequestReviewState,
        PullRequestReviewTarget,
    },
    gh_identity::same_gh_repository,
    pull_request_browser::PullRequestConnection,
    pull_request_reviews::{pull_request_review_comment_body, pull_request_review_marker_prefix},
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};
use garcon_stores::pull_request_reviews::{errors::review_conflict, trigger_policy::EligiblePull};
use tokio_util::sync::CancellationToken;

use super::PullRequestReviewPoster;

impl PullRequestReviewPoster {
    pub(crate) async fn workflow_target(
        &self,
        connection: &PullRequestConnection,
        number: u32,
        signal: &CancellationToken,
    ) -> ExecutorResult<PullRequestReviewTarget> {
        let gh = self.executors.gh(&connection.executor_id).await?;
        let target = gh
            .get_pull_request_review_target(
                GetPullRequestReviewTargetRequest {
                    project_path: connection.project_path.clone(),
                    repository: connection.repository.clone(),
                    number: u64::from(number),
                    marker: pull_request_review_marker_prefix(
                        &connection.repository.name_with_owner,
                        f64::from(number),
                    ),
                },
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            )
            .await?
            .result;
        if !same_gh_repository(&connection.repository, &target.repository)
            || target.number.0 != f64::from(number)
        {
            return Err(review_conflict(
                "The posting target does not match the approved repository and pull request.",
            )
            .into());
        }
        Ok(target)
    }

    pub(crate) async fn post_workflow_review(
        &self,
        connection: &PullRequestConnection,
        event: &EligiblePull,
        actor: GhActorIdentity,
        review: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<PullRequestCommentRef> {
        let gh = self.executors.gh(&connection.executor_id).await?;
        let request = CreatePullRequestCommentRequest {
            project_path: connection.project_path.clone(),
            repository: connection.repository.clone(),
            number: u64::from(event.number),
            actor,
            body: pull_request_review_comment_body(
                review,
                &connection.repository.name_with_owner,
                f64::from(event.number),
                &event.head,
            ),
            expected: PullRequestCommentExpectation {
                state: PullRequestReviewState::Open,
                head_ref_oid: event.head.clone(),
            },
        };
        Ok(self
            .post_io(gh.create_pull_request_comment(
                request,
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            ))
            .await??
            .result)
    }
}
