//! Ports `server/legacy/server-agents/opencode/src/__tests__/integration.test.js`.

use std::{cell::Cell, error::Error, time::Duration};

use futures::FutureExt;
use garcon_interface::host::AgentEnvironmentReader;
use serde_json::{Map, Value};
use tokio::{sync::oneshot, task::spawn_local};

use super::*;
use crate::{
    agents::opencode::{
        instance_lifecycle::{OpenCodeInstance, OpenCodeServer},
        sdk_client::{OpenCodeClient, OpenCodeEnvelopes, OpenCodeRequest},
        sdk_result::OpenCodeSdkResult,
    },
    js::shared_error,
};

#[derive(Default)]
struct Environment(Cell<usize>);

impl AgentEnvironmentReader for Environment {
    fn get(&self, _: &str) -> ExecutorResult<Option<String>> {
        self.0.set(self.0.get() + 1);
        Ok(None)
    }
}

fn chat(settings: AgentSettingsEnvelope) -> AgentChatReference {
    AgentChatReference {
        chat_id: "chat-1".into(),
        agent_id: "opencode".into(),
        agent_session_id: Some("session-1".into()),
        project_path: "/repo".into(),
        model: String::new(),
        native_session: None,
        carry_over_revision: String::new(),
        native_seed_receipt: None,
        settings,
    }
}

#[test]
fn composes_the_provider_facets_without_reading_environment_during_construction() {
    let root = tempfile::tempdir().unwrap();
    let class = OpenCodeAgentIntegration;
    let environment = Rc::new(Environment::default());
    let mut host = conformance_host(class.integration_id(), root.path()).unwrap();
    host.environment = environment.clone();
    let integration = class.create(host);

    assert_eq!(class.integration_id(), "opencode");
    assert_eq!(class.api_version(), 5);
    assert_eq!(integration.descriptor.id, "opencode");
    assert!(integration.native_history_import.is_some());
    assert!(integration.native_sessions.is_some());
    assert!(integration.descriptor.supports_project_path_update);
    assert!(integration.project_path_updates.is_some());
    assert!(integration.forking.is_some());
    assert!(integration.auth.is_some());
    assert!(integration.single_query.is_some());
    assert!(integration.steering.is_some());
    assert!(integration.commands.is_none());
    assert!(integration.endpoints.is_none());
    assert_eq!(environment.0.get(), 0);
}

#[tokio::test]
async fn preserves_version_1_settings_and_native_session_envelopes() {
    let root = tempfile::tempdir().unwrap();
    let class = OpenCodeAgentIntegration;
    let integration = class.create(conformance_host(class.integration_id(), root.path()).unwrap());
    let settings = integration.settings.defaults().unwrap();
    assert_eq!(
        serde_json::to_value(&settings).unwrap(),
        json!({
            "ownerId": "opencode", "schemaVersion": 1, "values": {},
        })
    );
    let native = integration
        .native_sessions
        .unwrap()
        .resolve_native_session(AgentHistoryImportRequest {
            chat: chat(settings),
            signal: CancellationToken::new(),
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(native).unwrap(),
        json!({
            "ownerId": "opencode", "schemaVersion": 1,
            "value": {"path": "!opencode:session-1", "agentSessionId": "session-1"}
        })
    );
}

struct NoHistoryRead(Cell<usize>);

#[async_trait(?Send)]
impl OpenCodeClient for NoHistoryRead {
    async fn request(
        &self,
        _: OpenCodeRequest,
        _: Map<String, Value>,
        _: &AbortSignal,
    ) -> ExecutorResult<OpenCodeSdkResult> {
        self.0.set(self.0.get() + 1);
        Err("cancelled history read must not reach the provider".into())
    }

    async fn global_events(&self, _: &AbortSignal) -> ExecutorResult<OpenCodeEnvelopes> {
        unreachable!("history reads do not subscribe to the event stream");
    }

    fn supports_config_providers(&self) -> bool {
        false
    }
    fn supports_move_session(&self) -> bool {
        false
    }
}

#[tokio::test(start_paused = true)]
async fn cancels_native_history_lease_acquisition_without_cancelling_shared_startup() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let logger = conformance_host("opencode", root.path()).unwrap().logger;
            let (started, starting) = oneshot::channel();
            let (release, held) = oneshot::channel::<Rc<OpenCodeInstance>>();
            let pair = Cell::new(Some((started, held)));
            let runtime = OpenCodeRuntime::new(OpenCodeRuntimeOptions {
                create_instance: Some(Rc::new(move |signal| {
                    let (started, held) = pair.take().unwrap();
                    async move {
                        assert!(started.send(signal).is_ok());
                        Ok(held.await?)
                    }
                    .boxed_local()
                })),
                ..Default::default()
            });
            let caller = AbortSignal::new();
            let evidence = OpenCodeNativeEvidence {
                runtime: runtime.clone(),
                native_sessions: Rc::new(PathNativeSessionCodec::new("opencode")),
                logger,
            };
            let settings = OpenCodeAgentIntegration
                .create(conformance_host("opencode", root.path()).unwrap())
                .settings
                .defaults()
                .unwrap();
            let chat = chat(settings);
            let reading = spawn_local({
                let caller = caller.clone();
                async move { evidence.load_evidence(&chat, caller, false).await }
            });
            let startup_signal = starting.await.unwrap();
            let reason = shared_error("Error", "fork admission cancelled");
            caller.abort(reason.clone());
            let failure = tokio::time::timeout(Duration::from_millis(25), reading)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert_eq!(failure.to_string(), "fork admission cancelled");
            assert!(std::ptr::addr_eq(
                failure.source().unwrap(),
                reason.source().unwrap()
            ));
            assert!(!startup_signal.aborted());
            let client = Rc::new(NoHistoryRead(Cell::new(0)));
            assert!(
                release
                    .send(Rc::new(OpenCodeInstance {
                        client: client.clone(),
                        base_url: None,
                        server: Some(OpenCodeServer {
                            close: Some(Rc::new(|| Ok(()))),
                            termination: None,
                            exit_observed: None
                        }),
                        close: None,
                    }))
                    .is_ok()
            );
            runtime.get_client().await.unwrap();
            assert_eq!(client.0.get(), 0);
            runtime.shutdown().await;
        })
        .await;
}
