use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_cases::{CaseError, replay, round_tripped, text};
use garcon_chats::{
    agent_child_turn_replies::{
        AgentChildTurnReplies, ChildAdmission, ChildTurnReceipt, ChildTurnTerminals,
    },
    agent_command_composition::AgentCommandLedgerNotices,
    agent_command_rejections::AgentCommandRejections,
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplies, AgentCommandReplyContext, AgentCommandSource,
        GarconCommandRejectionSource, ServerControlDisposition, ServerControlInput,
    },
    agent_delegation::is_direct_delegated_child,
    agent_start_progress::AgentStartProgress,
};
use garcon_contract::{
    agent_start_progress::AgentStartProgressPhase,
    chat_types::ChatMessage,
    error_codes::ErrorCode,
    garcon_command_envelope::GARCON_ENVELOPE_COMMANDS,
    garcon_command_rejection::{
        GarconCommandIssue, GarconCommandIssueEdge, GarconCommandIssueReason,
    },
    garcon_command_results::AgentCommandOutcomeNoticeDetail,
    garcon_command_results::parse_agent_command_outcome,
    settings::DEFAULT_REMOTE_FEATURE_SETTINGS,
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::resources::ExecutorResult;
use garcon_interface::{
    domain_error::DomainError,
    producer::{AgentProducerEvent, AgentRunOutcome},
};
use garcon_js::ManualClock;
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, TranscriptViewId, transcript_view_id,
    },
    presentation::ledger_row_to_message,
    projection::frozen_conversation_drafts,
    service::TranscriptLedgerService,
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

mod rejection_cases;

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

struct Fixture {
    view: RefCell<Option<TranscriptViewId>>,
    events: RefCell<Vec<Value>>,
    signals: RefCell<Vec<CancellationToken>>,
    hold: Cell<bool>,
    fail: Cell<bool>,
}

impl Fixture {
    fn context(self: &Rc<Self>) -> AgentCommandReplyContext {
        AgentCommandReplyContext {
            chat_exists: Rc::new(|chat_id| chat_id == CHAT),
            notices: self.clone(),
            execution: self.clone(),
            chat_mutation_lock: Rc::default(),
            clock: Rc::new(ManualClock::new(0)),
            tasks: Default::default(),
        }
    }

    fn capture(&self, chat_id: &str, input: ServerControlInput, signal: &CancellationToken) {
        self.signals.borrow_mut().push(signal.clone());
        assert_eq!(input.created_at, "1970-01-01T00:00:00.000Z");
        self.events
            .borrow_mut()
            .push(json!({ "chatId": chat_id, "content": input.content,
            "transcriptViewId": input.transcript_view_id, "receipt": input.receipt }));
    }
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            view: RefCell::new(Some(transcript_view_id(VIEW).unwrap())),
            events: RefCell::default(),
            signals: RefCell::default(),
            hold: Cell::new(false),
            fail: Cell::new(false),
        }
    }
}

impl AgentCommandNotices for Fixture {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> futures::future::LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, _: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        Ok(self.view.borrow().clone())
    }

    fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        if notice.at.is_some() {
            assert_eq!(notice.at.as_deref(), Some("1970-01-01T00:00:00.000Z"));
        }
        self.events.borrow_mut().push(
            json!({ "chatId": chat_id, "viewId": view_id, "title": notice.title,
            "content": notice.content, "detail": notice.detail }),
        );
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for Fixture {
    async fn deliver_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        self.capture(chat_id, input, signal);
        Ok(ServerControlDisposition::Delivered)
    }

    async fn queue_server_control_input(
        &self,
        chat_id: &str,
        input: ServerControlInput,
        signal: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        self.capture(chat_id, input, signal);
        if self.hold.get() {
            signal.cancelled().await;
        }
        if self.fail.get() {
            return Err("Synthetic delivery failure".into());
        }
        Ok(ServerControlDisposition::Queued)
    }
}

fn candidates() -> Vec<GarconCommandIssue> {
    [
        ("ticket-create", GarconCommandIssueEdge::Leading),
        ("resume-agent", GarconCommandIssueEdge::Trailing),
    ]
    .into_iter()
    .map(|(name, edge)| GarconCommandIssue {
        command: *GARCON_ENVELOPE_COMMANDS
            .iter()
            .find(|command| command.as_str() == name)
            .unwrap(),
        reason: GarconCommandIssueReason::Malformed,
        edge,
    })
    .collect()
}

fn rejection_source() -> GarconCommandRejectionSource {
    GarconCommandRejectionSource {
        chat_id: CHAT.to_owned(),
        view_id: transcript_view_id(VIEW).unwrap(),
        notice_ordinal: 2,
    }
}

fn rejections(fixture: &Rc<Fixture>) -> AgentCommandRejections {
    AgentCommandRejections::new(
        fixture.context(),
        Rc::new(|| {
            let mut settings = DEFAULT_REMOTE_FEATURE_SETTINGS.agent_commands;
            settings.tickets = false;
            settings
        }),
    )
}

