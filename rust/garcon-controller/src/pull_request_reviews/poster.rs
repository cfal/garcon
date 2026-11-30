//! Ports `server/controller/pull-request-reviews/poster.ts`.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use garcon_base::{
    errors::{ErrorInput, error_message},
    event_loop::microtask_hop,
    executor_disconnect::as_agent_call_error,
    log::{Logger, create_logger},
    tracked_tasks::TrackedTasks,
};
use garcon_contract::{
    gh::{
        CreatePullRequestCommentRequest, GH_COMMENT_BODY_MAX_LENGTH,
        GetPullRequestReviewTargetRequest, GhActorIdentity, GhRepositoryIdentity,
        MinimizePullRequestCommentRequest, PullRequestCommentExpectation, PullRequestMarkedComment,
        PullRequestReviewState, PullRequestState,
    },
    gh_identity::{gh_repository_identity, same_gh_repository},
    git_error::{GitServiceError, GitServiceErrorCode},
    pull_request_reviews::{
        PullRequestReviewPost, PullRequestReviewPostStatus as PostStatus,
        PullRequestReviewRunState, pull_request_review_comment_body,
        pull_request_review_marker_prefix,
    },
};
use garcon_interface::{
    errors::AgentDeliveryOutcome, git::ExecutionGhService, resources::ExecutorResult,
};
use garcon_js::{Clock, clock::to_iso_string, is_safe_integer, utf16};
use garcon_stores::pull_request_reviews::{
    errors::{review_conflict, review_storage_unavailable},
    store::{PullRequestReviewStore, StoredRepository, StoredRun},
};

use super::GhServiceSource;

#[cfg(test)]
mod tests;

const POST_REJECTION_CODES: &[GitServiceErrorCode] = &[
    GitServiceErrorCode::GH_MUTATION_REJECTED,
    GitServiceErrorCode::GIT_INVALID_INPUT,
    GitServiceErrorCode::GIT_NOT_REPO,
    GitServiceErrorCode::GIT_OUTSIDE_BASE,
    GitServiceErrorCode::GIT_SERVICE_BUSY,
];

pub struct PullRequestReviewPoster {
    store: Rc<PullRequestReviewStore>,
    executors: Rc<dyn GhServiceSource>,
    changed: Rc<dyn Fn()>,
    clock: Rc<dyn Clock>,
    tasks: TrackedTasks,
    posting_pulls: RefCell<HashMap<String, String>>,
}

struct Posting {
    poster: Rc<PullRequestReviewPoster>,
    key: String,
}

impl Drop for Posting {
    fn drop(&mut self) {
        self.poster.posting_pulls.borrow_mut().remove(&self.key);
    }
}

fn posting_pull_key(repository: &GhRepositoryIdentity, number: garcon_js::Number) -> String {
    format!(
        "{}/{}#{number}",
        repository.host, repository.name_with_owner
    )
}

impl PullRequestReviewPoster {
    pub(crate) fn new(
        store: Rc<PullRequestReviewStore>,
        executors: Rc<dyn GhServiceSource>,
        changed: Rc<dyn Fn()>,
        clock: Rc<dyn Clock>,
        tasks: TrackedTasks,
    ) -> Self {
        Self {
            store,
            executors,
            changed,
            clock,
            tasks,
            posting_pulls: RefCell::default(),
        }
    }

    pub fn is_posting_repository(&self, id: &str) -> bool {
        self.posting_pulls
            .borrow()
            .values()
            .any(|current| current == id)
    }

    pub fn abandon(&self, run_id: &str) -> ExecutorResult<()> {
        let Some(detail) = self
            .store
            .get_run(run_id)?
            .filter(|detail| detail.run.payload.post.status == PostStatus::Unknown)
        else {
            return Err(review_conflict("Only an unresolved post can be abandoned.").into());
        };
        let run = detail.run;
        let identity = self
            .store
            .get_repository(&run.repository_id)?
            .and_then(|repository| {
                gh_repository_identity(&repository.name_with_owner, &repository.url)
            });
        if identity.is_some_and(|identity| {
            self.posting_pulls
                .borrow()
                .contains_key(&posting_pull_key(&identity, run.number))
        }) {
            return Err(review_conflict(
                "The review is still being posted. Wait for it to finish before abandoning it.",
            )
            .into());
        }
        self.record(run_id, PullRequestReviewPost {
            status: PostStatus::Abandoned,
            abandoned_at: Some(to_iso_string(self.clock.now_ms())?),
            message: Some("Post recovery was abandoned. The comment may already exist on GitHub. This review cannot be posted again.".to_owned()),
            ..run.payload.post
        }, None)
    }

