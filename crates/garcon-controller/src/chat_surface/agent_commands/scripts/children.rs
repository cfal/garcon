use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use garcon_base::{errors::abort_error, keyed_lock::LockAborted};
use garcon_chats::{
    script_invocations::{
        ScriptDisclosureGuard, ScriptHostRequest, ScriptInvocation, ScriptInvocationOrigin,
    },
    store::RegistryEvent,
};
use garcon_contract::{
    chat_id::ChatId,
    garcon_agent_result::{
        AgentChildInterruptionReason, AgentChildOutput, AgentChildTerminalOutcome,
    },
    script_result::{ScriptChildKind, ScriptChildResult, parse_script_child_result_notice},
};
use garcon_execution::{
    agent_command_ports::terminal_outcome,
    agent_turn_receipt_projector::project_agent_turn_receipt,
    chat_execution_coordinator::ChatExecutionCoordinator, command_ledger::CommandLedger,
    control_input_delivery::ControlInputSignal, control_state::ScriptControlCheck,
    types::ServerControlInput,
};
use garcon_ledger::service::{TranscriptLedgerService, TranscriptNoticeInput};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{Scope, ScriptFollowUpSuppression, ScriptUsage};

mod binding;
mod collection;

pub(super) use binding::TurnBinding;

type ReplyContent = (
    &'static str,
    String,
    garcon_contract::transcript_notice_details::TranscriptNoticeDetail,
    String,
);

type WatchRenderer = Rc<dyn Fn() -> Option<(ReplyContent, ScriptDisclosureGuard)>>;

enum Reply {
    Fixed(Option<Box<ReplyContent>>),
    Watch(WatchRenderer),
}

struct ChildWatch<'a> {
    invocation: &'a ScriptInvocation,
    index: u32,
    kind: ScriptChildKind,
    child: &'a ChatId,
    turn: &'a str,
    reference: Option<String>,
    disclosure: ScriptDisclosureGuard,
    permit: OwnedSemaphorePermit,
}

pub(super) struct ChildReplies {
    scope: Rc<Scope>,
    ledger: Rc<TranscriptLedgerService>,
    coordinator: Rc<ChatExecutionCoordinator>,
    pub(super) turns: Rc<CommandLedger>,
    admission: Arc<Semaphore>,
    stop: CancellationToken,
    tasks: TaskTracker,
    usage: Rc<ScriptUsage>,
}

impl ChildReplies {
    pub(super) fn new(
        scope: Rc<Scope>,
        ledger: Rc<TranscriptLedgerService>,
        coordinator: Rc<ChatExecutionCoordinator>,
        turns: Rc<CommandLedger>,
        usage: Rc<ScriptUsage>,
    ) -> Self {
        Self {
            scope,
            ledger,
            coordinator,
            turns,
            admission: Arc::new(Semaphore::new(128)),
            stop: CancellationToken::new(),
            tasks: TaskTracker::new(),
            usage,
        }
    }

