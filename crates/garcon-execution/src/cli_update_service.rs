//! Reads agent CLI update statuses across executors and starts updates.

use std::rc::Rc;

use futures::future::join_all;
use garcon_base::{
    abortable_wait::wait_abortably_with_reason,
    domain_error::DomainError,
    log::{Logger, create_logger},
};
use garcon_contract::{
    agent_cli_update::{
        AGENT_CLI_UPDATE_MESSAGE_MAX_CHARS, AgentCliUpdateStatus, AgentCliUpdatesResponse,
    },
    error_codes::ErrorCode,
};
use garcon_interface::cli_updates::{AgentCliUpdateStatusRequest, AgentCliUpdates};
use indexmap::IndexMap;
use tokio::task::spawn_local;
use tokio_util::sync::CancellationToken;

use crate::{generation_limits::create_generation_request_signal, types::ExecutionOperationResult};
use garcon_remote_client::directory::AgentDirectory;

pub const CLI_UPDATE_STATUS_TIMEOUT_MS: u64 = 25_000;

pub struct CliUpdateSource {
    pub agent_id: String,
    pub updates: Option<Rc<dyn AgentCliUpdates>>,
}

pub trait CliUpdateExecutors {
    fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<CliUpdateSource>>;
}

impl CliUpdateExecutors for AgentDirectory {
    fn sources_for(&self, executor_id: &str) -> ExecutionOperationResult<Vec<CliUpdateSource>> {
        Ok(self
            .list(Some(executor_id))?
            .into_iter()
            .map(|integration| CliUpdateSource {
                agent_id: integration.descriptor.id.clone(),
                updates: integration.cli_updates.clone(),
            })
            .collect())
    }
}

pub struct AgentCliUpdateService {
    pub executors: Rc<dyn CliUpdateExecutors>,
    pub status_timeout_ms: u64,
}

impl AgentCliUpdateService {
    pub async fn statuses(
        &self,
        executor_id: &str,
        refresh: bool,
        agent_ids: Option<&[String]>,
        external: Option<&CancellationToken>,
    ) -> ExecutionOperationResult<AgentCliUpdatesResponse> {
        let signal = create_generation_request_signal(external, self.status_timeout_ms);
        let sources = self
            .executors
            .sources_for(executor_id)?
            .into_iter()
            .filter_map(|source| {
                if agent_ids.is_some_and(|ids| !ids.contains(&source.agent_id)) {
                    return None;
                }
                Some((source.agent_id, source.updates?))
            });
        let results = join_all(sources.map(|(agent_id, updates)| {
            let signal = &signal;
            let request = AgentCliUpdateStatusRequest {
                refresh,
                signal: Some(signal.token().clone()),
            };
            let work = spawn_local(async move { updates.status(request).await });
            async move {
                let result =
                    match wait_abortably_with_reason(work, signal.token(), || signal.abort_error())
                    {
                        Ok(wait) => wait.await,
                        Err(error) => Err(error),
                    };
                (agent_id, result)
            }
        }))
        .await;
        let mut response = AgentCliUpdatesResponse {
            statuses: IndexMap::new(),
            failures: IndexMap::new(),
        };
        let log = create_logger("cli-updates");
        for (agent_id, result) in results {
            match result {
                Ok(status) => {
                    response.statuses.insert(agent_id, status);
                }
                Err(_) if external.is_some_and(CancellationToken::is_cancelled) => {
                    return Err(signal.abort_error());
                }
                Err(error) => {
                    log.warn(&format!("CLI update status failed. agentId={agent_id} executorId={executor_id} error={error}"));
                    let prefix: Vec<_> = error
                        .to_string()
                        .encode_utf16()
                        .take(AGENT_CLI_UPDATE_MESSAGE_MAX_CHARS)
                        .collect();
                    response
                        .failures
                        .insert(agent_id, String::from_utf16_lossy(&prefix));
                }
            }
        }
        Ok(response)
    }

    pub async fn start(
        &self,
        executor_id: &str,
        agent_id: &str,
    ) -> ExecutionOperationResult<AgentCliUpdateStatus> {
        let source = self
            .executors
            .sources_for(executor_id)?
            .into_iter()
            .find(|source| source.agent_id == agent_id)
            .ok_or_else(|| {
                DomainError::new(
                    ErrorCode::UNSUPPORTED_AGENT,
                    format!("Unknown agent: {agent_id}"),
                    400,
                    false,
                )
            })?;
        let updates = source.updates.ok_or_else(|| {
            DomainError::new(
                ErrorCode::OPERATION_UNSUPPORTED,
                format!("{agent_id} does not report a native CLI to update."),
                422,
                false,
            )
        })?;
        updates.start_update().await
    }
}
