use super::*;

use crate::{
    chat_execution_control_repository::{
        ChatExecutionControlRepository, InMemoryChatExecutionControlRepository,
    },
    control_input_delivery::ControlInputSignal,
    control_state::{ScriptControlCheck, StoredChatExecutionControlState},
    types::{ServerControlDisposition, ServerControlInput},
};
use garcon_contract::queue_state::{QueuePause, QueuePauseKind};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct DispatchLog(RefCell<Vec<String>>, Cell<bool>);

impl garcon_base::log::Logger for DispatchLog {
    fn debug(&self, _: &str) {}
    fn info(&self, _: &str) {}
    fn warn(&self, _: &str) {}
    fn error(&self, message: &str) {
        assert!(!self.1.replace(false), "synthetic reporting panic");
        self.0.borrow_mut().push(message.into());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptSteerReply {
    EndsDuringCapture,
    BusyBeforeAdmission,
    SnippetRefusal,
    BusyAfterAdmission,
    UnrelatedBusy,
    Accepted,
    Unknown,
    NotSteerable,
    QueueFull,
    InvalidInput,
}

struct DispatchPorts {
    log: Rc<DispatchLog>,
    steerable: Cell<bool>,
    fail_drain: Cell<bool>,
    steer_reply: Cell<ScriptSteerReply>,
    during_capture: RefCell<Option<Box<dyn Fn()>>>,
}

impl DispatchPorts {
    fn new(log: Rc<DispatchLog>) -> Self {
        Self {
            log,
            steerable: Cell::new(true),
            fail_drain: Cell::new(false),
            steer_reply: Cell::new(ScriptSteerReply::Accepted),
            during_capture: RefCell::new(None),
        }
    }
}

impl ChatExecutionCoordinatorHost for DispatchPorts {
    fn chat_exists(&self, _: &str) -> bool {
        true
    }
    fn queue_settings_current(&self, _: &str) -> bool {
        !matches!(
            self.steer_reply.get(),
            ScriptSteerReply::BusyBeforeAdmission | ScriptSteerReply::BusyAfterAdmission
        )
    }
    fn can_dispatch(&self, _: &str) -> bool {
        assert!(self.fail_drain.get());
        true
    }
    fn capture_queue_drain(&self, _: &str) -> ExecutionOperationResult<Option<QueueDrainLedger>> {
        assert!(self.fail_drain.replace(false));
        Err(std::io::Error::other("synthetic drain failure").into())
    }
    fn is_control_input_view_current(&self, _: &str, _: &str) -> ExecutionOperationResult<bool> {
        unreachable!()
    }
}

#[async_trait(?Send)]
impl AgentTurnRunnerPort for DispatchPorts {
    async fn run_agent_turn(
        &self,
        _: &str,
        _: &str,
        _: RunAgentTurnOptions,
    ) -> ExecutionOperationResult<()> {
        unreachable!()
    }
    async fn capture_steer_target(
        &self,
        _: &str,
        _: Option<f64>,
    ) -> ExecutionOperationResult<Option<garcon_interface::services::AgentSteerTarget>> {
        use garcon_interface::{
            resources::{AgentResourceRef, AgentResourceScope},
            services::AgentSteerTargetKind,
        };
        self.log.0.borrow_mut().push("capture".into());
        if let Some(during_capture) = self.during_capture.borrow_mut().take() {
            during_capture();
        }
        if !self.steerable.get() {
            return Ok(None);
        }
        Ok(Some(AgentResourceRef {
            scope: AgentResourceScope {
                executor_id: "executor".into(),
                instance_id: "instance".into(),
                integration_id: "agent".into(),
            },
            kind: AgentSteerTargetKind::SteerTarget,
            id: "active-target".into(),
        }))
    }
    async fn steer_input(
        &self,
        _: &str,
        content: &str,
        options: &crate::session_types::AgentSteerOptions,
        target: Option<&garcon_interface::services::AgentSteerTarget>,
        prepare: PrepareSteerDelivery<'_>,
        _: Option<f64>,
    ) -> ExecutionOperationResult<garcon_interface::services::AgentSteerResult> {
        use garcon_interface::services::{
            AgentSteerFailureOutcome, AgentSteerRejectionReason, AgentSteerResult,
        };
        assert_eq!(target.unwrap().id, "active-target");
        assert_eq!(options.transcript_view_id, "target-view");
        self.log.0.borrow_mut().push("prepare".into());
        prepare().await?;
        self.log.0.borrow_mut().push(format!("steer {content}"));
        Ok(match self.steer_reply.get() {
            ScriptSteerReply::BusyAfterAdmission => return Err(script_busy().into()),
            ScriptSteerReply::EndsDuringCapture
            | ScriptSteerReply::BusyBeforeAdmission
            | ScriptSteerReply::SnippetRefusal
            | ScriptSteerReply::UnrelatedBusy => {
                unreachable!()
            }
            ScriptSteerReply::Accepted => AgentSteerResult::Accepted,
            ScriptSteerReply::Unknown => AgentSteerResult::Failed {
                outcome: AgentSteerFailureOutcome::Unknown,
                message: "Synthetic lost acknowledgement".into(),
            },
            ScriptSteerReply::InvalidInput => AgentSteerResult::Rejected {
                reason: AgentSteerRejectionReason::InvalidInput,
                message: "Invalid steering input".into(),
            },
            ScriptSteerReply::QueueFull => AgentSteerResult::Rejected {
                reason: AgentSteerRejectionReason::ProviderRejected,
                message: "Steering queue is full".into(),
            },
            ScriptSteerReply::NotSteerable => AgentSteerResult::Rejected {
                reason: AgentSteerRejectionReason::TurnNotSteerable,
                message: "Synthetic not steerable".into(),
            },
        })
    }
    async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
        Ok(true)
    }
    fn is_chat_running(&self, _: &str) -> bool {
        !self.fail_drain.get()
    }
}

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for DispatchPorts {
    async fn has_matching_input(
        &self,
        _: &str,
        _: &garcon_contract::chat_types::UserMessage,
        _: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        unreachable!()
    }
    async fn admit_input(
        &self,
        _: &str,
        message: garcon_contract::chat_types::UserMessage,
        input: crate::accepted_input_transcript::IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<crate::accepted_input_transcript::AcceptedInputTranscriptResult>
    {
        assert_eq!(input.options.turn_id.as_deref(), Some("active-turn"));
        input
            .options
            .script_control_guard
            .as_ref()
            .expect("script steering must guard transcript admission")
            .check()?;
        if matches!(
            self.steer_reply.get(),
            ScriptSteerReply::BusyBeforeAdmission | ScriptSteerReply::UnrelatedBusy
        ) {
            return Err(script_busy().into());
        }
        if self.steer_reply.get() == ScriptSteerReply::SnippetRefusal {
            return Err(DomainError::new(
                ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID,
                "Cannot combine snippets",
                422,
                false,
            )
            .into());
        }
        let mut log = self.log.0.borrow_mut();
        log.push(format!("admit {}", message.content));
        if let Some(presentation) = &message.presentation {
            log.push(format!("admitted style {presentation:?}"));
        }
        Ok(crate::accepted_input_transcript::AcceptedInputTranscriptResult { inserted: true })
    }
    fn admit_queued_input(
        &self,
        _: &str,
        _: garcon_contract::chat_types::UserMessage,
        _: crate::accepted_input_transcript::IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<crate::accepted_input_transcript::AcceptedInputTranscriptResult>
    {
        unreachable!()
    }
    fn discard_prepared_input(&self, _: &str, _: Option<&str>) -> ExecutionOperationResult<()> {
        self.log.0.borrow_mut().push("cleanup".into());
        Ok(())
    }
}

#[async_trait(?Send)]
impl ProjectAdmissionPort for DispatchPorts {
    async fn resolve_available(&self, _: &str, _: Option<f64>) -> ExecutionOperationResult<String> {
        unreachable!()
    }
}

impl QueuedAttachmentAdmissionPort for DispatchPorts {
    fn assert_supported(
        &self,
        _: &str,
        _: &[garcon_contract::ws_requests::AgentCommandImage],
    ) -> ExecutionOperationResult<()> {
        unreachable!()
    }
}

#[tokio::test]
async fn reports_detached_dispatch_failures_once_and_does_not_report_waited_failures() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(3),
                assert_dispatch_reporting(),
            )
            .await
            .unwrap();
        })
        .await;
}

