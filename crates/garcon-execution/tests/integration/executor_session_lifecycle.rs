use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use garcon_base::{detached_failures::DetachedFailures, log::create_logger};
use garcon_cases::{CaseError, replay, text};
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    executors::AgentExecutionTarget,
};
use garcon_execution::{
    agent_registry::{AgentRegistry, AgentRegistryOptions},
    execution_aborts::{ExecutionAbortDirectory, ExecutionAborts},
    managed_operation::{ManagedStopOutcome, ManagedTurnKey},
    producer_bindings::{
        LaunchSettledEvent, ProducerBindingEvents, ProducerBindings, TranscriptProducerLease,
    },
    runtime_router::{
        AgentRuntimeRouterOptions, RoutingChat, RuntimeRouterChats, RuntimeTranscriptLedger,
        session_lifecycle::RuntimeSessions,
    },
    session_types::PersistedChatExecutionConfig,
    types::{ExecutionOperationResult, LocalExecutionFuture},
};
use garcon_interface::{
    execution_v5::{AgentExecutionHandle, AgentExecutionKind},
    integration::AgentIntegration,
    producer::{AgentProducedRow, AgentProducerEvent, AgentRunFailureDetail},
    resources::{AgentResourceRef, AgentResourceScope},
};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    contracts::{LedgerRowData, RunOrigin, RunOutcome, transcript_view_id},
    service::TranscriptLedgerService,
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use garcon_remote_client::directory::{AgentDirectory, ExecutionIntegrationDirectory};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::sync::CancellationToken;

const REMOTE: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const TARGET: &str = "1767225600000000";
const SAFE: &str = "1767225600000001";
const FAILED: &str = "1767225600000002";

struct Fixture;

impl RuntimeRouterChats for Fixture {
    fn get_chat(&self, id: &str) -> Option<RoutingChat> {
        let executor = match id {
            TARGET | FAILED => REMOTE,
            SAFE => OTHER,
            _ => return None,
        };
        Some(RoutingChat {
            agent_id: "test".into(),
            agent_session_id: None,
            native_session: None,
            execution: PersistedChatExecutionConfig {
                executor_id: OptionalNullable::some(executor.into()),
                project_path: Some("/synthetic".into()),
                model: Some("synthetic".into()),
                ..Default::default()
            },
        })
    }
}

impl ExecutionIntegrationDirectory for Fixture {
    fn require_integration(
        &self,
        _: &AgentExecutionTarget,
    ) -> ExecutionOperationResult<Rc<AgentIntegration>> {
        Err("unexpected fixture integration".into())
    }
    fn known_integration(&self, _: &AgentExecutionTarget) -> Option<Rc<AgentIntegration>> {
        None
    }
    fn integrations_for(&self, _: &str) -> ExecutionOperationResult<Vec<Rc<AgentIntegration>>> {
        Err("unexpected fixture integrations".into())
    }
    fn is_ready(&self, _: &str) -> bool {
        false
    }
}

