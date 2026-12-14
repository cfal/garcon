use async_trait::async_trait;
use garcon_contract::{
    executor_path::is_canonical_executor_path,
    executors::is_executor_id,
    gh::{GetPullRequestRequest, PullRequestDetail},
    git_execution::GH_DETAIL_TIMEOUT_MS,
    pull_request_browser::{
        ConnectPullRequestRepository, HandoverPullRequestRepository, PullRequestBrowserList,
        PullRequestConnection,
    },
};
use garcon_http::routes::pull_request_browser::PullRequestBrowserRoutes;
use garcon_interface::resources::ExecutorCallOptions;
use garcon_stores::pull_request_reviews::errors::{
    review_conflict, review_invalid, review_storage_unavailable,
};
use serde_json::Value;

use crate::{
    scanner_worker::{pull_bytes, scan_repository_pulls},
    service_worker::PullRequestReviewRepositories,
};

use super::{
    ExecutorResult, NormalPayload, PullRequestReviewStore, PullRequestReviewsRuntime,
    ReviewRequest, read,
};

#[async_trait(?Send)]
impl PullRequestBrowserRoutes for PullRequestReviewsRuntime {
    async fn connections(
        &self,
        access: &ReviewRequest,
    ) -> ExecutorResult<Vec<PullRequestConnection>> {
        read(
            &self.service()?.store,
            access,
            NormalPayload::Small,
            PullRequestReviewStore::pull_request_connections,
        )
        .await
    }

