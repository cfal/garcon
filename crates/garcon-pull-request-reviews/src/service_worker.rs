use garcon_base::{
    errors::abort_error,
    reference_retention::{ReferenceLease, RetainReferences},
};
use std::rc::Rc;

use garcon_contract::{
    agents::AgentExecutionPolicy,
    gh::{ListPullRequestsRequest, PullRequestListResult},
    gh_identity::{gh_repository_identity, same_gh_repository},
    git_execution::GH_DETAIL_TIMEOUT_MS,
    pull_request_reviews::{
        PullRequestAutoReviewStatus, PullRequestReviewInboxEntry, PullRequestReviewNewChatTarget,
        PullRequestReviewRepository, PullRequestReviewRepositoryInput, PullRequestReviewRun,
        PullRequestReviewRunDetail, PullRequestReviewScan, PullRequestReviewScanStatus,
        PullRequestReviewsSnapshot, normalize_pull_request_review_repository_input,
    },
    scheduled_prompts::{NewChatScheduledPromptTarget, has_leading_slash_command},
};
use garcon_interface::resources::{ExecutorCallOptions, ExecutorResult};

use garcon_js::{Clock, clock::to_iso_string, trim};
use garcon_stores::pull_request_reviews::{
    database::{NormalPayload, ReviewPermit},
    errors::{review_invalid, review_storage_unavailable},
    readback::SnapshotRows,
    repository_commands::RepositoryUpdate,
    store::{StoredRepository, StoredRun, StoredRunDetail},
};
use serde_json::Value;

use super::{
    GhServiceSource,
    host::ReviewRepositoryHost,
    poster_worker::{PostAuthority, PullRequestReviewPoster},
    scanner_worker::PullRequestReviewScanner,
    storage::ReviewStorage,
};

pub(crate) struct PullRequestReviewRepositoriesDeps {
    pub(crate) store: Rc<ReviewStorage>,
    pub(crate) executors: Rc<dyn GhServiceSource>,
    pub(crate) host: Rc<dyn ReviewRepositoryHost>,
    pub(crate) scanner: Rc<PullRequestReviewScanner>,
    pub(crate) poster: Rc<PullRequestReviewPoster>,
    pub(crate) retain_executor_references: Option<RetainReferences>,
    pub(crate) clock: Rc<dyn Clock>,
}

pub(crate) struct PullRequestReviewRepositories(PullRequestReviewRepositoriesDeps);

impl PullRequestReviewRepositories {
    pub(super) fn dependencies(&self) -> &PullRequestReviewRepositoriesDeps {
        &self.0
    }

    pub(crate) fn new(deps: PullRequestReviewRepositoriesDeps) -> Self {
        Self(deps)
    }

    pub(crate) fn project_snapshot(&self, rows: SnapshotRows) -> PullRequestReviewsSnapshot {
        PullRequestReviewsSnapshot {
            revision: self.0.store.serve_snapshot_revision(rows.revision),
            repositories: rows.repositories,
            inbox: rows
                .inbox
                .into_iter()
                .map(|entry| {
                    let status = self
                        .0
                        .scanner
                        .auto_review_status(&entry.repository_id, entry.pull.number)
                        .unwrap_or(if entry.auto_review_enabled {
                            PullRequestAutoReviewStatus::Eligible
                        } else {
                            PullRequestAutoReviewStatus::Off
                        });
                    PullRequestReviewInboxEntry {
                        repository_id: entry.repository_id,
                        pull: entry.pull,
                        history_revision: entry.history_revision,
                        latest_run: entry.latest_run.map(|run| self.project_run(run)),
                        auto_review: status,
                    }
                })
                .collect(),
            recent_runs: rows
                .recent_runs
                .into_iter()
                .map(|run| self.project_run(run))
                .collect(),
        }
    }

    pub(crate) fn project_run(&self, run: StoredRun) -> PullRequestReviewRun {
        let chat_available = run
            .payload
            .chat_id
            .as_deref()
            .is_some_and(|chat| self.0.host.has_chat(chat));
        run.project(chat_available)
    }

    pub(crate) fn project_run_detail(&self, detail: StoredRunDetail) -> PullRequestReviewRunDetail {
        PullRequestReviewRunDetail {
            run: self.project_run(detail.run),
            review: detail.review,
        }
    }

