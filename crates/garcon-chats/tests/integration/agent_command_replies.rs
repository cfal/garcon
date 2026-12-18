use std::{cell::Cell, rc::Rc};

use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_chats::{
    agent_command_composition::AgentCommandLedgerNotices,
    agent_command_replies::{AgentCommandNotice, AgentCommandNotices},
    agent_delegation::is_direct_delegated_child,
    agent_start_progress::AgentStartProgress,
};
use garcon_contract::{
    agent_start_progress::AgentStartProgressPhase,
    chat_types::ChatMessage,
    error_codes::ErrorCode,
    garcon_command_rejection::parse_garcon_command_rejection,
    garcon_command_results::parse_garcon_command_result,
    transcript_notice_details::{TranscriptNoticeDetail, parse_transcript_notice_detail},
};
use garcon_interface::{
    domain_error::DomainError,
    producer::{AgentProducerEvent, AgentRunOutcome},
};
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, TranscriptViewId, transcript_view_id,
    },
    presentation::ledger_row_to_message,
    projection::frozen_conversation_drafts,
    service::TranscriptLedgerService,
    sqlite_operations::LedgerResult,
    store::{
        InitializeViewInput, LedgerAdmissionError, LedgerKey, LedgerPin, StageViewInput,
        TranscriptLedgerStore, WritablePinError,
    },
};
use serde_json::{Value, json};
use tokio::task::LocalSet;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const CHAT: &str = "1000000000000001";
const VIEW: &str = "11111111-1111-4111-8111-111111111111";
const STARTUP_TURN: &str = "startup-turn";

#[test]
fn recorded_direct_child_checks_match() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/agent-delegation"),
        |function, args| {
            if function != "isDirectDelegatedChild" {
                return Err(CaseError::unhandled(function));
            }
            let string = |i| {
                text(function, args.get(i))?
                    .ok_or_else(|| CaseError::undeliverable("expected a string"))
            };
            let target = round_tripped(function, args.get(2))?;
            Ok(json!(is_direct_delegated_child(
                string(0)?,
                string(1)?,
                target
                    .as_deref()
                    .and_then(|target| target["parentChatId"].as_str())
            )))
        },
    );
}