impl ProducerBindingEvents for Fixture {
    fn on_error(&self, error: &(dyn std::error::Error + 'static)) {
        panic!("unexpected fixture error: {error}");
    }
    fn on_publication_failed(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
        _: &AgentRunFailureDetail,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected producer failure".into())
    }
    fn on_publication_gap(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
    ) -> ExecutionOperationResult<bool> {
        Err("unexpected producer gap".into())
    }
    fn on_launch_settled(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
        _: &str,
        _: LaunchSettledEvent,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected launch settlement".into())
    }
    fn on_steerable(
        &self,
        _: &str,
        _: &Rc<dyn TranscriptProducerLease>,
        _: &str,
    ) -> ExecutionOperationResult<()> {
        Err("unexpected producer steerable".into())
    }
}

async fn trace(scenario: &str) -> Value {
    let root = tempfile::tempdir().unwrap();
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    for chat in [TARGET, SAFE] {
        store
            .seed_view_for_test(
                chat,
                InitializeViewInput {
                    view_id: Some(transcript_view_id(chat).unwrap()),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
    }
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let directory = Rc::new(AgentDirectory::new(Rc::new(Fixture)));
    let logger = Rc::new(create_logger("test"));
    let registry = AgentRegistry::new(AgentRegistryOptions {
        runtime: AgentRuntimeRouterOptions {
            registry: Rc::new(Fixture),
            directory: directory.clone(),
            ledger: Rc::new(RuntimeTranscriptLedger(ledger.clone())),
            detached_failures: Rc::new(DetachedFailures::new(logger.clone())),
        },
        directory,
        get_carry_over_revision: Rc::new(|_| String::new()),
        ownership_transfer_pending: Rc::new(|_| false),
        logger,
    });
    let sessions = registry.runtime_sessions();
    let target = sessions.producer(TARGET).unwrap();
    let safe = sessions.producer(SAFE).unwrap();
    ledger.begin_run(SAFE, Some("safe-run")).unwrap();
    let bindings = Rc::new(ProducerBindings::new(Rc::new(Fixture), || "binding".into()));
    let run = sessions
        .begin_run(TARGET, "lost-run", bindings, || None)
        .unwrap();
    if scenario != "setup" {
        sessions.mark_launch_dispatched(TARGET, &run);
    }
    let executor = if scenario == "unrelated" {
        "unrelated"
    } else {
        REMOTE
    };
    registry.execution_session_lost(executor);
    registry.execution_session_lost(executor);
    let reader = store.pin_chat_for_test(TARGET).await.unwrap();
    let watermark = store.high_watermark(TARGET).unwrap();
    let terminals: Vec<_> = store
        .rows_through(TARGET, &watermark)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|row| match row.data {
            LedgerRowData::RunEnded {
                outcome,
                origin,
                error,
            } => Some(json!({"outcome":outcome,"origin":origin,"error":error})),
            _ => None,
        })
        .collect();
    let mut result = json!({"terminal":terminals,"targetClosed":target.closed(),"safeClosed":safe.closed(),
        "targetActive":registry.is_chat_running(TARGET),"safeActive":registry.is_chat_running(SAFE)});
    if scenario == "reopened" {
        registry.reopen_transcript_producer(TARGET).unwrap();
        let reopened = sessions.producer(TARGET).unwrap();
        result["reopened"] = Value::Bool(!Rc::ptr_eq(&target, &reopened) && !reopened.closed());
    }
    drop(reader);
    ledger.drain_managed_for_shutdown().await.unwrap();
    result
}

#[test]
fn executor_session_loss_matches_bun() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/executor-session-lifecycle"
        ),
        |function, args| {
            if function != "executorSessionTrace" {
                return Err(CaseError::unhandled(function));
            }
            let scenario = text(function, args.first())?
                .ok_or_else(|| CaseError::undeliverable("missing scenario"))?;
            Ok(local.block_on(&runtime, async {
                tokio::time::timeout(Duration::from_secs(5), trace(scenario))
                    .await
                    .unwrap()
            }))
        },
    );
}

