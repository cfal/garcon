use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

use async_trait::async_trait;
use garcon_base::{
    errors::error_metadata,
    executor_disconnect::{ExecutorSessionLostError, as_agent_call_error},
    log::create_logger,
    unhandled_rejection_policy::install_unhandled_rejection_policy,
};
use garcon_cases::{CaseError, replay, text, unknown};
use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_transient_feed::ChatTransientControlAction, executors::AgentExecutionTarget,
};
use garcon_execution::{
    agent_registry::{AgentRegistry, AgentRegistryOptions},
    directory::{AgentDirectory, ExecutionIntegrationDirectory},
    runtime_router::{
        AgentRuntimeRouter, AgentRuntimeRouterOptions, RouterPermissionClaim, RoutingChat,
        RuntimeRouterChats, RuntimeRouterIntegrations, RuntimeRouterLedger,
    },
    session_types::{AgentSteerOptions, PersistedChatExecutionConfig},
    types::ExecutionOperationResult,
};
use garcon_interface::{
    errors::{AgentCallError, AgentDeliveryOutcome},
    integration::AgentIntegration,
    producer::{AgentPermissionRespondRequest, AgentPermissions},
    resources::{
        AgentPermissionResponseKind, AgentPermissionResponseRef, AgentResourceRef,
        AgentResourceScope, ExecutorCallOptions,
    },
    services::{
        AgentCommands, AgentSteerRequest, AgentSteerResult, AgentSteerTarget,
        AgentSteerTargetRequest, AgentSteering,
    },
};
use garcon_js::OptionalNullable;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, oneshot},
    task::LocalSet,
};

const CHAT: &str = "chat-1";
const OCCURRENCE: &str = "incarnation-1";
const REMOTE: &str = "executor-a";

#[path = "runtime_router_control/permissions.rs"]
mod permissions;

fn wire(value: &impl Serialize) -> Value {
    garcon_js::json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
}

fn decision() -> PermissionDecisionPayload {
    PermissionDecisionPayload {
        allow: true,
        always_allow: None,
        response: None,
    }
}

fn control() -> ChatTransientControlAction {
    ChatTransientControlAction {
        server_instance_id: "server-1".into(),
        chat_id: CHAT.into(),
        run_id: "run-1".into(),
        permission_occurrence_id: OCCURRENCE.into(),
    }
}

fn outcome<T: Serialize>(result: ExecutionOperationResult<T>) -> Value {
    match result {
        Ok(value) => wire(&value),
        Err(error) => json!({
            "error":error.to_string(),
            "code":error_metadata(error.as_ref()).code,
            "outcome":as_agent_call_error(error.as_ref()).map(|error| error.outcome.as_str()),
        }),
    }
}

type Effects = Rc<RefCell<Vec<Value>>>;

struct Ports {
    mode: String,
    cleanup_error: std::cell::Cell<bool>,
    effects: Effects,
    pending: RefCell<Option<oneshot::Receiver<()>>>,
    claim_done: Rc<Notify>,
    response_started: Notify,
    response_scopes: RefCell<Vec<AgentPermissionResponseRef>>,
}

impl Ports {
    fn push(&self, event: Value) {
        self.effects.borrow_mut().push(event);
    }
}

impl RuntimeRouterChats for Ports {
    fn get_chat(&self, _: &str) -> Option<RoutingChat> {
        (self.mode != "missing-chat").then(|| RoutingChat {
            agent_id: "test".into(),
            native_session: None,
            agent_session_id: (self.mode != "no-session").then(|| "session-1".into()),
            execution: PersistedChatExecutionConfig {
                executor_id: OptionalNullable::some(REMOTE.into()),
                project_path: Some("/repo".into()),
                model: Some("model".into()),
                ..PersistedChatExecutionConfig::default()
            },
        })
    }
}