#[tokio::test]
async fn reply_and_rejection_match_original_bytes() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        let rejections = rejections(&fixture);
        rejections.reject(rejection_source(), candidates());
        tokio::task::yield_now().await;
        let expected = include_str!("../fixtures/agent-command-rejection.json").trim_end().as_bytes();
        assert_eq!(serde_json::to_vec(&fixture.events.take()).unwrap(), expected);
        rejections.shutdown();

        let source = AgentCommandSource { chat_id: CHAT.to_owned(), view_id: transcript_view_id(VIEW).unwrap(), request_ordinal: 3,
            run_id: None, at: "1970-01-01T00:00:00.000Z".to_owned() };
        let detail = json!({ "type":"agent-start-outcome", "ref":"synthetic", "async":false, "requestViewId": VIEW,
            "requestOrdinal":3, "status":"completed", "chatId":"1000000000000002", "output": { "availability":"available", "completeness":"complete", "text":"x < y & z\nnext" } });
        let replies = AgentCommandReplies::new(fixture.context());
        let recorded = replies.record(&source, parse_agent_command_outcome(&detail).unwrap()).unwrap();
        replies.deliver(&source, &recorded, &CancellationToken::new()).await;
        let expected = include_str!("../fixtures/agent-command-reply.json").trim_end().as_bytes();
        assert_eq!(serde_json::to_vec(&fixture.events.take()).unwrap(), expected);
    }).await;
}

#[tokio::test]
async fn fences_stale_and_discarded_rejections_and_does_not_retry() {
    LocalSet::new()
        .run_until(async {
            let fixture = Rc::new(Fixture::default());
            let rejections = rejections(&fixture);
            let old = fixture.view.take();
            rejections.reject(rejection_source(), candidates());
            tokio::task::yield_now().await;
            assert!(fixture.events.borrow().is_empty());
            fixture.view.replace(old);
            rejections.reject(rejection_source(), candidates());
            rejections.discard_source(CHAT);
            tokio::task::yield_now().await;
            assert!(fixture.events.borrow().is_empty());

            fixture.hold.set(true);
            fixture.fail.set(true);
            rejections.reject(rejection_source(), candidates());
            tokio::task::yield_now().await;
            assert_eq!(fixture.events.borrow().len(), 1);
            rejections.shutdown();
            assert!(fixture.signals.borrow()[0].is_cancelled());
            tokio::task::yield_now().await;
            rejections.reject(rejection_source(), candidates());
            tokio::task::yield_now().await;
            assert_eq!(fixture.events.borrow().len(), 1);
        })
        .await;
}

struct Terminals {
    waiting: Rc<Cell<bool>>,
}

impl ChildTurnTerminals for Terminals {
    fn wait_for_turn_terminal(
        &self,
        chat_id: &str,
        turn_id: &str,
        _: CancellationToken,
    ) -> futures::future::LocalBoxFuture<'static, ExecutorResult<Option<ChildTurnReceipt>>> {
        assert_eq!((chat_id, turn_id), ("1000000000000002", "synthetic-turn"));
        self.waiting.set(true);
        Box::pin(async { Ok(Some(ChildTurnReceipt::Expired)) })
    }
}

#[tokio::test]
async fn observes_terminal_before_dispatch_and_records_it_after_acceptance() {
    LocalSet::new().run_until(async {
        let fixture = Rc::new(Fixture::default());
        let context = AgentCommandContext { replies: fixture.context(), is_enabled: Rc::new(|| true) };
        let waiting = Rc::new(Cell::new(false));
        let replies = AgentChildTurnReplies::new(context, Rc::new(Terminals { waiting: waiting.clone() }));
        let source = AgentCommandSource { chat_id: CHAT.to_owned(), view_id: transcript_view_id(VIEW).unwrap(), request_ordinal: 3,
            run_id: None, at: "1970-01-01T00:00:00.000Z".to_owned() };
        let detail = parse_agent_command_outcome(&json!({ "type":"agent-start-outcome", "ref":"synthetic", "async":false,
            "requestViewId":VIEW, "requestOrdinal":3, "status":"accepted", "chatId":"1000000000000002" })).unwrap();
        let AgentCommandOutcomeNoticeDetail::Child(detail) = detail else { panic!("expected child detail"); };
        replies.launch_child(source, |_| async move {
            Ok(Some(ChildAdmission { detail, turn_id: Some("synthetic-turn".to_owned()), recorded: true,
                start: Some(Box::new(move || assert!(waiting.get()))) }))
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while fixture.events.borrow().len() < 3 { tokio::task::yield_now().await; }
        }).await.unwrap();
        let rows = fixture.events.borrow();
        assert!(rows[0]["content"].as_str().unwrap().contains("status=\"accepted\""));
        assert_eq!(rows[1]["detail"]["reason"], "receipt-expired");
        assert!(rows[2]["content"].as_str().unwrap().contains("status=\"result-unavailable\""));
    }).await;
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
            assert!(
                frozen_conversation_drafts(&rows, &transcript_view_id(VIEW).unwrap()).is_empty()
            );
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

    fn existing_current_view(&self, _: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        Ok(Some(transcript_view_id(VIEW).unwrap()))
    }

    fn append_notice(
        &self,
        _: &str,
        _: &TranscriptViewId,
        _: AgentCommandNotice,
    ) -> ExecutorResult<()> {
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
