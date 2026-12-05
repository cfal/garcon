use std::{future::Future, rc::Rc};

use garcon_contract::api_providers::ApiProviderModelDiscoveryResponse;
use garcon_executor_facade::OwnedExecutorError;
use garcon_interface::{
    execution_runtime::{ApiProviderDiscoveryRequest, ExecutionRuntimeApi},
    resources::{ExecutorCallOptions, ExecutorResult},
};

use super::{
    LocalIsland,
    request::{Lane, Operation},
};

impl LocalIsland {
    // Model discovery stays Local-only until the catalog family is lifted.
    pub fn discover_api_provider_models(
        &self,
        request: ApiProviderDiscoveryRequest,
        options: Option<ExecutorCallOptions>,
    ) -> impl Future<Output = Result<ApiProviderModelDiscoveryResponse, OwnedExecutorError>>
    + Send
    + 'static
    + use<> {
        let backend = self.backend.clone();
        async move { backend.call(DiscoverModels(request, options)).await }
    }
}

struct DiscoverModels(ApiProviderDiscoveryRequest, Option<ExecutorCallOptions>);

impl Operation for DiscoverModels {
    const LANE: Lane = Lane::Work;
    type Output = ApiProviderModelDiscoveryResponse;

    async fn run(self, api: Rc<dyn ExecutionRuntimeApi>) -> ExecutorResult<Self::Output> {
        api.discover_api_provider_models(self.0, self.1).await
    }
}