    pub async fn post(self: &Rc<Self>, run_id: &str) -> ExecutorResult<()> {
        let detail = self.store.get_run(run_id)?;
        if detail
            .as_ref()
            .is_some_and(|detail| detail.run.payload.post.status == PostStatus::Abandoned)
        {
            return Err(
                review_conflict("This post was abandoned and cannot be posted again.").into(),
            );
        }
        let finished_only =
            || review_conflict("Only a finished review of the current head can be posted.");
        let detail = detail
            .filter(|detail| {
                detail.run.state == PullRequestReviewRunState::Completed
                    || matches!(
                        detail.run.payload.post.status,
                        PostStatus::Unknown | PostStatus::Posted
                    )
            })
            .ok_or_else(finished_only)?;
        let run = detail.run;
        let review = detail
            .review
            .filter(|review| !review.is_empty())
            .ok_or_else(finished_only)?;
        let sha = run
            .payload
            .reviewed_sha
            .as_deref()
            .filter(|sha| !sha.is_empty())
            .ok_or_else(finished_only)?;
        let repository = StoredRepository::from_repository(
            self.store
                .get_repository(&run.repository_id)?
                .ok_or_else(|| review_conflict("The repository is no longer connected."))?,
        );
        let identity = gh_repository_identity(&repository.name_with_owner, &repository.url)
            .ok_or_else(|| review_conflict("The connected repository has an invalid GitHub identity. Reconnect it before posting."))?;
        let key = posting_pull_key(&identity, run.number);
        if self.posting_pulls.borrow().contains_key(&key) {
            return Err(
                review_conflict("A review of this pull request is already being posted.").into(),
            );
        }
        let body = pull_request_review_comment_body(
            &review,
            &repository.name_with_owner,
            run.number.0,
            sha,
        );
        if utf16::len(&body) > GH_COMMENT_BODY_MAX_LENGTH
            && !matches!(
                run.payload.post.status,
                PostStatus::Unknown | PostStatus::Posted
            )
        {
            return self.record_status(
                &run,
                PostStatus::TooLong,
                "The review is longer than a GitHub comment allows.",
                None,
            );
        }
        self.posting_pulls
            .borrow_mut()
            .insert(key.clone(), run.repository_id.clone());
        let posting = Posting {
            poster: self.clone(),
            key,
        };
        let sha = sha.to_owned();
        // A dropped HTTP reply cannot free a posting slot while GitHub may still receive the mutation.
        self.tasks
            .spawn_started(async move {
                let poster = posting.poster.clone();
                let mut creating = false;
                let result = match poster
                    .deliver(&run, &repository, identity, &sha, body, &mut creating)
                    .await
                {
                    Ok(()) => Ok(()),
                    Err(error) => poster.record_failure(&run, creating, error.as_ref()),
                };
                microtask_hop().await;
                drop(posting);
                result
            })
            .await?
            .ok_or_else(review_storage_unavailable)?
    }

