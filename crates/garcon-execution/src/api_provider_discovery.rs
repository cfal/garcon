use std::rc::Rc;

use garcon_contract::api_providers::ApiProviderModelDiscoveryResponse;
use garcon_interface::execution_runtime::{
    ApiProviderDiscoveryCredential, ApiProviderDiscoveryRequest,
};
use garcon_stores::api_providers::service::{
    ApiProviderService, PreparedDiscovery, PreparedDiscoveryCredential, PreparedDiscoveryRequest,
};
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
        let PreparedDiscoveryRequest { target, credential } = match prepared {
            PreparedDiscovery::Answer(answer) => return Ok(answer),
            PreparedDiscovery::Request(request) => request,
        };
        let runtime = self.executors.require_executor(executor)?;
        let saved = match &credential {
            PreparedDiscoveryCredential::Saved(reference) => {
                Some(self.providers.saved_probe(executor, reference))
            }
            PreparedDiscoveryCredential::None | PreparedDiscoveryCredential::Draft(_) => None,
        };
        let (credential, _grant) = match credential {
            PreparedDiscoveryCredential::None => (ApiProviderDiscoveryCredential::None, None),
            PreparedDiscoveryCredential::Saved(reference) => {
                (ApiProviderDiscoveryCredential::Saved { reference }, None)
            }
            PreparedDiscoveryCredential::Draft(key) => {
                let grant = self
                    .executors
                    .grant_discovery_credential(executor, &target, key)?;
                (
                    ApiProviderDiscoveryCredential::Draft {
                        grant: grant.id().to_owned(),
                    },
                    Some(grant),
                )
            }
        };
        let reply = runtime
            .discover_api_provider_models(ApiProviderDiscoveryRequest { target, credential }, None)
            .await;
        if let Some(probe) = saved {
            self.providers.assert_probe_current(&probe)?;
        }
        reply
    }
}
