use std::{path::Path, rc::Rc};

use garcon_agent_cursor::CursorAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_interface::{
    host::AgentEnvironmentReader,
    integration::{AgentIntegration, AgentIntegrationClass},
    native_history::AgentHistoryImportRequest,
    resources::ExecutorResult,
    transcript::AgentChatReference,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct UnreadEnvironment;

impl AgentEnvironmentReader for UnreadEnvironment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        panic!("unexpected environment read: {name}");
    }
}

fn create(root: &Path) -> AgentIntegration {
    let mut host = conformance_host("cursor", root).unwrap();
    host.environment = Rc::new(UnreadEnvironment);
    CursorAgentIntegration.create(host)
}

#[test]
fn composes_the_provider_facets_without_reading_environment_during_construction() {
    let root = tempfile::tempdir().unwrap();
    let integration = create(root.path());
    assert_eq!(CursorAgentIntegration.integration_id(), "cursor");
    assert_eq!(CursorAgentIntegration.api_version(), 5);
    assert_eq!(integration.descriptor.id, "cursor");
    assert!(integration.descriptor.supports_project_path_update);
    assert!(integration.project_path_updates.is_some());
    assert!(integration.forking.is_none());
    assert!(integration.auth.is_some());
    assert!(integration.single_query.is_some());
    assert!(integration.commands.is_none());
    assert!(integration.endpoints.is_none());
}

#[tokio::test]
async fn preserves_version_1_settings_and_native_session_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let integration = create(root.path());
    let settings = integration.settings.defaults().unwrap();
    assert_eq!(
        serde_json::to_value(&settings).unwrap(),
        json!({"ownerId": "cursor", "schemaVersion": 1, "values": {}})
    );
    let native = integration
        .native_sessions
        .unwrap()
        .resolve_native_session(AgentHistoryImportRequest {
            chat: AgentChatReference {
                chat_id: "chat-1".into(),
                agent_id: "cursor".into(),
                agent_session_id: Some("session-1".into()),
                project_path: "/repo".into(),
                model: String::new(),
                native_session: None,
                carry_over_revision: String::new(),
                native_seed_receipt: None,
                settings,
            },
            signal: CancellationToken::new(),
        })
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(native).unwrap(),
        json!({
            "ownerId": "cursor",
            "schemaVersion": 1,
            "value": {"path": "!cursor-acp:session-1", "agentSessionId": "session-1"}
        })
    );
}