#[tokio::test]
async fn executor_loss_closes_every_producer_even_when_one_chat_cannot_commit_its_terminal() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            let ledger = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                Default::default(),
            ));
            let port = Rc::new(CapturedAborts::default());
            let sessions = RuntimeSessions::new(
                Rc::new(Fixture),
                Rc::new(RuntimeTranscriptLedger(ledger.clone())),
                Rc::new(ExecutionAborts::new(port.clone())),
                Rc::new(|_| false),
                Rc::new(create_logger("test")),
            );
            let mut leases = Vec::new();
            for chat in [FAILED, TARGET, SAFE] {
                store
                    .seed_view_for_test(
                        chat,
                        InitializeViewInput {
                            view_id: Some(transcript_view_id(chat).unwrap()),
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap();
                leases.push(sessions.producer(chat).unwrap());
                let bindings =
                    Rc::new(ProducerBindings::new(Rc::new(Fixture), || "binding".into()));
                let run = sessions
                    .begin_run(chat, "synthetic-run", bindings, || None)
                    .unwrap();
                sessions.mark_launch_dispatched(chat, &run);
            }
            let db =
                rusqlite::Connection::open(root.path().join(FAILED).join("ledger-v4.sqlite")).unwrap();
            db.execute_batch(
                "CREATE TRIGGER fail_terminal BEFORE INSERT ON transcript_rows
            WHEN NEW.kind = 'run-ended' BEGIN SELECT RAISE(FAIL, 'synthetic failure'); END",
            )
            .unwrap();
            drop(db);

            sessions.execution_session_lost(REMOTE);
            assert!(ledger.active_run_id(FAILED).is_none());
            assert!(ledger.active_run_id(TARGET).is_none());
            assert_eq!(ledger.active_run_id(SAFE).as_deref(), Some("synthetic-run"));
            assert!(!leases[2].closed());
            for lease in &leases[..2] {
                assert!(lease.closed());
                let error = lease
                    .sink()
                    .publish(AgentProducerEvent::Rows {
                        rows: vec![AgentProducedRow {
                            message: ChatMessage::Assistant(AssistantMessage {
                                timestamp: "2026-01-01T00:00:00.000Z".into(),
                                content: "Late output".into(),
                                questions: None,
                            }),
                            provider_meta: None,
                        }],
                    })
                    .unwrap_err();
                assert!(error.to_string().contains("closed"));
            }
            assert!(store.with_pin_for_test(FAILED, |pinned| pinned.current_rows(FAILED))
.await.unwrap().is_empty());
            assert!(
                matches!(&store.with_pin_for_test(TARGET, |pinned| pinned.current_rows(TARGET))
.await.unwrap()[..], [row] if matches!(
                    &row.data, LedgerRowData::RunEnded {
                        origin: RunOrigin::Core, outcome: RunOutcome::Failed, error: Some(error),
                    } if error.code == "OUTCOME_UNKNOWN"
                ))
            );
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[derive(Default)]
struct CapturedAborts {
    available: Cell<bool>,
    stall: Cell<bool>,
    attempts: RefCell<Vec<(String, AgentExecutionHandle)>>,
    signals: RefCell<Vec<CancellationToken>>,
}

impl ExecutionAbortDirectory for CapturedAborts {
    fn is_ready(&self, executor_id: &str) -> bool {
        executor_id == REMOTE && self.available.get()
    }

    fn abort(
        &self,
        agent_id: &str,
        handle: &AgentExecutionHandle,
        options: Option<garcon_interface::resources::ExecutorCallOptions>,
    ) -> ExecutionOperationResult<LocalExecutionFuture<'static, bool>> {
        self.attempts
            .borrow_mut()
            .push((agent_id.into(), handle.clone()));
        if !self.is_ready(&handle.scope.executor_id) {
            return Err("synthetic executor offline".into());
        }
        if let Some(signal) = options.and_then(|options| options.signal) {
            self.signals.borrow_mut().push(signal);
        }
        if self.stall.get() {
            return Ok(Box::pin(std::future::pending()));
        }
        Ok(Box::pin(async { Ok(true) }))
    }
}

#[tokio::test]
async fn resumption_retries_an_interrupted_runs_captured_executor_and_handle() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    root.path().to_str().unwrap(),
                    Default::default(),
                )
                .unwrap(),
            );
            store
                .seed_view_for_test(
                    TARGET,
                    InitializeViewInput {
                        view_id: Some(transcript_view_id("view").unwrap()),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            let ledger = Rc::new(TranscriptLedgerService::new(store, Default::default()));
            let port = Rc::new(CapturedAborts::default());
            let sessions = RuntimeSessions::new(
                Rc::new(Fixture),
                Rc::new(RuntimeTranscriptLedger(ledger.clone())),
                Rc::new(ExecutionAborts::new(port.clone())),
                Rc::new(|_| false),
                Rc::new(create_logger("test")),
            );
            sessions.producer(TARGET).unwrap();
            let bindings = Rc::new(ProducerBindings::new(Rc::new(Fixture), || "binding".into()));
            let run = sessions
                .begin_run(TARGET, "run", bindings, || None)
                .unwrap();
            sessions.mark_launch_dispatched(TARGET, &run);
            let handle = AgentResourceRef {
                id: "captured-handle".into(),
                kind: AgentExecutionKind::Execution,
                scope: AgentResourceScope {
                    executor_id: REMOTE.into(),
                    instance_id: "captured-instance".into(),
                    integration_id: "test".into(),
                },
            };
            sessions.retain_or_abort_handle(TARGET, "test", &run, handle.clone());
            let turn = ManagedTurnKey {
                chat_id: TARGET.parse().unwrap(),
                turn_id: run.clone(),
            };
            let stale = ManagedTurnKey {
                turn_id: "stale".into(),
                ..turn.clone()
            };
            assert_eq!(
                sessions.interrupt_managed_turn(&stale).await.unwrap(),
                ManagedStopOutcome::NotCurrent,
            );
            assert!(port.attempts.borrow().is_empty());
            assert!(sessions.interrupt_managed_turn(&turn).await.is_err());
            assert!(ledger.is_run_active(TARGET, Some(&run)));
            port.available.set(true);
            port.stall.set(true);
            let mut stalled = Box::pin(sessions.interrupt_managed_turn(&turn));
            assert!(futures::poll!(&mut stalled).is_pending());
            let signal = port.signals.borrow()[0].clone();
            assert!(!signal.is_cancelled());
            drop(stalled);
            assert!(signal.is_cancelled());
            port.stall.set(false);
            assert_eq!(
                sessions.interrupt_managed_turn(&turn).await.unwrap(),
                ManagedStopOutcome::InterruptRequested,
            );
            assert!(ledger.is_run_active(TARGET, Some(&run)));
            assert_eq!(
                *port.attempts.borrow(),
                [
                    ("test".into(), handle.clone()),
                    ("test".into(), handle.clone()),
                    ("test".into(), handle.clone())
                ]
            );
            port.attempts.borrow_mut().clear();
            port.available.set(false);
            assert!(sessions.abort_session(TARGET).unwrap());
            assert!(!ledger.is_run_active(TARGET, None));
            assert_eq!(port.attempts.borrow().len(), 1);
            port.available.set(true);
            sessions.execution_session_resumed(OTHER);
            assert_eq!(port.attempts.borrow().len(), 1);
            sessions.execution_session_resumed(REMOTE);
            sessions.execution_session_resumed(REMOTE);
            assert_eq!(
                *port.attempts.borrow(),
                [("test".into(), handle.clone()), ("test".into(), handle)]
            );
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}