fn dispatch_fixture(log: Rc<DispatchLog>) -> Rc<ChatExecutionCoordinator> {
    dispatch_fixture_with_id(log, || unreachable!())
}

fn dispatch_fixture_with_id(
    log: Rc<DispatchLog>,
    new_id: impl Fn() -> String + 'static,
) -> Rc<ChatExecutionCoordinator> {
    use crate::chat_execution_control_repository::InMemoryChatExecutionControlRepository;
    dispatch_fixture_with_controls(
        log,
        new_id,
        Rc::new(InMemoryChatExecutionControlRepository::new(
            "fixture".into(),
        )),
    )
}

fn dispatch_fixture_with_controls(
    log: Rc<DispatchLog>,
    new_id: impl Fn() -> String + 'static,
    controls: Rc<dyn crate::chat_execution_control_repository::ChatExecutionControlRepository>,
) -> Rc<ChatExecutionCoordinator> {
    dispatch_fixture_with_ports(log, new_id, controls).0
}

fn dispatch_fixture_with_ports(
    log: Rc<DispatchLog>,
    new_id: impl Fn() -> String + 'static,
    controls: Rc<dyn crate::chat_execution_control_repository::ChatExecutionControlRepository>,
) -> (Rc<ChatExecutionCoordinator>, Rc<DispatchPorts>) {
    use garcon_base::detached_failures::DetachedFailures;

    let ports = Rc::new(DispatchPorts::new(log.clone()));
    let coordinator = ChatExecutionCoordinator::new(
        ChatExecutionCoordinatorDeps {
            turn_runner: ports.clone(),
            input_transcript: ports.clone(),
            get_drain_options: Rc::new(|_| unreachable!()),
            controls,
            options: ChatExecutionCoordinatorOptions {
                host: ports.clone(),
                working_directory_settlement: None,
                project_admission: ports.clone(),
                attachment_admission: ports.clone(),
                selection_admission_lock: Rc::new(KeyedLock::new()),
                detached_failures: Rc::new(DetachedFailures::new(log)),
            },
        },
        Rc::new(garcon_js::clock::ManualClock::new(0)),
        new_id,
        || 0.0,
    );
    (coordinator, ports)
}

struct ScriptDelivery {
    coordinator: Rc<ChatExecutionCoordinator>,
    ports: Rc<DispatchPorts>,
    controls: Rc<InMemoryChatExecutionControlRepository>,
    log: Rc<DispatchLog>,
    chat: ChatId,
    token: CancellationToken,
    authorized: Rc<Cell<bool>>,
}

impl ScriptDelivery {
    fn new() -> Self {
        let log = Rc::new(DispatchLog::default());
        let controls = Rc::new(InMemoryChatExecutionControlRepository::new(
            "fixture".into(),
        ));
        let (coordinator, ports) =
            dispatch_fixture_with_ports(log.clone(), || "reservation".into(), controls.clone());
        let chat = ChatId::parse_str("1700000000000001").unwrap();
        coordinator
            .ownership
            .reserve_direct(
                &chat,
                &TurnIdentity {
                    turn_id: Some("active-turn".into()),
                    client_request_id: Some("original".into()),
                },
            )
            .unwrap();
        Self {
            coordinator,
            ports,
            controls,
            log,
            chat,
            token: CancellationToken::new(),
            authorized: Rc::new(Cell::new(true)),
        }
    }

    async fn deliver(
        &self,
        run_id: &str,
        content: &str,
        guard: ScriptControlCheck,
    ) -> ExecutionOperationResult<ServerControlDisposition> {
        self.coordinator
            .deliver_script_control_input(
                &self.chat,
                run_id,
                ServerControlInput {
                    content: content.into(),
                    transcript_view_id: "target-view".into(),
                    created_at: "2026-07-01T00:00:00.000Z".into(),
                    receipt: None,
                },
                guard,
                ControlInputSignal {
                    token: &self.token,
                    reason: &|| garcon_base::keyed_lock::LockAborted.into(),
                },
            )
            .await
    }

