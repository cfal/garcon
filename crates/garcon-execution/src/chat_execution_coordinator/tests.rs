use super::*;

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

struct DispatchPorts {
    log: Rc<DispatchLog>,
}

impl ChatExecutionCoordinatorHost for DispatchPorts {
    fn chat_exists(&self, _: &str) -> bool {
        unreachable!()
    }
    fn can_dispatch(&self, _: &str) -> bool {
        unreachable!()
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
        assert_eq!(target.unwrap().id, "active-target");
        assert_eq!(options.transcript_view_id, "target-view");
        self.log.0.borrow_mut().push("prepare".into());
        prepare().await?;
        self.log.0.borrow_mut().push(format!("steer {content}"));
        Ok(garcon_interface::services::AgentSteerResult::Accepted)
    }
    async fn abort_session(&self, _: &str) -> ExecutionOperationResult<bool> {
        unreachable!()
    }
    fn is_chat_running(&self, _: &str) -> bool {
        unreachable!()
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
        self.log
            .0
            .borrow_mut()
            .push(format!("admit {}", message.content));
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
    use garcon_base::detached_failures::DetachedFailures;

    let ports = Rc::new(DispatchPorts { log: log.clone() });
    ChatExecutionCoordinator::new(
        ChatExecutionCoordinatorDeps {
            turn_runner: ports.clone(),
            input_transcript: ports.clone(),
            get_drain_options: Rc::new(|_| unreachable!()),
            controls,
            options: ChatExecutionCoordinatorOptions {
                host: ports.clone(),
                working_directory_settlement: None,
                project_admission: ports.clone(),
                attachment_admission: ports,
                selection_admission_lock: Rc::new(KeyedLock::new()),
                detached_failures: Rc::new(DetachedFailures::new(log.clone())),
            },
        },
        Rc::new(garcon_js::clock::ManualClock::new(0)),
        new_id,
        || 0.0,
    )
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
    before.entries.push(StoredQueueEntry {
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
    let before = controls.save(chat, &before).unwrap();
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

async fn active_script_steer(
    log: Rc<DispatchLog>,
    guard: crate::control_state::ScriptControlCheck,
    on_accepted: impl Fn() + 'static,
) -> Result<String, ScriptSteerFailure> {
    use garcon_chats::agent_resume_controller::AgentResumeRequest;
    use garcon_ledger::contracts::transcript_view_id;

    let coordinator = dispatch_fixture_with_id(log.clone(), || "reservation".into());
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
async fn script_steer_registers_the_active_turn_and_delivers_once_without_queueing() {
    use crate::control_state::ScriptControlCheck;
    let log = Rc::new(DispatchLog::default());
    let turn = active_script_steer(log.clone(), ScriptControlCheck::new(|| true), || {})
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
async fn script_steer_revoked_after_admission_cleans_up_without_provider_dispatch() {
    use crate::control_state::ScriptControlCheck;
    let log = Rc::new(DispatchLog::default());
    let current = Rc::new(Cell::new(true));
    let guard = ScriptControlCheck::new({
        let current = current.clone();
        move || current.get()
    });
    let result = active_script_steer(log.clone(), guard, move || current.set(false)).await;
    assert_eq!(result, Err(ScriptSteerFailure::Refused));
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
