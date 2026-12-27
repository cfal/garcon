use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use garcon_contract::{
    api_providers::ApiProtocol,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_types::ChatMessage,
};
use garcon_interface::{
    execution::AgentRunningSession, resources::ExecutorResult, transcript::AgentNativeSessionRef,
};
use serde_json::json;
use tokio::{sync::mpsc, time::timeout};

use super::{
    direct_chat_runtime_base::{DirectChatProtocol, DirectChatRuntimeBase},
    router::{DirectCompatibleRuntime, DirectEndpointRouterConfig, DirectEndpointRouterRuntime},
    runtime_types::*,
};
use garcon_agents_common::execution::runtime_events::{
    AgentRuntimeEvent, ProviderRunOutcome, runtime_operation,
};

pub(super) const SESSION_ID: &str = "10000000-0000-4000-8000-000000000001";

pub(super) async fn start<P: DirectChatProtocol + 'static>(
    runtime: &DirectChatRuntimeBase<P>,
    mut execution: DirectExecutionRequest,
    on_session_activated: Option<SessionActivated>,
    observe: impl Fn(&AgentRuntimeEvent) + 'static,
) -> (DirectStartedSession, Vec<String>, ProviderRunOutcome) {
    let (sender, mut events) = mpsc::unbounded_channel();
    let id = execution.operation.run_id.clone();
    execution.operation = runtime_operation(
        id.clone(),
        Rc::new(move |event| {
            observe(&event);
            sender.send(event).unwrap();
        }),
    );
    let started = runtime
        .start_session(DirectStartRequest {
            execution,
            on_session_activated,
        })
        .await
        .unwrap();
    let (assistant, outcome) = timeout(Duration::from_secs(10), async {
        let mut assistant = Vec::new();
        while let Some(event) = events.recv().await {
            match event {
                AgentRuntimeEvent::Rows { rows } => assistant.extend(rows.into_iter().map(|row| {
                    let ChatMessage::Assistant(message) = row.message else {
                        panic!("expected an assistant row")
                    };
                    message.content
                })),
                AgentRuntimeEvent::RunEnded {
                    run_id, outcome, ..
                } => {
                    assert_eq!(run_id, id);
                    return (assistant, outcome);
                }
                _ => panic!("unexpected Direct runtime event"),
            }
        }
        panic!("run ended without a terminal outcome");
    })
    .await
    .unwrap();
    (started, assistant, outcome)
}

pub(super) fn native_session() -> AgentNativeSessionRef {
    AgentNativeSessionRef {
        owner_id: "direct-test".into(),
        schema_version: 1,
        value: json!({"sessionId":SESSION_ID}).into(),
    }
}

#[derive(Default)]
pub(super) struct Capture {
    pub calls: RefCell<Vec<String>>,
    pub starts: RefCell<Vec<DirectStartRequest>>,
    pub resumes: RefCell<Vec<DirectResumeRequest>>,
    pub fail_start: Cell<bool>,
}

pub(super) struct Runtime {
    pub trace: Rc<Capture>,
    route: String,
}

impl Runtime {
    fn called(&self, call: &str) {
        self.trace
            .calls
            .borrow_mut()
            .push(format!("{}:{call}", self.route));
    }
}

impl DirectCompatibleRuntime for Runtime {
    async fn start_session(
        &self,
        request: DirectStartRequest,
    ) -> ExecutorResult<DirectStartedSession> {
        self.called("start");
        self.trace.starts.borrow_mut().push(request);
        if self.trace.fail_start.replace(false) {
            return Err("replacement failed".into());
        }
        Ok(DirectStartedSession {
            agent_session_id: SESSION_ID.into(),
            native_session: native_session(),
        })
    }

    async fn run_turn(&self, request: DirectResumeRequest) -> ExecutorResult<()> {
        self.called("resume");
        self.trace.resumes.borrow_mut().push(request);
        Ok(())
    }

    fn abort(&self, _: &str) -> bool {
        false
    }
    fn is_running(&self, _: &str) -> bool {
        false
    }
    fn forget_session(&self, id: &str) -> ExecutorResult<()> {
        assert_eq!(id, SESSION_ID);
        self.called("forget");
        Ok(())
    }
    fn get_running_sessions(&self) -> Vec<AgentRunningSession> {
        Vec::new()
    }
    fn start_purge_timer(&self) {
        self.called("purge");
    }
    async fn shutdown(&self) {
        self.called("shutdown");
    }
}

pub(super) fn router(trace: Rc<Capture>) -> DirectEndpointRouterRuntime<Runtime> {
    DirectEndpointRouterRuntime::new(DirectEndpointRouterConfig {
        label: "Direct fixture".into(),
        protocol: ApiProtocol::OpenAiCompatible,
        create_runtime: Box::new(move |endpoint| {
            let route = endpoint.selection.endpoint_id.clone();
            trace.calls.borrow_mut().push(format!("{route}:create"));
            Ok(Runtime {
                trace: trace.clone(),
                route,
            })
        }),
        run_single_query: Box::new(|_, _, _| {
            Box::pin(async { panic!("query reached a rejected runtime") })
        }),
    })
}

pub(super) fn endpoint(id: &str) -> DirectEndpointRuntime {
    DirectEndpointRuntime {
        selection: serde_json::from_value(json!({
            "proxy":{"mode":"inherit"},"apiProviderId":"provider", "endpointId":id, "providerLabel":"Fixture",
            "protocol":"openai-compatible", "baseUrl":"https://fixture.invalid/v1", "model":"model",
            "isLocal":false, "capabilities":null, "headers":{}, "credential":null,
        }))
        .unwrap(),
        credential: None,
        private_headers: Default::default(),
    }
}

pub(super) fn execution_request(endpoint: DirectEndpointRuntime) -> DirectExecutionRequest {
    DirectExecutionRequest {
        chat_id: "chat".into(),
        project_path: "/fixture".into(),
        model: "model".into(),
        permission_mode: PermissionMode::Default,
        thinking_mode: ThinkingMode::None,
        execution_admission: None,
        command: "continue".into(),
        images: None,
        endpoint,
        operation: runtime_operation("run".into(), Rc::new(|_| {})),
    }
}