    fn active_guard(&self) -> ScriptControlCheck {
        let authorized = self.authorized.clone();
        ScriptControlCheck::for_reply(Default::default(), false, Rc::default(), move || {
            authorized.get()
        })
    }

    async fn control(&self) -> StoredChatExecutionControlState {
        self.coordinator
            .controls
            .read(self.chat.as_str())
            .await
            .unwrap()
            .as_ref()
            .clone()
    }

    async fn assert_queued(&self, content: &str, count: usize) {
        let control = self.control().await;
        assert_eq!(control.control_entries.len(), count);
        assert_eq!(
            control
                .control_entries
                .last()
                .unwrap()
                .input
                .content
                .as_str(),
            content
        );
    }

    fn events(&self) -> Vec<String> {
        self.log.0.borrow().clone()
    }

    fn assert_events(&self, expected: &[&str]) {
        assert_eq!(
            self.events().iter().map(String::as_str).collect::<Vec<_>>(),
            expected
        );
    }

    fn pause(&self) {
        pause_queue(&self.controls, &self.chat);
    }
}

fn pause_queue(controls: &InMemoryChatExecutionControlRepository, chat: &ChatId) {
    let mut state = controls.load(chat.as_str());
    Rc::make_mut(&mut state).pause = Some(QueuePause {
        id: "pause".into(),
        kind: QueuePauseKind::Manual {
            paused_at: "2026-07-01T00:00:00.000Z".into(),
        },
    });
    assert!(controls.save(chat.as_str(), state).is_ok());
}

async fn run_local(future: impl std::future::Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(future).await;
}

