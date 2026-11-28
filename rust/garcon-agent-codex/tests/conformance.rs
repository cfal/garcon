use std::rc::Rc;

use garcon_agent_codex::CodexAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    host::AgentEnvironmentReader,
    integration::AgentIntegrationClass,
    resources::ExecutorResult,
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn codex_conforms_to_the_agent_integration_contract() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let class = CodexAgentIntegration;
            let integration = class.create(conformance_host("codex", root.path()).unwrap());
            run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                integration_id: class.integration_id(),
                api_version: class.api_version(),
                integration: &integration,
            })
            .await
            .unwrap();
            assert!(integration.legacy_history_import.is_some());
            assert!(integration.native_history_import.is_some());
            assert!(integration.native_activity.is_some());
            assert!(integration.native_sessions.is_some());
            assert!(integration.forking.is_some());
            assert!(integration.compaction.is_some());
            assert!(integration.single_query.is_some());
            assert!(integration.steering.is_some());
            assert!(integration.project_path_updates.is_none());
            let login = integration.auth.as_ref().unwrap().login_capabilities();
            assert!(login.launch_login.is_some());
            assert!(login.login_status.is_some());
            assert!(login.complete_login.is_none());
        })
        .await;
}

#[tokio::test]
async fn codex_defers_environment_errors_to_the_operation_that_needs_the_value() {
    struct UnavailableEnvironment;

    impl AgentEnvironmentReader for UnavailableEnvironment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            if name == "CODEX_HOME" {
                return Err("Synthetic Codex state directory read failed".into());
            }
            Ok(None)
        }
    }

    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let mut host = conformance_host("codex", root.path()).unwrap();
            host.environment = Rc::new(UnavailableEnvironment);
            let integration = CodexAgentIntegration.create(host);
            let commands = integration.commands.unwrap();
            for _ in 0..2 {
                let error = commands
                    .discover(root.path().to_str().unwrap(), CancellationToken::new())
                    .await
                    .unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "Synthetic Codex state directory read failed"
                );
            }
        })
        .await;
}

#[test]
fn live_codex_execution_does_not_read_complete_native_history() {
    for source in [
        include_str!("../src/app_server/runtime/managed.rs"),
        include_str!("../src/app_server/runtime/managed/resume.rs"),
        include_str!("../src/app_server/runtime/turn_events.rs"),
        include_str!("../src/app_server/turn_item_ledger.rs"),
    ] {
        assert!(!source.contains("history_loader"));
        assert!(!source.contains("history_source"));
        assert!(!source.contains("load_codex_chat_messages"));
    }
}
