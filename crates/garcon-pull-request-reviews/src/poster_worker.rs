use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

use garcon_base::{
    errors::{ErrorInput, abort_error, error_message},
    log::{Logger, create_logger},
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
    diagnostics::is_abort_error, errors::executor_disconnect::as_agent_call_error,
};
use garcon_interface::{
    errors::AgentDeliveryOutcome, git::ExecutionGhService, resources::ExecutorResult,
};
use garcon_js::{Clock, clock::to_iso_string, is_safe_integer, utf16};
use garcon_stores::error::StoreResult;
use garcon_stores::pull_request_reviews::{
    database::{NormalPayload, ReviewPermit},
    errors::{review_conflict, review_not_found},
    readback::SnapshotRows,
    store::{PullRequestReviewStore, StoredRepository, StoredRun},
};
use tokio_util::sync::CancellationToken;

use tokio::sync::{Mutex, OwnedMutexGuard};

use super::{GhServiceSource, storage::ReviewStorage};

pub(crate) mod workflow;

const POST_REJECTION_CODES: &[GitServiceErrorCode] = &[
    GitServiceErrorCode::GH_MUTATION_REJECTED,
    GitServiceErrorCode::GIT_INVALID_INPUT,
    GitServiceErrorCode::GIT_NOT_REPO,
    GitServiceErrorCode::GIT_OUTSIDE_BASE,
    GitServiceErrorCode::GIT_SERVICE_BUSY,
];

pub(crate) struct PullRequestReviewPoster {
    store: Rc<ReviewStorage>,
    executors: Rc<dyn GhServiceSource>,
    clock: Rc<dyn Clock>,
    reservations: Arc<Mutex<()>>,
    posting_pulls: RefCell<HashMap<String, String>>,
    stop_io: CancellationToken,
}

pub(crate) type PostReadback = (StoredRun, SnapshotRows);
struct PreparedPost {
    run: StoredRun,
    repository: StoredRepository,
    identity: GhRepositoryIdentity,
    sha: String,
    body: Option<String>,
}

#[derive(Clone)]
pub(crate) struct PostAuthority {
    pub(crate) signal: CancellationToken,
    pub(crate) assert_current: Rc<dyn Fn() -> ExecutorResult<()>>,
}

impl PostAuthority {
    pub(crate) fn check(&self) -> ExecutorResult<()> {
        if self.signal.is_cancelled() {
            return Err(abort_error());
        }
        (self.assert_current)()
    }
}

#[derive(Clone, Copy)]
enum Admission<'a> {
    Public(Option<&'a PostAuthority>),
    Established,
}

