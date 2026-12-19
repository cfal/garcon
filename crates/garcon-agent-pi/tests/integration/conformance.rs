use std::{cell::Cell, rc::Rc};

use futures::TryStreamExt;
use garcon_agent_pi::{PiAgentIntegration, config::create_pi_config};
use garcon_interface::integration::AgentIntegrationDefinition;
use garcon_interface::testing::{
    AgentIntegrationConformanceOptions, run_agent_integration_conformance,
};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    host::AgentEnvironmentReader,
    integration::AgentIntegration,
    native_history::AgentHistoryImportRequest,
    resources::ExecutorResult,
    transcript::{AgentChatReference, AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use garcon_js::json::Opaque;
use garcon_test_doubles::conformance_host;
use serde_json::json;
use tokio::task::LocalSet;

#[tokio::test]
async fn pi_conforms_to_the_agent_integration_contract() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let definition = PiAgentIntegration;
            let integration = definition.create(conformance_host("pi", root.path()).unwrap());
            run_agent_integration_conformance(AgentIntegrationConformanceOptions {
                integration_id: definition.integration_id(),
                integration: &integration,
            })
            .await
            .unwrap();
            assert!(integration.native_history_import.is_some());
            assert!(integration.single_query.is_some());
            assert!(integration.steering.is_some());
            assert!(integration.forking.is_none());
        })
        .await;
}

use garcon_test_doubles::TestEnvironment;

#[test]
fn keeps_relative_executable_overrides_anchored_to_the_executor_across_child_working_directories() {
    let cwd = std::env::current_dir().unwrap();
    for key in ["GARCON_PI_BINARY", "PI_BINARY"] {
        let config = create_pi_config(Rc::new(TestEnvironment::new([(
            key,
            "./tools/selected pi",
        )])));
        assert_eq!(
            config.binary().unwrap(),
            cwd.join("tools").join("selected pi").to_str().unwrap()
        );
    }
    let config = create_pi_config(Rc::new(TestEnvironment::new([("PI_BINARY", "pi-preview")])));
    assert_eq!(config.binary().unwrap(), "pi-preview");
}

#[derive(Default)]
struct ObservedEnvironment {
    session_dir: Option<String>,
    reads: Cell<usize>,
}

impl AgentEnvironmentReader for ObservedEnvironment {
    fn get(&self, name: &str) -> ExecutorResult<Option<String>> {
        self.reads.set(self.reads.get() + 1);
        Ok(if name == "PI_CODING_AGENT_SESSION_DIR" {
            self.session_dir.clone()
        } else {
            None
        })
    }
}

#[test]
fn composes_the_provider_facets_without_reading_environment_during_construction() {
    let directory = tempfile::tempdir().unwrap();
    let reads = Rc::new(ObservedEnvironment::default());
    let mut host = conformance_host("pi", directory.path()).unwrap();
    host.environment = reads.clone();
    let definition = PiAgentIntegration;
    let integration = definition.create(host);
    assert_eq!(definition.integration_id(), "pi");
    assert_eq!(integration.descriptor.id, "pi");
    assert!(integration.descriptor.supports_project_path_update);
    assert!(
        integration
            .descriptor
            .requires_native_path_for_project_path_update
    );
    assert!(integration.project_path_updates.is_some());
    assert!(integration.forking.is_none());
    assert!(integration.auth.is_some());
    assert!(integration.single_query.is_some());
    assert!(integration.steering.is_some());
    assert!(integration.commands.is_none());
    assert!(integration.endpoints.is_none());
    assert_eq!(reads.reads.get(), 0);
}

fn chat(integration: &AgentIntegration, project: &str) -> AgentHistoryImportRequest {
    AgentHistoryImportRequest {
        chat: AgentChatReference {
            chat_id: "synthetic-chat".into(),
            agent_id: "pi".into(),
            agent_session_id: None,
            project_path: project.into(),
            model: "provider/model".into(),
            native_session: None,
            carry_over_revision: String::new(),
            native_seed_receipt: None,
            settings: integration.settings.defaults().unwrap(),
        },
        signal: Default::default(),
    }
}

#[tokio::test]
async fn preserves_version_1_settings_and_stable_real_native_session_envelopes() {
    let directory = tempfile::tempdir().unwrap();
    let integration = PiAgentIntegration.create(conformance_host("pi", directory.path()).unwrap());
    let native_path = directory.path().join("pi-session.jsonl");
    let reference = AgentNativeSessionRef {
        owner_id: "pi".into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"path":native_path, "agentSessionId":"session-1"})),
    };
    let mut request = chat(&integration, directory.path().to_str().unwrap());
    request.chat.agent_session_id = Some("session-1".into());
    request.chat.native_session = Some(reference.clone());
    assert_eq!(
        serde_json::to_value(&request.chat.settings).unwrap(),
        json!({"ownerId":"pi", "schemaVersion":1, "values":{}})
    );
    assert_eq!(
        integration
            .native_sessions
            .as_ref()
            .unwrap()
            .resolve_native_session(request)
            .await
            .unwrap(),
        Some(reference),
    );
}