    async fn deliver(
        &self,
        run: &StoredRun,
        repository: &StoredRepository,
        identity: GhRepositoryIdentity,
        reviewed_sha: &str,
        body: String,
        creating: &mut bool,
    ) -> ExecutorResult<()> {
        let run_id = &run.id;
        let post = &run.payload.post;
        let gh = self.executors.gh(&repository.executor_id()).await?;
        let project_path = &repository.target().project_path;
        let number = run.number.0;
        if !is_safe_integer(number) || number <= 0.0 {
            return Err(GitServiceError::new(
                GitServiceErrorCode::GIT_INVALID_INPUT,
                "Invalid pull request number.",
            )
            .into());
        }
        let prefix = pull_request_review_marker_prefix(&identity.name_with_owner, number);
        let target = gh
            .get_pull_request_review_target(
                GetPullRequestReviewTargetRequest {
                    project_path: project_path.clone(),
                    repository: identity.clone(),
                    number: number as u64,
                    marker: prefix.clone(),
                },
                None,
            )
            .await?
            .result;
        if !same_gh_repository(&target.repository, &identity) {
            return Err(review_conflict("The GitHub repository has changed. Reconnect the intended repository before posting.").into());
        }
        let actor = post.actor.as_ref().unwrap_or(&target.viewer);
        let marker = format!("<!-- {prefix}{reviewed_sha} -->");
        let own: Vec<_> = target
            .marked_comments
            .iter()
            .filter(|comment| owned_by(comment, actor))
            .collect();
        let existing = own
            .iter()
            .position(|comment| comment.marker.to_lowercase() == marker);
        if existing.is_none()
            && post.status == PostStatus::Unknown
            && target
                .marked_comments
                .iter()
                .any(|comment| comment.marker.to_lowercase() == marker)
        {
            return self.record(run_id, with_message(post.clone(), format!(
                "A matching comment has another author. Verify the original {} posting attempt on GitHub before continuing.", actor.login
            )), None);
        }
        if let Some(existing) = existing {
            let comment = own[existing];
            let mut saved = PullRequestReviewPost {
                actor: Some(actor.clone()),
                status: PostStatus::Posted,
                comment_url: Some(comment.comment.url.clone())
                    .filter(|url| !url.is_empty())
                    .or_else(|| post.comment_url.clone()),
                posted_at: Some(match &post.posted_at {
                    Some(at) => at.clone(),
                    None => to_iso_string(self.clock.now_ms())?,
                }),
                abandoned_at: None,
                message: None,
            };
            self.record(run_id, saved.clone(), None)?;
            let earlier = &own[..existing];
            if target.viewer.id != actor.id && earlier.iter().any(|comment| !comment.is_minimized) {
                saved.message = Some(format!(
                    "The review was posted. Switch GitHub back to {} to hide older comments.",
                    actor.login
                ));
                return self.record(run_id, saved, None);
            }
            return self
                .minimize_earlier(run_id, earlier, gh.as_ref(), project_path, &identity, actor)
                .await;
        }
        if post.status == PostStatus::Posted {
            return self.record(
                run_id,
                with_message(
                    post.clone(),
                    "The posted comment could not be found. Older comments were left visible.",
                ),
                None,
            );
        }
        if target.viewer.id != actor.id {
            return self.record(
                run_id,
                with_message(
                    post.clone(),
                    format!(
                        "Switch GitHub back to {} to reconcile the original posting attempt.",
                        actor.login
                    ),
                ),
                None,
            );
        }
        let current = self.store.get_run(run_id)?;
        if !current.is_some_and(|detail| {
            detail.run.state == PullRequestReviewRunState::Completed
                && detail.run.payload.reviewed_sha.as_deref() == Some(reviewed_sha)
        }) {
            return self.record_status(
                run,
                PostStatus::Stale,
                "This review is no longer current, so it was not posted.",
                None,
            );
        }
        if target.state != PullRequestState::Open {
            return self.record_status(
                run,
                PostStatus::Stale,
                "The pull request is no longer open.",
                None,
            );
        }
        if target.head_ref_oid != reviewed_sha {
            return self.record_status(
                run,
                PostStatus::Stale,
                "The pull request has new commits, so this review was not posted.",
                Some(PullRequestReviewRunState::Outdated),
            );
        }
        // Durable admission retains the actor if the outcome becomes unknown.
        self.record(
            run_id,
            with_message(
                new_post(PostStatus::Unknown, Some(actor.clone())),
                "GitHub has not confirmed the comment yet.",
            ),
            None,
        )?;
        *creating = true;
        let posted = gh
            .create_pull_request_comment(
                CreatePullRequestCommentRequest {
                    project_path: project_path.clone(),
                    repository: identity.clone(),
                    actor: actor.clone(),
                    number: number as u64,
                    body,
                    expected: PullRequestCommentExpectation {
                        state: PullRequestReviewState::Open,
                        head_ref_oid: reviewed_sha.to_owned(),
                    },
                },
                None,
            )
            .await?
            .result;
        let mut post = new_post(PostStatus::Posted, Some(actor.clone()));
        post.comment_url = Some(posted.url).filter(|url| !url.is_empty());
        post.posted_at = Some(to_iso_string(self.clock.now_ms())?);
        self.record(run_id, post, None)?;
        self.minimize_earlier(run_id, &own, gh.as_ref(), project_path, &identity, actor)
            .await
    }