    pub(super) fn reserve(&self) -> Option<OwnedSemaphorePermit> {
        self.admission.clone().try_acquire_owned().ok()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "completion binds one child turn and one originating script call"
    )]
    pub(super) fn watch(
        self: &Rc<Self>,
        request: &ScriptHostRequest<'_>,
        kind: ScriptChildKind,
        child: &ChatId,
        turn: &str,
        reference: Option<String>,
        disclosure: ScriptDisclosureGuard,
        permit: OwnedSemaphorePermit,
    ) -> Option<Box<dyn FnOnce()>> {
        self.start_watch(ChildWatch {
            invocation: request.invocation,
            index: request.index,
            kind,
            child,
            turn,
            reference,
            disclosure,
            permit,
        })
    }

    fn start_watch(self: &Rc<Self>, watch: ChildWatch<'_>) -> Option<Box<dyn FnOnce()>> {
        let ChildWatch {
            invocation,
            index,
            kind,
            child,
            turn,
            reference,
            disclosure,
            permit,
        } = watch;
        let origin = invocation.origin.clone();
        let signal = origin.reply_chain.lifetime().child_token();
        if signal.is_cancelled() {
            return None;
        }
        let binding = TurnBinding::capture(&self.scope, origin.ledger_key.chat_id(), child)?;
        let revoked = Rc::new(Cell::new(false));
        let watched_child = child.clone();
        let binding_watch = Rc::new(self.scope.chats.subscribe(Rc::new({
            let revoked = revoked.clone();
            move |event| {
                if matches!(
                    event,
                    RegistryEvent::ChatParentUpdated(id)
                        | RegistryEvent::ChatScriptAuthorityUpdated(id)
                        | RegistryEvent::ChatAdded(id)
                        if id == &watched_child
                ) {
                    revoked.set(true);
                }
                Ok(())
            }
        })));
        let pending = self
            .turns
            .wait_for_turn_terminal(child, turn, &signal, abort_error);
        let owner = self.clone();
        let at = invocation.at.clone();
        let (child, turn, ordinal, index) = (
            child.to_string(),
            turn.to_owned(),
            invocation.ordinal,
            index,
        );
        Some(Box::new(move || {
            let tasks = owner.tasks.clone();
            tasks.spawn_local(async move {
                let _permit = permit;
                let _cancel = signal.clone().drop_guard();
                let usage_kind = origin.kind;
                let receipt = tokio::select! {
                    biased;
                    () = owner.stop.cancelled() => { owner.usage.suppressed(usage_kind, ScriptFollowUpSuppression::Stale); return; },
                    () = signal.cancelled() => { owner.usage.suppressed(usage_kind, ScriptFollowUpSuppression::Stale); return; },
                    () = origin.lifetime.cancelled() => { owner.usage.suppressed(usage_kind, ScriptFollowUpSuppression::Stale); return; },
                    result = tokio::time::timeout(Duration::from_secs(300), pending) => {
                        let record = result.ok().and_then(Result::ok).flatten();
                        record.as_ref().map(project_agent_turn_receipt)
                    }
                };
                let result = ScriptChildResult {
                    request_view_id: origin.view_id.to_string(),
                    request_ordinal: ordinal,
                    call_index: index,
                    kind,
                    turn_id: turn,
                    reference,
                    outcome: terminal_outcome(receipt, child),
                };
                let deleted_without_output = matches!(
                    &result.outcome,
                    AgentChildTerminalOutcome::Interrupted {
                        reason: AgentChildInterruptionReason::ChatDeleted,
                        output: AgentChildOutput::Unavailable { .. },
                        ..
                    }
                );
                let scope = owner.scope.clone();
                let disclosure: ScriptDisclosureGuard = Rc::new(move || {
                    let _watch = &binding_watch;
                    disclosure()
                        && !revoked.get()
                        && (binding.is_current(&scope)
                            || (deleted_without_output && binding.is_deleted(&scope)))
                });
                let output = result.to_control_input().and_then(|content| {
                    let (summary, detail) = parse_script_child_result_notice(&content)?;
                    Some(("Garcon Script child", summary, detail, content))
                });
                owner
                    .deliver(
                        origin,
                        Reply::Fixed(output.map(Box::new)),
                        at,
                        signal,
                        disclosure,
                    )
                    .await;
            });
        }))
    }

    async fn deliver(
        &self,
        origin: ScriptInvocationOrigin,
        reply: Reply,
        at: String,
        signal: CancellationToken,
        disclosure: ScriptDisclosureGuard,
    ) {
        let chat = origin.ledger_key.chat_id();
        let suppress = |reason| self.usage.suppressed(origin.kind, reason);
        let current = || !signal.is_cancelled() && disclosure() && self.scope.is_current(&origin);
        if !current() {
            suppress(ScriptFollowUpSuppression::Stale);
            return;
        }
        let Ok(Some(pin)) = self
            .scope
            .store
            .probe_existing_pinned(&origin.ledger_key)
            .await
        else {
            suppress(ScriptFollowUpSuppression::Stale);
            return;
        };
        if !current() {
            suppress(ScriptFollowUpSuppression::Stale);
            return;
        }
        let (output, refresh) = match reply {
            Reply::Fixed(output) => (output.map(|reply| *reply), None),
            Reply::Watch(render) => (render().map(|(output, _)| output), Some(render)),
        };
        let Some((title, summary, detail, content)) = output else {
            suppress(ScriptFollowUpSuppression::Unavailable);
            return;
        };
        if self
            .ledger
            .append_notice(
                chat,
                &origin.view_id,
                TranscriptNoticeInput {
                    title: Some(title),
                    content: &summary,
                    detail: Some(&detail),
                    at: None,
                },
            )
            .is_err()
        {
            suppress(ScriptFollowUpSuppression::Unavailable);
            return;
        }
        drop(pin);
        if !origin.reply_chain.reserve_follow_up() {
            suppress(ScriptFollowUpSuppression::Limit);
            return;
        }
        let guard = ScriptControlCheck::for_reply(
            origin.profile,
            origin.managed,
            origin.reply_chain.clone(),
            {
                let scope = self.scope.clone();
                let origin = origin.clone();
                move || disclosure() && scope.is_current(&origin)
            },
        );
        let guard = match refresh {
            Some(render) => guard.with_reply_refresh(move || {
                let ((_, _, _, content), current) = render()?;
                Some((content, current))
            }),
            None => guard,
        };
        let delivered = self
            .coordinator
            .queue_script_control_input(
                chat,
                ServerControlInput {
                    content,
                    transcript_view_id: origin.view_id.to_string(),
                    created_at: at,
                    receipt: None,
                },
                guard,
                ControlInputSignal {
                    token: &signal,
                    reason: &|| LockAborted.into(),
                },
            )
            .await;
        if delivered.is_err() {
            suppress(ScriptFollowUpSuppression::Unavailable);
        }
    }

    pub(super) fn shutdown(&self) {
        self.stop.cancel();
        self.admission.close();
        self.tasks.close();
    }

    pub(super) async fn drain(&self) {
        self.tasks.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        error::Error,
        rc::Rc,
        time::Duration,
    };

    use async_trait::async_trait;
    use garcon_base::{
        detached_failures::DetachedFailures, keyed_lock::KeyedLock, log::create_logger,
    };
    use garcon_chats::{
        agent_ownership_journal::{
            AgentOwnershipJournal, OwnershipAgentDirectory, OwnershipJournalOptions,
            OwnershipLedger,
        },
        script_invocations::{
            ScriptInvocation, ScriptInvocationKind, ScriptInvocationOrigin, ScriptReplyChain,
        },
        store::{ChatRegistry, ChatRegistryPatch, ChatRemovalReason, NewChatRegistryEntry},
    };
    use garcon_contract::{
        chat_types::UserMessage,
        preambles::ChatPreambleSelection,
        script_permissions::{ScriptTurnProfile, SetWorkspaceScriptPermissionsRequest},
        ws_requests::AgentCommandImage,
    };
    use garcon_execution::{
        accepted_input_transcript::{
            AcceptedInputTranscriptPort, AcceptedInputTranscriptResult, IdentifiedUserInput,
        },
        chat_execution_control_repository::InMemoryChatExecutionControlRepository,
        chat_execution_coordinator::{
            ChatExecutionCoordinator, ChatExecutionCoordinatorDeps, ChatExecutionCoordinatorHost,
            ChatExecutionCoordinatorOptions,
        },
        command_ledger::{
            CommandLedger, CommandTerminalStatus, InterruptionReason, LedgerAcceptInput,
            LedgerAcceptResult,
        },
        control_state::{StoredChatExecutionControlState, StoredControlInputEntry},
        session_types::{AgentSteerOptions, RunAgentTurnOptions},
        types::{
            AgentTurnRunnerPort, ExecutionOperationResult, PrepareSteerDelivery,
            ProjectAdmissionPort, QueuedAttachmentAdmissionPort, UserInputAdmissionOptions,
        },
    };
    use garcon_interface::{
        producer::AgentFinalResponse,
        resources::AgentResourceScope,
        services::{AgentSteerResult, AgentSteerTarget},
    };
    use garcon_js::clock::ManualClock;
    use garcon_ledger::{
        contracts::{LedgerRowData, transcript_view_id},
        store::{InitializeViewInput, LedgerPin, TranscriptLedgerStore},
    };
    use garcon_remote_client::executor_manager_fixture;
    use garcon_stores::{preambles::store::PreambleStore, settings::SettingsStore};
    use tokio::task::LocalSet;
    use tokio_util::sync::CancellationToken;

    use super::*;

    const PARENT: &str = "1796000000000700";
    const CHILD: &str = "1796000000000701";
    const VIEW: &str = "11111111-1111-4111-8111-111111111111";
    const TURN: &str = "22222222-2222-4222-8222-222222222222";
    const AT: &str = "2030-01-01T00:00:00.000Z";

    type BoxError = Box<dyn Error>;

    struct NoAgents;

    impl OwnershipAgentDirectory for NoAgents {
        fn get(
            &self,
            _: &str,
            _: Option<&str>,
        ) -> Option<garcon_chats::agent_ownership_journal::OwnershipAgent> {
            None
        }
    }

    struct NoLedger;

    #[async_trait(?Send)]
    impl OwnershipLedger for NoLedger {
        async fn delete_chat(&self, _: &str) -> Result<(), BoxError> {
            Ok(())
        }
    }

    struct TestHost {
        registry: Rc<ChatRegistry>,
        busy: Cell<bool>,
        dispatched: RefCell<Vec<String>>,
    }

    #[async_trait(?Send)]
    impl ChatExecutionCoordinatorHost for TestHost {
        fn chat_exists(&self, chat_id: &str) -> bool {
            self.registry.has_chat(chat_id)
        }

        fn can_dispatch(&self, _: &str) -> bool {
            true
        }

        fn is_control_input_view_current(
            &self,
            chat_id: &str,
            _: &str,
        ) -> ExecutionOperationResult<bool> {
            Ok(self.registry.has_chat(chat_id))
        }
    }

    #[async_trait(?Send)]
    impl AgentTurnRunnerPort for TestHost {
        async fn run_agent_turn(
            &self,
            _: &str,
            command: &str,
            _: RunAgentTurnOptions,
        ) -> ExecutionOperationResult<()> {
            self.dispatched.borrow_mut().push(command.to_owned());
            Err("synthetic dispatch rejection".into())
        }

        async fn capture_steer_target(
            &self,
            _: &str,
            _: Option<f64>,
        ) -> ExecutionOperationResult<Option<AgentSteerTarget>> {
            Ok(None)
        }

        async fn steer_input(
            &self,
            _: &str,
            _: &str,
            _: &AgentSteerOptions,
            _: Option<&AgentSteerTarget>,
            _: PrepareSteerDelivery<'_>,
            _: Option<f64>,
        ) -> ExecutionOperationResult<AgentSteerResult> {
            Err("unexpected steer".into())
        }

        async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
            Ok(false)
        }

        fn is_chat_running(&self, _: &str) -> bool {
            self.busy.get()
        }
    }

    #[async_trait(?Send)]
    impl AcceptedInputTranscriptPort for TestHost {
        async fn has_matching_input(
            &self,
            _: &str,
            _: &UserMessage,
            _: &UserInputAdmissionOptions,
        ) -> ExecutionOperationResult<bool> {
            Ok(false)
        }

        async fn admit_input(
            &self,
            _: &str,
            _: UserMessage,
            _: IdentifiedUserInput<'_>,
        ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
            Err("unexpected input admission".into())
        }

        fn admit_queued_input(
            &self,
            _: &str,
            _: UserMessage,
            _: IdentifiedUserInput<'_>,
        ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
            Err("unexpected queued input admission".into())
        }

        fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutionOperationResult<()> {
            Ok(())
        }
    }

    #[async_trait(?Send)]
    impl ProjectAdmissionPort for TestHost {
        async fn resolve_available(
            &self,
            _: &str,
            _: Option<f64>,
        ) -> ExecutionOperationResult<String> {
            Ok("/synthetic".into())
        }
    }

    impl QueuedAttachmentAdmissionPort for TestHost {
        fn assert_supported(
            &self,
            _: &str,
            _: &[AgentCommandImage],
        ) -> ExecutionOperationResult<()> {
            Ok(())
        }
    }

    struct Fixture {
        _workspace: tempfile::TempDir,
        _executors_root: tempfile::TempDir,
        _parent_pin: LedgerPin,
        registry: Rc<ChatRegistry>,
        store: Rc<TranscriptLedgerStore>,
        children: Rc<ChildReplies>,
        coordinator: Rc<ChatExecutionCoordinator>,
        host: Rc<TestHost>,
        turns: Rc<CommandLedger>,
        origin: ScriptInvocationOrigin,
    }

    fn chat(id: &str) -> ChatId {
        ChatId::parse_str(id).unwrap()
    }

    impl Fixture {
        async fn new() -> Self {
            let workspace = tempfile::tempdir().unwrap();
            let registry = ChatRegistry::open(workspace.path()).await.unwrap();
            for (id, parent) in [(PARENT, None), (CHILD, Some(PARENT))] {
                let mut entry = NewChatRegistryEntry::new(
                    chat(id),
                    "claude".into(),
                    "synthetic-model".into(),
                    "/synthetic".into(),
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: Vec::new(),
                    },
                );
                entry.entry.parent_chat_id = parent.map(chat);
                assert!(registry.add_chat(entry).unwrap());
            }
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    workspace
                        .path()
                        .join("transcript-ledgers")
                        .to_str()
                        .unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let view = store
                .seed_view_for_test(
                    PARENT,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id(VIEW).unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap()
                .view_id;
            let parent_pin = store.pin_chat_for_test(PARENT).await.unwrap();
            store.register_chat_key(CHILD).unwrap();
            let ledger = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                Default::default(),
            ));
            let settings = SettingsStore::open(workspace.path(), Default::default())
                .await
                .unwrap();
            let initial = settings.script_policy().unwrap();
            settings
                .set_script_policy(SetWorkspaceScriptPermissionsRequest {
                    policy_revision: initial.policy_revision,
                    configure_script_policy: false,
                    scripts_enabled: true,
                    script_defaults: initial.script_defaults,
                    local_script_limits: initial.local_script_limits,
                    cli_defaults: initial.cli_defaults,
                })
                .await
                .unwrap();
            let preambles = PreambleStore::open(workspace.path()).await.unwrap();
            let ownership = AgentOwnershipJournal::open(
                workspace.path(),
                registry.clone(),
                Rc::new(NoAgents),
                Rc::new(NoLedger),
                Rc::new(|_| true),
                OwnershipJournalOptions::default(),
            )
            .await
            .unwrap();
            let (executors_root, executors, _runtime) = executor_manager_fixture::fixture().await;
            let host = Rc::new(TestHost {
                registry: registry.clone(),
                busy: Cell::new(true),
                dispatched: RefCell::new(Vec::new()),
            });
            let coordinator = ChatExecutionCoordinator::new(
                ChatExecutionCoordinatorDeps {
                    turn_runner: host.clone(),
                    input_transcript: host.clone(),
                    get_drain_options: Rc::new(|_| Ok(RunAgentTurnOptions::default())),
                    controls: Rc::new(InMemoryChatExecutionControlRepository::new(
                        "fixture".into(),
                    )),
                    options: ChatExecutionCoordinatorOptions {
                        host: host.clone(),
                        working_directory_settlement: None,
                        project_admission: host.clone(),
                        attachment_admission: host.clone(),
                        selection_admission_lock: Rc::new(KeyedLock::new()),
                        detached_failures: Rc::new(DetachedFailures::new(Rc::new(create_logger(
                            "child-watch-test",
                        )))),
                    },
                },
                Rc::new(ManualClock::new(1000)),
                || uuid::Uuid::new_v4().to_string(),
                || 0.0,
            );
            let turns = Rc::new(
                CommandLedger::new(Default::default(), Rc::new(ManualClock::new(1000))).unwrap(),
            );
            let scope = Rc::new(Scope {
                chats: registry.clone(),
                ownership,
                store: store.clone(),
                executors: executors.clone(),
                settings: settings.clone(),
                preambles,
            });
            let children = Rc::new(ChildReplies::new(
                scope,
                ledger,
                coordinator.clone(),
                turns.clone(),
                Rc::new(ScriptUsage::default()),
            ));
            let parent_entry = registry.get_chat(PARENT).unwrap();
            let authority = registry.script_policy(PARENT).unwrap();
            let origin = ScriptInvocationOrigin {
                selection_revision: parent_entry.preamble_selection.revision,
                libraries: Some(Rc::default()),
                ledger_key: store.capture_chat_key(PARENT).unwrap(),
                view_id: view,
                run_id: "synthetic-run".into(),
                ownership_epoch: parent_entry.agent_ownership_epoch,
                scope: AgentResourceScope {
                    executor_id: "local".into(),
                    instance_id: executors.instance_id("local").unwrap(),
                    integration_id: parent_entry.agent_id,
                },
                lifetime: CancellationToken::new(),
                reply_chain: Rc::new(ScriptReplyChain::default()),
                managed: false,
                kind: ScriptInvocationKind::Python,
                profile: ScriptTurnProfile::Interactive,
                policy_revision: settings.script_authority_generation().unwrap(),
                permissions: authority.script_permissions,
            };
            Self {
                _workspace: workspace,
                _executors_root: executors_root,
                _parent_pin: parent_pin,
                registry,
                store,
                children,
                coordinator,
                host,
                turns,
                origin,
            }
        }

        async fn arm_turn(&self) -> ScriptInvocation {
            assert!(matches!(
                self.turns
                    .accept(&LedgerAcceptInput {
                        command_type: "agent-run".into(),
                        chat_id: CHILD.into(),
                        client_request_id: "synthetic-request".into(),
                        payload: serde_json::json!({}).into(),
                        turn_id: Some(TURN.into()),
                        entry_id: None,
                    })
                    .await
                    .unwrap(),
                LedgerAcceptResult::Accepted { .. }
            ));
            ScriptInvocation {
                origin: self.origin.clone(),
                ordinal: 1,
                at: AT.into(),
            }
        }

        fn spawn_watch(&self, invocation: &ScriptInvocation) {
            let child = chat(CHILD);
            let permit = self.children.reserve().unwrap();
            let spawn = self
                .children
                .start_watch(ChildWatch {
                    invocation,
                    index: 0,
                    kind: ScriptChildKind::StartChat,
                    child: &child,
                    turn: TURN,
                    reference: Some("synthetic-ref".into()),
                    disclosure: Rc::new(|| true),
                    permit,
                })
                .unwrap();
            spawn();
        }

        async fn drain_watch(&self) {
            self.children.tasks.close();
            tokio::time::timeout(Duration::from_secs(10), self.children.drain())
                .await
                .unwrap();
        }

        async fn delete_child(&self) {
            let key = self.store.capture_chat_key(CHILD).unwrap();
            self.store.delete_chat(&key).await.unwrap();
            assert!(
                self.registry
                    .remove_chat(CHILD, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
        }

        async fn recreate_and_delete_child(&self) {
            let mut entry = NewChatRegistryEntry::new(
                chat(CHILD),
                "claude".into(),
                "synthetic-model".into(),
                "/synthetic".into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: Vec::new(),
                },
            );
            entry.entry.parent_chat_id = Some(chat(PARENT));
            assert!(self.registry.add_chat(entry).unwrap());
            let key = self.store.register_chat_key(CHILD).unwrap();
            self.store.delete_chat(&key).await.unwrap();
            assert!(
                self.registry
                    .remove_chat(CHILD, ChatRemovalReason::UserDeletion)
                    .unwrap()
            );
        }

        async fn control(&self) -> StoredChatExecutionControlState {
            self.coordinator
                .read_chat_execution_control(PARENT)
                .await
                .unwrap()
        }

        fn notices(&self) -> Vec<String> {
            self.store
                .current_rows(PARENT)
                .unwrap()
                .into_iter()
                .filter_map(|row| match row.data {
                    LedgerRowData::Notice { message, .. } => Some(message),
                    _ => None,
                })
                .collect()
        }

        async fn close(self) {
            self.children.shutdown();
            self.children.drain().await;
            self.registry.drain().await;
        }
    }

    fn child_result_entries(
        control: &StoredChatExecutionControlState,
    ) -> Vec<&StoredControlInputEntry> {
        control
            .control_entries
            .iter()
            .filter(|entry| entry.input.content.starts_with("<garcon-child-result>"))
            .collect()
    }

    async fn assert_child_deleted_suppresses(fixture: Fixture, revoke: impl AsyncFnOnce(&Fixture)) {
        let invocation = fixture.arm_turn().await;
        fixture.spawn_watch(&invocation);
        revoke(&fixture).await;
        fixture.delete_child().await;
        fixture
            .turns
            .mark_public_terminal(CHILD, TURN, Some(InterruptionReason::ChatDeleted))
            .await
            .unwrap();
        fixture.drain_watch().await;
        assert!(fixture.notices().is_empty());
        assert!(child_result_entries(&fixture.control().await).is_empty());
        fixture.close().await;
    }

    #[tokio::test]
    async fn deleted_child_without_output_delivers_child_result() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::new().await;
                let invocation = fixture.arm_turn().await;
                fixture.spawn_watch(&invocation);
                fixture.delete_child().await;
                fixture
                    .turns
                    .mark_public_terminal(CHILD, TURN, Some(InterruptionReason::ChatDeleted))
                    .await
                    .unwrap();
                fixture.drain_watch().await;
                assert_eq!(fixture.notices(), vec!["Script child was interrupted."]);
                let control = fixture.control().await;
                let entries = child_result_entries(&control);
                assert_eq!(entries.len(), 1);
                assert!(entries[0].script_guard.as_ref().unwrap().is_current());
                fixture.close().await;
            })
            .await;
    }

    #[tokio::test]
    async fn reparenting_child_away_and_back_suppresses_deleted_child_result() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::new().await;
                assert_child_deleted_suppresses(fixture, async |fixture| {
                    fixture
                        .registry
                        .set_delegation_parent_phased(CHILD, None)
                        .await
                        .unwrap()
                        .unwrap();
                    fixture
                        .registry
                        .set_delegation_parent_phased(CHILD, Some(chat(PARENT)))
                        .await
                        .unwrap()
                        .unwrap();
                })
                .await;
            })
            .await;
    }

    #[tokio::test]
    async fn child_authority_replacement_suppresses_deleted_child_result() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::new().await;
                assert_child_deleted_suppresses(fixture, async |fixture| {
                    fixture
                        .registry
                        .update_chat_phased(
                            CHILD,
                            ChatRegistryPatch {
                                agent_ownership_epoch: Some("synthetic-reassigned".into()),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap()
                        .unwrap();
                })
                .await;
            })
            .await;
    }

    #[tokio::test]
    async fn recreating_deleted_child_suppresses_queued_child_result_on_drain() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::new().await;
                let invocation = fixture.arm_turn().await;
                fixture.spawn_watch(&invocation);
                fixture.delete_child().await;
                fixture
                    .turns
                    .mark_public_terminal(CHILD, TURN, Some(InterruptionReason::ChatDeleted))
                    .await
                    .unwrap();
                fixture.drain_watch().await;
                let queued = fixture.control().await;
                let entries = child_result_entries(&queued);
                assert_eq!(entries.len(), 1);
                let guard = entries[0].script_guard.as_ref().unwrap().clone();
                assert!(guard.is_current());
                fixture.recreate_and_delete_child().await;
                assert!(!guard.is_current());
                fixture.host.busy.set(false);
                fixture.coordinator.trigger_drain(PARENT).await.unwrap();
                assert!(child_result_entries(&fixture.control().await).is_empty());
                assert!(fixture.host.dispatched.borrow().is_empty());
                fixture.close().await;
            })
            .await;
    }

    #[tokio::test]
    async fn completed_child_output_is_suppressed_after_child_deletion() {
        LocalSet::new()
            .run_until(async {
                let fixture = Fixture::new().await;
                let invocation = fixture.arm_turn().await;
                fixture.spawn_watch(&invocation);
                let record = fixture.turns.get_turn_record(CHILD, TURN).await.unwrap();
                fixture
                    .turns
                    .set_turn_result(
                        CHILD,
                        TURN,
                        Some(&AgentFinalResponse::Text {
                            text: "synthetic child output".into(),
                        }),
                    )
                    .await
                    .unwrap();
                fixture
                    .turns
                    .settle_terminal(&record.key, CommandTerminalStatus::Finished, [])
                    .await
                    .unwrap();
                fixture.delete_child().await;
                fixture
                    .turns
                    .mark_public_terminal(CHILD, TURN, None)
                    .await
                    .unwrap();
                fixture.drain_watch().await;
                assert!(fixture.notices().is_empty());
                assert!(child_result_entries(&fixture.control().await).is_empty());
                fixture.close().await;
            })
            .await;
    }
}