    async fn connect_repository(
        &self,
        access: &ReviewRequest,
        input: ConnectPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection> {
        self.service()?
            .repositories
            .connect_browser(access, input)
            .await
    }

    async fn handover_repository(
        &self,
        access: &ReviewRequest,
        input: HandoverPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection> {
        let service = self.service()?;
        if !input.confirm || input.expected_updated_at.len() > 32 {
            return Err(
                review_invalid("Confirm handover of the recorded repository revision.").into(),
            );
        }
        let connection = read(&service.store, access, NormalPayload::Small, {
            let id = input.connection_id.clone();
            move |store| store.require_pull_request_connection(&id)
        })
        .await?;
        access.assert_current()?;
        if input.expected_updated_at != connection.updated_at {
            return Err(
                review_conflict("The repository changed. Refresh before moving it.").into(),
            );
        }
        if !connection.legacy_review {
            return Err(
                review_conflict("This repository is not a legacy review connection.").into(),
            );
        }
        if connection.viewer_login.as_deref() != Some(input.expected_viewer_login.as_str()) {
            return Err(review_conflict(
                "The GitHub account changed. Verify your connection before moving this repository.",
            )
            .into());
        }
        let deps = service.repositories.dependencies();
        let list = scan_repository_pulls(
            deps.executors.as_ref(),
            &connection.executor_id,
            connection.project_path.clone(),
            Some(connection.repository.clone()),
            Some(access.signal().clone()),
        )
        .await?;
        let gate = tokio::select! {
            biased;
            () = deps.store.db().public_shutdown().cancelled() => return Err(review_storage_unavailable().into()),
            () = access.signal().cancelled() => return Err(garcon_base::errors::abort_error()),
            guard = service.poster.lock_reservations() => guard,
        };
        let payload = NormalPayload::Large(pull_bytes(&list.pulls));
        let permit = deps
            .store
            .db()
            .reserve_public(payload, access.signal())
            .await?;
        access.assert_current()?;
        let retained = deps
            .retain_executor_references
            .as_ref()
            .map(|retain| retain(std::slice::from_ref(&connection.executor_id), &[]))
            .transpose()?;
        let posting = service.poster.is_posting_repository(&connection.id);
        let now = deps.clock.now_ms();
        let reply = permit.write_references(move |store, delta| {
            store.handover_legacy_repository(connection, list, now, posting, delta)
        })?;
        let scanner = service.scanner.clone();
        deps.store
            .retain_through_settlement(reply, retained.into_iter().collect(), move |result| {
                drop(gate);
                if let Ok(connection) = result {
                    scanner.request_repository_scan(&connection.id);
                }
            })
            .await?
    }

    async fn pulls(
        &self,
        access: &ReviewRequest,
        id: String,
    ) -> ExecutorResult<PullRequestBrowserList> {
        read(
            &self.service()?.store,
            access,
            NormalPayload::Snapshot,
            move |store| store.browser_pulls(&id),
        )
        .await
    }

    async fn pull(
        &self,
        access: &ReviewRequest,
        id: String,
        number: u64,
    ) -> ExecutorResult<Box<PullRequestDetail>> {
        self.service()?
            .repositories
            .read_browser_pull(access, id, number)
            .await
    }

    async fn scan_connection(&self, access: &ReviewRequest, id: String) -> ExecutorResult<()> {
        let service = self.service()?;
        let expected = id.clone();
        read(&service.store, access, NormalPayload::Small, move |store| {
            store.require_pull_request_connection(&expected)
        })
        .await?;
        access.assert_current()?;
        service.scanner.refresh_connection(id);
        Ok(())
    }
}

impl PullRequestReviewRepositories {
    pub(crate) async fn connect_browser(
        &self,
        access: &ReviewRequest,
        input: ConnectPullRequestRepository,
    ) -> ExecutorResult<PullRequestConnection> {
        let deps = self.dependencies();
        if !is_executor_id(&Value::String(input.executor_id.clone()))
            || input.project_path.len() > 4096
            || !is_canonical_executor_path(&input.project_path)
        {
            return Err(review_invalid(
                "An explicit executor and its absolute checkout path are required.",
            )
            .into());
        }
        access.assert_current()?;
        let signal = access.signal().clone();
        let list = tokio::select! {
            biased;
            () = deps.store.db().public_shutdown().cancelled() => return Err(review_storage_unavailable().into()),
            result = scan_repository_pulls(deps.executors.as_ref(), &input.executor_id, input.project_path.clone(), None, Some(signal.clone())) => result?,
        };
        let payload = NormalPayload::Large(pull_bytes(&list.pulls));
        let permit = deps.store.db().reserve_public(payload, &signal).await?;
        access.assert_current()?;
        let references = deps
            .retain_executor_references
            .as_ref()
            .map(|retain| retain(std::slice::from_ref(&input.executor_id), &[]))
            .transpose()?;
        let id = uuid::Uuid::new_v4().to_string();
        let now = deps.clock.now_ms();
        let reply = permit.write_references(move |store, delta| {
            store.connect_browser_repository(
                id,
                input.executor_id,
                input.project_path,
                list,
                now,
                delta,
            )
        })?;
        deps.store
            .retain_through_settlement(reply, references.into_iter().collect(), |_| {})
            .await?
    }

    pub(crate) async fn read_browser_pull(
        &self,
        access: &ReviewRequest,
        id: String,
        number: u64,
    ) -> ExecutorResult<Box<PullRequestDetail>> {
        let deps = self.dependencies();
        let captured = id.clone();
        let connection = read(&deps.store, access, NormalPayload::Small, move |store| {
            store.require_pull_request_connection(&captured)
        })
        .await?;
        let gh = deps.executors.gh(&connection.executor_id).await?;
        access.assert_current()?;
        let detail = gh
            .get_pull_request(
                GetPullRequestRequest {
                    project_path: connection.project_path.clone(),
                    repository: connection.repository.clone(),
                    number,
                },
                Some(ExecutorCallOptions {
                    signal: Some(access.signal().clone()),
                    timeout_ms: Some(GH_DETAIL_TIMEOUT_MS as f64),
                    ..Default::default()
                }),
            )
            .await?
            .result;
        let current = read(&deps.store, access, NormalPayload::Small, move |store| {
            store.require_pull_request_connection(&id)
        })
        .await?;
        access.assert_current()?;
        if (
            current.updated_at,
            current.executor_id,
            current.repository,
            current.viewer_login,
        ) != (
            connection.updated_at,
            connection.executor_id,
            connection.repository,
            connection.viewer_login,
        ) {
            return Err(review_conflict(
                "The repository connection changed while the pull request was being read.",
            )
            .into());
        }
        Ok(Box::new(detail))
    }
}
