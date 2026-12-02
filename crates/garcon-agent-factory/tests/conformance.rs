use garcon_agent_factory::FactoryAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    integration::AgentIntegrationClass,
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use tokio::task::LocalSet;

#[tokio::test]
async fn factory_conforms_to_the_agent_integration_contract() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let class = FactoryAgentIntegration;
            let integration = class.create(conformance_host("factory", root.path()).unwrap());
            run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                integration_id: class.integration_id(),
                api_version: class.api_version(),
                integration: &integration,
            })
            .await
            .unwrap();
            assert!(integration.native_activity.is_some());
            assert!(integration.native_history_import.is_some());
            assert!(integration.legacy_history_import.is_some());
            assert!(integration.single_query.is_some());
            assert!(integration.forking.is_none());
            assert!(integration.steering.is_none());
        })
        .await;
}