#[tokio::test]
async fn shutdown_while_reading_handoff_control_finishes_dispatch_without_reserving() {
    use crate::types::ChatExecutionCommands;
    tokio::task::LocalSet::new()
        .run_until(async {
            let chat = "1700000000000001";
            let log = Rc::new(DispatchLog::default());
            let coordinator = dispatch_fixture(log.clone());
            let mut hold = Box::pin(coordinator.controls.with_control(chat, |_| {
                std::future::pending::<ExecutionOperationResult<()>>()
            }));
            assert!(futures::poll!(&mut hold).is_pending());
            let owner = coordinator.clone();
            coordinator.track_dispatch(Box::pin(async move {
                if owner.read_queued_handoff_control(chat).await?.is_some() {
                    owner.reserve_transcript_snapshot(chat)?;
                }
                Ok(())
            }));
            coordinator.begin_shutdown();
            drop(hold);
            coordinator.wait_for_dispatches().await.unwrap();
            assert!(log.0.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn shutdown_while_waiting_for_queue_control_suppresses_handoff_failure() {
    use crate::{
        chat_execution_control_repository::{
            ChatExecutionControlRepository, InMemoryChatExecutionControlRepository,
        },
        control_state::{StoredQueueEntry, StoredQueueEntryStatus},
    };
    let chat = "1700000000000001";
    let controls = Rc::new(InMemoryChatExecutionControlRepository::new(
        "fixture".into(),
    ));
    let mut before = controls.load(chat);
    Rc::make_mut(&mut before).entries.push(StoredQueueEntry {
        id: "switch".into(),
        content: "synthetic".into(),
        kind: garcon_contract::queue_state::QueueEntryKind::Turn,
        images: vec![],
        revision: 1,
        status: StoredQueueEntryStatus::Queued,
        created_at: "2026-07-01T00:00:00.000Z".into(),
        updated_at: "2026-07-01T00:00:00.000Z".into(),
        submission: None,
        owner: None,
    });
    let before = controls.save(chat, before).unwrap();
    let coordinator = dispatch_fixture_with_controls(
        Rc::new(DispatchLog::default()),
        || "synthetic".into(),
        controls.clone(),
    );
    let mut hold = Box::pin(coordinator.controls.with_control(chat, |_| {
        std::future::pending::<ExecutionOperationResult<()>>()
    }));
    assert!(futures::poll!(&mut hold).is_pending());
    let error = std::io::Error::other("handoff aborted");
    let mut fail = Box::pin(coordinator.fail_queued_handoff(chat, &before.entries[0], &error));
    assert!(futures::poll!(&mut fail).is_pending());
    coordinator.begin_shutdown();
    drop(hold);
    assert!(!fail.await.unwrap());
    assert_eq!(controls.load(chat), before);
}

#[tokio::test]
async fn workflow_stop_refuses_a_revoked_claim_and_never_retargets_another_turn() {
    use crate::workflow_control::{WorkflowControlCheck, WorkflowControlRefused};

    let coordinator = dispatch_fixture_with_id(Rc::new(DispatchLog::default()), || {
        "synthetic-reservation".into()
    });
    let chat = "1700000000000001";
    let id = ChatId::parse_str(chat).unwrap();
    let current = TurnIdentity {
        turn_id: Some("current-turn".into()),
        client_request_id: None,
    };
    let old = TurnIdentity {
        turn_id: Some("previous-turn".into()),
        client_request_id: None,
    };
    let _reservation = coordinator.ownership.reserve_direct(&id, &current).unwrap();
    let allow = WorkflowControlCheck::new(|| Ok(()));
    let denied = WorkflowControlCheck::new(|| Err("synthetic revoked claim".into()));
    assert_eq!(
        coordinator
            .stop_workflow_turn(chat, &old, &allow)
            .await
            .unwrap(),
        ManagedStopOutcome::NotCurrent,
    );
    let error = coordinator
        .stop_workflow_turn(chat, &current, &denied)
        .await
        .unwrap_err();
    assert!(error.is::<WorkflowControlRefused>());
    assert_eq!(
        coordinator.workflow_stop_turn(chat).as_deref(),
        Some("current-turn")
    );
}

async fn queue_inter_agent_message(fixture: &ScriptDelivery) {
    use crate::control_state::{StoredControlInput, StoredControlReceipt};
    use garcon_contract::transcript_notice_details::TranscriptNoticeDetail;

    fixture
        .coordinator
        .controls
        .enqueue_control(
            &fixture.chat,
            &StoredControlInput {
                content: "queued".into(),
                transcript_view_id: "target-view".into(),
                created_at: "2026-07-01T00:00:00.000Z".into(),
                receipt: Some(StoredControlReceipt {
                    title: "Message".into(),
                    content: "queued".into(),
                    detail: Box::new(TranscriptNoticeDetail::InterAgentMessageReceived {
                        from_run_id: None,
                        from_chat_id: None,
                    }),
                }),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn drain_start_failure_does_not_refuse_a_stored_reply() {
    run_local(async {
        let log = Rc::new(DispatchLog::default());
        let (owner, ports) = dispatch_fixture_with_ports(
            log,
            || "reservation".into(),
            Rc::new(InMemoryChatExecutionControlRepository::new(
                "fixture".into(),
            )),
        );
        ports.fail_drain.set(true);
        let chat = "1700000000000001";
        owner
            .enqueue_checked_message(
                chat,
                &ServerControlInput {
                    content: "Recorded".into(),
                    transcript_view_id: "target-view".into(),
                    created_at: "2026-07-01T00:00:00.000Z".into(),
                    receipt: None,
                },
                ScriptControlCheck::new(|| true),
                ControlInputSignal {
                    token: &CancellationToken::new(),
                    reason: &|| garcon_base::keyed_lock::LockAborted.into(),
                },
                Some(crate::control_state::ParentReply::Recorded),
            )
            .await
            .unwrap();
        assert!(!ports.fail_drain.get());
        assert_eq!(
            owner
                .controls
                .read(chat)
                .await
                .unwrap()
                .control_entries
                .len(),
            1
        );
    })
    .await;
}

#[tokio::test]
async fn a_waiting_parent_reply_allows_a_resume_with_sender_and_does_not_pause_on_stop() {
    run_local(async {
        let fixture = ScriptDelivery::new();
        let owner = &fixture.coordinator;
        owner
            .enqueue_checked_message(
                &fixture.chat,
                &ServerControlInput {
                    content: "First".into(),
                    transcript_view_id: "target-view".into(),
                    created_at: "2026-07-01T00:00:00.000Z".into(),
                    receipt: None,
                },
                fixture.active_guard(),
                ControlInputSignal {
                    token: &fixture.token,
                    reason: &|| garcon_base::keyed_lock::LockAborted.into(),
                },
                Some(crate::control_state::ParentReply::Pending(
                    garcon_contract::user_message_presentation::UserMessagePresentation::Collapsed,
                )),
            )
            .await
            .unwrap();
        let view =
            garcon_ledger::contracts::transcript_view_id("01010101-0101-4101-8101-010101010101")
                .unwrap();
        use garcon_contract::user_message_presentation::UserMessagePresentation;
        let reply = UserMessagePresentation::ReplyFrom {
            from_chat_id: ChatId::parse_str("1700000000000002").unwrap(),
            presentation: None,
            title: None,
            collapsed: false,
        };
        let result = owner
            .steer_script_message_locked(
                garcon_chats::agent_resume_controller::AgentResumeRequest {
                    source_chat_id: "1700000000000002",
                    source_view_id: &view,
                    chat_id: &fixture.chat,
                    command: "Second",
                    user_message_presentation: Some(reply),
                    client_request_id: "request".into(),
                    client_message_id: "message".into(),
                },
                "target-view",
                1000.0,
                fixture.active_guard(),
                Box::new(|_| {}),
            )
            .await;
        assert_eq!(result.unwrap(), "active-turn");
        assert!(
            owner
                .stop(&fixture.chat)
                .await
                .unwrap()
                .control
                .pause
                .is_none()
        );
        assert_eq!(fixture.control().await.control_entries.len(), 1);
        owner.delete_chat_queue_file(&fixture.chat).await.unwrap();
        assert!(fixture.control().await.control_entries.is_empty());
    })
    .await;
}

#[tokio::test]
async fn script_child_stop_and_user_stop_differ_for_inter_agent_messages() {
    run_local(async {
        for paused in [false, true] {
            let fixture = ScriptDelivery::new();
            queue_inter_agent_message(&fixture).await;
            if paused {
                fixture.pause();
            }
            let result = fixture.coordinator.stop(&fixture.chat).await.unwrap();
            assert_eq!(result.control.pause.is_some(), paused);
            assert_eq!(result.control.control_entries.len(), 1);
        }
    })
    .await;
}

#[tokio::test]
async fn script_child_stop_pauses_pending_input_only_for_the_captured_turn() {
    run_local(async {
        let fixture = ScriptDelivery::new();
        let owner = &fixture.coordinator;
        let chat = fixture.chat.as_str();
        queue_inter_agent_message(&fixture).await;
        let captured = owner.capture_script_stop_turn(chat).unwrap();
        assert_eq!(
            owner
                .stop_script_child(chat, None, fixture.active_guard())
                .await
                .unwrap(),
            ManagedStopOutcome::NotCurrent
        );
        assert!(fixture.control().await.pause.is_none());
        assert_eq!(
            owner
                .stop_script_child(chat, Some(captured), fixture.active_guard())
                .await
                .unwrap(),
            ManagedStopOutcome::InterruptRequested
        );
        let control = fixture.control().await;
        assert!(matches!(
            control.pause.unwrap().kind,
            QueuePauseKind::Manual { .. }
        ));
        assert_eq!(control.control_entries.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn script_child_stop_refuses_drift_and_revocation_and_reports_an_idle_turn() {
    use crate::control_state::ScriptControlCheck;
    use garcon_base::keyed_lock::LockAborted;

    let coordinator = dispatch_fixture_with_id(Rc::new(DispatchLog::default()), || {
        "synthetic-reservation".into()
    });
    let chat = "1700000000000001";
    let id = ChatId::parse_str(chat).unwrap();
    let identity = |turn: &str| TurnIdentity {
        turn_id: Some(turn.into()),
        client_request_id: None,
    };
    let first = identity("previous-turn");
    let _reservation = coordinator.ownership.reserve_direct(&id, &first).unwrap();
    let captured = coordinator.capture_script_stop_turn(chat);
    assert_eq!(captured.as_ref(), Some(&first));
    let attempt = coordinator.ownership.attempt(chat).unwrap();
    assert!(coordinator.ownership.retire_attempt(chat, &attempt, None));
    let current = identity("current-turn");
    let _reservation = coordinator.ownership.reserve_direct(&id, &current).unwrap();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let _subscription = coordinator.on_stop_requested({
        let requests = requests.clone();
        move |chat| requests.borrow_mut().push(chat.to_owned())
    });
    let grant = Rc::new(Cell::new(true));
    let guard = ScriptControlCheck::new({
        let grant = grant.clone();
        move || grant.get()
    });

    assert_eq!(
        coordinator
            .stop_script_child(chat, captured, guard.clone())
            .await
            .unwrap(),
        ManagedStopOutcome::NotCurrent
    );
    let captured = coordinator.capture_script_stop_turn(chat);
    assert_eq!(captured.as_ref(), Some(&current));
    grant.set(false);
    let error = coordinator
        .stop_script_child(chat, captured, guard.clone())
        .await
        .unwrap_err();
    assert!(error.is::<LockAborted>());
    assert_eq!(coordinator.capture_script_stop_turn(chat), Some(current));
    assert!(requests.borrow().is_empty());

    grant.set(true);
    coordinator
        .ownership
        .mark_run_terminal_committed(chat, "current-turn");
    let captured = coordinator.capture_script_stop_turn(chat);
    assert!(captured.is_none());
    assert_eq!(
        coordinator
            .stop_script_child(chat, captured, guard)
            .await
            .unwrap(),
        ManagedStopOutcome::AlreadyIdle
    );
    assert_eq!(requests.borrow().as_slice(), [chat]);
}

async fn assert_dispatch_reporting() {
    let log = Rc::new(DispatchLog::default());
    let coordinator = dispatch_fixture(log.clone());
    for observed in [false, true] {
        let (release, held) = tokio::sync::oneshot::channel();
        coordinator.track_dispatch(Box::pin(async move {
            held.await.unwrap();
            Err("Synthetic dispatch failure".into())
        }));
        if observed {
            let mut observed_failure = std::pin::pin!(coordinator.wait_for_dispatches());
            assert!(futures::poll!(&mut observed_failure).is_pending());
            release.send(()).unwrap();
            assert_eq!(
                observed_failure.await.unwrap_err().to_string(),
                "Synthetic dispatch failure"
            );
        } else {
            let mut done = coordinator
                .dispatch_tasks
                .borrow()
                .values()
                .next()
                .unwrap()
                .done
                .subscribe();
            release.send(()).unwrap();
            done.changed().await.unwrap();
        }
        assert_eq!(
            *log.0.borrow(),
            ["unhandled rejection (non-fatal): Synthetic dispatch failure"]
        );
    }
}

#[tokio::test]
async fn a_cancelled_waiter_no_longer_counts_as_observing_task_failure() {
    let task = TrackedTask::<()>::new();
    let mut waiter = Box::pin(task.wait());
    assert!(futures::poll!(&mut waiter).is_pending());
    assert_eq!(task.waiters.get(), 1);
    drop(waiter);
    assert_eq!(task.waiters.get(), 0);
}

#[tokio::test]
async fn shared_task_waiters_keep_the_domain_error_name_and_code() {
    let task = TrackedTask::<()>::new();
    task.done
        .send_replace(Some(Err(Rc::new(Box::new(DomainError::new_validation(
            "Synthetic invalid input",
        ))))));
    for _ in 0..2 {
        let error = task.wait().await.unwrap_err();
        let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
            panic!("shared task error metadata was erased");
        };
        let metadata = diagnostic.diagnostic_metadata();
        assert_eq!(metadata.name, "ValidationDomainError");
        assert_eq!(metadata.code, Some(ErrorCode::VALIDATION_FAILED.as_str()));
        assert_eq!(error.to_string(), "Synthetic invalid input");
    }
}

#[tokio::test]
async fn shared_task_waiters_keep_a_crate_specific_diagnostic() {
    let task = TrackedTask::<()>::new();
    task.done.send_replace(Some(Err(Rc::new(Box::new(
        crate::command_ledger::CommandLedgerError::InvalidTime(garcon_js::clock::InvalidTimeValue),
    )))));
    let error = task.wait().await.unwrap_err();
    let ErrorInput::Diagnostic(diagnostic) = execution_error_input(error.as_ref()) else {
        panic!("shared task error metadata was erased");
    };
    assert_eq!(diagnostic.diagnostic_metadata().name, "RangeError");
}

fn synthetic_panic() -> ExecutionOperationResult<()> {
    panic!("synthetic dispatch panic")
}

fn retained_dispatch(coordinator: &ChatExecutionCoordinator) -> Rc<TrackedTask<()>> {
    let tasks = coordinator.dispatch_tasks.borrow();
    assert_eq!(tasks.len(), 1);
    tasks.values().next().unwrap().clone()
}

async fn settled(task: &TrackedTask<()>) -> String {
    let mut done = task.done.subscribe();
    let result = done
        .wait_for(Option::is_some)
        .await
        .unwrap()
        .clone()
        .unwrap();
    result.unwrap_err().to_string()
}

#[tokio::test]
async fn dispatch_prefix_and_continuation_panics_settle_tracked_waiters() {
    tokio::task::LocalSet::new()
        .run_until(async {
            tokio::time::timeout(std::time::Duration::from_secs(3), assert_dispatch_panics())
                .await
                .unwrap();
        })
        .await;
}

async fn assert_dispatch_panics() {
    let log = Rc::new(DispatchLog::default());
    let coordinator = dispatch_fixture(log.clone());

    coordinator.track_dispatch(Box::pin(async { synthetic_panic() }));
    let prefix = retained_dispatch(&coordinator);
    assert_eq!(settled(&prefix).await, "Internal server error");
    tokio::task::yield_now().await;
    assert!(coordinator.dispatch_tasks.borrow().is_empty());

    let (release, held) = tokio::sync::oneshot::channel();
    coordinator.track_dispatch(Box::pin(async move {
        held.await.unwrap();
        synthetic_panic()
    }));
    let continuation = retained_dispatch(&coordinator);
    let mut first = std::pin::pin!(coordinator.wait_for_dispatches());
    let mut second = std::pin::pin!(coordinator.wait_for_dispatches());
    assert!(futures::poll!(&mut first).is_pending());
    assert!(futures::poll!(&mut second).is_pending());
    release.send(()).unwrap();
    assert_eq!(
        first.await.unwrap_err().to_string(),
        "Internal server error"
    );
    assert_eq!(
        second.await.unwrap_err().to_string(),
        "Internal server error"
    );
    assert_eq!(settled(&continuation).await, "Internal server error");
    assert!(coordinator.dispatch_tasks.borrow().is_empty());
    assert!(
        log.0.borrow().is_empty(),
        "a contained panic is not also a rejection"
    );

    log.1.set(true);
    coordinator.track_dispatch(Box::pin(async { Err("Synthetic dispatch failure".into()) }));
    let reporting = retained_dispatch(&coordinator);
    assert_eq!(settled(&reporting).await, "Internal server error");
    tokio::task::yield_now().await;
    assert!(coordinator.dispatch_tasks.borrow().is_empty());

    let fault = test_fault::arm_once("execution.dispatch.settle");
    let (release, held) = tokio::sync::oneshot::channel();
    coordinator.track_dispatch(Box::pin(async move {
        held.await.unwrap();
        Ok(())
    }));
    let mut waiter = std::pin::pin!(coordinator.wait_for_dispatches());
    assert!(futures::poll!(&mut waiter).is_pending());
    release.send(()).unwrap();
    assert_eq!(
        waiter.await.unwrap_err().to_string(),
        "Internal server error",
        "the task guard settles waiters when settlement itself panics"
    );
    drop(fault);
    tokio::task::yield_now().await;
    assert!(coordinator.dispatch_tasks.borrow().is_empty());

    coordinator.track_dispatch(Box::pin(async { Ok(()) }));
    coordinator.wait_for_dispatches().await.unwrap();
    assert!(log.0.borrow().is_empty());
}

#[tokio::test]
async fn a_dispatch_dropped_before_its_task_runs_settles_its_waiters() {
    let coordinator = dispatch_fixture(Rc::new(DispatchLog::default()));
    let unpolled = tokio::task::LocalSet::new();
    let tracked = {
        let _entered = unpolled.enter();
        coordinator.track_dispatch(Box::pin(futures::future::pending()));
        retained_dispatch(&coordinator)
    };
    drop(unpolled);
    assert_eq!(settled(&tracked).await, "Internal server error");
    assert!(coordinator.dispatch_tasks.borrow().is_empty());
}

#[tokio::test]
async fn unavailable_or_revoked_script_steers_never_queue_or_register_a_watch() {
    use crate::control_state::ScriptControlCheck;
    use garcon_chats::agent_resume_controller::AgentResumeRequest;
    use garcon_ledger::contracts::transcript_view_id;

    let coordinator = dispatch_fixture(Rc::new(DispatchLog::default()));
    let chat = "1700000000000001";
    let view = transcript_view_id("01010101-0101-4101-8101-010101010101").unwrap();
    for (authorized, expected) in [
        (false, ScriptSteerFailure::Refused),
        (true, ScriptSteerFailure::Busy),
    ] {
        let result = coordinator
            .steer_script_message_locked(
                AgentResumeRequest {
                    source_chat_id: "1700000000000002",
                    source_view_id: &view,
                    chat_id: chat,
                    command: "Fixture reply",
                    user_message_presentation: None,
                    client_request_id: "request".into(),
                    client_message_id: "message".into(),
                },
                "target-view",
                1000.0,
                ScriptControlCheck::new(move || authorized),
                Box::new(|_| panic!("unexpected watch")),
            )
            .await;
        assert_eq!(result, Err(expected));
        let control = coordinator.controls.read(chat).await.unwrap();
        assert!(control.entries.is_empty());
        assert!(control.control_entries.is_empty());
    }
}

fn script_busy() -> DomainError {
    DomainError::new(ErrorCode::SESSION_BUSY, "Busy", 409, false)
}

async fn active_script_steer(
    log: Rc<DispatchLog>,
    reply: ScriptSteerReply,
    guard: crate::control_state::ScriptControlCheck,
    on_accepted: impl Fn() + 'static,
    presentation: Option<garcon_contract::user_message_presentation::UserMessagePresentation>,
) -> Result<String, ScriptSteerFailure> {
    use garcon_chats::agent_resume_controller::AgentResumeRequest;
    use garcon_ledger::contracts::transcript_view_id;

    let (coordinator, ports) = dispatch_fixture_with_ports(
        log.clone(),
        || "reservation".into(),
        Rc::new(InMemoryChatExecutionControlRepository::new(
            "fixture".into(),
        )),
    );
    ports.steer_reply.set(reply);
    let chat = ChatId::parse_str("1700000000000001").unwrap();
    let _reservation = coordinator
        .ownership
        .reserve_direct(
            &chat,
            &TurnIdentity {
                turn_id: Some("active-turn".into()),
                client_request_id: Some("original".into()),
            },
        )
        .unwrap();
    if reply == ScriptSteerReply::EndsDuringCapture {
        let ownership = coordinator.ownership.clone();
        let id = chat.clone();
        let attempt = ownership.attempt(&id).unwrap();
        ports.during_capture.replace(Some(Box::new(move || {
            assert!(ownership.retire_attempt(&id, &attempt, None));
        })));
    }
    let view = transcript_view_id("01010101-0101-4101-8101-010101010101").unwrap();
    let _subscription = coordinator.on_input_accepted(move |_, turn| {
        assert_eq!(turn, Some("active-turn"));
        on_accepted();
        Ok(())
    });
    let result = coordinator
        .steer_script_message_locked(
            AgentResumeRequest {
                source_chat_id: "1700000000000002",
                source_view_id: &view,
                chat_id: &chat,
                command: "Fixture follow-up",
                user_message_presentation: presentation,
                client_request_id: "request".into(),
                client_message_id: "message".into(),
            },
            "target-view",
            1000.0,
            guard,
            Box::new(|turn| log.0.borrow_mut().push(format!("watch {turn}"))),
        )
        .await;
    let control = coordinator.controls.read(&chat).await.unwrap();
    assert!(control.entries.is_empty());
    assert!(control.control_entries.is_empty());
    result
}

#[tokio::test]
async fn turn_ending_during_capture_leaves_the_report_eligible_for_queueing() {
    let log = Rc::new(DispatchLog::default());
    let result = active_script_steer(
        log.clone(),
        ScriptSteerReply::EndsDuringCapture,
        ScriptControlCheck::new(|| true),
        || panic!("unexpected admission"),
        None,
    )
    .await;
    assert_eq!(result, Err(ScriptSteerFailure::Busy));
    assert!(
        !log.0
            .borrow()
            .iter()
            .any(|event| event.starts_with("steer "))
    );
}

#[tokio::test]
async fn refused_steer_keeps_its_admitted_row() {
    for reply in [ScriptSteerReply::NotSteerable, ScriptSteerReply::QueueFull] {
        let log = Rc::new(DispatchLog::default());
        let result =
            active_script_steer(log, reply, ScriptControlCheck::new(|| true), || {}, None).await;
        assert_eq!(result, Err(ScriptSteerFailure::Recorded));
    }
}

#[tokio::test]
async fn script_steer_classifies_failures_before_and_after_admission() {
    for (reply, expected) in [
        (
            ScriptSteerReply::BusyBeforeAdmission,
            ScriptSteerFailure::Busy,
        ),
        (ScriptSteerReply::InvalidInput, ScriptSteerFailure::Refused),
        (
            ScriptSteerReply::SnippetRefusal,
            ScriptSteerFailure::Refused,
        ),
        (ScriptSteerReply::UnrelatedBusy, ScriptSteerFailure::Unknown),
        (
            ScriptSteerReply::BusyAfterAdmission,
            ScriptSteerFailure::Unknown,
        ),
    ] {
        let log = Rc::new(DispatchLog::default());
        let result = active_script_steer(
            log.clone(),
            reply,
            ScriptControlCheck::new(|| true),
            || {},
            None,
        )
        .await;
        assert_eq!(result, Err(expected));
        assert_eq!(
            log.0
                .borrow()
                .iter()
                .any(|event| event.starts_with("steer ")),
            matches!(
                reply,
                ScriptSteerReply::BusyAfterAdmission | ScriptSteerReply::InvalidInput
            )
        );
    }
}

#[tokio::test]
async fn script_steer_registers_the_active_turn_and_delivers_once_without_queueing() {
    use crate::control_state::ScriptControlCheck;
    let log = Rc::new(DispatchLog::default());
    let turn = active_script_steer(
        log.clone(),
        ScriptSteerReply::Accepted,
        ScriptControlCheck::new(|| true),
        || {},
        None,
    )
    .await
    .unwrap();
    assert_eq!(turn, "active-turn");
    assert_eq!(
        log.0.borrow().as_slice(),
        [
            "capture",
            "watch active-turn",
            "admit Fixture follow-up",
            "prepare",
            "steer Fixture follow-up",
            "cleanup"
        ]
    );
}

#[tokio::test]
async fn script_steer_admits_the_report_with_its_presentation() {
    use crate::control_state::ScriptControlCheck;
    use garcon_contract::{
        cli_presentation::CliPresentation, user_message_presentation::UserMessagePresentation,
    };
    for (presentation, admitted) in [
        (
            UserMessagePresentation::Styled {
                presentation: CliPresentation::Info,
                title: Some("Synthetic report".into()),
                collapsed: true,
            },
            "admitted style Styled { presentation: Info, title: Some(\"Synthetic report\"), collapsed: true }",
        ),
        (
            UserMessagePresentation::Collapsed,
            "admitted style Collapsed",
        ),
    ] {
        let log = Rc::new(DispatchLog::default());
        let turn = active_script_steer(
            log.clone(),
            ScriptSteerReply::Accepted,
            ScriptControlCheck::new(|| true),
            || {},
            Some(presentation),
        )
        .await
        .unwrap();
        assert_eq!(turn, "active-turn");
        let events = log.0.borrow();
        assert_eq!(events.len(), 7, "{events:?}");
        assert_eq!(events[3], admitted);
        assert_eq!(events[2], "admit Fixture follow-up");
        assert_eq!(events[5], "steer Fixture follow-up");
    }
}

#[tokio::test]
async fn script_steers_two_envelopes_into_the_same_turn_with_trusted_senders() {
    use garcon_chats::agent_resume_controller::AgentResumeRequest;
    use garcon_contract::{
        garcon_commands::garcon_message_with_name,
        user_message_presentation::UserMessagePresentation,
    };
    use garcon_ledger::contracts::transcript_view_id;

    let f = ScriptDelivery::new();
    let view = transcript_view_id("01010101-0101-4101-8101-010101010101").unwrap();
    for (id, body) in [
        ("1700000000000002", "Print </garcon-message>"),
        ("1700000000000003", "Second"),
    ] {
        let sender = ChatId::parse_str(id).unwrap();
        let content = garcon_message_with_name(Some(&sender), Some("Review".into()), body);
        let turn = f
            .coordinator
            .steer_script_message_locked(
                AgentResumeRequest {
                    source_chat_id: id,
                    source_view_id: &view,
                    chat_id: &f.chat,
                    command: &content,
                    user_message_presentation: Some(UserMessagePresentation::from_chat(
                        sender, None,
                    )),
                    client_request_id: id.into(),
                    client_message_id: id.into(),
                },
                "target-view",
                1000.0,
                ScriptControlCheck::new(|| true),
                Box::new(|_| {}),
            )
            .await
            .unwrap();
        assert_eq!(turn, "active-turn");
        let events = f.events();
        assert!(events.contains(&format!("admit {content}")));
        assert!(
            events
                .iter()
                .any(|event| event.starts_with("admitted style ReplyFrom") && event.contains(id))
        );
        assert!(events.contains(&format!("steer {content}")));
    }
    assert!(f.control().await.control_entries.is_empty());
}

#[tokio::test]
async fn script_steer_revoked_after_admission_cleans_up_without_provider_dispatch() {
    use crate::control_state::ScriptControlCheck;
    let log = Rc::new(DispatchLog::default());
    let current = Rc::new(Cell::new(true));
    let guard = ScriptControlCheck::new({
        let current = current.clone();
        move || current.get()
    });
    let result = active_script_steer(
        log.clone(),
        ScriptSteerReply::Accepted,
        guard,
        move || current.set(false),
        None,
    )
    .await;
    assert_eq!(result, Err(ScriptSteerFailure::Recorded));
    assert_eq!(
        log.0.borrow().as_slice(),
        [
            "capture",
            "watch active-turn",
            "admit Fixture follow-up",
            "cleanup"
        ]
    );
}

#[tokio::test]
async fn script_delivery_steers_fixed_child_receipts_once_each_only_on_the_origin_run() {
    run_local(async {
        let fixture = ScriptDelivery::new();
        let guard =
            || ScriptControlCheck::for_reply(Default::default(), false, Rc::default(), || true);
        for content in ["accepted", "completed"] {
            assert_eq!(
                fixture
                    .deliver("active-turn", content, guard())
                    .await
                    .unwrap(),
                ServerControlDisposition::Delivered
            );
        }
        fixture.assert_events(&[
            "capture",
            "prepare",
            "steer accepted",
            "capture",
            "prepare",
            "steer completed",
        ]);
        assert!(fixture.control().await.control_entries.is_empty());

        let replacement = ScriptDelivery::new();
        assert_eq!(
            replacement
                .deliver("previous-turn", "completed", guard())
                .await
                .unwrap(),
            ServerControlDisposition::Queued
        );
        replacement.assert_events(&[]);
        replacement.assert_queued("completed", 1).await;
    })
    .await;
}

#[tokio::test]
async fn script_delivery_never_queues_ambiguous_steer_outcome() {
    run_local(async {
        let fixture = ScriptDelivery::new();
        fixture.ports.steer_reply.set(ScriptSteerReply::Unknown);
        let error = fixture
            .deliver("active-turn", "stale aggregate", fixture.active_guard())
            .await
            .unwrap_err();
        assert_eq!(
            crate::execution_errors::execution_domain_error(error.as_ref()).map(|error| error.code),
            Some(ErrorCode::STEER_OUTCOME_UNKNOWN)
        );
        fixture.assert_events(&["capture", "prepare", "steer stale aggregate"]);
        assert!(fixture.control().await.control_entries.is_empty());
    })
    .await;
}

#[tokio::test]
async fn script_delivery_queues_once_after_definitive_steer_rejection() {
    run_local(async {
        let fixture = ScriptDelivery::new();
        fixture
            .ports
            .steer_reply
            .set(ScriptSteerReply::NotSteerable);
        let result = fixture
            .deliver("active-turn", "queued aggregate", fixture.active_guard())
            .await
            .unwrap();
        assert_eq!(result, ServerControlDisposition::Queued);
        fixture.assert_events(&["capture", "prepare", "steer queued aggregate"]);
        fixture.assert_queued("queued aggregate", 1).await;
    })
    .await;
}

#[derive(Clone, Copy, Debug)]
enum QueueScenario {
    Paused,
    OlderControls,
    Unsteerable,
    DifferentRun,
}

#[tokio::test]
async fn script_delivery_queues_once_when_paused_older_controls_or_unsteerable() {
    run_local(async {
        for scenario in [
            QueueScenario::Paused,
            QueueScenario::OlderControls,
            QueueScenario::Unsteerable,
            QueueScenario::DifferentRun,
        ] {
            let fixture = ScriptDelivery::new();
            match scenario {
                QueueScenario::Paused => fixture.pause(),
                QueueScenario::OlderControls => {
                    fixture
                        .coordinator
                        .controls
                        .enqueue_control(
                            fixture.chat.as_str(),
                            &crate::control_state::StoredControlInput {
                                content: "older".into(),
                                transcript_view_id: "target-view".into(),
                                created_at: "2026-07-01T00:00:00.000Z".into(),
                                receipt: None,
                            },
                        )
                        .await
                        .unwrap();
                }
                QueueScenario::Unsteerable => fixture.ports.steerable.set(false),
                QueueScenario::DifferentRun => {}
            }
            let run_id = match scenario {
                QueueScenario::DifferentRun => "other-turn",
                _ => "active-turn",
            };
            let result = fixture
                .deliver(run_id, "queued aggregate", fixture.active_guard())
                .await
                .unwrap();
            assert_eq!(result, ServerControlDisposition::Queued, "{scenario:?}");
            let expected = if matches!(scenario, QueueScenario::OlderControls) {
                2
            } else {
                1
            };
            fixture.assert_queued("queued aggregate", expected).await;
            let events = fixture.events();
            let captures = events.iter().filter(|event| *event == "capture").count();
            let expected_captures = if matches!(scenario, QueueScenario::Unsteerable) {
                1
            } else {
                0
            };
            assert_eq!(captures, expected_captures, "{scenario:?}: {events:?}");
            assert!(
                !events
                    .iter()
                    .any(|event| event == "prepare" || event.starts_with("steer ")),
                "{scenario:?}: {events:?}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn script_delivery_rechecks_control_state_after_target_capture() {
    run_local(async {
        let fixture = ScriptDelivery::new();
        let controls = fixture.controls.clone();
        let chat = fixture.chat.clone();
        fixture
            .ports
            .during_capture
            .replace(Some(Box::new(move || pause_queue(&controls, &chat))));
        let result = fixture
            .deliver("active-turn", "queued aggregate", fixture.active_guard())
            .await
            .unwrap();
        assert_eq!(result, ServerControlDisposition::Queued);
        fixture.assert_events(&["capture"]);
        fixture.assert_queued("queued aggregate", 1).await;
    })
    .await;
}

#[tokio::test]
async fn script_delivery_stops_without_steer_or_queue_when_cancelled_or_revoked_during_capture() {
    run_local(async {
        for revoke_origin in [false, true] {
            let fixture = ScriptDelivery::new();
            let token = fixture.token.clone();
            let authorized = fixture.authorized.clone();
            fixture.ports.during_capture.replace(Some(Box::new(move || {
                if revoke_origin {
                    authorized.set(false);
                } else {
                    token.cancel();
                }
            })));
            let error = fixture
                .deliver("active-turn", "queued aggregate", fixture.active_guard())
                .await
                .unwrap_err();
            assert!(error.is::<garcon_base::keyed_lock::LockAborted>());
            fixture.assert_events(&["capture"]);
            assert!(fixture.control().await.control_entries.is_empty());
        }
    })
    .await;
}