    async fn minimize_earlier(
        &self,
        run_id: &str,
        comments: &[&PullRequestMarkedComment],
        gh: &dyn ExecutionGhService,
        project_path: &str,
        repository: &GhRepositoryIdentity,
        actor: &GhActorIdentity,
    ) -> ExecutorResult<()> {
        let mut failed = false;
        for previous in comments {
            if previous.is_minimized || !owned_by(previous, actor) {
                continue;
            }
            let result = gh
                .minimize_pull_request_comment(
                    MinimizePullRequestCommentRequest {
                        project_path: project_path.to_owned(),
                        repository: repository.clone(),
                        actor: actor.clone(),
                        comment_id: previous.comment.id.clone(),
                    },
                    None,
                )
                .await;
            match result {
                Ok(result) => failed |= !result.result.minimized,
                Err(error) => {
                    failed = true;
                    create_logger("pull-request-review-poster").warn(&format!(
                        "Could not minimize an outdated review comment. {{ error: {} }}",
                        error_message(ErrorInput::Error(error.as_ref()), None)
                    ));
                }
            }
        }
        if failed && let Some(detail) = self.store.get_run(run_id)? {
            self.record(
                run_id,
                with_message(
                    detail.run.payload.post,
                    "The review was posted, but older comments could not be hidden. Retry cleanup.",
                ),
                None,
            )?;
        }
        Ok(())
    }

    fn record_failure(
        &self,
        run: &StoredRun,
        creating: bool,
        failure: &(dyn std::error::Error + 'static),
    ) -> ExecutorResult<()> {
        let saved = self.store.get_run(&run.id)?.map_or_else(
            || run.payload.post.clone(),
            |detail| detail.run.payload.post,
        );
        let git = failure.downcast_ref::<GitServiceError>();
        if let Some(git) =
            git.filter(|error| error.code == GitServiceErrorCode::GH_STALE_PULL_REQUEST)
        {
            return self.record_status(
                run,
                PostStatus::Stale,
                &git.message,
                Some(PullRequestReviewRunState::Outdated),
            );
        }
        if saved.status == PostStatus::Posted {
            return self.record(
                &run.id,
                with_message(
                    saved,
                    "The review was posted, but older comments could not be hidden. Retry cleanup.",
                ),
                None,
            );
        }
        let rejected = creating
            && (git.is_some_and(|git| POST_REJECTION_CODES.contains(&git.code))
                || as_agent_call_error(failure)
                    .is_some_and(|call| call.outcome != AgentDeliveryOutcome::Unknown));
        let unknown = !rejected
            && (saved.status == PostStatus::Unknown
                || git.is_some_and(|git| {
                    git.code == GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN
                }));
        let (status, message) = if unknown {
            (PostStatus::Unknown, "GitHub did not confirm the comment. Post again to check for it before a new one is sent.".into())
        } else {
            (
                PostStatus::Failed,
                error_message(
                    ErrorInput::Error(failure),
                    Some("The review could not be posted."),
                ),
            )
        };
        self.record_status(run, status, &message, None)
    }

    fn record_status(
        &self,
        run: &StoredRun,
        status: PostStatus,
        message: &str,
        state: Option<PullRequestReviewRunState>,
    ) -> ExecutorResult<()> {
        self.record(
            &run.id,
            with_message(new_post(status, None), message),
            state,
        )
    }

    fn record(
        &self,
        id: &str,
        mut post: PullRequestReviewPost,
        state: Option<PullRequestReviewRunState>,
    ) -> ExecutorResult<()> {
        if self
            .store
            .update_run(
                id,
                |mut current| {
                    post.actor = post.actor.or(current.payload.post.actor);
                    current.payload.post = post;
                    if let Some(state) = state {
                        current.state = state;
                    }
                    Some(current)
                },
                None,
            )?
            .is_some()
        {
            (self.changed)();
        }
        Ok(())
    }
}

fn owned_by(comment: &PullRequestMarkedComment, actor: &GhActorIdentity) -> bool {
    comment
        .author
        .as_ref()
        .is_some_and(|author| author.id == actor.id)
}

fn new_post(status: PostStatus, actor: Option<GhActorIdentity>) -> PullRequestReviewPost {
    PullRequestReviewPost {
        actor,
        status,
        comment_url: None,
        posted_at: None,
        abandoned_at: None,
        message: None,
    }
}

fn with_message(
    mut post: PullRequestReviewPost,
    message: impl Into<String>,
) -> PullRequestReviewPost {
    post.message = Some(message.into());
    post
}