    async fn require(&self, request: &PostAuthority, id: &str) -> ExecutorResult<StoredRepository> {
        let guard = self.reserve(request, NormalPayload::Small).await?;
        let id = id.to_owned();
        Ok(guard
            .read(move |store| {
                store
                    .require_repository(&id)
                    .map(StoredRepository::from_repository)
            })?
            .await?)
    }

    async fn reserve(
        &self,
        request: &PostAuthority,
        payload: NormalPayload,
    ) -> ExecutorResult<ReviewPermit> {
        let guard = self
            .0
            .store
            .db()
            .reserve_public(payload, &request.signal)
            .await?;
        request.check()?;
        Ok(guard)
    }

    async fn reservation_gate(
        &self,
        request: &PostAuthority,
    ) -> ExecutorResult<tokio::sync::OwnedMutexGuard<()>> {
        tokio::select! {
            biased;
            () = self.0.store.db().public_shutdown().cancelled() => Err(review_storage_unavailable().into()),
            () = request.signal.cancelled() => Err(abort_error()),
            guard = self.0.poster.lock_reservations() => Ok(guard),
        }
    }

    pub(crate) async fn connect(
        &self,
        request: &PostAuthority,
        value: &Value,
    ) -> ExecutorResult<(PullRequestReviewRepository, SnapshotRows)> {
        let input = self.validate(normalize(value)?)?;
        let list = self.read_repository(request, &input).await?;
        let repo = list
            .repo
            .ok_or_else(|| review_invalid("This folder has no GitHub repository."))?;
        let now = to_iso_string(self.0.clock.now_ms())?;
        let repository = StoredRepository {
            id: uuid::Uuid::new_v4().to_string(),
            input,
            name_with_owner: repo.name_with_owner,
            url: repo.url,
            viewer_login: list.viewer_login,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        let scan = PullRequestReviewScan {
            status: PullRequestReviewScanStatus::Ok,
            scanned_at: Some(now),
            message: None,
        };
        let permit = self.reserve(request, NormalPayload::Snapshot).await?;
        let references = self.references(Some(&repository), None)?;
        let reply = permit.write_references(move |store, delta| {
            store.connect_repository(repository, scan, list.pulls, delta)
        })?;
        self.0
            .store
            .retain_through_settlement(reply, references, |_| {})
            .await?
    }

    pub(crate) async fn update(
        &self,
        request: &PostAuthority,
        id: &str,
        value: &Value,
    ) -> ExecutorResult<(PullRequestReviewRepository, SnapshotRows)> {
        let current = self.require(request, id).await?;
        let input = normalize(value)?;
        let preserved = input.target == current.input.target;
        let input = if preserved {
            input
        } else {
            self.validate(input)?
        };
        if preserved && input.settings.prompt != current.input.settings.prompt {
            self.validate_prompt(&input)?;
        }
        let target = target(&input);
        let moved = executor_id(target) != current.executor_id()
            || target.project_path != current.target().project_path;
        let mut viewer_login = current.viewer_login.clone();
        if moved {
            self.assert_no_unsettled_post(request, id).await?;
            let list = self.read_repository(request, &input).await?;
            let expected = gh_repository_identity(&current.name_with_owner, &current.url);
            let actual = list
                .repo
                .and_then(|repo| gh_repository_identity(&repo.name_with_owner, &repo.url));
            if !expected
                .zip(actual)
                .is_some_and(|(expected, actual)| same_gh_repository(&expected, &actual))
            {
                return Err(review_invalid(format!(
                    "This folder is not a checkout of {}.",
                    current.name_with_owner
                ))
                .into());
            }
            viewer_login = list.viewer_login;
        }
        let gate = self.reservation_gate(request).await?;
        let permit = self.reserve(request, NormalPayload::Snapshot).await?;
        let next_reference = StoredRepository {
            input: input.clone(),
            ..current.clone()
        };
        let references = self.references(Some(&next_reference), Some(&current))?;
        let update = RepositoryUpdate {
            id: current.id,
            expected_updated_at: current.updated_at,
            input,
            viewer_login,
            posting: self.0.poster.is_posting_repository(id),
            now: self.0.clock.now_ms(),
        };
        let reply =
            permit.write_references(move |store, delta| store.save_repository(update, delta))?;
        self.0
            .store
            .retain_through_settlement(reply, references, move |_| drop(gate))
            .await?
    }

    async fn assert_no_unsettled_post(
        &self,
        request: &PostAuthority,
        id: &str,
    ) -> ExecutorResult<()> {
        let permit = self.reserve(request, NormalPayload::Small).await?;
        let posting = self.0.poster.is_posting_repository(id);
        let id = id.to_owned();
        Ok(permit
            .read(move |store| store.require_no_unsettled_post(&id, posting))?
            .await?)
    }

    pub(crate) async fn remove(
        &self,
        request: &PostAuthority,
        id: &str,
    ) -> ExecutorResult<SnapshotRows> {
        let gate = self.reservation_gate(request).await?;
        let current = self.require(request, id).await?;
        let permit = self.reserve(request, NormalPayload::Snapshot).await?;
        let references = self.references(None, Some(&current))?;
        let posting = self.0.poster.is_posting_repository(id);
        let reply = permit.write_references(move |store, delta| {
            store.disconnect_repository(&current.id, &current.updated_at, posting, delta)
        })?;
        self.0
            .store
            .retain_through_settlement(reply, references, move |_| drop(gate))
            .await?
    }

    fn validate(
        &self,
        input: PullRequestReviewRepositoryInput,
    ) -> ExecutorResult<PullRequestReviewRepositoryInput> {
        self.0.host.validate_target(target(&input))?;
        self.validate_prompt(&input)?;
        Ok(input)
    }

    fn validate_prompt(&self, input: &PullRequestReviewRepositoryInput) -> ExecutorResult<()> {
        if has_leading_slash_command(trim(&input.settings.prompt))
            && self.0.host.execution_policy(target(input))? == AgentExecutionPolicy::Conversation
        {
            return Err(
                review_invalid("The review prompt cannot start with a slash command.").into(),
            );
        }
        Ok(())
    }

    async fn read_repository(
        &self,
        request: &PostAuthority,
        input: &PullRequestReviewRepositoryInput,
    ) -> ExecutorResult<PullRequestListResult> {
        let target = target(input);
        tokio::select! {
            biased;
            () = self.0.store.db().public_shutdown().cancelled() => Err(review_storage_unavailable().into()),
            () = request.signal.cancelled() => Err(abort_error()),
            result = async {
                request.check()?;
                let gh = self.0.executors.gh(&executor_id(target)).await?;
                Ok(gh
            .list_pull_requests(
                ListPullRequestsRequest {
                    project_path: target.project_path.clone(),
                    repository: None,
                },
                Some(ExecutorCallOptions {
                    signal: Some(request.signal.clone()),
                    timeout_ms: Some(GH_DETAIL_TIMEOUT_MS as f64),
                    ..ExecutorCallOptions::default()
                }),
            )
            .await?
            .result)
            } => result,
        }
    }

    fn references(
        &self,
        next: Option<&StoredRepository>,
        current: Option<&StoredRepository>,
    ) -> ExecutorResult<Vec<ReferenceLease>> {
        let next_executor = next.map(StoredRepository::executor_id);
        let current_executor = current.map(StoredRepository::executor_id);
        let executors = self
            .0
            .retain_executor_references
            .as_ref()
            .map(|retain| retain(next_executor.as_slice(), current_executor.as_slice()))
            .transpose()?;
        let providers = |repo: Option<&StoredRepository>| {
            repo.and_then(|repo| repo.target().api_provider_id.clone())
        };
        let providers = self.0.host.retain_provider_references(
            providers(next).as_slice(),
            providers(current).as_slice(),
        )?;
        Ok(executors.into_iter().chain(providers).collect())
    }
}

fn target(input: &PullRequestReviewRepositoryInput) -> &NewChatScheduledPromptTarget {
    let PullRequestReviewNewChatTarget::NewChat(target) = &input.target;
    target
}

fn executor_id(target: &NewChatScheduledPromptTarget) -> String {
    garcon_contract::executors::effective_executor_id(target.executor_id.as_deref())
}

fn normalize(value: &Value) -> ExecutorResult<PullRequestReviewRepositoryInput> {
    normalize_pull_request_review_repository_input(value)
        .ok_or_else(|| review_invalid("Repository settings are invalid.").into())
}