#[async_trait(?Send)]
impl AgentPermissions for Ports {
    async fn respond(
        &self,
        request: AgentPermissionRespondRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutionOperationResult<()> {
        self.push(json!([
            "respond",
            request.response.id,
            request.response.scope.executor_id,
            wire(&request.decision),
            options.and_then(|options| options.dispatch_deadline)
        ]));
        self.response_started.notify_one();
        self.response_scopes.borrow_mut().push(request.response);
        let pending = self.pending.borrow_mut().take();
        if let Some(pending) = pending {
            pending.await?;
        }
        let outcome = match self.mode.as_str() {
            "lost" => {
                return Err(ExecutorSessionLostError::new(
                    AgentDeliveryOutcome::NotDispatched,
                    "Connection lost",
                )
                .into());
            }
            "not-dispatched" => AgentDeliveryOutcome::NotDispatched,
            "retry"
                if self
                    .effects
                    .borrow()
                    .iter()
                    .filter(|event| event[0] == "respond")
                    .count()
                    == 1 =>
            {
                AgentDeliveryOutcome::NotDispatched
            }
            "rejected" => AgentDeliveryOutcome::Rejected,
            "unknown" => AgentDeliveryOutcome::Unknown,
            "untyped-error" => return Err("Interrupted response".into()),
            _ => return Ok(()),
        };
        Err(AgentCallError::new(outcome, "Provider failure").into())
    }
}

#[async_trait(?Send)]
impl AgentSteering for Ports {
    async fn capture_target(
        &self,
        _: AgentSteerTargetRequest,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutionOperationResult<Option<AgentSteerTarget>> {
        unreachable!("this trace drives a captured target")
    }
    async fn steer(
        &self,
        request: AgentSteerRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutionOperationResult<AgentSteerResult> {
        self.push(json!([
            "steer",
            request.chat_id,
            request.project_path,
            request.agent_session_id,
            request.input,
            request.client_message_id,
            options.and_then(|options| options.dispatch_deadline)
        ]));
        if self.mode == "lost" {
            return Err(ExecutorSessionLostError::new(
                AgentDeliveryOutcome::Unknown,
                "Connection lost",
            )
            .into());
        }
        Ok(AgentSteerResult::Accepted)
    }
}

struct Directory(Rc<Ports>);

impl RuntimeRouterIntegrations for Directory {
    fn permissions(
        &self,
        agent: &str,
        executor: Option<&str>,
    ) -> ExecutionOperationResult<Rc<dyn AgentPermissions>> {
        self.0.push(json!(["require", agent, executor]));
        if self.0.mode == "lookup-failure" {
            return Err(std::io::Error::other("Executor unavailable").into());
        }
        Ok(self.0.clone())
    }
    fn steering(
        &self,
        agent: &str,
        executor: Option<&str>,
    ) -> ExecutionOperationResult<Option<Rc<dyn AgentSteering>>> {
        self.0.push(json!(["require", agent, executor]));
        Ok((self.0.mode != "unsupported").then(|| self.0.clone() as Rc<dyn AgentSteering>))
    }
    fn local_agent_ids(&self) -> ExecutionOperationResult<Vec<String>> {
        Ok(vec!["test".into(), "other".into()])
    }
    fn find_commands(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> ExecutionOperationResult<Option<Rc<dyn AgentCommands>>> {
        Ok(None)
    }
}

struct Claim {
    response: AgentPermissionResponseRef,
    effects: Effects,
    done: Rc<Notify>,
    cleanup_error: bool,
}

impl Claim {
    fn cleanup_result(&self) -> ExecutionOperationResult<()> {
        if self.cleanup_error {
            return Err("Synthetic cleanup failure".into());
        }
        Ok(())
    }
}

impl RouterPermissionClaim for Claim {
    fn response(&self) -> &AgentPermissionResponseRef {
        &self.response
    }
    fn abandon(self: Box<Self>) -> ExecutionOperationResult<()> {
        self.effects
            .borrow_mut()
            .push(json!(["abandon", self.response.id]));
        self.done.notify_one();
        self.cleanup_result()
    }
    fn retire(self: Box<Self>) -> ExecutionOperationResult<()> {
        self.effects
            .borrow_mut()
            .push(json!(["retire", self.response.id]));
        self.done.notify_one();
        self.cleanup_result()
    }
    fn complete(
        self: Box<Self>,
        decision: PermissionDecisionPayload,
    ) -> ExecutionOperationResult<()> {
        self.effects
            .borrow_mut()
            .push(json!(["complete", self.response.id, wire(&decision)]));
        self.done.notify_one();
        Ok(())
    }
}

impl RuntimeRouterLedger for Ports {
    fn active_chat_ids(&self) -> Vec<String> {
        match self.mode.as_str() {
            "running" => vec![CHAT.into()],
            "several-running" => vec!["chat-3".into(), CHAT.into(), "chat-2".into()],
            _ => Vec::new(),
        }
    }
    fn is_run_active(&self, chat: &str) -> bool {
        self.mode == "running" && chat == CHAT
    }
    fn active_run_id(&self, _: &str) -> Option<String> {
        None
    }
    fn open_producer(
        &self,
        _: &str,
        _: &str,
    ) -> ExecutionOperationResult<Rc<garcon_ledger::producer_lease::ProducerLease>> {
        Err("unexpected producer open".into())
    }
    fn begin_run(&self, _: &str, _: &str) -> ExecutionOperationResult<String> {
        Err("unexpected run".into())
    }
    fn publish_run_hook(
        &self,
        _: &str,
        _: &garcon_ledger::producer_lease::ProducerLease,
        _: &str,
        _: garcon_execution::chat_owner::ProducerHookKind,
        _: garcon_execution::chat_owner::ProducerHook,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected producer run hook".into())
    }
    fn publish_producer_gap(
        &self,
        _: &str,
        _: &garcon_ledger::producer_lease::ProducerLease,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected producer gap".into())
    }
    fn interrupt_run(
        &self,
        _: &str,
        _: garcon_execution::chat_owner::StopPosition,
    ) -> garcon_execution::types::LocalExecutionFuture<
        'static,
        garcon_execution::chat_owner::OwnerStop,
    > {
        Box::pin(async { Err("unexpected interruption".into()) })
    }
    fn fail_run(
        &self,
        _: &str,
        _: &str,
        _: garcon_execution::chat_owner::ProducerFailureSource,
        _: garcon_interface::producer::AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected run failure".into())
    }
    fn fail_producer_binding(
        &self,
        _: &str,
        _: &garcon_ledger::producer_lease::ProducerLease,
        _: Option<(String, garcon_interface::producer::AgentRunFailureDetail)>,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected producer binding failure".into())
    }
    fn claim_permission_resolution(
        &self,
        control: &ChatTransientControlAction,
    ) -> ExecutionOperationResult<Box<dyn RouterPermissionClaim>> {
        self.push(json!(["claim", control.permission_occurrence_id]));
        Ok(Box::new(Claim {
            effects: self.effects.clone(),
            done: self.claim_done.clone(),
            cleanup_error: self.cleanup_error.get(),
            response: AgentResourceRef {
                id: control.permission_occurrence_id.clone(),
                kind: AgentPermissionResponseKind::PermissionResponse,
                scope: AgentResourceScope {
                    executor_id: if self.mode == "wrong-target" {
                        "executor-b"
                    } else {
                        REMOTE
                    }
                    .into(),
                    instance_id: "test-instance".into(),
                    integration_id: "test".into(),
                },
            },
        }))
    }
    fn take_prepared_input(&self, chat: &str, message: &str) -> ExecutionOperationResult<()> {
        self.push(json!(["take", chat, message]));
        Ok(())
    }
}

fn router_options(mode: &str) -> (AgentRuntimeRouterOptions, Rc<Ports>) {
    let ports = Rc::new(Ports {
        mode: mode.into(),
        cleanup_error: Default::default(),
        effects: Rc::default(),
        pending: RefCell::default(),
        claim_done: Rc::default(),
        response_started: Notify::new(),
        response_scopes: RefCell::default(),
    });
    let options = AgentRuntimeRouterOptions {
        registry: ports.clone(),
        directory: Rc::new(Directory(ports.clone())),
        ledger: ports.clone(),
        unhandled_rejections: Rc::new(install_unhandled_rejection_policy(Rc::new(create_logger(
            "test",
        )))),
    };
    (options, ports)
}

fn fixture(mode: &str) -> (AgentRuntimeRouter, Rc<Ports>) {
    let (options, ports) = router_options(mode);
    (AgentRuntimeRouter::new(options), ports)
}

async fn permission_trace(mode: &str) -> Value {
    let (router, ports) = fixture(mode);
    let mut control = control();
    if mode == "wrong-occurrence" {
        control.permission_occurrence_id = "other".into();
    }
    let occurrence = if mode == "empty-occurrence" {
        ""
    } else {
        OCCURRENCE
    };
    let value = outcome(
        router
            .resolve_permission(CHAT, occurrence, decision(), &control, 1000.0)
            .await,
    );
    json!({"value":value,"effects":&*ports.effects.borrow()})
}

async fn steer_trace(mode: &str) -> Value {
    let (router, ports) = fixture(mode);
    let options = AgentSteerOptions {
        question_reply: None,
        client_request_id: "request".into(),
        client_message_id: "message".into(),
        transcript_view_id: "view".into(),
    };
    let value = outcome(
        router
            .steer_input(
                CHAT,
                "content",
                &options,
                None,
                Box::new(|| {
                    Box::pin(async {
                        ports.push(json!(["prepare"]));
                        if mode == "blocked" {
                            Err(std::io::Error::other("Target changed").into())
                        } else {
                            Ok(())
                        }
                    })
                }),
                Some(1234.0),
            )
            .await,
    );
    json!({"value":value,"effects":&*ports.effects.borrow()})
}

struct NoTranscriptSource;

impl ExecutionIntegrationDirectory for NoTranscriptSource {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Err("transcript source is not read by the running projection".into())
    }

    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        None
    }

    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Ok(vec![])
    }

