use std::{cell::Cell, collections::BTreeMap};

use futures::future::LocalBoxFuture;
use garcon_base::interactive_deadline::{
    INTERACTIVE_EXECUTOR_WAIT_MS, SENT_READ_GRACE_MS, interactive_deadline,
};
use garcon_base::subscription::Subscription;
use garcon_chats::carryover::{
    context::CreateCarriedContextInput,
    outcome::{CarryOverNotice, CarryOverOutcome},
};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind, AgentEndpointSelection},
    api_providers::ApiProtocol,
    chat_modes::{PermissionMode, ThinkingMode},
    chat_parentage::{ChatLineage, ChatLineageKind},
    chat_types::{AssistantMessage, ChatMessage, UserMessage},
    error_codes::ErrorCode,
    preambles::{
        ChatPreambleSelection, PendingPreambleBoundary, Preamble, PreambleDefinition,
        PreambleScope, PreambleTagFilter, PreambleTagMatchMode,
    },
    transcript_seed::CarriedContext,
    trimmed_string::NonEmptyTrimmedString,
    user_message_presentation::{UserMessagePresentation, parse_user_message_presentation},
};
use garcon_execution::{
    command_ledger::{
        CommandLedger, CommandLedgerOptions, DeferredForkSourceAffinity, DeferredNativeFork,
    },
    file_mentions_port::ResolveFileMentions,
    listener_dispatch::ListenerWork,
    runtime_router::{
        LaunchContext, RegisteredTurnRunner, RegisteredTurnRunnerOptions, RuntimeTranscriptLedger,
        SingleQueryOptions, SingleQueryService,
    },
    session_types::{
        AgentSteerOptions, CompactSessionOptions, ContextPreparationPhase, NativeForkTurnPlan,
        RunAgentTurnOptions, StartSessionOptions,
    },
    types::{AgentTurnRunnerPort, ExecutionOperationResult},
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    errors::executor_disconnect::{as_agent_call_error, as_agent_integration_error},
};
use garcon_interface::{
    errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationError, AgentIntegrationErrorCode,
    },
    execution::{AgentExecutionAdmission, AgentExecutionContext, AgentExecutionKind},
    producer::{
        AgentEstablishedSession, AgentLaunchOutcome, AgentProducedRow, AgentProducerControlEvent,
        AgentProducerEvent, AgentProducerNotificationEvent, AgentRunFailureDetail, AgentRunOutcome,
    },
    resources::create_agent_resource_ref,
    services::{
        AgentCompaction, AgentEndpoints, AgentLiteralExecution, AgentSingleQuery,
        AgentSingleQueryRequest, AgentSteerRequest, AgentSteerResult, AgentSteerTarget,
        AgentSteerTargetKind, AgentSteerTargetRequest, AgentSteering,
    },
};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::{
        InputComposition, LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, LedgerUserInputDetail,
        RunOrigin, RunOutcome, TranscriptView, TranscriptViewId, transcript_view_id,
    },
    service::{AppendInput, TranscriptLedgerService, TranscriptNoticeInput},
    store::{InitializeViewInput, StageViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_reader::TranscriptViewAdoption,
};
use garcon_stores::api_providers::{
    access::ApiProviderAccess, assignments::ApiProviderAssignmentStore,
    endpoint_resolver::ApiProviderEndpointResolver, store::ApiProviderStore,
};
use tokio_util::sync::CancellationToken;

use super::*;

struct Peer {
    scenario: String,
    effects: Effects,
    binding: RefCell<Option<AgentProducerBinding>>,
    listener: RefCell<Option<Rc<NotificationListener>>>,
    launch_entered: tokio::sync::Notify,
    release_launch: tokio::sync::Notify,
    revoke_on_bind: Option<Rc<ApiProviderAssignmentStore>>,
    executor: &'static str,
    closed: RefCell<Vec<AgentProducerBinding>>,
    close_done: tokio::sync::Notify,
}

const OTHER_EXECUTOR: &str = "22222222-2222-4222-8222-222222222222";
const LOCAL_CHAT: &str = "1783725900000201";
const OTHER_CHAT: &str = "1783725900000202";
const SEED_DEADLINE: &str = "seed-deadline-direct";
const SEED_SUMMARY: &str = "Objective\n\n  Preserve this indentation.";

type NotificationListener = dyn Fn(AgentProducerNotification) -> ExecutorResult<()>;

impl Peer {
    fn new(executor: &'static str, scenario: &str, effects: Effects) -> Self {
        Self {
            scenario: scenario.into(),
            executor,
            effects,
            binding: RefCell::default(),
            closed: RefCell::default(),
            listener: RefCell::default(),
            launch_entered: tokio::sync::Notify::new(),
            release_launch: tokio::sync::Notify::new(),
            revoke_on_bind: None,
            close_done: tokio::sync::Notify::new(),
        }
    }

    fn scope(&self) -> AgentResourceScope {
        AgentResourceScope {
            executor_id: self.executor.into(),
            instance_id: "instance".into(),
            integration_id: "test".into(),
        }
    }

    fn emit(&self, event: AgentProducerNotificationEvent) {
        let listener = self.listener.borrow().clone().unwrap();
        let binding = self.binding.borrow().clone().unwrap();
        listener(AgentProducerNotification { binding, event }).unwrap();
    }

    fn options(&self, stage: &str, options: Option<&ExecutorCallOptions>) {
        if self.scenario == SEED_DEADLINE {
            let options = options.unwrap();
            self.effects.borrow_mut().push(json!([
                stage,
                options.dispatch_deadline,
                options.timeout_ms,
                options.signal.is_some(),
            ]));
        }
    }

    fn launch(
        &self,
        action: &str,
        context: AgentExecutionContext,
        prompt: &str,
        session: Option<&str>,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        assert_eq!(context.producer_binding.scope, self.scope());
        self.effects.borrow_mut().push(json!([
            action,
            context.run_id,
            context.model,
            prompt,
            session,
            context.permission_mode,
            context.thinking_mode,
            options.and_then(|options| options.dispatch_deadline)
        ]));
        match self.scenario.as_str() {
            "launch-unknown"
            | "launch-reconciled"
            | "launch-lost-adopted"
            | "launch-lost-stopped"
            | "resume-unknown-ended"
            | "start-unknown-loss-direct"
            | "resume-unknown-loss"
            | "compact-unknown-loss" => Err(AgentCallError::new(
                AgentDeliveryOutcome::Unknown,
                "synthetic lost reply",
            )
            .into()),
            "launch-rejected" => {
                Err(AgentCallError::new(AgentDeliveryOutcome::Rejected, "synthetic refusal").into())
            }
            _ => Ok(create_agent_resource_ref(
                self.scope(),
                AgentExecutionKind::Execution,
                || "handle".into(),
            )),
        }
    }
}

