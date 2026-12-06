use crate::{abort_signal::AbortSignal, resources::ExecutorResult};
use async_trait::async_trait;
use garcon_contract::usage::{AgentUsageReport, UsageReadRequest};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentUsageReadRequest {
    #[serde(flatten)]
    pub request: UsageReadRequest,
    #[serde(skip)]
    pub signal: Option<AbortSignal>,
}

#[async_trait(?Send)]
pub trait AgentUsageHistory {
    async fn read(&self, request: AgentUsageReadRequest) -> ExecutorResult<AgentUsageReport>;
}