    fn is_ready(&self, _: &str) -> bool {
        false
    }
}

fn registry_with_running_fixture(mode: &str) -> AgentRegistry {
    let (runtime, _) = router_options(mode);
    AgentRegistry::new(AgentRegistryOptions {
        runtime,
        directory: Rc::new(AgentDirectory::new(Rc::new(NoTranscriptSource))),
        ownership_transfer_pending: Rc::new(|_| false),
        get_carry_over_revision: Rc::new(|_| "frozen-revision".into()),
        logger: Rc::new(create_logger("test")),
    })
}

fn running_trace(active: bool) -> Value {
    let registry = registry_with_running_fixture(if active { "running" } else { "idle" });
    json!({
        "chat":registry.is_chat_running(CHAT),
        "agent":registry.is_agent_session_running("test",Some("session-1"),Some(REMOTE)),
        "local":registry.is_agent_session_running("test",Some("session-1"),None),
        "missing":registry.is_agent_session_running("test",Some(""),Some(REMOTE)),
        "sessions":registry.get_running_sessions().unwrap(),
        "chats":registry.get_running_chat_ids_snapshot(),
        "count":registry.get_running_session_count(),
    })
}

#[test]
fn registry_snapshot_is_sorted_and_not_filtered_by_chat_lookup() {
    let registry = registry_with_running_fixture("several-running");
    let mut chats = registry.get_running_chat_ids_snapshot();
    assert_eq!(chats, [CHAT, "chat-2", "chat-3"]);
    chats.clear();
    assert_eq!(
        registry.get_running_chat_ids_snapshot(),
        [CHAT, "chat-2", "chat-3"]
    );
}

#[test]
fn runtime_router_control_recordings() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases/runtime-router-control");
    replay(dir, |name, args| {
        let variant = || {
            text(name, args.first())?
                .ok_or_else(|| CaseError::undeliverable("expected runtime router scenario"))
        };
        Ok(match name {
            "routerPermissionTrace" => runtime.block_on(permission_trace(variant()?)),
            "routerSteerTrace" => runtime.block_on(steer_trace(variant()?)),
            "routerRunningTrace" => running_trace(
                unknown(name, args.first())?
                    .as_bool()
                    .ok_or_else(|| CaseError::undeliverable("expected running boolean"))?,
            ),
            _ => return Err(CaseError::unhandled(name)),
        })
    });
}