impl Admission<'_> {
    fn assert_current(self) -> ExecutorResult<()> {
        if let Self::Public(Some(request)) = self {
            request.check()?;
        }
        Ok(())
    }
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
        store: Rc<ReviewStorage>,
        executors: Rc<dyn GhServiceSource>,
        clock: Rc<dyn Clock>,
    ) -> Self {
        Self {
            store,
            executors,
            clock,
            reservations: Arc::new(Mutex::new(())),
            posting_pulls: RefCell::default(),
            stop_io: CancellationToken::new(),
        }
    }

    pub(crate) async fn lock_reservations(&self) -> OwnedMutexGuard<()> {
        self.reservations.clone().lock_owned().await
    }

    pub(crate) fn is_posting_repository(&self, id: &str) -> bool {
        self.posting_pulls
            .borrow()
            .values()
            .any(|current| current == id)
    }

    pub(crate) async fn abandon(
        &self,
        request: &PostAuthority,
        run_id: &str,
    ) -> ExecutorResult<PostReadback> {
        let gate = self
            .wait_public(Some(request), self.lock_reservations())
            .await?;
        let admission = Admission::Public(Some(request));
        let permit = self.reserve(admission, NormalPayload::Snapshot).await?;
        let posting: HashSet<_> = self.posting_pulls.borrow().keys().cloned().collect();
        let run_id = run_id.to_owned();
        let now = self.clock.now_ms();
        let reply = permit.write(move |store| {
            let Some(detail) = store.get_run(&run_id)?.filter(|detail| detail.run.payload.post.status == PostStatus::Unknown) else {
                return Err(review_conflict("Only an unresolved post can be abandoned.").into());
            };
            let run = detail.run;
            let identity = store.get_repository(&run.repository_id)?.and_then(|repository| gh_repository_identity(&repository.name_with_owner, &repository.url));
            if identity.is_some_and(|identity| posting.contains(&posting_pull_key(&identity, run.number))) {
                return Err(review_conflict("The review is still being posted. Wait for it to finish before abandoning it.").into());
            }
            let at = to_iso_string(now)?;
            change_post(store, &run_id, |current| {
                current.payload.post.status = PostStatus::Abandoned;
                current.payload.post.abandoned_at = Some(at);
                current.payload.post.message = Some("Post recovery was abandoned. The comment may already exist on GitHub. This review cannot be posted again.".to_owned());
            })?;
            readback(store, &run_id)
        })?;
        Ok(self
            .store
            .settlements()
            .spawn_local(async move {
                let _gate = gate;
                reply.await
            })
            .await??)
    }

    pub(crate) async fn post_automatic(self: &Rc<Self>, run_id: &str) -> ExecutorResult<()> {
        self.post(None, run_id).await.map(|_| ())
    }

    pub(crate) async fn post(
        self: &Rc<Self>,
        request: Option<&PostAuthority>,
        run_id: &str,
    ) -> ExecutorResult<PostReadback> {
        let gate = self.wait_public(request, self.lock_reservations()).await?;
        let admission = Admission::Public(request);
        let run_id = run_id.to_owned();
        let mut prepared = self
            .reserve(admission, NormalPayload::Small)
            .await?
            .read(move |store| prepare_post(store, &run_id))?
            .await?;
        admission.assert_current()?;
        let key = posting_pull_key(&prepared.identity, prepared.run.number);
        if self.posting_pulls.borrow().contains_key(&key) {
            return Err(
                review_conflict("A review of this pull request is already being posted.").into(),
            );
        }
        self.posting_pulls
            .borrow_mut()
            .insert(key.clone(), prepared.run.repository_id.clone());
        let posting = Posting {
            poster: self.clone(),
            key,
        };
        drop(gate);
        let request = request.cloned();
        self.store
            .settlements()
            .spawn_local(async move {
                let poster = posting.poster.clone();
                let admission = Admission::Public(request.as_ref());
                let Some(body) = prepared.body.take() else {
                    return poster
                        .record_status(
                            admission,
                            &prepared.run,
                            PostStatus::TooLong,
                            "The review is longer than a GitHub comment allows.",
                            None,
                        )
                        .await;
                };
                let mut creating = false;
                let result = match poster
                    .deliver(admission, &prepared, body, &mut creating)
                    .await
                {
                    Ok(result) => Ok(result),
                    Err(error) if is_abort_error(error.as_ref()) => Err(error),
                    Err(error) => {
                        poster
                            .record_failure(
                                if creating {
                                    Admission::Established
                                } else {
                                    admission
                                },
                                &prepared.run,
                                creating,
                                error.as_ref(),
                            )
                            .await
                    }
                };
                drop(posting);
                result
            })
            .await?
    }

    async fn deliver(
        &self,
        admission: Admission<'_>,
        prepared: &PreparedPost,
        body: String,
        creating: &mut bool,
    ) -> ExecutorResult<PostReadback> {
        let PreparedPost {
            run,
            repository,
            identity,
            sha,
            ..
        } = prepared;
        let reviewed_sha = sha.as_str();
        let run_id = &run.id;
        let post = &run.payload.post;
        let executor = repository.executor_id();
        let gh = self
            .preflight(admission, self.executors.gh(&executor))
            .await??;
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
        let target = self
            .preflight(
                admission,
                gh.get_pull_request_review_target(
                    GetPullRequestReviewTargetRequest {
                        project_path: project_path.clone(),
                        repository: identity.clone(),
                        number: number as u64,
                        marker: prefix.clone(),
                    },
                    None,
                ),
            )
            .await??
            .result;
        if !same_gh_repository(&target.repository, identity) {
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
            let message = format!(
                "A matching comment has another author. Verify the original {} posting attempt on GitHub before continuing.",
                actor.login
            );
            return self
                .finish(admission, run_id, move |current| {
                    current.payload.post.message = Some(message)
                })
                .await;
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
            let earlier = &own[..existing];
            if target.viewer.id != actor.id && earlier.iter().any(|comment| !comment.is_minimized) {
                saved.message = Some(format!(
                    "The review was posted. Switch GitHub back to {} to hide older comments.",
                    actor.login
                ));
                return self
                    .finish(admission, run_id, move |current| {
                        current.payload.post = saved
                    })
                    .await;
            }
            self.record(admission, run_id, move |current| {
                current.payload.post = saved
            })
            .await?;
            return self
                .minimize_earlier(run_id, earlier, gh.as_ref(), project_path, identity, actor)
                .await;
        }
        if post.status == PostStatus::Posted {
            return self
                .finish(admission, run_id, |current| {
                    current.payload.post.message = Some(
                        "The posted comment could not be found. Older comments were left visible."
                            .into(),
                    );
                })
                .await;
        }
        if target.viewer.id != actor.id {
            let message = format!(
                "Switch GitHub back to {} to reconcile the original posting attempt.",
                actor.login
            );
            return self
                .finish(admission, run_id, move |current| {
                    current.payload.post.message = Some(message);
                })
                .await;
        }
        let open = target.state == PullRequestState::Open;
        if !open || target.head_ref_oid != reviewed_sha {
            let sha = reviewed_sha.to_owned();
            return self
                .finish(admission, run_id, move |current| {
                    let message = if !is_current(current, &sha) {
                        "This review is no longer current, so it was not posted."
                    } else if !open {
                        "The pull request is no longer open."
                    } else {
                        current.state = PullRequestReviewRunState::Outdated;
                        "The pull request has new commits, so this review was not posted."
                    };
                    current.payload.post = with_message(
                        new_post(PostStatus::Stale, current.payload.post.actor.take()),
                        message,
                    );
                })
                .await;
        }
        let id = run_id.clone();
        let sha = reviewed_sha.to_owned();
        let attempt_actor = actor.clone();
        let admitted = self
            .reserve(admission, NormalPayload::Small)
            .await?
            .write(move |store| {
                Ok(store
                    .update_run(
                        &id,
                        |mut current| {
                            if !is_current(&current, &sha) {
                                return None;
                            }
                            current.payload.post = with_message(
                                new_post(PostStatus::Unknown, Some(attempt_actor)),
                                "GitHub has not confirmed the comment yet.",
                            );
                            Some(current)
                        },
                        None,
                    )?
                    .is_some())
            })?
            .await?;
        if !admitted {
            return self
                .record_status(
                    Admission::Established,
                    run,
                    PostStatus::Stale,
                    "This review is no longer current, so it was not posted.",
                    None,
                )
                .await;
        }
        *creating = true;
        let posted = self
            .post_io(gh.create_pull_request_comment(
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
            ))
            .await??
            .result;
        let mut post = new_post(PostStatus::Posted, Some(actor.clone()));
        post.comment_url = Some(posted.url).filter(|url| !url.is_empty());
        post.posted_at = Some(to_iso_string(self.clock.now_ms())?);
        self.record(Admission::Established, run_id, move |current| {
            current.payload.post = post
        })
        .await?;
        self.minimize_earlier(run_id, &own, gh.as_ref(), project_path, identity, actor)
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
    ) -> ExecutorResult<PostReadback> {
        let mut failed = false;
        for previous in comments {
            if previous.is_minimized || !owned_by(previous, actor) {
                continue;
            }
            let result = self
                .post_io(gh.minimize_pull_request_comment(
                    MinimizePullRequestCommentRequest {
                        project_path: project_path.to_owned(),
                        repository: repository.clone(),
                        actor: actor.clone(),
                        comment_id: previous.comment.id.clone(),
                    },
                    None,
                ))
                .await?;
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
        let id = run_id.to_owned();
        Ok(self.reserve(Admission::Established, NormalPayload::Snapshot).await?.write(move |store| {
            if failed {
                store.update_run(&id, |mut current| {
                    if current.payload.post.status != PostStatus::Posted {
                        return None;
                    }
                    current.payload.post.message = Some("The review was posted, but older comments could not be hidden. Retry cleanup.".into());
                    Some(current)
                }, None)?;
            }
            readback(store, &id)
        })?.await?)
    }

    async fn record_failure(
        &self,
        admission: Admission<'_>,
        run: &StoredRun,
        creating: bool,
        failure: &(dyn std::error::Error + 'static),
    ) -> ExecutorResult<PostReadback> {
        let git = failure.downcast_ref::<GitServiceError>();
        if let Some(git) =
            git.filter(|error| error.code == GitServiceErrorCode::GH_STALE_PULL_REQUEST)
        {
            return self
                .record_status(
                    admission,
                    run,
                    PostStatus::Stale,
                    &git.message,
                    Some(PullRequestReviewRunState::Outdated),
                )
                .await;
        }
        let rejected = creating
            && (git.is_some_and(|git| POST_REJECTION_CODES.contains(&git.code))
                || as_agent_call_error(failure)
                    .is_some_and(|call| call.outcome != AgentDeliveryOutcome::Unknown));
        let git_unknown =
            git.is_some_and(|git| git.code == GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN);
        let message = error_message(
            ErrorInput::Error(failure),
            Some("The review could not be posted."),
        )
        .into_owned();
        self.finish(admission, &run.id, move |current| {
            let post = &mut current.payload.post;
            if post.status == PostStatus::Posted {
                post.message = Some("The review was posted, but older comments could not be hidden. Retry cleanup.".into());
            } else if !rejected && (post.status == PostStatus::Unknown || git_unknown) {
                *post = with_message(new_post(PostStatus::Unknown, post.actor.take()), "GitHub did not confirm the comment. Post again to check for it before a new one is sent.");
            } else {
                *post = with_message(new_post(PostStatus::Failed, post.actor.take()), message);
            }
        }).await
    }

    async fn record_status(
        &self,
        admission: Admission<'_>,
        run: &StoredRun,
        status: PostStatus,
        message: &str,
        state: Option<PullRequestReviewRunState>,
    ) -> ExecutorResult<PostReadback> {
        let message = message.to_owned();
        self.finish(admission, &run.id, move |current| {
            current.payload.post =
                with_message(new_post(status, current.payload.post.actor.take()), message);
            if let Some(state) = state {
                current.state = state;
            }
        })
        .await
    }

    async fn finish(
        &self,
        admission: Admission<'_>,
        id: &str,
        update: impl FnOnce(&mut StoredRun) + Send + 'static,
    ) -> ExecutorResult<PostReadback> {
        let id = id.to_owned();
        Ok(self
            .reserve(admission, NormalPayload::Snapshot)
            .await?
            .write(move |store| {
                change_post(store, &id, update)?;
                readback(store, &id)
            })?
            .await?)
    }

    async fn record(
        &self,
        admission: Admission<'_>,
        id: &str,
        update: impl FnOnce(&mut StoredRun) + Send + 'static,
    ) -> ExecutorResult<()> {
        let id = id.to_owned();
        Ok(self
            .reserve(admission, NormalPayload::Small)
            .await?
            .write(move |store| change_post(store, &id, update))?
            .await?)
    }

    pub(crate) fn stop_io(&self) {
        self.stop_io.cancel();
    }

    async fn reserve(
        &self,
        admission: Admission<'_>,
        payload: NormalPayload,
    ) -> ExecutorResult<ReviewPermit> {
        let db = self.store.db();
        let permit = match admission {
            Admission::Public(Some(request)) => db.reserve_public(payload, &request.signal).await?,
            Admission::Public(None) => {
                db.reserve_public(payload, &CancellationToken::new())
                    .await?
            }
            Admission::Established => db.reserve_settlement(payload).await?,
        };
        admission.assert_current()?;
        Ok(permit)
    }

    async fn wait_public<T>(
        &self,
        request: Option<&PostAuthority>,
        wait: impl Future<Output = T>,
    ) -> ExecutorResult<T> {
        let never = CancellationToken::new();
        let signal = request.map_or(&never, |request| &request.signal);
        tokio::select! {
            biased;
            () = self.store.db().public_shutdown().cancelled() => Err(garcon_stores::pull_request_reviews::errors::review_storage_unavailable().into()),
            () = signal.cancelled() => Err(abort_error()),
            value = wait => Ok(value),
        }
    }

    async fn preflight<T>(
        &self,
        admission: Admission<'_>,
        work: impl Future<Output = T>,
    ) -> ExecutorResult<T> {
        admission.assert_current()?;
        match admission {
            Admission::Public(request) => self.wait_public(request, work).await,
            Admission::Established => Ok(work.await),
        }
    }

    async fn post_io<T>(&self, work: impl Future<Output = T>) -> ExecutorResult<T> {
        tokio::select! {
            biased;
            value = work => Ok(value),
            () = self.stop_io.cancelled() => Err(abort_error()),
        }
    }
}

fn change_post(
    store: &PullRequestReviewStore,
    id: &str,
    update: impl FnOnce(&mut StoredRun),
) -> StoreResult<()> {
    store.update_run(
        id,
        |mut run| {
            update(&mut run);
            Some(run)
        },
        None,
    )?;
    Ok(())
}

fn is_current(run: &StoredRun, reviewed_sha: &str) -> bool {
    run.state == PullRequestReviewRunState::Completed
        && run.payload.reviewed_sha.as_deref() == Some(reviewed_sha)
}

fn readback(store: &PullRequestReviewStore, id: &str) -> StoreResult<PostReadback> {
    let run = store
        .get_run(id)?
        .ok_or_else(|| review_not_found("Review"))?
        .run;
    Ok((run, store.snapshot_rows()?))
}

fn prepare_post(store: &PullRequestReviewStore, id: &str) -> StoreResult<PreparedPost> {
    let detail = store.get_run(id)?;
    if detail
        .as_ref()
        .is_some_and(|detail| detail.run.payload.post.status == PostStatus::Abandoned)
    {
        return Err(review_conflict("This post was abandoned and cannot be posted again.").into());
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
    store.assert_legacy_repository_active(&run.repository_id)?;
    let review = detail
        .review
        .filter(|review| !review.is_empty())
        .ok_or_else(finished_only)?;
    let sha = run
        .payload
        .reviewed_sha
        .clone()
        .filter(|sha| !sha.is_empty())
        .ok_or_else(finished_only)?;
    let repository = StoredRepository::from_repository(
        store
            .get_repository(&run.repository_id)?
            .ok_or_else(|| review_conflict("The repository is no longer connected."))?,
    );
    let identity = gh_repository_identity(&repository.name_with_owner, &repository.url)
        .ok_or_else(|| review_conflict("The connected repository has an invalid GitHub identity. Reconnect it before posting."))?;
    let body =
        pull_request_review_comment_body(&review, &repository.name_with_owner, run.number.0, &sha);
    let body = (utf16::len(&body) <= GH_COMMENT_BODY_MAX_LENGTH
        || matches!(
            run.payload.post.status,
            PostStatus::Unknown | PostStatus::Posted
        ))
    .then_some(body);
    Ok(PreparedPost {
        run,
        repository,
        identity,
        sha,
        body,
    })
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod scenarios_tests;
