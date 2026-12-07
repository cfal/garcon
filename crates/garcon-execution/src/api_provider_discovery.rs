//! Dispatches prepared provider discovery on the executor that owns the endpoint.

use std::rc::Rc;

use garcon_contract::api_providers::ApiProviderModelDiscoveryResponse;
use garcon_stores::api_providers::service::{ApiProviderService, PreparedDiscovery};
use serde_json::Value;

use crate::types::ExecutionOperationResult;
use garcon_remote_client::executor_manager::ExecutorManager;

pub struct ApiProviderDiscoveryService {
    pub providers: Rc<ApiProviderService>,
    pub executors: Rc<ExecutorManager>,
}

impl ApiProviderDiscoveryService {
    pub async fn test(
        &self,
        input: &Value,
        executor: &str,
    ) -> ExecutionOperationResult<ApiProviderModelDiscoveryResponse> {
        self.dispatch(self.providers.prepare_test(input, executor)?, executor)
            .await
    }

    pub async fn discover_models(
        &self,
        input: &Value,
        executor: &str,
    ) -> ExecutionOperationResult<ApiProviderModelDiscoveryResponse> {
        self.dispatch(self.providers.prepare_discovery(input, executor)?, executor)
            .await
    }

    async fn dispatch(
        &self,
        prepared: PreparedDiscovery,
        executor: &str,
    ) -> ExecutionOperationResult<ApiProviderModelDiscoveryResponse> {
        match prepared {
            PreparedDiscovery::Answer(answer) => Ok(answer),
            PreparedDiscovery::Request(request) => {
                self.executors
                    .require_executor(executor)?
                    .discover_api_provider_models(request, None)
                    .await
            }
        }
    }
}