#[tokio::test]
async fn definite_session_loss_abandons_the_claim_for_retry() {
    let trace = permission_trace("lost").await;
    assert_eq!(trace["value"]["outcome"], "not-dispatched");
    assert_eq!(trace["effects"][3], json!(["abandon", OCCURRENCE]));
}

#[tokio::test]
async fn a_cleanup_failure_cannot_replace_the_original_permission_delivery_outcome() {
    use garcon_base::executor_disconnect::as_agent_call_error;

    for (mode, expected, cleanup) in [
        ("unknown", AgentDeliveryOutcome::Unknown, "retire"),
        (
            "not-dispatched",
            AgentDeliveryOutcome::NotDispatched,
            "abandon",
        ),
        ("wrong-target", AgentDeliveryOutcome::Rejected, "retire"),
    ] {
        let (router, ports) = fixture(mode);
        ports.cleanup_error.set(true);
        let error = router
            .resolve_permission(CHAT, OCCURRENCE, decision(), &control(), 1000.0)
            .await
            .unwrap_err();
        assert_eq!(
            as_agent_call_error(error.as_ref()).unwrap().outcome,
            expected
        );
        assert_eq!(ports.effects.borrow().last().unwrap()[0], cleanup);
        assert_eq!(
            ports.response_scopes.borrow().len(),
            usize::from(mode != "wrong-target")
        );
    }
}

