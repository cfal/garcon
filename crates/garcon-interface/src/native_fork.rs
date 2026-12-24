use crate::domain_error::DomainError;
use async_trait::async_trait;
use garcon_contract::{
    agent_execution::AgentEndpointSelection,
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    project_resolution::ProjectResolution,
};
use garcon_js::json::Opaque;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    producer::{AgentEstablishedSession, deserialize_provider_meta},
    resources::{AgentInstanceCallOptions, ExecutorResult},
    transcript::AgentChatReference,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNativeForkRequest {
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_project_path: Option<String>,
    pub project_path: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub thinking_mode: ThinkingMode,
    pub settings: AgentSettingsEnvelope,
    pub endpoint: Option<AgentEndpointSelection>,
    #[serde(skip)]
    pub signal: CancellationToken,
    pub source: AgentChatReference,
    pub at_user_input: bool,
    pub prompted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompted_tip_meta: Option<Opaque>,
    #[serde(deserialize_with = "deserialize_provider_meta")]
    pub provider_meta: Option<Opaque>,
}

pub fn validate_fork_project(
    path: &str,
    expected: &str,
    resolution: ProjectResolution,
) -> Result<(), DomainError> {
    match resolution {
        ProjectResolution::Unavailable { reason } => {
            Err(DomainError::new_project_unavailable(path, reason))
        }
        ProjectResolution::Available {
            effective_project_key,
        } if effective_project_key != expected => Err(DomainError::new(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "The fork project changed. Refresh before continuing.",
            409,
            false,
        )),
        ProjectResolution::Available { .. } => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AgentNativeForkOutcome {
    Materialized { session: AgentEstablishedSession },
    Unmaterialized,
    OnStart { fork: Opaque },
}

#[async_trait(?Send)]
pub trait AgentNativeFork {
    async fn fork(
        &self,
        request: AgentNativeForkRequest,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<AgentNativeForkOutcome>;
    async fn discard(
        &self,
        session: AgentEstablishedSession,
        signal: CancellationToken,
        options: Option<AgentInstanceCallOptions>,
    ) -> ExecutorResult<()>;
}