#[tokio::test]
async fn checks_the_pi_header_and_rediscovers_a_moved_session_before_reporting_loss() {
    use garcon_interface::native_history::NativeSessionAvailability::{Missing, Present, Unknown};

    let root = tempfile::tempdir().unwrap();
    let project = root.path().to_str().unwrap();
    let mut host = conformance_host("pi", root.path()).unwrap();
    host.environment = Rc::new(ObservedEnvironment {
        session_dir: Some(project.into()),
        ..Default::default()
    });
    let integration = PiAgentIntegration.create(host);
    let probe = integration.native_availability.as_ref().unwrap();
    let bound = |path: &str| {
        let mut request = chat(&integration, project);
        request.chat.agent_session_id = Some("session-1".into());
        request.chat.native_session = Some(AgentNativeSessionRef {
            owner_id: "pi".into(),
            schema_version: 1,
            value: json!({"path": path, "agentSessionId": "session-1"}).into(),
        });
        request
    };
    let availability = async |request: &AgentHistoryImportRequest| {
        probe.availability(request.clone()).await.unwrap()
    };

    let unbound = chat(&integration, project);
    let relative = bound("session.jsonl");
    let artificial = bound("!pi:session-1");
    assert_eq!(availability(&unbound).await, Unknown);
    assert_eq!(availability(&relative).await, Unknown);
    assert_eq!(availability(&artificial).await, Missing);

    let path = root.path().join("session.jsonl");
    let recorded = bound(path.to_str().unwrap());
    assert_eq!(availability(&recorded).await, Missing);
    tokio::fs::write(&path, "unreadable\n").await.unwrap();
    assert_eq!(availability(&recorded).await, Unknown);
    let header = json!({"type": "session", "id": "session-1", "cwd": project});
    tokio::fs::write(&path, format!("{header}\n"))
        .await
        .unwrap();
    assert_eq!(availability(&recorded).await, Present);

    let moved = root.path().join("renamed.jsonl");
    tokio::fs::rename(&path, &moved).await.unwrap();
    assert_eq!(availability(&recorded).await, Present);
    assert_eq!(availability(&artificial).await, Present);

    #[cfg(unix)]
    {
        tokio::fs::symlink(&moved, &path).await.unwrap();
        assert_eq!(availability(&recorded).await, Unknown);
        tokio::fs::remove_file(&path).await.unwrap();
    }
    tokio::fs::write(&path, r#"{"type":"session","id":"other"}"#)
        .await
        .unwrap();
    assert_eq!(availability(&recorded).await, Unknown);
    let mut mismatched = recorded;
    mismatched.chat.agent_session_id = Some("other".into());
    assert_eq!(availability(&mismatched).await, Unknown);

    mismatched.signal.cancel();
    assert!(probe.availability(mismatched).await.is_err());
}

#[tokio::test]
async fn distinguishes_an_unbound_chat_from_an_unresolved_native_id_on_binding_and_import() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().to_str().unwrap();
    let mut host = conformance_host("pi", directory.path()).unwrap();
    host.environment = Rc::new(ObservedEnvironment {
        session_dir: Some(path.into()),
        ..Default::default()
    });
    let integration = PiAgentIntegration.create(host);
    let mut request = chat(&integration, path);
    let sessions = integration.native_sessions.as_ref().unwrap();
    assert_eq!(
        sessions
            .resolve_native_session(request.clone())
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        sessions.describe_source(request.clone()).await.unwrap(),
        None
    );
    request.chat.agent_session_id = Some("session-1".into());
    let reference = sessions
        .resolve_native_session(request.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(reference).unwrap(),
        json!({
            "ownerId":"pi", "schemaVersion":1,
            "value":{"path":"!pi:session-1", "agentSessionId":"session-1"},
        })
    );
    assert_eq!(
        sessions.describe_source(request.clone()).await.unwrap(),
        Some(AgentTranscriptSourceLocation::ProviderReference {
            value: "session-1".into()
        })
    );
    let error = integration
        .native_history_import
        .as_ref()
        .unwrap()
        .load(request.clone(), None)
        .try_concat()
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<AgentIntegrationError>().unwrap().code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
}
