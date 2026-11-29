use std::rc::Rc;

use garcon_agent_codex::CodexAgentIntegration;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_contract::{agent_integration::AgentSettingsEnvelope, chat_modes::ThinkingMode};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentEnvironmentReader,
    integration::AgentIntegrationClass,
    resources::ExecutorResult,
    services::{
        AgentCatalogRequest, AgentSingleQueryRequest, AgentTranslateLegacyNativeSessionRequest,
    },
    testing::{AgentIntegrationConformanceOptions, run_agent_integration_conformance},
};
use serde_json::json;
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

#[tokio::test]
async fn defaults_new_and_generated_codex_work_to_gpt_6_sol() {
    let root = tempfile::tempdir().unwrap();
    let integration = CodexAgentIntegration.create(conformance_host("codex", root.path()).unwrap());
    let snapshot = integration
        .catalog
        .snapshot(AgentCatalogRequest {
            strict: false,
            require_native_discovery: None,
            signal: CancellationToken::new(),
            timeout_ms: None,
            dispatch_deadline: None,
        })
        .await
        .unwrap();
    assert_eq!(snapshot.default_model, "gpt-6-sol");
    assert_eq!(
        serde_json::to_value(snapshot.generation).unwrap(),
        json!({
            "priority": 30, "model": "gpt-6-sol",
        })
    );
    assert!(snapshot.models.into_iter().any(|model| {
        serde_json::to_value(model).unwrap()
            == json!({
                "value": "gpt-6.1-terra", "label": "GPT-6.1-Terra", "supportsImages": true,
            })
    }));
}

#[tokio::test]
async fn preserves_version_1_settings_and_native_session_migration_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let integration = CodexAgentIntegration.create(conformance_host("codex", root.path()).unwrap());
    let defaults = integration.settings.defaults().unwrap();
    assert_eq!(
        serde_json::to_value(&defaults).unwrap(),
        json!({
            "ownerId": "codex", "schemaVersion": 1, "values": {"speed": "standard"},
        })
    );
    let parsed = integration
        .settings
        .parse(AgentSettingsEnvelope {
            values: json!({}).into(),
            ..defaults.clone()
        })
        .unwrap();
    assert_eq!(parsed.values.as_value(), &json!({}));
    let error = integration
        .settings
        .apply_patch(
            defaults.clone(),
            [("speed".to_owned(), json!("turbo").into())].into(),
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Invalid value for setting speed")
    );

    let settings = integration
        .settings
        .apply_patch(
            defaults,
            [("speed".to_owned(), json!("ultrafast").into())].into(),
        )
        .unwrap();
    let error = integration
        .single_query
        .unwrap()
        .run(AgentSingleQueryRequest {
            prompt: "Synthetic prompt".to_owned(),
            model: "gpt-6-sol".to_owned(),
            thinking_mode: ThinkingMode::Ultra,
            timeout_ms: None,
            settings,
            endpoint: None,
            signal: CancellationToken::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<AgentIntegrationError>().unwrap().code,
        AgentIntegrationErrorCode::INVALID_SETTINGS
    );

    let path = root
        .path()
        .join("codex-session.jsonl")
        .to_str()
        .unwrap()
        .to_owned();
    let native = integration
        .migration
        .translate_legacy_native_session(AgentTranslateLegacyNativeSessionRequest {
            chat_id: "chat-1".to_owned(),
            project_path: root.path().to_str().unwrap().to_owned(),
            model: "gpt-5.4".to_owned(),
            agent_session_id: Some("thread-1".to_owned()),
            legacy_native_path: Some(path.clone()),
            legacy_values: [("modelEndpointId".to_owned(), json!("endpoint-1").into())].into(),
            signal: CancellationToken::new(),
        })
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(native).unwrap(),
        json!({
            "ownerId": "codex",
            "schemaVersion": 1,
            "value": {"path": path, "agentSessionId": "thread-1", "modelEndpointId": "endpoint-1"},
        })
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reports_a_stalled_authentication_probe_as_a_retryable_single_query_timeout() {
    use std::os::unix::fs::PermissionsExt;
    use tokio::{fs, process::Command};

    const CHILD_ROOT: &str = "GARCON_TEST_STALLED_CODEX_ROOT";
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("codex");
        fs::write(
            &cli,
            "#!/bin/sh\n[ \"$1 $2\" = 'login status' ] || exit 1\nexec sleep 12\n",
        )
        .await
        .unwrap();
        fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755))
            .await
            .unwrap();
        // The child gets its own CLI override without mutating this process's environment.
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "reports_a_stalled_authentication_probe_as_a_retryable_single_query_timeout",
                "--test-threads=1",
            ])
            .env(CHILD_ROOT, root.path())
            .env("GARCON_CODEX_CLI", &cli)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    };

    struct IsolatedEnvironment(String);

    impl AgentEnvironmentReader for IsolatedEnvironment {
        fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
            Ok((name == "CODEX_HOME").then(|| self.0.clone()))
        }
    }

    LocalSet::new()
        .run_until(async {
            let root = std::path::Path::new(&root);
            let mut host = conformance_host("codex", root).unwrap();
            host.environment = Rc::new(IsolatedEnvironment(root.to_str().unwrap().to_owned()));
            let integration = CodexAgentIntegration.create(host);
            let error = integration
                .single_query
                .unwrap()
                .run(AgentSingleQueryRequest {
                    prompt: "Synthetic prompt".to_owned(),
                    model: "gpt-6-sol".to_owned(),
                    thinking_mode: ThinkingMode::Ultra,
                    timeout_ms: None,
                    settings: integration.settings.defaults().unwrap(),
                    endpoint: None,
                    signal: CancellationToken::new(),
                })
                .await
                .unwrap_err();
            let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
            assert_eq!(error.code, AgentIntegrationErrorCode::TIMEOUT);
            assert_eq!(
                error.message,
                "Codex authentication check timed out after 10000ms."
            );
            assert!(error.retryable);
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