#[async_trait(?Send)]
impl AgentExecution for Peer {
    async fn start(
        &self,
        request: AgentExecutionStartRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        if self.scenario.starts_with("seed-") {
            self.effects
                .borrow_mut()
                .push(json!(["seed", request.carried_context]));
        }
        if self.scenario.starts_with("seed-literal-input") {
            self.effects.borrow_mut().push(json!([
                "literal-submission",
                request.context.submission,
                request.attachments,
            ]));
        }
        if self.scenario == "deferred-fork" {
            self.effects.borrow_mut().push(json!([
                "deferred",
                &request.prompt,
                &request.carried_context,
                &request.native_fork,
            ]));
        }
        self.options("start-options", options.as_ref());
        let binding = request.context.producer_binding.clone();
        let first_literal =
            self.scenario == "seed-literal-direct" && request.context.run_id == "synthetic-turn";
        let result = self.launch("start", request.context, &request.prompt, None, options);
        if self.scenario == "seed-notice-retry"
            && self
                .effects
                .borrow()
                .iter()
                .filter(|event| event[0] == "start")
                .count()
                == 1
        {
            return Err("provider start failed".into());
        }
        if first_literal
            || matches!(
                self.scenario.as_str(),
                "launch-interrupted" | "routing-lost"
            )
        {
            self.launch_entered.notify_one();
            self.release_launch.notified().await;
        }
        if self.scenario == "routing-lost" && self.closed.borrow().contains(&binding) {
            self.effects
                .borrow_mut()
                .push(json!(["abort", "handle", self.executor]));
            return Err(AgentIntegrationError::new(
                AgentIntegrationErrorCode::STALE_RESOURCE,
                "Producer binding has closed",
                false,
                None,
            )
            .into());
        }
        result
    }
    async fn resume(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        let hold =
            self.scenario == "resume-late-after-loss" && request.context.run_id == "synthetic-turn";
        let result = self.launch(
            "resume",
            request.context,
            &request.prompt,
            Some(&request.agent_session_id),
            options,
        );
        if hold {
            self.launch_entered.notify_one();
            self.release_launch.notified().await;
        }
        if self.scenario == "resume-unknown-ended" {
            self.emit(AgentProducerNotificationEvent::Provider(
                AgentProducerEvent::RunEnded {
                    run_id: "synthetic-turn".into(),
                    outcome: AgentRunOutcome::Interrupted,
                    working_directory: None,
                },
            ));
        }
        result
    }
    async fn abort(
        &self,
        handle: AgentExecutionHandle,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<bool> {
        if matches!(
            self.scenario.as_str(),
            "launch-interrupted" | "launch-lost-adopted" | "launch-lost-stopped"
        ) || self.scenario.starts_with("routing-")
        {
            self.effects
                .borrow_mut()
                .push(json!(["abort", handle.id, handle.scope.executor_id]));
        }
        Ok(true)
    }
    async fn running_sessions(
        &self,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Vec<AgentRunningSession>> {
        unused()
    }
}

#[async_trait(?Send)]
impl AgentCompaction for Peer {
    async fn compact(
        &self,
        request: AgentExecutionResumeRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentExecutionHandle> {
        self.effects
            .borrow_mut()
            .push(json!(["native", request.native_session]));
        self.launch(
            "compact",
            request.context,
            &request.prompt,
            Some(&request.agent_session_id),
            options,
        )
    }
}

#[async_trait(?Send)]
impl AgentEndpoints for Peer {
    async fn validate(
        &self,
        selection: AgentEndpointSelection,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        assert!(matches!(
            selection.endpoint_id.as_str(),
            "acme_openai" | "sibling_openai"
        ));
        self.options("validate-options", options.as_ref());
        if self.scenario == SEED_DEADLINE {
            tokio::time::advance(std::time::Duration::from_secs(5)).await;
        }
        self.effects
            .borrow_mut()
            .push(json!(["validate", selection.api_provider_id]));
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentSingleQuery for Peer {
    async fn run(&self, request: AgentSingleQueryRequest) -> ExecutorResult<String> {
        self.effects
            .borrow_mut()
            .push(json!(["query", request.prompt]));
        Ok(self.executor.into())
    }
    fn runs_tools_without_permission(&self) -> bool {
        false
    }
}

#[async_trait(?Send)]
impl AgentSteering for Peer {
    async fn capture_target(
        &self,
        request: AgentSteerTargetRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<Option<AgentSteerTarget>> {
        assert_eq!(request.expected_run_id, "synthetic-turn");
        assert_eq!(request.agent_session_id, "native-session");
        assert_eq!(
            self.binding.borrow().as_ref(),
            Some(&request.producer_binding)
        );
        self.effects
            .borrow_mut()
            .push(json!(["capture-steer", options.unwrap().dispatch_deadline]));
        Ok(Some(create_agent_resource_ref(
            self.scope(),
            AgentSteerTargetKind::SteerTarget,
            || "steer-target".into(),
        )))
    }

    async fn steer(
        &self,
        request: AgentSteerRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<AgentSteerResult> {
        assert_eq!(request.agent_session_id, "native-session");
        assert_eq!(request.target.unwrap().id, "steer-target");
        let options = options.unwrap();
        assert!(options.timeout_ms.is_none());
        self.effects
            .borrow_mut()
            .push(json!(["steer", request.input, options.dispatch_deadline]));
        Ok(AgentSteerResult::Accepted)
    }
}

#[async_trait(?Send)]
impl AgentProducers for Peer {
    fn scope(&self) -> ExecutorResult<AgentResourceScope> {
        Ok(self.scope())
    }
    async fn bind(
        &self,
        request: AgentProducerBindRequest,
        options: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.options("bind-options", options.as_ref());
        self.effects
            .borrow_mut()
            .push(json!(["bind", request.chat_id]));
        if self.scenario.ends_with("-binding-unknown")
            && self
                .effects
                .borrow()
                .iter()
                .filter(|effect| effect[0] == "bind")
                .count()
                == 1
        {
            return Err(
                AgentCallError::new(AgentDeliveryOutcome::Unknown, "Lost binding reply").into(),
            );
        }
        self.binding.replace(Some(request.binding));
        if self.scenario.contains("-held-bind-") {
            self.launch_entered.notify_one();
            self.release_launch.notified().await;
        }
        if let Some(assignments) = &self.revoke_on_bind {
            assignments.remove_provider("acme".into()).await?;
        }
        Ok(())
    }
    async fn close(
        &self,
        binding: AgentProducerBinding,
        _: Option<ExecutorCallOptions>,
    ) -> ExecutorResult<()> {
        self.closed.borrow_mut().push(binding);
        self.close_done.notify_one();
        Ok(())
    }
    fn detach(&self, _: AgentProducerBinding) {}
    fn subscribe(&self, listener: Rc<NotificationListener>) -> Subscription {
        self.listener.replace(Some(listener));
        Subscription::new(|| {})
    }
}

struct RoutingDirectory {
    integrations: BTreeMap<&'static str, Rc<AgentIntegration>>,
    other_ready: Cell<bool>,
}

impl ExecutionIntegrationDirectory for RoutingDirectory {
    fn require_integration(
        &self,
        target: &AgentExecutionTarget,
    ) -> ExecutorResult<Rc<AgentIntegration>> {
        if self.is_ready(&target.executor_id)
            && let Some(integration) = self.known_integration(target)
        {
            return Ok(integration);
        }
        Err(DomainError::new(
            ErrorCode::EXECUTOR_UNAVAILABLE,
            "Executor is unavailable",
            503,
            true,
        )
        .into())
    }
    fn known_integration(&self, target: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        (target.agent_id == "test")
            .then(|| self.integrations.get(target.executor_id.as_str()).cloned())
            .flatten()
    }
    fn integrations_for(&self, executor: &str) -> ExecutorResult<Vec<Rc<AgentIntegration>>> {
        self.require_integration(&AgentExecutionTarget {
            executor_id: executor.into(),
            agent_id: "test".into(),
        })
        .map(|integration| vec![integration])
    }
    fn is_ready(&self, executor: &str) -> bool {
        self.integrations.contains_key(executor)
            && (executor != OTHER_EXECUTOR || self.other_ready.get())
    }
}

struct RouterChats(Rc<ChatRegistry>);

impl RuntimeRouterChats for RouterChats {
    fn get_chat(&self, chat: &str) -> Option<RoutingChat> {
        let entry = self.0.get_chat(chat)?;
        Some(RoutingChat {
            agent_id: entry.agent_id,
            native_session: entry.native_session,
            agent_session_id: entry.agent_session_id,
            execution: garcon_execution::session_types::PersistedChatExecutionConfig {
                executor_id: entry.executor_id,
                project_path: Some(entry.project_path),
                model: Some(entry.model),
                permission_mode: Some(entry.permission_mode.as_str().into()),
                thinking_mode: Some(entry.thinking_mode.as_str().into()),
                agent_settings_by_id: Some(entry.agent_settings_by_id),
            },
        })
    }
}

struct Setup {
    peer: Rc<Peer>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    chats: Rc<ChatRegistry>,
    admission_signal: CancellationToken,
}

struct FixtureAdmission {
    token: CancellationToken,
    reason: Option<&'static str>,
    started: Cell<usize>,
}

#[async_trait(?Send)]
impl AgentExecutionAdmission for FixtureAdmission {
    fn signal(&self) -> &CancellationToken {
        &self.token
    }
    fn abort_reason(&self) -> Option<String> {
        self.reason.map(str::to_owned)
    }
    async fn mark_started(&self) -> ExecutorResult<()> {
        self.started.set(self.started.get() + 1);
        Ok(())
    }
}

fn native_fixture() -> AgentNativeSessionRef {
    AgentNativeSessionRef {
        owner_id: "test".into(),
        schema_version: 1,
        value: Opaque::from_value(json!({"id":"native-session"})),
    }
}

fn assistant_rows(content: &str) -> AgentProducerEvent {
    AgentProducerEvent::Rows {
        rows: vec![AgentProducedRow {
            message: ChatMessage::Assistant(AssistantMessage {
                timestamp: "2026-01-01T00:00:00.000Z".into(),
                content: content.into(),
                questions: None,
            }),
            provider_meta: None,
        }],
    }
}

fn finish_test_turn(peer: &Peer, run_id: &str) {
    peer.emit(AgentProducerNotificationEvent::Provider(
        AgentProducerEvent::RunEnded {
            run_id: run_id.into(),
            outcome: AgentRunOutcome::Finished {
                final_response: None,
            },
            working_directory: None,
        },
    ));
}

impl TranscriptViewAdoption for Setup {
    fn ensure<'a>(
        &'a self,
        key: &'a garcon_ledger::store::LedgerKey,
        _: Option<TranscriptReadSignal<'a>>,
    ) -> LocalBoxFuture<'a, ExecutorResult<TranscriptView>> {
        let chat = key.chat_id();
        Box::pin(async move {
            self.peer.effects.borrow_mut().push(json!(["adopt", chat]));
            if self.peer.scenario.starts_with("adoption-unknown") {
                return Err(
                    AgentCallError::new(AgentDeliveryOutcome::Unknown, "Lost setup reply").into(),
                );
            }
            if self.peer.scenario == "compact-repair" {
                self.chats.update_chat(
                    chat,
                    ChatRegistryPatch {
                        agent_session_id: Some(Some("native-session".into())),
                        native_session: Some(Some(native_fixture())),
                        ..Default::default()
                    },
                )?;
            }
            if matches!(
                self.peer.scenario.as_str(),
                "compact-cancel" | "seed-stop-during-adoption"
            ) {
                self.admission_signal.cancel();
            }
            Ok(self.store.current_view(chat)?.unwrap())
        })
    }
}

#[async_trait(?Send)]
impl ResolveFileMentions for Setup {
    async fn resolve(
        &self,
        prompt: &str,
        path: &str,
        executor: Option<&str>,
        options: ExecutorCallOptions,
    ) -> ExecutionOperationResult<String> {
        self.peer.options("file-options", Some(&options));
        self.peer
            .effects
            .borrow_mut()
            .push(json!(["files", prompt, path, executor]));
        if self.peer.scenario.starts_with("files-unknown") {
            return Err(
                AgentCallError::new(AgentDeliveryOutcome::Unknown, "Lost setup reply").into(),
            );
        }
        Ok(format!("resolved: {prompt}"))
    }
}

#[async_trait(?Send)]
impl LaunchContext for Setup {
    async fn create_carried_context(
        &self,
        input: CreateCarriedContextInput<'_>,
        excluded_ordinals: &[u64],
    ) -> ExecutionOperationResult<CarryOverOutcome> {
        match self.peer.scenario.as_str() {
            "seed-private-start" => assert_eq!(excluded_ordinals, [2]),
            "seed-all-prompt-rows" => assert_eq!(excluded_ordinals, [1, 2]),
            "unactivated-fork-fallback" => {
                assert_eq!(excluded_ordinals, [2, 3]);
                assert_eq!(
                    self.store
                        .current_view(input.chat_id)?
                        .unwrap()
                        .content_start_ordinal,
                    2
                );
            }
            "unactivated-fork-preamble-fallback" => {
                assert_eq!(excluded_ordinals, [2, 3, 5]);
                assert_eq!(
                    self.store
                        .current_view(input.chat_id)?
                        .unwrap()
                        .content_start_ordinal,
                    2
                );
            }
            _ => assert!(excluded_ordinals.is_empty()),
        }
        self.peer.effects.borrow_mut().push(json!([
            "carryover",
            input.chat_id,
            input.destination_prompt,
            input.transcript_view_id
        ]));
        if self.peer.scenario.starts_with("setup-unknown") {
            return Err(
                AgentCallError::new(AgentDeliveryOutcome::Unknown, "synthetic lost reply").into(),
            );
        }
        match self.peer.scenario.as_str() {
            "seed-progress" => input.on_compaction_started.unwrap()()?,
            "seed-domain-failure" => {
                return Err(DomainError::new(
                    ErrorCode::CARRYOVER_COMPACTION_FAILED,
                    "Agent-switch compaction failed after two attempts.",
                    502,
                    true,
                )
                .into());
            }
            "seed-compacted-summary" => {
                return Ok(CarryOverOutcome::Compacted {
                    context: CarriedContext {
                        prefix: "compacted seed".into(),
                        summary_truncated: None,
                    },
                    summary: SEED_SUMMARY.into(),
                });
            }
            "seed-notice-failure"
            | "seed-final-admission"
            | "seed-notice"
            | "seed-stale-view"
            | "seed-notice-retry" => {
                if self.peer.scenario == "seed-final-admission" {
                    self.admission_signal.cancel();
                }
                if self.peer.scenario == "seed-stale-view" {
                    let replaced = self
                        .store
                        .replace_view_for_test(
                            input.chat_id,
                            StageViewInput {
                                view_id: transcript_view_id("view-2")?,
                                content_start_ordinal: 1,
                                rows: &[],
                            },
                        )
                        .await?;
                    assert_ne!(replaced.view_id.as_str(), input.transcript_view_id);
                }
                return Ok(CarryOverOutcome::Complete {
                    context: CarriedContext {
                        prefix: "complete seed".into(),
                        summary_truncated: None,
                    },
                });
            }
            _ => {}
        }
        Ok(CarryOverOutcome::NoHistory)
    }
    async fn append_carryover_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: CarryOverNotice,
    ) -> ExecutionOperationResult<()> {
        if self.peer.scenario == "seed-notice-failure" {
            return Err("notice commit failed".into());
        }
        let row = self
            .ledger
            .append_carryover_notice(
                chat,
                view,
                TranscriptNoticeInput {
                    title: Some(notice.title),
                    content: &notice.content,
                    detail: notice.detail.as_ref(),
                    at: None,
                },
            )
            .await?;
        self.peer.effects.borrow_mut().push(json!([
            "notice",
            notice.title,
            notice.content,
            row.ordinal
        ]));
        Ok(())
    }
}

fn append_seed_input(
    ledger: &TranscriptLedgerService,
    id: &str,
    content: &str,
    attachments: Vec<AgentAttachment>,
    presentation: Option<UserMessagePresentation>,
) -> Rc<InputComposition> {
    let at = "2026-01-01T00:00:00.000Z";
    ledger
        .append_input_and_compose(
            CHAT,
            AppendInput {
                view_id: &transcript_view_id("view-1").unwrap(),
                detail: &LedgerUserInputDetail {
                    client_message_id: Some(id.into()),
                    message: UserMessage {
                        timestamp: at.into(),
                        content: content.into(),
                        images: None,
                        metadata: None,
                        presentation,
                    },
                    attachments,
                    steer: false,
                    preamble_boundary: None,
                    preamble_prefix_receipt: None,
                },
                excluded_ordinals: None,
                preamble_boundary: None,
                preambles: &[],
            },
        )
        .unwrap()
}

fn seed_profile_store(root: &std::path::Path, sibling: bool) {
    let mut profiles: Value = garcon_js::json::from_slice(include_bytes!(
        "../../../../garcon-stores/tests/fixtures/api-provider-endpoint-resolver.json"
    ))
    .unwrap();
    let mut assigned = vec!["acme"];
    if sibling {
        let mut provider = profiles["apiProviders"][0].clone();
        provider["id"] = json!("acme_sibling");
        let mut endpoint = provider["endpoints"][0].clone();
        endpoint["id"] = json!("sibling_openai");
        provider["endpoints"] = json!([endpoint]);
        profiles["apiProviders"]
            .as_array_mut()
            .unwrap()
            .push(provider);
        assigned.push("acme_sibling");
    }
    std::fs::write(root.join("api-providers.json"), profiles.to_string()).unwrap();
    std::fs::write(
        root.join("api-provider-assignments.json"),
        json!({"version": 1, "revision": 0, "assignments": {(REMOTE): assigned}}).to_string(),
    )
    .unwrap();
}

async fn trace(scenario: &str) -> Value {
    let root = tempfile::tempdir().unwrap();
    let chats = ChatRegistry::open(root.path()).await.unwrap();
    let mut entry = NewChatRegistryEntry::new(
        parse_chat_id(&json!(CHAT)).unwrap(),
        "test".into(),
        "saved".into(),
        "/project".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.agent_ownership_epoch = "epoch-a".into();
    entry.entry.executor_id = OptionalNullable::some(REMOTE.into());
    if matches!(
        scenario,
        "unactivated-fork-fallback" | "unactivated-fork-preamble-fallback"
    ) {
        entry.entry.lineage = Some(ChatLineage {
            source_chat_id: parse_chat_id(&json!(OTHER_CHAT)).unwrap(),
            kind: ChatLineageKind::Fork,
            transcript_view_id: "source-view".into(),
            ordinal: 1,
        });
    }
    let compact = scenario.starts_with("compact");
    let routed = scenario.starts_with("routing-");
    let revoke_on_bind = scenario.contains("-revoke-on-bind");
    let coherent = scenario == "seed-coherent-endpoint";
    let crosses_boundary = scenario == "seed-local-cloud-rejected";
    let literal_input = scenario.starts_with("seed-literal-input");
    let composed = literal_input
        || matches!(
            scenario,
            "seed-all-prompt-rows"
                | "deferred-fork"
                | "unactivated-fork-fallback"
                | "unactivated-fork-preamble-fallback"
        );
    let external_model =
        revoke_on_bind || coherent || crosses_boundary || scenario == SEED_DEADLINE;
    let omitted_resume_options = scenario == "resume-options-omitted";
    if scenario.starts_with("resume")
        || matches!(
            scenario,
            "seed-private-resume" | "handoff-pending" | "seed-steering"
        )
        || scenario.starts_with("launch-lost-")
        || omitted_resume_options
        || (compact && scenario != "compact-repair")
    {
        entry.entry.agent_session_id = Some("native-session".into());
        entry.entry.native_session = compact.then(native_fixture);
    }
    if omitted_resume_options {
        entry.entry.permission_mode = PermissionMode::AcceptEdits;
        entry.entry.thinking_mode = ThinkingMode::Medium;
    }
    if external_model {
        let (model, endpoint, protocol) = if coherent {
            (
                "acme-claude",
                "acme_anthropic",
                ApiProtocol::AnthropicMessages,
            )
        } else if crosses_boundary {
            ("llama3", "acme_openai_blank", ApiProtocol::OpenAiCompatible)
        } else {
            ("acme-code", "acme_openai", ApiProtocol::OpenAiCompatible)
        };
        entry.entry.model = model.into();
        entry.entry.api_provider_id = NonEmptyTrimmedString::new("acme");
        entry.entry.model_endpoint_id = NonEmptyTrimmedString::new(endpoint);
        entry.entry.model_protocol = Some(protocol);
        seed_profile_store(root.path(), coherent);
    } else {
        ApiProviderAssignmentStore::initialize_fresh_workspace(root.path())
            .await
            .unwrap();
    }
    let path = root.path().to_str().unwrap();
    let assignments = ApiProviderAssignmentStore::open(path).await.unwrap();
    chats.add_chat(entry).unwrap();
    let ledger_root = root.path().join("ledger");
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(ledger_root.to_str().unwrap(), Default::default())
            .unwrap(),
    );
    let mut fixture_pins = vec![store.pin_chat_for_test(CHAT).await.unwrap()];
    let seeded_rows = if matches!(
        scenario,
        "unactivated-fork-fallback" | "unactivated-fork-preamble-fallback"
    ) {
        vec![LedgerRowDraft {
            at: "2026-01-01T00:00:00.000Z".into(),
            provider_meta: Some(json!({"entryId":"source-message","withinSourceOrdinal":0}).into()),
            data: LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(AssistantMessage {
                    timestamp: "2026-01-01T00:00:00.000Z".into(),
                    content: "Inherited reply".into(),
                    questions: None,
                }),
            },
        }]
    } else {
        Vec::new()
    };
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id("view-1").unwrap()),
                content_start_ordinal: 1,
                rows: &seeded_rows,
            },
        )
        .unwrap();
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let other_peers = routed.then(|| {
        [
            (
                LOCAL_CHAT,
                Rc::new(Peer::new("local", "routing-normal", Effects::default())),
            ),
            (
                OTHER_CHAT,
                Rc::new(Peer::new(
                    OTHER_EXECUTOR,
                    "routing-normal",
                    Effects::default(),
                )),
            ),
        ]
    });
    if let Some(peers) = &other_peers {
        for (chat, peer) in peers {
            let mut entry = NewChatRegistryEntry::new(
                parse_chat_id(&json!(chat)).unwrap(),
                "test".into(),
                "saved".into(),
                "/project".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            );
            if peer.executor != "local" {
                entry.entry.executor_id = OptionalNullable::some(peer.executor.into());
            }
            chats.add_chat(entry).unwrap();
            fixture_pins.push(store.pin_chat_for_test(chat).await.unwrap());
            store
                .initialize_current_view(
                    chat,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id(chat).unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .unwrap();
        }
    }
    let private_preamble =
        scenario.starts_with("seed-private-") || scenario == "unactivated-fork-preamble-fallback";
    if composed {
        assert!(append_seed_input(&ledger, "earlier", "Earlier prompt", vec![], None).inserted);
        let attachments = if scenario == "seed-literal-input-image" {
            vec![AgentAttachment {
                kind: AgentAttachmentKind::Image,
                data: "c3ludGhldGlj".into(),
                name: Some("example.png".into()),
                mime_type: "image/png".into(),
            }]
        } else {
            vec![]
        };
        let presentation = literal_input.then(|| {
            parse_user_message_presentation(Some(&json!({
                "origin":"cli","style":"notice","disclosure":"collapsed",
            })))
            .unwrap()
            .unwrap()
        });
        let composition = append_seed_input(
            &ledger,
            "composed-latest",
            if literal_input {
                "  /bin/cat @notes.txt\n  "
            } else {
                "Fresh prompt"
            },
            attachments,
            presentation,
        );
        assert_eq!(composition.prompt.len(), 2);
    }
    if private_preamble {
        let stamp = "2026-01-01T00:00:00.000Z";
        ledger
            .append_input_and_compose(
                CHAT,
                AppendInput {
                    view_id: &transcript_view_id("view-1").unwrap(),
                    detail: &LedgerUserInputDetail {
                        client_message_id: Some("seed-input".into()),
                        message: UserMessage {
                            timestamp: stamp.into(),
                            content: "work on the task".into(),
                            images: None,
                            metadata: None,
                            presentation: None,
                        },
                        attachments: vec![],
                        steer: false,
                        preamble_boundary: None,
                        preamble_prefix_receipt: None,
                    },
                    excluded_ordinals: None,
                    preamble_boundary: Some(&PendingPreambleBoundary::NewChat {
                        ownership_epoch: "epoch-a".into(),
                    }),
                    preambles: &[Preamble {
                        id: "3502b645-222b-49d2-ac39-1c91f9fb1174".into(),
                        built_in: false,
                        definition: PreambleDefinition {
                            text_error: None,
                            script: None,
                            title: "Fixture preamble".into(),
                            content: "private preamble body".into(),
                            enabled: true,
                            snippet_short_name: None,
                            default_arguments: None,
                            scope: PreambleScope::Global,
                            agent_ids: vec![],
                            tag_filter: PreambleTagFilter {
                                mode: PreambleTagMatchMode::Any,
                                tags: vec![],
                            },
                        },
                        created_at: stamp.into(),
                        updated_at: stamp.into(),
                    }],
                },
            )
            .unwrap();
    }
    let effects = Effects::default();
    let mut peer = Peer::new(REMOTE, scenario, effects.clone());
    peer.revoke_on_bind = revoke_on_bind.then(|| assignments.clone());
    let peer = Rc::new(peer);
    let admission_signal = CancellationToken::new();
    let setup = Rc::new(Setup {
        peer: peer.clone(),
        store: store.clone(),
        ledger: ledger.clone(),
        chats: chats.clone(),
        admission_signal: admission_signal.clone(),
    });
    let mut integration = fixture_integration(None, None);
    {
        let integration = Rc::get_mut(&mut integration).unwrap();
        integration.producers = peer.clone();
        integration.execution = peer.clone();
        if scenario == "seed-steering" {
            integration.steering = Some(peer.clone());
        }
        if routed {
            integration.single_query = Some(peer.clone());
        }
        if compact && scenario != "compact-unsupported" {
            integration.compaction = Some(peer.clone());
        }
        if external_model {
            integration.endpoints = Some(peer.clone());
            integration.descriptor.supported_endpoint_protocols =
                vec![ApiProtocol::OpenAiCompatible];
        }
        integration.descriptor.supported_permission_modes = vec![PermissionMode::Default];
        integration.descriptor.supported_thinking_modes = vec![ThinkingMode::Low];
        if omitted_resume_options {
            integration
                .descriptor
                .supported_permission_modes
                .push(PermissionMode::AcceptEdits);
            integration
                .descriptor
                .supported_thinking_modes
                .push(ThinkingMode::Medium);
        }
        if literal_input || matches!(scenario, "literal" | "seed-literal-direct") {
            integration.literal_execution = Some(AgentLiteralExecution {
                selection_label: "Mode".into(),
                input_format_by_model: Opaque::from_value(json!({})),
                command_models: Vec::new(),
            });
        }
    }
    let routing = other_peers.as_ref().map(|peers| {
        let mut integrations = BTreeMap::from([(REMOTE, integration.clone())]);
        for (_, peer) in peers {
            let mut other = Rc::into_inner(fixture_integration(None, None)).unwrap();
            other.execution = peer.clone();
            other.producers = peer.clone();
            other.single_query = Some(peer.clone());
            integrations.insert(peer.executor, Rc::new(other));
        }
        Rc::new(RoutingDirectory {
            integrations,
            other_ready: Cell::new(true),
        })
    });
    let integrations: Rc<dyn ExecutionIntegrationDirectory> = match &routing {
        Some(routing) => routing.clone(),
        None => Rc::new(DirectoryFixture(integration)),
    };
    let directory = Rc::new(AgentDirectory::new(integrations));
    let logger = Rc::new(create_logger("test"));
    let handoff_pending = Rc::new(std::cell::Cell::new(scenario == "handoff-pending"));
    let registry = Rc::new(AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: Rc::new(RouterChats(chats.clone())),
            directory: directory.clone(),
            ledger: Rc::new(RuntimeTranscriptLedger(ledger.clone())),
            detached_failures: Rc::new(DetachedFailures::new(logger.clone())),
        },
        directory: directory.clone(),
        get_carry_over_revision: Rc::new(|_| String::new()),
        ownership_transfer_pending: Rc::new({
            let pending = handoff_pending.clone();
            move |_| pending.get()
        }),
        logger: logger.clone(),
    }));
    let _commits = (scenario == "resume-late-after-loss"
        || scenario.ends_with("-binding-unknown")
        || routed
        || matches!(
            scenario,
            "seed-literal-direct"
                | "seed-notice-retry"
                | "seed-producer-replacement"
                | "seed-steerable"
                | "seed-steerable-panic"
        ))
    .then(|| {
        let commands = Rc::new(
            CommandLedger::new(
                CommandLedgerOptions::default(),
                Rc::new(garcon_js::SystemClock),
            )
            .unwrap(),
        );
        registry.bind_transcript_commits(&ledger, commands)
    });
    let access = ApiProviderAccess::new(
        ApiProviderStore::open(path, Rc::new(garcon_js::SystemClock))
            .await
            .unwrap(),
        assignments.clone(),
        Rc::new(|id| id == REMOTE),
    );
    let endpoints = Rc::new(ApiProviderEndpointResolver::new(
        access,
        Rc::new(move |_, _| {
            if external_model {
                Ok(vec![ApiProtocol::OpenAiCompatible])
            } else {
                Ok(vec![])
            }
        }),
    ));
    let runner = RegisteredTurnRunner::new(RegisteredTurnRunnerOptions {
        chats: chats.clone(),
        directory: directory.clone(),
        registry: registry.clone(),
        ledger: ledger.clone(),
        store: store.clone(),
        file_mentions: setup.clone(),
        adoption: setup.clone(),
        endpoints: endpoints.clone(),
        context: setup,
        max_sessions: if scenario == "session-limit" {
            1.0
        } else {
            50.0
        },
        logger,
        new_id: Rc::new({
            let reference = Cell::new(0);
            move || {
                reference.set(reference.get() + 1);
                format!("synthetic-reference-{}", reference.get())
            }
        }),
    });
    let admission = Rc::new(FixtureAdmission {
        token: admission_signal,
        started: Cell::new(0),
        reason: match scenario {
            "seed-final-admission" => Some("handoff stopped"),
            "seed-stop-during-adoption" => Some("Synthetic stop"),
            "seed-stopped-before-adoption" => Some("server is shutting down"),
            _ => None,
        },
    });
    if scenario == "seed-stopped-before-adoption" {
        admission.token.cancel();
    }
    let launch = || {
        runner.run_agent_turn(
            CHAT,
            "synthetic prompt",
            RunAgentTurnOptions {
                client_request_id: Some("synthetic-request".into()),
                client_message_id: if private_preamble {
                    Some("seed-input".into())
                } else if composed {
                    Some("composed-latest".into())
                } else {
                    None
                },
                turn_id: Some("synthetic-turn".into()),
                model: if coherent || crosses_boundary {
                    Some("acme-code".into())
                } else {
                    (!omitted_resume_options
                        && !external_model
                        && scenario != "seed-literal-direct")
                        .then(|| "override".into())
                },
                api_provider_id: if coherent {
                    OptionalNullable::some("acme_sibling".into())
                } else {
                    OptionalNullable::ABSENT
                },
                model_endpoint_id: if coherent {
                    OptionalNullable::some("sibling_openai".into())
                } else if crosses_boundary {
                    OptionalNullable::some("acme_openai".into())
                } else {
                    OptionalNullable::ABSENT
                },
                native_fork: (scenario == "deferred-fork").then(|| {
                    NativeForkTurnPlan::new(
                        DeferredNativeFork {
                            fork: json!({"source":"source-session","checkpoint":"tip"}).into(),
                            scope: peer.scope(),
                            source: DeferredForkSourceAffinity::from_chat(
                                &chats.get_chat(CHAT).unwrap(),
                            ),
                            source_view_id: "view-1".into(),
                            source_ordinal: 2,
                            whole: true,
                        },
                        Rc::new(|_| Ok(())),
                    )
                }),
                command_type: (scenario == "deferred-fork")
                    .then_some(garcon_execution::turn_identity::TurnCommandType::ForkRun),
                execution_admission: (scenario.starts_with("seed-")
                    || scenario.ends_with("-binding-unknown")
                    || scenario.contains("-held-bind-"))
                .then(|| admission.clone() as Rc<dyn AgentExecutionAdmission>),
                ..Default::default()
            },
        )
    };
    if routed {
        for chat in [LOCAL_CHAT, OTHER_CHAT] {
            runner
                .run_agent_turn(
                    chat,
                    "synthetic prompt",
                    RunAgentTurnOptions {
                        turn_id: Some(format!("run-{chat}")),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
    }
    let deadline = (scenario == SEED_DEADLINE).then(interactive_deadline);
    let result = if scenario.contains("-held-bind-") {
        let mut pending = Box::pin(launch());
        tokio::select! {
            result = &mut pending => panic!("Preparation ended before the producer bound: {result:?}"),
            () = peer.launch_entered.notified() => {},
        }
        if scenario.ends_with("-shutdown") {
            admission.token.cancel();
        } else if scenario.ends_with("-settings") {
            registry.settings_recovery().require_permission_refresh(
                CHAT,
                &chats,
                &chats.get_chat(CHAT).unwrap(),
                PermissionMode::BypassPermissions,
            );
        }
        peer.release_launch.notify_one();
        pending.await
    } else if compact {
        runner
            .compact_session(
                CHAT,
                CompactSessionOptions {
                    instructions: (scenario == "compact").then(|| "  focus on api  ".into()),
                    client_request_id: Some("synthetic-request".into()),
                    turn_id: Some("synthetic-turn".into()),
                    execution_admission: Some(admission.clone()),
                },
            )
            .await
    } else if scenario.ends_with("-direct")
        || scenario == "start-binding-unknown"
        || matches!(
            scenario,
            "seed-progress" | "seed-stop-during-adoption" | "seed-stopped-before-adoption"
        )
    {
        let literal_surrogate = scenario == "seed-literal-direct";
        let starting = runner.start_session(
            CHAT,
            if literal_surrogate {
                "synthetic prompt \u{fffd}"
            } else {
                "synthetic prompt"
            },
            StartSessionOptions {
                on_context_preparation: Some(Rc::new({
                    let effects = effects.clone();
                    move |phase| {
                        let phase = match phase {
                            ContextPreparationPhase::CompactingContext => "compacting-context",
                            ContextPreparationPhase::StartingAgent => "starting-agent",
                        };
                        effects.borrow_mut().push(json!([phase]));
                        Ok(())
                    }
                })),
                images: None,
                model: (scenario == "seed-literal-direct").then(|| "shell-mode".into()),
                permission_mode: None,
                thinking_mode: None,
                agent_settings: None,
                project_path: None,
                client_request_id: Some("synthetic-request".into()),
                client_message_id: None,
                turn_id: Some("synthetic-turn".into()),
                command_type: None,
                execution_admission: (scenario != SEED_DEADLINE)
                    .then(|| admission.clone() as Rc<dyn AgentExecutionAdmission>),
                api_provider_id: OptionalNullable::ABSENT,
                model_endpoint_id: OptionalNullable::ABSENT,
                dispatch_deadline: deadline,
                workflow_input: None,
                approved_endpoint: None,
                managed_script_origin: false,
                script_control_guard: None,
                script_profile: garcon_contract::script_permissions::ScriptTurnProfile::Unattended,
            },
        );
        if scenario == "seed-literal-direct" {
            let (result, ()) = tokio::join!(starting, async {
                peer.launch_entered.notified().await;
                assert_eq!(chats.get_chat(CHAT).unwrap().model, "saved");
                peer.release_launch.notify_one();
            });
            result
        } else {
            starting.await
        }
    } else if scenario == "routing-lost" {
        let (result, ()) = tokio::join!(launch(), async {
            peer.launch_entered.notified().await;
            let retired = peer.binding.borrow().clone().unwrap();
            registry.execution_session_lost(REMOTE);
            assert!(!registry.is_chat_running(CHAT));
            peer.emit(AgentProducerNotificationEvent::Provider(
                AgentProducerEvent::Session {
                    session: AgentEstablishedSession {
                        agent_session_id: "stale-session".into(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                },
            ));
            peer.close_done.notified().await;
            assert!(peer.closed.borrow().contains(&retired));
            peer.release_launch.notify_one();
        });
        let error = as_agent_integration_error(result.as_ref().unwrap_err().as_ref()).unwrap();
        assert_eq!(error.code, AgentIntegrationErrorCode::STALE_RESOURCE);
        assert!(store.current_session(CHAT).unwrap().is_none());
        assert!(registry.is_chat_running(LOCAL_CHAT));
        assert!(registry.is_chat_running(OTHER_CHAT));
        result
    } else if scenario == "resume-late-after-loss" {
        let (result, ()) = tokio::join!(launch(), async {
            peer.launch_entered.notified().await;
            let retired = peer.binding.borrow().clone().unwrap();
            registry.execution_session_lost(REMOTE);
            assert!(ledger.active_run_id(CHAT).is_none());
            ledger.capture_after_commit_dispatch(CHAT, || ()).await;
            runner
                .run_agent_turn(
                    CHAT,
                    "next",
                    RunAgentTurnOptions {
                        turn_id: Some("successor".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_ne!(peer.binding.borrow().as_ref().unwrap(), &retired);
            let listener = peer.listener.borrow().clone().unwrap();
            listener(AgentProducerNotification {
                binding: retired,
                event: AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                    run_id: "successor".into(),
                    outcome: AgentRunOutcome::Finished {
                        final_response: None,
                    },
                    working_directory: None,
                }),
            })
            .unwrap();
            peer.release_launch.notify_one();
        });
        assert_eq!(ledger.active_run_id(CHAT).as_deref(), Some("successor"));
        assert_eq!(
            effects
                .borrow()
                .iter()
                .filter(|row| row[0] == "resume")
                .count(),
            2
        );
        assert_eq!(
            store
                .current_rows(CHAT)
                .unwrap()
                .iter()
                .filter(|row| row.data.kind() == "run-ended")
                .count(),
            1
        );
        result
    } else if scenario == "launch-interrupted" {
        let (result, ()) = tokio::join!(launch(), async {
            peer.launch_entered.notified().await;
            assert_eq!(registry.get_running_chat_ids_snapshot(), [CHAT]);
            assert_eq!(registry.get_running_session_count(), 1);
            assert!(registry.runtime_sessions().abort_session(CHAT).unwrap());
            peer.release_launch.notify_one();
        });
        tokio::task::yield_now().await;
        assert!(registry.get_running_chat_ids_snapshot().is_empty());
        let effects = effects.borrow();
        let aborts: Vec<_> = effects
            .iter()
            .filter(|effect| effect[0] == "abort")
            .collect();
        assert_eq!(aborts, [&json!(["abort", "handle", REMOTE])]);
        result
    } else {
        launch().await
    };
    if revoke_on_bind {
        let error = as_domain_error(result.as_ref().unwrap_err().as_ref()).unwrap();
        assert_eq!(error.code, ErrorCode::API_PROVIDER_UNAVAILABLE);
        assert_eq!(error.status, 409);
        assert!(!assignments.allows(REMOTE, "acme").unwrap());
        assert!(!registry.is_chat_running(CHAT));
    }
    if scenario == SEED_DEADLINE {
        assert!(result.is_ok(), "{result:?}");
        let options: Vec<_> = effects
            .borrow()
            .iter()
            .filter(|row| row[0].as_str().unwrap().ends_with("-options"))
            .cloned()
            .collect();
        assert_eq!(
            options,
            [
                json!([
                    "validate-options",
                    deadline,
                    INTERACTIVE_EXECUTOR_WAIT_MS + SENT_READ_GRACE_MS,
                    false
                ]),
                json!([
                    "file-options",
                    deadline,
                    INTERACTIVE_EXECUTOR_WAIT_MS - 5_000.0 + SENT_READ_GRACE_MS,
                    false
                ]),
                json!(["bind-options", deadline, null, false]),
                json!(["start-options", deadline, null, false]),
            ]
        );
    }
    if coherent {
        assert!(result.is_ok(), "{result:?}");
        let entry = chats.get_chat(CHAT).unwrap();
        assert_eq!(entry.model, "acme-code");
        assert_eq!(entry.api_provider_id.as_deref(), Some("acme_sibling"));
        assert_eq!(entry.model_endpoint_id.as_deref(), Some("sibling_openai"));
        assert_eq!(entry.model_protocol, Some(ApiProtocol::OpenAiCompatible));
    }
    if crosses_boundary {
        assert!(
            !effects
                .borrow()
                .iter()
                .any(|row| matches!(row[0].as_str(), Some("bind" | "start")))
        );
        assert_eq!(chats.get_chat(CHAT).unwrap().model, "llama3");
    }
    if scenario == "seed-compacted-summary" {
        let rows = store.current_rows(CHAT).unwrap();
        assert!(
            matches!(&rows[..], [row] if matches!(&row.data, LedgerRowData::Notice {
            message, detail: LedgerNoticeDetail::Other(detail)
        } if message == SEED_SUMMARY && detail.as_value() == &json!({"type":"handoff-summary","title":"Handoff summary"})))
        );
    }
    if scenario == "seed-notice-retry" {
        assert_eq!(
            result.as_ref().unwrap_err().to_string(),
            "provider start failed"
        );
        ledger.capture_after_commit_dispatch(CHAT, || ()).await;
        runner
            .run_agent_turn(
                CHAT,
                "retry",
                RunAgentTurnOptions {
                    turn_id: Some("retry-turn".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    if matches!(
        scenario,
        "seed-literal-direct" | "seed-producer-replacement"
    ) {
        let retired = peer.binding.borrow().clone().unwrap();
        let before = chats.get_chat(CHAT).unwrap();
        finish_test_turn(&peer, "synthetic-turn");
        ledger.capture_after_commit_dispatch(CHAT, || ()).await;
        if scenario == "seed-producer-replacement" {
            registry.reopen_transcript_producer(CHAT).unwrap();
        }
        runner
            .run_agent_turn(
                CHAT,
                "second input",
                RunAgentTurnOptions {
                    turn_id: Some("second-turn".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if scenario == "seed-literal-direct" {
            assert_eq!(before.model, "saved");
            assert_eq!(chats.get_chat(CHAT).unwrap().model, "saved");
        } else {
            assert_ne!(peer.binding.borrow().as_ref(), Some(&retired));
            let listener = peer.listener.borrow().clone().unwrap();
            let before = store.current_rows(CHAT).unwrap();
            listener(AgentProducerNotification {
                binding: retired,
                event: AgentProducerNotificationEvent::Provider(assistant_rows(
                    "stale binding output",
                )),
            })
            .unwrap();
            assert_eq!(store.current_rows(CHAT).unwrap(), before);
        }
    }
    if scenario == "seed-steering" {
        let active = registry.events().get_active_turn(CHAT).unwrap();
        let deadline = Some(interactive_deadline());
        let target = runner.capture_steer_target(CHAT, deadline).await.unwrap();
        let prepared = Cell::new(0);
        let reply = runner
            .steer_input(
                CHAT,
                "guidance",
                &AgentSteerOptions {
                    question_reply: None,
                    client_request_id: "steer-request".into(),
                    client_message_id: "steer-message".into(),
                    transcript_view_id: "view-1".into(),
                },
                target.as_ref(),
                Box::new(|| {
                    Box::pin(async {
                        prepared.set(prepared.get() + 1);
                        Ok(())
                    })
                }),
                deadline,
            )
            .await
            .unwrap();
        assert_eq!(reply, AgentSteerResult::Accepted);
        assert_eq!(prepared.get(), 1);
        let events = effects.borrow();
        assert_eq!(
            events[events.len() - 2..],
            [
                json!(["capture-steer", deadline]),
                json!(["steer", "guidance", deadline])
            ]
        );
        let after = registry.events().get_active_turn(CHAT).unwrap();
        assert_eq!(after.turn_id, active.turn_id);
        assert_eq!(after.client_request_id, active.client_request_id);
        assert_eq!(
            ledger.active_run_id(CHAT).as_deref(),
            Some("synthetic-turn")
        );
    }
    if scenario == "seed-steerable-panic" {
        let notified = Rc::new(Cell::new(0));
        let _off = registry.events().on_run_steerable(Rc::new({
            let notified = notified.clone();
            move |_| {
                notified.set(notified.get() + 1);
                match notified.get() {
                    1 => panic!("synthetic steerable prefix panic"),
                    2 => ListenerWork::Pending(Box::pin(async {
                        tokio::task::yield_now().await;
                        panic!("synthetic steerable continuation panic")
                    })),
                    _ => ListenerWork::Synchronous(Ok(())),
                }
            }
        }));
        let announce = || {
            peer.emit(AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::Steerable {
                    run_id: "synthetic-turn".into(),
                },
            ))
        };
        announce();
        announce();
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        announce();
        assert_eq!(
            notified.get(),
            3,
            "a later notification still reaches its chat"
        );
        assert_eq!(
            ledger.active_run_id(CHAT).as_deref(),
            Some("synthetic-turn"),
            "a panicked notification does not complete its run"
        );
        finish_test_turn(&peer, "synthetic-turn");
    }
    if scenario == "seed-steerable" {
        let reported = Rc::new(RefCell::new(Vec::new()));
        let queued_steer = Rc::new(Cell::new(Some("Synthetic queued steer")));
        let release = Rc::new(tokio::sync::Notify::new());
        let settled = Rc::new(tokio::sync::Notify::new());
        let _off = registry.events().on_run_steerable(Rc::new({
            let reported = reported.clone();
            let ledger = ledger.clone();
            let queued_steer = queued_steer.clone();
            let release = release.clone();
            let settled = settled.clone();
            move |chat| {
                let run = ledger
                    .active_run_id(chat)
                    .expect("the steer retry must enter while its run is active");
                let steer = queued_steer.take().expect("one queued steer");
                reported.borrow_mut().push((chat.to_owned(), run, steer));
                let release = release.clone();
                let settled = settled.clone();
                ListenerWork::Pending(Box::pin(async move {
                    release.notified().await;
                    settled.notify_one();
                    Ok(())
                }))
            }
        }));
        let announce = |run: &str| {
            peer.emit(AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::Steerable { run_id: run.into() },
            ))
        };
        announce("run-elsewhere");
        assert!(reported.borrow().is_empty());
        announce("synthetic-turn");
        assert_eq!(
            *reported.borrow(),
            [(
                CHAT.to_owned(),
                "synthetic-turn".into(),
                "Synthetic queued steer"
            )],
            "the steer retry must start before the provider can finish this run",
        );
        finish_test_turn(&peer, "synthetic-turn");
        announce("synthetic-turn");
        release.notify_one();
        ledger.capture_after_commit_dispatch(CHAT, || ()).await;
        tokio::time::timeout(std::time::Duration::from_secs(5), settled.notified())
            .await
            .unwrap();
        assert_eq!(reported.borrow().len(), 1);
    }
    if scenario == "routing-normal" {
        let peers = other_peers.as_ref().unwrap();
        let operations = |peer: &Peer, operation: &str| {
            peer.effects
                .borrow()
                .iter()
                .filter(|row| row[0] == operation)
                .count()
        };
        for target in [&peers[0].1, &peer, &peers[1].1] {
            assert_eq!(operations(target, "start"), 1);
        }
        let expansions: Vec<_> = effects
            .borrow()
            .iter()
            .filter(|row| row[0] == "files")
            .map(|row| row[3].as_str().unwrap_or("local").to_owned())
            .collect();
        assert_eq!(expansions, ["local", OTHER_EXECUTOR, REMOTE]);
        assert!(registry.runtime_sessions().abort_session(CHAT).unwrap());
        assert!(!registry.is_chat_running(CHAT));
        assert!(registry.is_chat_running(LOCAL_CHAT) && registry.is_chat_running(OTHER_CHAT));
        assert_eq!(operations(&peer, "abort"), 1);
        assert_eq!(operations(&peers[0].1, "abort"), 0);
        assert_eq!(operations(&peers[1].1, "abort"), 0);

        let service = SingleQueryService {
            directory,
            endpoints,
        };
        let options = SingleQueryOptions {
            agent_id: "test",
            executor_id: Some(OTHER_EXECUTOR),
            model: Some("saved"),
            thinking_mode: None,
            timeout_ms: None,
            api_provider_id: None,
            model_endpoint_id: None,
            agent_settings: None,
            signal: None,
        };
        assert_eq!(
            service.run("synthetic query", &options).await.unwrap(),
            OTHER_EXECUTOR
        );
        routing.as_ref().unwrap().other_ready.set(false);
        let error = service.run("synthetic query", &options).await.unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::EXECUTOR_UNAVAILABLE
        );
        assert_eq!(operations(&peer, "query"), 0);
        assert_eq!(operations(&peers[0].1, "query"), 0);
        assert_eq!(operations(&peers[1].1, "query"), 1);
    }
    if scenario.starts_with("publication-gap-") {
        let stopped = scenario.ends_with("-stopped");
        assert!(result.is_ok());
        let lease = registry.runtime_sessions().producer(CHAT).unwrap();
        if stopped {
            assert!(registry.runtime_sessions().abort_session(CHAT).unwrap());
        }
        let gap = || {
            peer.emit(AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::PublicationGap,
            ))
        };
        gap();
        peer.emit(AgentProducerNotificationEvent::Provider(assistant_rows(
            "Late output",
        )));
        let rows = store.current_rows(CHAT).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(&row.data, LedgerRowData::Notice { .. }))
                .count(),
            1
        );
        assert!(rows.iter().any(|row| matches!(&row.data, LedgerRowData::Notice {
            message, detail: LedgerNoticeDetail::Other(detail)
        } if message.contains("Reload from native history") && detail.as_value() == &json!({"type":"publication-gap", "title":"Output not delivered"}))));
        assert!(
            matches!(&rows.last().unwrap().data, LedgerRowData::ProviderRow { message: ChatMessage::Assistant(message) } if message.content == "Late output")
        );
        assert_eq!(registry.is_chat_running(CHAT), !stopped);
        lease.close().unwrap();
        gap();
        assert_eq!(store.current_rows(CHAT).unwrap(), rows);
    }
    if scenario.starts_with("routing-publication-") {
        let peers = other_peers.as_ref().unwrap();
        let lease = registry.runtime_sessions().producer(CHAT).unwrap();
        let db = rusqlite::Connection::open(
            root.path()
                .join("ledger")
                .join(CHAT)
                .join("ledger-v4.sqlite"),
        )
        .unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_publication BEFORE INSERT ON transcript_rows
            BEGIN SELECT RAISE(FAIL, 'synthetic publication failure'); END",
        )
        .unwrap();
        drop(db);
        let event = if scenario.ends_with("-rows") {
            assistant_rows("Undelivered response")
        } else {
            AgentProducerEvent::RunEnded {
                run_id: "synthetic-turn".into(),
                outcome: AgentRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: None,
            }
        };
        peer.emit(AgentProducerNotificationEvent::Provider(event));
        ledger.drain_commit_notifications().await;
        assert!(lease.closed());
        assert!(!registry.is_chat_running(CHAT));
        assert!(registry.is_chat_running(LOCAL_CHAT) && registry.is_chat_running(OTHER_CHAT));
        assert!(store.current_rows(CHAT).unwrap().is_empty());
        assert_eq!(
            effects
                .borrow()
                .iter()
                .filter(|row| row[0] == "abort")
                .collect::<Vec<_>>(),
            [&json!(["abort", "handle", REMOTE])]
        );
        for (_, peer) in peers {
            assert!(!peer.effects.borrow().iter().any(|row| row[0] == "abort"));
        }
    }
    if scenario.contains("-unknown-loss") {
        assert!(result.is_ok());
        assert!(registry.is_chat_running(CHAT));
        assert!(store.current_rows(CHAT).unwrap().is_empty());
        let retired = peer.binding.borrow().clone().unwrap();
        registry.execution_session_lost(REMOTE);
        assert!(!registry.is_chat_running(CHAT));
        let terminal = store.current_rows(CHAT).unwrap();
        assert_eq!(terminal.len(), 1);
        assert!(
            matches!(&terminal[0].data, LedgerRowData::RunEnded { origin: RunOrigin::Core, outcome: RunOutcome::Failed, error: Some(error) }
            if error.code == "OUTCOME_UNKNOWN")
        );
        let listener = peer.listener.borrow().clone().unwrap();
        listener(AgentProducerNotification {
            binding: retired,
            event: AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
                run_id: "synthetic-turn".into(),
                outcome: AgentRunOutcome::Finished {
                    final_response: None,
                },
                working_directory: None,
            }),
        })
        .unwrap();
        registry.execution_session_lost(REMOTE);
        assert_eq!(store.current_rows(CHAT).unwrap().len(), 1);
    }
    if scenario == "handoff-pending" {
        assert_eq!(
            as_domain_error(result.as_ref().unwrap_err().as_ref())
                .unwrap()
                .code,
            ErrorCode::OWNERSHIP_TRANSFER_PENDING
        );
        assert!(!registry.is_chat_running(CHAT));
        assert!(effects.borrow().iter().all(|event| event[0] != "resume"));
        handoff_pending.set(false);
        runner
            .run_agent_turn(
                CHAT,
                "resume after handoff",
                RunAgentTurnOptions {
                    turn_id: Some("successor".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(ledger.active_run_id(CHAT).as_deref(), Some("successor"));
        assert_eq!(
            effects
                .borrow()
                .iter()
                .filter(|event| event[0] == "resume")
                .count(),
            1
        );
    }
    if scenario.starts_with("launch-lost-") {
        assert!(result.is_ok());
        assert!(registry.is_chat_running(CHAT));
        let stopped_first = scenario == "launch-lost-stopped";
        if stopped_first {
            assert!(registry.runtime_sessions().abort_session(CHAT).unwrap());
        }
        let handle = create_agent_resource_ref(peer.scope(), AgentExecutionKind::Execution, || {
            "recovered-handle".into()
        });
        assert!(effects.borrow().iter().all(|effect| effect[0] != "abort"));
        peer.emit(AgentProducerNotificationEvent::Control(
            AgentProducerControlEvent::LaunchSettled {
                run_id: "synthetic-turn".into(),
                outcome: AgentLaunchOutcome::Started { handle },
            },
        ));
        if !stopped_first {
            assert!(registry.is_chat_running(CHAT));
            assert!(effects.borrow().iter().all(|effect| effect[0] != "abort"));
            assert!(registry.runtime_sessions().abort_session(CHAT).unwrap());
        }
        assert!(!registry.is_chat_running(CHAT));
        let effects = effects.borrow();
        assert_eq!(
            effects
                .iter()
                .filter(|effect| effect[0] == "abort")
                .collect::<Vec<_>>(),
            [&json!(["abort", "recovered-handle", REMOTE])]
        );
    }
    if matches!(scenario, "running-handle" | "session-limit") {
        assert!(result.is_ok());
        assert_eq!(registry.get_running_chat_ids_snapshot(), [CHAT]);
        assert_eq!(registry.get_running_session_count(), 1);
        if scenario == "session-limit" {
            let error = runner
                .run_agent_turn(
                    CHAT,
                    "second prompt",
                    RunAgentTurnOptions {
                        client_request_id: Some("another-request".into()),
                        turn_id: Some("another-turn".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err();
            let error = as_domain_error(error.as_ref()).unwrap();
            assert_eq!(error.code.as_str(), "SESSION_LIMIT");
            assert_eq!(error.status, 429);
            assert!(error.retryable);
            assert_eq!(
                effects
                    .borrow()
                    .iter()
                    .filter(|effect| effect[0] == "start")
                    .count(),
                1
            );
        } else {
            let listener = peer.listener.borrow().clone().unwrap();
            listener(AgentProducerNotification {
                binding: peer.binding.borrow().clone().unwrap(),
                event: AgentProducerNotificationEvent::Provider(
                    garcon_interface::producer::AgentProducerEvent::RunEnded {
                        run_id: "synthetic-turn".into(),
                        outcome: garcon_interface::producer::AgentRunOutcome::Finished {
                            final_response: None,
                        },
                        working_directory: None,
                    },
                ),
            })
            .unwrap();
            assert!(registry.get_running_chat_ids_snapshot().is_empty());
            assert_eq!(registry.get_running_session_count(), 0);
        }
    }
    if scenario == "launch-reconciled" {
        for _ in 0..2 {
            peer.emit(AgentProducerNotificationEvent::Control(
                AgentProducerControlEvent::LaunchSettled {
                    run_id: "synthetic-turn".into(),
                    outcome: AgentLaunchOutcome::Failed {
                        error: AgentRunFailureDetail {
                            code: "UNAVAILABLE".into(),
                            message: Some("worker proved the launch absent".into()),
                        },
                    },
                },
            ));
        }
        assert_eq!(
            store
                .current_rows(CHAT)
                .unwrap()
                .iter()
                .filter(|row| row.data.kind() == "run-ended")
                .count(),
            1
        );
    }
    if scenario == "compact-unsupported" {
        let error = result.as_ref().unwrap_err();
        let error = as_domain_error(error.as_ref()).unwrap();
        assert_eq!(error.code.as_str(), "VALIDATION_FAILED");
        assert_eq!(error.status, 400);
        assert!(!error.retryable);
    }
    let failure = result.err().map(|error| {
        let outcome = as_agent_call_error(error.as_ref()).map(|error| error.outcome.as_str());
        json!({"message": error.to_string(), "outcome": outcome})
    });
    let rows = store.current_rows(CHAT).unwrap();
    let terminal = rows.iter().find_map(|row| match &row.data {
        LedgerRowData::RunEnded { error, .. } => error.as_ref(),
        _ => None,
    });
    let mut result = json!({"effects":&*effects.borrow(),"error":failure,"terminal":terminal,
        "active":ledger.active_run_id(CHAT),"model":chats.get_chat(CHAT).unwrap().model});
    if matches!(
        scenario,
        "unactivated-fork-fallback" | "unactivated-fork-preamble-fallback"
    ) {
        result["contentStart"] = json!(
            store
                .current_view(CHAT)
                .unwrap()
                .unwrap()
                .content_start_ordinal
        );
        result["rowOrdinals"] = json!(rows.iter().map(|row| row.ordinal).collect::<Vec<_>>());
        result["inheritedProviderMeta"] = json!(rows[0].provider_meta.clone());
        if scenario == "unactivated-fork-preamble-fallback" {
            result["rowKinds"] = json!(rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>());
        }
    }
    if scenario.starts_with("seed-") {
        result["rows"] = json!(rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>());
        result["tracked"] = json!(registry.events().get_active_turn(CHAT).is_some());
    }
    if scenario.contains("-unknown") && !matches!(scenario, "setup-unknown" | "launch-unknown") {
        result["rowKinds"] = json!(rows.iter().map(|row| row.data.kind()).collect::<Vec<_>>());
    }
    if compact {
        result["hasExecutionSnapshot"] = json!(
            registry
                .events()
                .get_active_turn(CHAT)
                .is_some_and(|turn| turn.execution_snapshot.is_some())
        );
    }
    if scenario.ends_with("-binding-unknown") {
        ledger.capture_after_commit_dispatch(CHAT, || ()).await;
        runner
            .run_agent_turn(
                CHAT,
                "next",
                RunAgentTurnOptions {
                    turn_id: Some("successor".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        peer.emit(AgentProducerNotificationEvent::Control(
            AgentProducerControlEvent::Started {
                run_id: "synthetic-turn".into(),
            },
        ));
        assert_eq!(admission.started.get(), 0);
        assert_eq!(ledger.active_run_id(CHAT).as_deref(), Some("successor"));
    }
    drop(fixture_pins);
    ledger.drain_managed_for_shutdown().await.unwrap();
    chats.flush().await.unwrap();
    result
}

#[test]
fn registered_turn_runner_matches_bun() {
    replay_runner(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/cases/registered-turn-runner"
    ));
}

#[tokio::test]
async fn dispatch_rechecks_admission_after_a_held_producer_bind() {
    LocalSet::new()
        .run_until(async {
            for kind in ["start", "resume"] {
                for resolution in ["current", "shutdown", "settings"] {
                    let scenario = format!("{kind}-held-bind-{resolution}");
                    let result =
                        tokio::time::timeout(std::time::Duration::from_secs(3), trace(&scenario))
                            .await
                            .unwrap();
                    let invoked: Vec<_> = operations(&result)
                        .into_iter()
                        .filter(|operation| matches!(*operation, "start" | "resume"))
                        .collect();
                    if resolution == "current" {
                        assert_eq!(invoked, [kind], "{scenario}: {result}");
                        assert!(result["error"].is_null(), "{scenario}: {result}");
                    } else {
                        assert!(invoked.is_empty(), "{scenario}: {result}");
                        assert!(!result["error"].is_null(), "{scenario}: {result}");
                        assert!(result["active"].is_null(), "{scenario}: {result}");
                        if resolution == "settings" {
                            assert!(
                                result["error"]["message"]
                                    .as_str()
                                    .unwrap()
                                    .contains("Provider settings"),
                                "{scenario}: {result}"
                            );
                        }
                    }
                }
            }
        })
        .await;
}

#[tokio::test]
async fn tracks_only_live_core_owned_execution_handles() {
    LocalSet::new().run_until(trace("running-handle")).await;
}

#[tokio::test]
async fn aborts_the_eventual_handle_when_interruption_wins_during_launch() {
    let result = LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                trace("launch-interrupted"),
            )
            .await
            .expect("start did not reach the provider")
        })
        .await;
    assert!(result["error"].is_null(), "{result}");
}

#[tokio::test]
async fn reports_the_concurrent_session_cap_with_a_typed_domain_error() {
    LocalSet::new().run_until(trace("session-limit")).await;
}

#[tokio::test]
async fn preserves_existing_resume_options_when_the_caller_omits_unchanged_fields() {
    LocalSet::new()
        .run_until(async {
            let result = trace("resume-options-omitted").await;
            assert!(result["error"].is_null(), "{result}");
            assert_eq!(result["model"], "saved");
            let effects = result["effects"].as_array().unwrap();
            assert!(effects.iter().all(|effect| effect[0] != "start"));
            let resumes: Vec<_> = effects
                .iter()
                .filter(|effect| effect[0] == "resume")
                .collect();
            assert_eq!(
                resumes,
                [&json!([
                    "resume",
                    "synthetic-turn",
                    "saved",
                    "resolved: synthetic prompt",
                    "native-session",
                    "acceptEdits",
                    "medium",
                    null,
                ])]
            );
        })
        .await;
}

#[test]
fn runtime_compaction_matches_bun() {
    replay_runner(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/cases/runtime-compaction"
    ));
}

fn operations(result: &Value) -> Vec<&str> {
    result["effects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|effect| effect[0].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn keeps_a_lazy_literal_startup_override_turn_local_while_later_input_uses_the_saved_mode() {
    let result = LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(5),
            trace("seed-literal-direct"),
        ))
        .await
        .unwrap();
    assert!(result["error"].is_null(), "{result}");
    let modes = result["effects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row[0] == "start")
        .map(|row| row[2].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(modes, ["shell-mode", "saved"]);
    assert!(
        !operations(&result)
            .iter()
            .any(|op| matches!(*op, "files" | "carryover"))
    );
}

#[tokio::test]
async fn preserves_literal_input_and_admitted_attachments_without_conversational_preparation() {
    LocalSet::new().run_until(async {
        for scenario in ["seed-literal-input-empty", "seed-literal-input-image"] {
            let result = trace(scenario).await;
            assert!(result["error"].is_null(), "{result}");
            assert!(!operations(&result).iter().any(|op| matches!(*op, "files" | "carryover")));
            let effects = result["effects"].as_array().unwrap();
            assert_eq!(effects.iter().find(|row| row[0] == "seed").unwrap()[1], Value::Null);
            let start = effects.iter().find(|row| row[0] == "start").unwrap();
            assert_eq!(start[3], "  /bin/cat @notes.txt\n  ");
            let submission = effects.iter().find(|row| row[0] == "literal-submission").unwrap();
            assert_eq!(submission[1], json!({
                "clientMessageId":"composed-latest", "timestamp":"2026-01-01T00:00:00.000Z",
                "presentation":{"origin":"cli","style":"notice","disclosure":"collapsed"},
            }));
            let attachments = if scenario.ends_with("-image") {
                json!([{"kind":"image","data":"c3ludGhldGlj","name":"example.png","mimeType":"image/png"}])
            } else { json!([]) };
            assert_eq!(submission[2], attachments);
        }
    }).await;
}

#[tokio::test(start_paused = true)]
async fn bounds_a_start_by_its_dispatch_deadline() {
    let result = LocalSet::new().run_until(trace(SEED_DEADLINE)).await;
    assert!(result["error"].is_null(), "{result}");
}

#[tokio::test]
async fn deferred_fork_start_uses_only_the_new_prompt_and_carries_no_handoff_context() {
    let result = LocalSet::new().run_until(trace("deferred-fork")).await;
    assert!(result["error"].is_null(), "{result}");
    assert!(!operations(&result).contains(&"carryover"), "{result}");
    let effects = result["effects"].as_array().unwrap();
    assert_eq!(
        effects.iter().find(|row| row[0] == "deferred").unwrap(),
        &json!([
            "deferred",
            "resolved: Fresh prompt",
            null,
            {"source":"source-session","checkpoint":"tip"},
        ])
    );
}

#[tokio::test]
async fn fresh_start_after_an_unactivated_fork_freezes_inherited_rows_before_carryover() {
    let result = LocalSet::new()
        .run_until(trace("unactivated-fork-fallback"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(result["contentStart"], 2);
    assert_eq!(result["rowOrdinals"], json!([1, 2, 3]));
    assert_eq!(
        result["inheritedProviderMeta"],
        json!({"entryId":"source-message","withinSourceOrdinal":0})
    );
    assert!(operations(&result).contains(&"carryover"), "{result}");
}

#[tokio::test]
async fn fresh_start_after_an_unactivated_fork_keeps_composed_inputs_and_preamble_pairs_together() {
    let result = LocalSet::new()
        .run_until(trace("unactivated-fork-preamble-fallback"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(result["contentStart"], 2);
    assert_eq!(result["rowOrdinals"], json!([1, 2, 3, 4, 5]));
    assert_eq!(
        result["rowKinds"],
        json!([
            "provider-row",
            "user-input",
            "user-input",
            "notice",
            "user-input"
        ])
    );
    assert!(operations(&result).contains(&"carryover"), "{result}");
}

#[tokio::test]
async fn excludes_every_composed_prompt_row_from_fresh_session_carried_context() {
    let result = LocalSet::new()
        .run_until(trace("seed-all-prompt-rows"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    let effects = result["effects"].as_array().unwrap();
    let planned = effects.iter().find(|row| row[0] == "carryover").unwrap();
    assert_eq!(planned[2], "resolved: Earlier prompt\n\nFresh prompt");
}

#[tokio::test]
async fn appends_the_accepted_handoff_summary_immediately_before_provider_start() {
    let result = LocalSet::new()
        .run_until(trace("seed-compacted-summary"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    let effects = result["effects"].as_array().unwrap();
    let notice = effects.iter().find(|row| row[0] == "notice").unwrap();
    assert_eq!(
        *notice,
        json!(["notice", "Handoff summary", SEED_SUMMARY, 1])
    );
    let seed = effects.iter().find(|row| row[0] == "seed").unwrap();
    assert_eq!(seed[1], json!({"prefix":"compacted seed"}));
    let operations = operations(&result);
    assert!(
        operations.iter().position(|op| *op == "notice").unwrap()
            < operations.iter().position(|op| *op == "start").unwrap()
    );
}

#[tokio::test]
async fn does_not_repeat_an_unchanged_carryover_notice_after_provider_start_fails() {
    let result = LocalSet::new().run_until(trace("seed-notice-retry")).await;
    assert_eq!(result["active"], "retry-turn", "{result}");
    let operations = operations(&result);
    assert_eq!(operations.iter().filter(|op| **op == "start").count(), 2);
    assert_eq!(result["rows"], json!(["notice", "run-ended"]));
}

#[tokio::test]
async fn persists_one_coherent_endpoint_selection_after_a_lazy_start() {
    let result = LocalSet::new()
        .run_until(trace("seed-coherent-endpoint"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(result["model"], "acme-code");
    assert!(operations(&result).contains(&"start"));
}

#[tokio::test]
async fn rejects_a_local_to_cloud_override_before_provider_dispatch() {
    let result = LocalSet::new()
        .run_until(trace("seed-local-cloud-rejected"))
        .await;
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Cannot switch from local to cloud model mid-session"),
        "{result}"
    );
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn routes_steering_through_its_facet_without_replacing_the_active_run() {
    let result = LocalSet::new().run_until(trace("seed-steering")).await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(result["active"], "synthetic-turn");
}

#[tokio::test]
async fn reports_only_the_active_run_as_steerable() {
    let result = LocalSet::new().run_until(trace("seed-steerable")).await;
    assert!(result["error"].is_null(), "{result}");
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn steerable_notification_panics_stay_inside_their_notification() {
    let result = LocalSet::new()
        .run_until(trace("seed-steerable-panic"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn replaces_the_producer_capability_before_the_next_run() {
    let result = LocalSet::new()
        .run_until(trace("seed-producer-replacement"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(result["active"], "second-turn");
}

#[tokio::test]
async fn forwards_actual_compaction_and_context_readiness_in_order_before_provider_startup() {
    let result = LocalSet::new().run_until(trace("seed-progress")).await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(
        operations(&result),
        [
            "adopt",
            "files",
            "carryover",
            "compacting-context",
            "starting-agent",
            "bind",
            "seed",
            "start"
        ]
    );
    assert_eq!(result["rows"], json!([]));
}

#[tokio::test]
async fn appends_a_compact_durable_notice_before_starting_with_the_complete_projection() {
    let result = LocalSet::new().run_until(trace("seed-notice")).await;
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(
        operations(&result),
        [
            "adopt",
            "adopt",
            "files",
            "carryover",
            "notice",
            "bind",
            "seed",
            "start"
        ]
    );
    assert_eq!(result["rows"], json!(["notice"]));
    let effects = result["effects"].as_array().unwrap();
    assert_eq!(effects[4][1], "History carried without compaction");
    assert_eq!(effects[4][3], 1);
    assert_eq!(effects[6][1]["prefix"], "complete seed");
}

#[tokio::test]
async fn appends_neither_notice_nor_provider_request_when_final_admission_closes() {
    let result = LocalSet::new()
        .run_until(trace("seed-final-admission"))
        .await;
    assert_eq!(result["error"]["message"], "handoff stopped");
    assert_eq!(
        operations(&result),
        ["adopt", "adopt", "files", "carryover"]
    );
    assert_eq!(result["rows"], json!(["run-ended"]));
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn does_not_invoke_the_provider_when_the_handoff_notice_cannot_commit() {
    let result = LocalSet::new()
        .run_until(trace("seed-notice-failure"))
        .await;
    assert_eq!(result["error"]["message"], "notice commit failed");
    assert_eq!(
        operations(&result),
        ["adopt", "adopt", "files", "carryover"]
    );
    assert_eq!(result["rows"], json!(["run-ended"]));
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn fails_the_begun_run_with_the_carryover_domain_code_before_provider_start() {
    let result = LocalSet::new()
        .run_until(trace("seed-domain-failure"))
        .await;
    assert_eq!(
        result["terminal"],
        json!({
            "code":"CARRYOVER_COMPACTION_FAILED",
            "message":"Agent-switch compaction failed after two attempts.",
        })
    );
    assert_eq!(
        operations(&result),
        ["adopt", "adopt", "files", "carryover"]
    );
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn fails_closed_when_the_transcript_view_changes_during_carryover_planning() {
    let result = LocalSet::new()
        .run_until(async {
            tokio::time::timeout(std::time::Duration::from_secs(60), trace("seed-stale-view"))
                .await
                .expect("a view replaced during carryover planning did not settle")
        })
        .await;
    assert!(result["error"]["message"].as_str().is_some(), "{result}");
    assert_eq!(
        operations(&result),
        ["adopt", "adopt", "files", "carryover"]
    );
    assert!(
        !result["rows"]
            .as_array()
            .unwrap()
            .contains(&json!("notice"))
    );
}

#[tokio::test]
async fn does_not_begin_or_track_a_run_after_stop_during_preparatory_adoption() {
    let result = LocalSet::new()
        .run_until(trace("seed-stop-during-adoption"))
        .await;
    assert_eq!(result["error"]["message"], "Synthetic stop");
    assert_eq!(operations(&result), ["adopt"]);
    assert_eq!(result["rows"], json!([]));
    assert_eq!(result["tracked"], false);
}

#[tokio::test]
async fn does_not_invoke_a_producer_after_execution_admission_closes() {
    let result = LocalSet::new()
        .run_until(trace("seed-stopped-before-adoption"))
        .await;
    assert_eq!(result["error"]["message"], "server is shutting down");
    assert!(operations(&result).is_empty());
    assert_eq!(result["rows"], json!([]));
    assert_eq!(result["tracked"], false);
}

#[tokio::test]
async fn keeps_the_private_preamble_out_of_carryover_planning_and_prepends_it_to_the_outbound_prompt()
 {
    let result = LocalSet::new().run_until(trace("seed-private-start")).await;
    assert!(result["error"].is_null(), "{result}");
    let effects = result["effects"].as_array().unwrap();
    assert!(
        effects
            .iter()
            .any(|effect| effect[0] == "carryover" && effect[2] == "resolved: work on the task")
    );
    let outbound = effects.iter().find(|effect| effect[0] == "start").unwrap()[3]
        .as_str()
        .unwrap();
    assert!(outbound.starts_with(
        "<garcon-preambles version=\"1\">\nprivate preamble body\n</garcon-preambles>\n\n"
    ));
    assert!(outbound.ends_with("resolved: work on the task"));
    assert_eq!(result["rows"], json!(["notice", "user-input"]));
}

#[tokio::test]
async fn prepends_a_private_preamble_to_a_resumed_provider_prompt_without_planning_carryover() {
    let result = LocalSet::new()
        .run_until(trace("seed-private-resume"))
        .await;
    assert!(result["error"].is_null(), "{result}");
    let effects = result["effects"].as_array().unwrap();
    assert!(!operations(&result).contains(&"carryover"));
    let outbound = effects.iter().find(|effect| effect[0] == "resume").unwrap()[3]
        .as_str()
        .unwrap();
    assert!(outbound.starts_with(
        "<garcon-preambles version=\"1\">\nprivate preamble body\n</garcon-preambles>\n\n"
    ));
    assert!(outbound.ends_with("resolved: work on the task"));
    assert_eq!(result["rows"], json!(["notice", "user-input"]));
}

#[tokio::test]
async fn classifies_unknown_adoption_and_file_mentions_failures_before_a_run_exists() {
    LocalSet::new()
        .run_until(async {
            for scenario in [
                "adoption-unknown",
                "adoption-unknown-direct",
                "files-unknown",
                "files-unknown-direct",
            ] {
                let result = trace(scenario).await;
                assert_eq!(result["error"]["outcome"], "not-dispatched", "{result}");
                assert_eq!(result["rowKinds"], json!([]));
                assert!(!operations(&result).contains(&"bind"));
                assert!(result["active"].is_null());
            }
        })
        .await;
}

#[tokio::test]
async fn settles_an_unknown_producer_binding_failure_before_start_resume_or_compact_dispatch() {
    LocalSet::new().run_until(async {
        for scenario in ["start-binding-unknown", "resume-binding-unknown", "compact-binding-unknown"] {
            let result = trace(scenario).await;
            assert_eq!(result["error"]["outcome"], "not-dispatched", "{result}");
            assert_eq!(result["terminal"], json!({
                "code":"UNAVAILABLE", "message":"The turn did not start: Lost binding reply",
            }));
            assert_eq!(result["rowKinds"], json!(["run-ended"]));
            assert!(!operations(&result).iter().any(|op| matches!(*op, "start" | "resume" | "compact")));
            assert!(result["active"].is_null());
        }
    }).await;
}

#[tokio::test]
async fn settles_an_unknown_carryover_failure_before_direct_or_delegated_start_dispatch() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["setup-unknown-delegated", "setup-unknown-direct"] {
                let result = trace(scenario).await;
                assert_eq!(result["error"]["outcome"], "not-dispatched", "{result}");
                assert_eq!(result["rowKinds"], json!(["run-ended"]));
                assert!(!operations(&result).contains(&"start"));
                assert!(result["active"].is_null());
            }
        })
        .await;
}

#[tokio::test]
async fn rechecks_provider_policy_after_asynchronous_preparation_before_start_resume_or_compact_dispatch()
 {
    LocalSet::new()
        .run_until(async {
            for scenario in [
                "start-revoke-on-bind-direct",
                "resume-revoke-on-bind",
                "compact-revoke-on-bind",
            ] {
                let result = trace(scenario).await;
                assert_eq!(
                    result["error"]["message"],
                    "This provider is unavailable on the selected executor.",
                    "{result}"
                );
                let operations = operations(&result);
                assert!(
                    operations.iter().position(|op| *op == "validate").unwrap()
                        < operations.iter().position(|op| *op == "bind").unwrap(),
                    "{result}"
                );
                assert!(
                    operations
                        .iter()
                        .all(|operation| !matches!(*operation, "start" | "resume" | "compact")),
                    "{result}"
                );
                assert!(result["active"].is_null(), "{result}");
            }
        })
        .await;
}

#[tokio::test]
async fn still_reports_an_unknown_launch_outcome_once_its_run_has_ended() {
    let result = LocalSet::new()
        .run_until(trace("resume-unknown-ended"))
        .await;
    assert_eq!(result["error"]["outcome"], "unknown", "{result}");
    assert_eq!(result["rowKinds"], json!(["run-ended"]));
    assert!(result["active"].is_null());
}

#[tokio::test]
async fn retains_an_uncertain_start_resume_or_compact_until_session_loss_and_publishes_failure_before_closing_its_lease()
 {
    LocalSet::new()
        .run_until(async {
            for scenario in [
                "start-unknown-loss-direct",
                "resume-unknown-loss",
                "compact-unknown-loss",
            ] {
                let result = trace(scenario).await;
                assert!(result["error"].is_null(), "{result}");
                assert_eq!(result["terminal"]["code"], "OUTCOME_UNKNOWN", "{result}");
                assert!(result["active"].is_null(), "{result}");
            }
        })
        .await;
}

#[tokio::test]
async fn fences_a_start_reply_and_producer_event_arriving_after_terminal_session_loss() {
    let result = LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(5),
            trace("resume-late-after-loss"),
        ))
        .await
        .unwrap();
    assert!(result["error"].is_null(), "{result}");
    assert_eq!(result["terminal"]["code"], "OUTCOME_UNKNOWN", "{result}");
    assert_eq!(result["active"], "successor", "{result}");
}

#[tokio::test]
async fn same_agent_execution_expansion_stop_and_one_shot_queries_resolve_the_selected_executor() {
    let result = LocalSet::new().run_until(trace("routing-normal")).await;
    assert!(result["error"].is_null(), "{result}");
}

#[tokio::test]
async fn executor_loss_settles_its_pending_launch_and_fences_its_producer_without_disturbing_other_executors()
 {
    let result = LocalSet::new()
        .run_until(tokio::time::timeout(
            std::time::Duration::from_secs(5),
            trace("routing-lost"),
        ))
        .await
        .unwrap();
    assert_eq!(result["terminal"]["code"], "OUTCOME_UNKNOWN", "{result}");
    assert!(result["active"].is_null(), "{result}");
}

#[tokio::test]
async fn a_rejected_rows_or_run_ended_publication_aborts_only_its_captured_execution() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["routing-publication-rows", "routing-publication-run-ended"] {
                let result = trace(scenario).await;
                assert!(result["error"].is_null(), "{result}");
                assert!(result["active"].is_null(), "{result}");
                assert!(result["terminal"].is_null(), "{result}");
            }
        })
        .await;
}

#[tokio::test]
async fn a_remote_delivery_gap_records_a_notice_while_the_run_is_active_or_stopped() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["publication-gap-active", "publication-gap-stopped"] {
                let result = trace(scenario).await;
                assert!(result["error"].is_null(), "{result}");
            }
        })
        .await;
}

#[tokio::test]
async fn adopts_the_reconciled_handle_or_aborts_it_if_the_run_was_stopped() {
    LocalSet::new()
        .run_until(async {
            for scenario in ["launch-lost-adopted", "launch-lost-stopped"] {
                let result = trace(scenario).await;
                assert!(result["error"].is_null(), "{result}");
                assert!(result["active"].is_null());
            }
        })
        .await;
}

#[tokio::test]
async fn refuses_to_publish_until_roll_forward_discharges_the_decision() {
    let result = LocalSet::new().run_until(trace("handoff-pending")).await;
    assert_eq!(result["active"], "successor");
}

fn replay_runner(cases: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(cases, |function, args| {
        if function != "registeredTurnRunnerTrace" {
            return Err(CaseError::unhandled(function));
        }
        let scenario = text(function, args.first())?
            .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
        Ok(local.block_on(&runtime, trace(scenario)))
    });
}