#[tokio::test]
async fn dropping_the_permission_waiter_does_not_strand_its_claim() {
    use garcon_execution::command_support::CommandSupport;
    use garcon_ledger::{
        contracts::TranscriptView, store::TranscriptReadSignal, view_reader::TranscriptViewAdoption,
    };

    struct UnusedAdoption;
    impl TranscriptViewAdoption for UnusedAdoption {
        fn ensure<'a>(
            &'a self,
            _: &'a str,
            _: Option<TranscriptReadSignal<'a>>,
        ) -> futures::future::LocalBoxFuture<'a, ExecutionOperationResult<TranscriptView>> {
            panic!("permission resolution does not adopt a view");
        }
    }

    LocalSet::new()
        .run_until(async {
            let (router, ports) = fixture("pending");
            let root = tempfile::tempdir().unwrap();
            let support = CommandSupport {
                chats: garcon_chats::store::ChatRegistry::open(root.path())
                    .await
                    .unwrap(),
                adoption: Rc::new(UnusedAdoption),
                chat_mutation_lock: Rc::new(garcon_base::KeyedLock::new()),
                now: Rc::new(|| 1000.0),
                tasks: Default::default(),
            };
            let (release, pending) = oneshot::channel();
            *ports.pending.borrow_mut() = Some(pending);
            let chat = garcon_contract::chat_id::ChatId::parse_str("1783725900000200").unwrap();
            let control = ChatTransientControlAction {
                chat_id: chat.to_string(),
                ..control()
            };
            let mut resolving = Box::pin(support.with_chat_mutation_locks(
                std::slice::from_ref(&chat),
                move |deadline| async move {
                    router
                        .resolve_permission(
                            &control.chat_id,
                            OCCURRENCE,
                            decision(),
                            &control,
                            deadline,
                        )
                        .await
                },
            ));
            assert!(futures::poll!(resolving.as_mut()).is_pending());
            assert_eq!(ports.response_scopes.borrow().len(), 1);
            drop(resolving);
            release.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(2), ports.claim_done.notified())
                .await
                .unwrap();
            assert_eq!(
                ports.effects.borrow()[3],
                json!(["complete",OCCURRENCE,{"allow":true}])
            );
            support.drain().await;
            assert_eq!(
                ports
                    .effects
                    .borrow()
                    .iter()
                    .filter_map(|event| event[0].as_str())
                    .collect::<Vec<_>>(),
                ["require", "claim", "respond", "complete"],
            );
        })
        .await;
}

#[tokio::test]
async fn a_failed_prepare_does_not_consume_input_or_steer() {
    let trace = steer_trace("blocked").await;
    assert_eq!(
        trace["effects"],
        json!([["require", "test", REMOTE], ["prepare"]])
    );
    assert_eq!(trace["value"]["error"], "Target changed");
}
