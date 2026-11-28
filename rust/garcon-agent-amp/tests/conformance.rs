use garcon_agent_amp::AmpAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    integration::AgentIntegrationClass,
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use tokio::task::LocalSet;

#[tokio::test]
async fn amp_conforms_to_the_integration_contract_and_marks_unrestricted_one_shots() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let class = AmpAgentIntegration;
            let integration = class.create(conformance_host("amp", root.path()).unwrap());
            run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                integration_id: class.integration_id(),
                api_version: class.api_version(),
                integration: &integration,
            })
            .await
            .unwrap();
            assert!(
                integration
                    .single_query
                    .as_ref()
                    .unwrap()
                    .runs_tools_without_permission()
            );
            assert!(integration.steering.is_some());
            assert!(integration.forking.is_none());
        })
        .await;
}