#[test]
fn historical_result_and_notice_describe_the_same_child_outcome() {
    let records: Vec<Value> =
        garcon_js::json::from_str(include_str!("../fixtures/agent-command-reply.json")).unwrap();
    let Some(TranscriptNoticeDetail::AgentCommandOutcome(notice)) =
        parse_transcript_notice_detail(&records[0]["detail"])
    else {
        panic!("expected a child outcome notice");
    };
    let result = parse_garcon_command_result(records[1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(result, notice);
}

#[test]
fn historical_rejection_preserves_its_source() {
    let records: Vec<Value> =
        garcon_js::json::from_str(include_str!("../fixtures/agent-command-rejection.json"))
            .unwrap();
    let rejection =
        parse_garcon_command_rejection(records[0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(rejection.source_view_id, VIEW);
    assert_eq!(rejection.source_ordinal, 2);
}

#[tokio::test]
async fn records_interruption_once_and_rejects_late_phases() {
    LocalSet::new()
        .run_until(async {
            let f = ProgressLedger::new().await;
            f.progress
                .report(AgentStartProgressPhase::PreparingContext, None)
                .unwrap();
            f.signal.cancel();
            f.progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap();
            f.progress
                .fail(&std::io::Error::other("Synthetic private failure"));
            f.drain().await;
            let rows = f.store.current_rows(CHAT).unwrap();
            assert_eq!(progress_phases(&rows), ["preparing-context", "interrupted"]);
            assert!(
                matches!(&rows[1].data, LedgerRowData::Notice { message, .. }
                if message == "Agent startup was interrupted.")
            );
        })
        .await;
}

struct ProgressLedger {
    progress: Rc<AgentStartProgress>,
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    tasks: TaskTracker,
    signal: CancellationToken,
    pin: std::cell::RefCell<Option<LedgerPin>>,
    root: tempfile::TempDir,
}

fn initialize_progress_view(store: &TranscriptLedgerStore, view: &str) {
    store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(view).unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .unwrap();
}

impl ProgressLedger {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(&root.path().to_string_lossy(), Default::default())
                .unwrap(),
        );
        let pin = store.pin_chat_for_test(CHAT).await.unwrap();
        initialize_progress_view(&store, VIEW);
        let ledger = Rc::new(TranscriptLedgerService::new(
            Rc::clone(&store),
            Default::default(),
        ));
        let signal = CancellationToken::new();
        let tasks = TaskTracker::new();
        let progress = AgentStartProgress::new(
            Rc::new(AgentCommandLedgerNotices {
                store: Rc::clone(&store),
                service: ledger.clone(),
            }),
            &ledger,
            CHAT,
            STARTUP_TURN,
            signal.clone(),
            tasks.clone(),
        )
        .unwrap();
        Self {
            progress,
            ledger,
            store,
            tasks,
            signal,
            pin: std::cell::RefCell::new(Some(pin)),
            root,
        }
    }

    async fn drain(&self) {
        self.ledger.drain_commit_notifications().await;
        self.tasks.close();
        self.tasks.wait().await;
        self.ledger.drain_commit_notifications().await;
    }
}

fn progress_phases(rows: &[LedgerRow]) -> Vec<&str> {
    rows.iter()
        .filter_map(|row| match &row.data {
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } => Some(detail["phase"].as_str().unwrap()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn appends_persistent_phase_history_without_affecting_context_or_the_frozen_seed() {
    LocalSet::new()
        .run_until(async {
            use AgentStartProgressPhase::*;
            let f = ProgressLedger::new().await;
            for phase in [
                PreparingContext,
                CompactingContext,
                StartingAgent,
                Started,
                Started,
            ] {
                f.progress.report(phase, None).unwrap();
            }
            f.signal.cancel();
            f.drain().await;
            let rows = f.store.current_rows(CHAT).unwrap();
            let expected = [
                "preparing-context",
                "compacting-context",
                "starting-agent",
                "started",
            ];
            assert_eq!(progress_phases(&rows), expected);
            let phases: Vec<_> = rows
                .iter()
                .map(|row| {
                    let Some(ChatMessage::Notice(notice)) = ledger_row_to_message(CHAT, row) else {
                        panic!("startup progress must be a visible notice");
                    };
                    let Some(TranscriptNoticeDetail::AgentStartProgress(detail)) = notice.detail
                    else {
                        panic!("startup progress notice lost its typed detail");
                    };
                    detail.phase.as_str()
                })
                .collect();
            assert_eq!(phases, expected);
            assert!(
                f.ledger
                    .carryover_messages(CHAT, &Default::default(), None)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(frozen_conversation_drafts(&rows).is_empty());
            f.pin.take();
            f.ledger.drain_managed_for_shutdown().await.unwrap();

            let reopened = Rc::new(
                TranscriptLedgerStore::new_managed(
                    &f.root.path().to_string_lossy(),
                    Default::default(),
                )
                .unwrap(),
            );
            let reread = reopened
                .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                .await
                .unwrap();
            assert_eq!(reread, rows);
            assert!(
                TranscriptLedgerService::new(reopened, Default::default())
                    .active_chat_ids()
                    .is_empty()
            );
        })
        .await;
}

#[tokio::test]
async fn preserves_a_committed_outcome_when_abort_precedes_notification() {
    LocalSet::new()
        .run_until(async {
            for (outcome, phases) in [
                (
                    AgentRunOutcome::Failed { error: None },
                    &["starting-agent", "failed"][..],
                ),
                (
                    AgentRunOutcome::Finished {
                        final_response: None,
                    },
                    &["starting-agent"][..],
                ),
            ] {
                let f = ProgressLedger::new().await;
                let lease = f.ledger.open_producer(CHAT, "test").unwrap();
                f.ledger.begin_run(CHAT, Some(STARTUP_TURN)).unwrap();
                f.progress
                    .report(AgentStartProgressPhase::StartingAgent, None)
                    .unwrap();
                lease
                    .sink()
                    .publish(AgentProducerEvent::RunEnded {
                        run_id: STARTUP_TURN.into(),
                        outcome,
                        working_directory: None,
                    })
                    .unwrap();
                assert_eq!(
                    progress_phases(&f.store.current_rows(CHAT).unwrap()),
                    ["starting-agent"]
                );
                f.signal.cancel();
                f.progress
                    .fail(&std::io::Error::other("Late startup rejection"));
                f.drain().await;
                assert_eq!(
                    progress_phases(&f.store.current_rows(CHAT).unwrap()),
                    phases
                );
            }
        })
        .await;
}

#[tokio::test]
async fn keeps_interruption_when_abort_precedes_a_later_terminal_commit() {
    LocalSet::new()
        .run_until(async {
            let f = ProgressLedger::new().await;
            let lease = f.ledger.open_producer(CHAT, "test").unwrap();
            f.ledger.begin_run(CHAT, Some(STARTUP_TURN)).unwrap();
            f.progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap();
            f.signal.cancel();
            lease
                .sink()
                .publish(AgentProducerEvent::RunEnded {
                    run_id: STARTUP_TURN.into(),
                    outcome: AgentRunOutcome::Failed { error: None },
                    working_directory: None,
                })
                .unwrap();
            f.drain().await;
            assert_eq!(
                progress_phases(&f.store.current_rows(CHAT).unwrap()),
                ["starting-agent", "interrupted"]
            );
        })
        .await;
}

#[tokio::test]
async fn retains_an_actionable_domain_failure_without_leaking_unknown_exception_details() {
    LocalSet::new()
        .run_until(async {
            let prefix = "Agent startup failed. The chat and task have been retained.";
            let public = DomainError::new(
                ErrorCode::CARRYOVER_COMPACTION_FAILED,
                "Choose another compaction model.",
                422,
                false,
            );
            let internal = std::io::Error::other("Synthetic private implementation data");
            let cases: [(&(dyn std::error::Error + 'static), String); 2] = [
                (&public, format!("{prefix} Choose another compaction model.")),
                (&internal, prefix.to_owned()),
            ];
            for (error, expected) in cases {
                let f = ProgressLedger::new().await;
                f.progress.fail(error);
                f.drain().await;
                let rows = f.store.current_rows(CHAT).unwrap();
                assert_eq!(progress_phases(&rows), ["failed"]);
                assert!(matches!(&rows[0].data, LedgerRowData::Notice { message, .. } if message == &expected), "{rows:?}");
            }
        })
        .await;
}

#[tokio::test]
async fn does_not_recreate_a_deleted_chat_or_publish_into_its_replacement_view() {
    LocalSet::new()
        .run_until(async {
            let f = ProgressLedger::new().await;
            f.pin.take();
            let key = f.store.capture_chat_key(CHAT).unwrap();
            let mut deletion = std::pin::pin!(f.ledger.delete_managed_chat(&key));
            assert!(futures::poll!(deletion.as_mut()).is_pending());
            let error = f
                .progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap_err();
            assert!(
                matches!(error.downcast_ref(), Some(LedgerAdmissionError::Retired)),
                "{error}"
            );
            f.signal.cancel();
            f.drain().await;
            deletion.await.unwrap();
            assert!(!f.root.path().join(CHAT).exists());
            f.progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap();
            assert!(!f.root.path().join(CHAT).exists());
            let pin = f.store.pin_chat_for_test(CHAT).await.unwrap();
            initialize_progress_view(&f.store, "22222222-2222-4222-8222-222222222222");
            f.progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap();
            assert!(f.store.current_rows(CHAT).unwrap().is_empty());
            drop(pin);

            let f = ProgressLedger::new().await;
            f.pin.take();
            f.progress.dispose();
            let mut staged = f
                .store
                .stage_view_for_test(
                    CHAT,
                    StageViewInput {
                        view_id: transcript_view_id("33333333-3333-4333-8333-333333333333")
                            .unwrap(),
                        content_start_ordinal: 1,
                        rows: &[],
                    },
                )
                .await
                .unwrap();
            let pin = f.store.pin_chat_for_test(CHAT).await.unwrap();
            let progress = AgentStartProgress::new(
                Rc::new(AgentCommandLedgerNotices {
                    store: Rc::clone(&f.store),
                    service: f.ledger.clone(),
                }),
                &f.ledger,
                CHAT,
                STARTUP_TURN,
                f.signal.clone(),
                f.tasks.clone(),
            )
            .unwrap();
            f.ledger
                .replace_managed_current_view(&mut staged, &pin)
                .unwrap();
            drop(pin);
            f.ledger.drain_commit_notifications().await;
            let key = f.store.capture_chat_key(CHAT).unwrap();
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                f.ledger.delete_managed_chat(&key),
            )
            .await
            .expect("the replaced progress kept its writer pin")
            .unwrap();
            let pin = f.store.pin_chat_for_test(CHAT).await.unwrap();
            initialize_progress_view(&f.store, VIEW);
            progress
                .report(AgentStartProgressPhase::StartingAgent, None)
                .unwrap();
            f.signal.cancel();
            f.drain().await;
            assert!(f.store.current_rows(CHAT).unwrap().is_empty());
            drop(pin);
        })
        .await;
}

struct ProgressWriteFailure {
    writes: Cell<usize>,
}

impl AgentCommandNotices for ProgressWriteFailure {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> futures::future::LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, _: &str) -> LedgerResult<Option<TranscriptViewId>> {
        Ok(Some(transcript_view_id(VIEW).unwrap()))
    }

    fn append_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: AgentCommandNotice,
    ) -> LedgerResult<()> {
        self.writes.update(|count| count + 1);
        Err(std::io::Error::other("Synthetic persistence failure").into())
    }
}

#[tokio::test]
async fn does_not_let_a_failed_outcome_write_replace_the_startup_error() {
    LocalSet::new()
        .run_until(async {
            let f = ProgressLedger::new().await;
            f.progress.dispose();
            let failing = Rc::new(ProgressWriteFailure {
                writes: Cell::new(0),
            });
            let notices: Rc<dyn AgentCommandNotices> = failing.clone();
            let progress = AgentStartProgress::new(
                notices,
                &f.ledger,
                CHAT,
                STARTUP_TURN,
                f.signal.clone(),
                f.tasks.clone(),
            )
            .unwrap();
            let error = DomainError::new(
                ErrorCode::CARRYOVER_COMPACTION_FAILED,
                "Synthetic startup failure",
                502,
                false,
            );
            progress.fail(&error);
            f.signal.cancel();
            f.drain().await;
            assert_eq!(failing.writes.get(), 1);
            assert!(f.store.current_rows(CHAT).unwrap().is_empty());
        })
        .await;
}
