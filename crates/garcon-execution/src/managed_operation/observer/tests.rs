use std::{cell::RefCell, path::Path, rc::Rc};

use garcon_chats::store::{ChatRegistry, NewChatRegistryEntry};
use garcon_contract::{
    chat_id::{ChatId, parse_chat_id},
    chat_types::{AssistantMessage, ChatMessage, CommandResultMessage, parse_chat_message},
    command_output::{CommandCapture, CommandOutcome, CommandOutcomeKind, CommandWorkingDirectory},
    preambles::ChatPreambleSelection,
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::producer::{
    AgentFinalResponse, AgentProducedRow, AgentProducerEvent, AgentProducerSink,
    AgentRunFailureDetail, AgentRunOutcome,
};
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, transcript_view_id},
    producer_lease::ProducerLease,
    service::{TranscriptLedgerService, TranscriptNoticeInput},
    store::{InitializeViewInput, TranscriptLedgerStore},
};
use serde_json::{Value, json};
use tokio::task::LocalSet;

use crate::turn_identity::TurnIdentity;

use super::*;

const CHAT: &str = "1795810498302000";
const RUN: &str = "managed-turn";
const OTHER_RUN: &str = "unmanaged-turn";
const AT: &str = "2026-12-01T09:00:00.000Z";
const VIEW: &str = "managed-view";
const SIGNAL: &str =
    "<garcon-script>emit_signal('finding', 'F-7', {'claim':'Synthetic'})</garcon-script>";

impl ManagedTurnObserver {
    fn watch(self: &Rc<Self>, key: ManagedTurnKey) -> Result<ManagedTurnWatch, ManagedWatchError> {
        self.watch_turn(key, ManagedSignalIntake::EmitOnly)
    }
}

#[derive(Default)]
struct FakeDispatch(RefCell<Option<Rc<DirectDispatchFailureListener>>>);

impl DirectDispatchFailures for FakeDispatch {
    fn bind_managed_observer(&self, _: Weak<ManagedTurnObserver>) {}

    fn subscribe_direct_dispatch_failures(
        &self,
        listener: Rc<DirectDispatchFailureListener>,
    ) -> Subscription {
        self.0.replace(Some(listener));
        Subscription::new(|| {})
    }
}

impl FakeDispatch {
    fn fail(&self, certainty: DirectDispatchCertainty) {
        let listener = self.0.borrow().clone().unwrap();
        listener(
            CHAT,
            &TurnIdentity {
                turn_id: Some(RUN.into()),
                client_request_id: None,
            },
            certainty,
            &AgentRunFailureDetail {
                code: "EXECUTOR_UNAVAILABLE".into(),
                message: Some("Synthetic dispatch failure".into()),
            },
        );
    }
}

struct Fixture {
    dispatch: Rc<FakeDispatch>,
    store: Rc<TranscriptLedgerStore>,
    ledger: Rc<TranscriptLedgerService>,
    observer: Rc<ManagedTurnObserver>,
    lease: Rc<ProducerLease>,
    _root: tempfile::TempDir,
}

impl Fixture {
    fn sink(&self) -> Rc<dyn AgentProducerSink> {
        self.lease.sink()
    }

    fn publish(&self, event: AgentProducerEvent) {
        self.sink().publish(event).unwrap();
    }

    fn rows(&self, messages: Vec<ChatMessage>) {
        self.publish(AgentProducerEvent::Rows {
            rows: messages
                .into_iter()
                .map(|message| AgentProducedRow {
                    message,
                    provider_meta: Some(json!({"position": "synthetic"}).into()),
                })
                .collect(),
        });
    }

    async fn stored(&self) -> Vec<Value> {
        self.store
            .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
            .await
            .unwrap()
            .into_iter()
            .map(|row| match row.data {
                LedgerRowData::ProviderRow {
                    message: ChatMessage::Assistant(message),
                } => json!({"assistant": message.content}),
                LedgerRowData::Notice {
                    detail: LedgerNoticeDetail::Other(detail),
                    ..
                } => json!({"notice": detail.as_value()["type"]}),
                other => json!({"row": other.kind()}),
            })
            .collect()
    }

    fn end(&self, run: &str, outcome: AgentRunOutcome) {
        self.publish(AgentProducerEvent::RunEnded {
            run_id: run.into(),
            outcome,
            working_directory: None,
        });
    }
}

fn chat() -> ChatId {
    parse_chat_id(&json!(CHAT)).unwrap()
}

fn key() -> ManagedTurnKey {
    ManagedTurnKey {
        chat_id: chat(),
        turn_id: RUN.into(),
    }
}

fn assistant(content: &str) -> ChatMessage {
    ChatMessage::Assistant(AssistantMessage {
        timestamp: AT.into(),
        content: content.into(),
        questions: None,
    })
}

fn output(channel: &str, offset: u64, content: &str) -> ChatMessage {
    command_output("synthetic-command", channel, offset, content)
}

fn command_output(command_id: &str, channel: &str, offset: u64, content: &str) -> ChatMessage {
    parse_chat_message(&json!({
        "type": "command-output", "timestamp": AT, "commandId": command_id,
        "channel": channel, "format": "plain", "content": content, "context": null, "offset": offset,
    }))
    .unwrap()
    .unwrap()
}

fn command_result(exit_code: u64, capture: CommandCapture) -> ChatMessage {
    settled_command_result(
        if exit_code == 0 {
            CommandOutcomeKind::Finished
        } else {
            CommandOutcomeKind::Failed
        },
        exit_code,
        capture,
    )
}

fn settled_command_result(
    outcome: CommandOutcomeKind,
    exit_code: u64,
    capture: CommandCapture,
) -> ChatMessage {
    ChatMessage::CommandResult(CommandResultMessage::new(
        AT.into(),
        "synthetic-command".into(),
        CommandOutcome {
            outcome,
            exit_code: Some(exit_code),
            signal: None,
            capture,
            cwd: CommandWorkingDirectory::Withheld,
        },
    ))
}

async fn fixture(root: tempfile::TempDir) -> Fixture {
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(root.path().to_str().unwrap(), Default::default())
            .unwrap(),
    );
    store
        .seed_view_for_test(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &[],
            },
        )
        .await
        .unwrap();
    let registry = registry(root.path()).await;
    let ledger = Rc::new(TranscriptLedgerService::new(
        store.clone(),
        Default::default(),
    ));
    let dispatch = Rc::new(FakeDispatch::default());
    let observer = ManagedTurnObserver::new(registry, ledger.clone(), dispatch.as_ref());
    let lease = ledger.open_producer(CHAT, "test").unwrap();
    Fixture {
        dispatch,
        store,
        ledger,
        observer,
        lease,
        _root: root,
    }
}

async fn registry(root: &Path) -> Rc<ChatRegistry> {
    let registry = ChatRegistry::open(&root.join("registry")).await.unwrap();
    let mut entry = NewChatRegistryEntry::new(
        chat(),
        "test".into(),
        "model".into(),
        "/fixture".into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry.entry.agent_ownership_epoch = "managed-epoch".into();
    registry.add_chat(entry).unwrap();
    registry
}

async fn settle(
    watch: &mut ManagedTurnWatch,
) -> (
    Vec<ManagedSignalScript>,
    ManagedTurnEvidence,
    Vec<ManagedUnknownReason>,
) {
    let mut signals = Vec::new();
    let mut uncertain = Vec::new();
    loop {
        match watch.next().await {
            Some(ManagedTurnEvent::SignalScript { occurrence }) => signals.push(occurrence),
            Some(ManagedTurnEvent::Uncertain { reason }) => uncertain.push(reason),
            Some(ManagedTurnEvent::Settled { evidence }) => return (signals, evidence, uncertain),
            None => panic!("watch finished without settlement"),
        }
    }
}

async fn run<T>(test: impl AsyncFnOnce(Fixture) -> T) -> T {
    LocalSet::new()
        .run_until(async {
            let fixture = fixture(tempfile::tempdir().unwrap()).await;
            test(fixture).await
        })
        .await
}

#[tokio::test]
async fn reports_the_exact_turn_text_signal_and_checkpoint() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant(&format!("Draft ready.\n{SIGNAL}"))]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Draft ready.".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        assert_eq!(signals.len(), 1);
        assert_eq!(signals[0].turn, key());
        assert_eq!(
            signals[0].source.as_deref(),
            Ok("emit_signal('finding', 'F-7', {'claim':'Synthetic'})")
        );
        assert_eq!(signals[0].request_ordinal, 2);
        assert_eq!(
            evidence,
            ManagedTurnEvidence::AgentSucceeded {
                text: "Draft ready.".into(),
                checkpoint: ManagedCheckpoint {
                    route: Box::new(garcon_stores::workflows::records::CheckpointRoute {
                        agent_id: "test".into(),
                        selection: garcon_contract::start_selection::ResolvedModelSelection {
                            model: "model".into(),
                            api_provider_id: None,
                            model_endpoint_id: None,
                            model_protocol: None,
                        },
                    }),
                    source: key(),
                    transcript_view_id: VIEW.into(),
                    ordinal: 3,
                    anchor_ordinal: 1,
                    agent_ownership_epoch: "managed-epoch".into(),
                },
            }
        );
        assert!(watch.next().await.is_none());
    })
    .await;
}

#[tokio::test]
async fn emit_only_scripts_share_the_committed_signal_fifo_and_precede_settlement() {
    run(async |fixture| {
        let mut watch = fixture
            .observer
            .watch_turn(key(), ManagedSignalIntake::EmitOnly)
            .unwrap();
        let block =
            "<garcon-script>emit_signal('finding', 'S-1', {'claim':'Synthetic'})</garcon-script>";
        fixture.rows(vec![assistant(block)]);
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![
            assistant(SIGNAL),
            assistant(&format!("Finished.\n{block}")),
        ]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Finished.".into(),
                }),
            },
        );
        let Some(ManagedTurnEvent::SignalScript { occurrence: first }) = watch.next().await else {
            panic!("expected the first committed script");
        };
        let Some(ManagedTurnEvent::SignalScript { occurrence: script }) = watch.next().await else {
            panic!("expected the committed script before settlement");
        };
        assert_eq!(script.turn, key());
        assert_eq!(script.transcript_view_id, VIEW);
        assert!(first.request_ordinal < script.request_ordinal);
        assert_eq!(
            script.source.as_deref(),
            Ok("emit_signal('finding', 'S-1', {'claim':'Synthetic'})")
        );
        assert!(matches!(
            watch.next().await,
            Some(ManagedTurnEvent::Settled {
                evidence: ManagedTurnEvidence::AgentSucceeded { .. }
            })
        ));
        assert!(watch.next().await.is_none());
    })
    .await;
}

#[tokio::test]
async fn mixed_command_rows_fail_intake_even_with_a_later_final_answer() {
    let intake = ManagedSignalIntake::EmitOnly;
    {
        run(async move |fixture| {
            let mut watch = fixture.observer.watch_turn(key(), intake).unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            let mixed = format!(
                "{SIGNAL}\n<garcon-script>emit_signal('finding', 'S-1', {{'claim':'Synthetic'}})</garcon-script>"
            );
            fixture.rows(vec![assistant(&mixed)]);
            fixture.rows(vec![assistant(
                "<garcon-script>emit_signal('finding', 'S-2', {'claim':'Synthetic'})</garcon-script>",
            )]);
            fixture.rows(vec![assistant(SIGNAL)]);
            fixture.rows(vec![assistant("Final answer.")]);
            fixture.end(RUN, AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text { text: "Final answer.".into() }),
            });
            assert!(matches!(watch.next().await,
                Some(ManagedTurnEvent::Settled {
                    evidence: ManagedTurnEvidence::Failed { code, .. }
                }) if code == MALFORMED_WORKFLOW_SIGNAL_CODE));
            assert!(watch.next().await.is_none());
        }).await;
    }
}

#[tokio::test]
async fn ignores_signals_and_terminals_outside_the_exact_live_turn() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.rows(vec![assistant(SIGNAL)]);
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        fixture.rows(vec![assistant(SIGNAL)]);
        fixture.end(
            OTHER_RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Other".into(),
                }),
            },
        );
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant(&format!(
            "Example:\n```\n{SIGNAL}\n```\nNo signal here."
        ))]);
        fixture.end(RUN, AgentRunOutcome::Interrupted);
        fixture.rows(vec![assistant(SIGNAL)]);
        let (signals, evidence, _) = settle(&mut watch).await;
        assert!(signals.is_empty());
        assert_eq!(evidence, ManagedTurnEvidence::Interrupted);
    })
    .await;
}

#[tokio::test]
async fn a_finished_turn_without_a_live_final_response_is_not_success() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant("Partial")]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: None,
            },
        );
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::MissingResponse
        );
    })
    .await;
}

#[tokio::test]
async fn reports_definite_provider_failure() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.end(
            RUN,
            AgentRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "PROVIDER_FAILURE".into(),
                    message: Some("Synthetic failure".into()),
                }),
            },
        );
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Failed {
                code: "PROVIDER_FAILURE".into(),
                message: Some("Synthetic failure".into()),
            }
        );
    })
    .await;
}

#[tokio::test]
async fn reports_a_confirmed_command_exit_with_its_captured_output() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![
            output("stdout", 0, "line one\n"),
            output("stderr", 0, "warning\n"),
            command_result(3, CommandCapture::Complete),
        ]);
        fixture.end(
            RUN,
            AgentRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "PROVIDER_FAILURE".into(),
                    message: None,
                }),
            },
        );
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    outcome: CommandOutcomeKind::Failed,
                    exit_code: Some(3),
                    signal: None,
                    capture: CommandCapture::Complete,
                    stdout: "line one\n".into(),
                    stderr: "warning\n".into(),
                },
            }
        );
    })
    .await;
}

#[tokio::test]
async fn a_gap_in_command_output_downgrades_complete_capture() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![
            output("stdout", 4, "tail\n"),
            command_result(0, CommandCapture::Complete),
        ]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::LiteralText {
                    text: "tail\n".into(),
                }),
            },
        );
        let ManagedTurnEvidence::CommandSettled { outcome } = settle(&mut watch).await.1 else {
            panic!("expected a command outcome");
        };
        assert_eq!(outcome.capture, CommandCapture::Incomplete);
    })
    .await;
}

async fn truncated_command_capture(rows: Vec<ChatMessage>) -> CommandCapture {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(rows);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::LiteralText {
                    text: "tail".into(),
                }),
            },
        );
        let ManagedTurnEvidence::CommandSettled { outcome } = settle(&mut watch).await.1 else {
            panic!("expected a command outcome");
        };
        outcome.capture
    })
    .await
}

#[tokio::test]
async fn command_evidence_keeps_the_outcome_the_executor_reported() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![
            output("stdout", 0, "report\n"),
            settled_command_result(CommandOutcomeKind::Failed, 0, CommandCapture::Truncated),
        ]);
        fixture.end(
            RUN,
            AgentRunOutcome::Failed {
                error: Some(AgentRunFailureDetail {
                    code: "PROVIDER_FAILURE".into(),
                    message: None,
                }),
            },
        );
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::CommandSettled {
                outcome: ManagedCommandOutcome {
                    outcome: CommandOutcomeKind::Failed,
                    exit_code: Some(0),
                    signal: None,
                    capture: CommandCapture::Truncated,
                    stdout: "report\n".into(),
                    stderr: String::new(),
                },
            }
        );
    })
    .await;
}

#[tokio::test]
async fn truncated_command_output_may_begin_after_the_start_of_each_stream() {
    assert_eq!(
        truncated_command_capture(vec![
            output("stdout", 4_096, "tail\n"),
            output("stderr", 12, "warning\n"),
            command_result(0, CommandCapture::Truncated),
        ])
        .await,
        CommandCapture::Truncated
    );
}

#[tokio::test]
async fn a_gap_inside_truncated_command_output_is_incomplete() {
    for (channel, offset) in [("stdout", 60), ("stderr", 60)] {
        let other = if channel == "stdout" {
            "stderr"
        } else {
            "stdout"
        };
        assert_eq!(
            truncated_command_capture(vec![
                output(other, 4_096, "retained\n"),
                output(channel, 0, "head\n"),
                output(channel, offset, "tail\n"),
                command_result(0, CommandCapture::Truncated),
            ])
            .await,
            CommandCapture::Incomplete,
            "{channel} lost rows after its first one"
        );
    }
}

#[tokio::test]
async fn a_second_command_result_makes_truncated_output_incomplete() {
    for capture in [CommandCapture::Truncated, CommandCapture::Complete] {
        assert_eq!(
            truncated_command_capture(vec![
                output("stdout", 4_096, "tail\n"),
                command_result(0, CommandCapture::Truncated),
                command_result(0, capture),
            ])
            .await,
            CommandCapture::Incomplete
        );
    }
}

#[tokio::test]
async fn mixed_command_ids_make_truncated_output_incomplete() {
    assert_eq!(
        truncated_command_capture(vec![
            output("stdout", 4_096, "tail\n"),
            command_output("another-command", "stderr", 0, "stray\n"),
            command_result(0, CommandCapture::Truncated),
        ])
        .await,
        CommandCapture::Incomplete
    );
    assert_eq!(
        truncated_command_capture(vec![
            output("stdout", 4_096, "tail\n"),
            command_result(0, CommandCapture::Truncated),
            command_output("another-command", "stderr", 0, "stray\n"),
        ])
        .await,
        CommandCapture::Incomplete
    );
}

#[tokio::test]
async fn a_publication_gap_makes_the_turn_unknown() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant("Before the gap")]);
        fixture
            .ledger
            .append_notice(
                CHAT,
                &transcript_view_id(VIEW).unwrap(),
                TranscriptNoticeInput {
                    title: Some("Output not delivered"),
                    content: "Synthetic gap",
                    detail: Some(&TranscriptNoticeDetail::PublicationGap),
                    at: None,
                },
            )
            .unwrap();
        fixture.rows(vec![assistant(&format!("After the gap.\n{SIGNAL}"))]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "After".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        assert!(signals.is_empty());
        assert_eq!(
            evidence,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::PublicationGap,
            }
        );
    })
    .await;
}

#[tokio::test]
async fn one_watch_per_chat_until_the_previous_watch_is_dropped() {
    run(async |fixture| {
        let watch = fixture.observer.watch(key()).unwrap();
        assert!(matches!(
            fixture.observer.watch(key()),
            Err(ManagedWatchError::AlreadyWatched { chat_id }) if chat_id == CHAT
        ));
        drop(watch);
        let mut watch = fixture.observer.watch(key()).unwrap();
        let observer = Rc::downgrade(&fixture.observer);
        drop(fixture);
        assert!(observer.upgrade().is_none());
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::ObserverClosed,
            }
        );
    })
    .await;
}

#[tokio::test]
async fn only_the_registered_managed_run_consumes_signal_text() {
    run(async |fixture| {
        let message = format!("Draft.\n{SIGNAL}");
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        fixture.rows(vec![assistant(&message)]);
        fixture.end(OTHER_RUN, AgentRunOutcome::Interrupted);
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant(&message)]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Draft.".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        assert_eq!(signals.len(), 1);
        assert!(matches!(
            evidence,
            ManagedTurnEvidence::AgentSucceeded { .. }
        ));
        fixture.rows(vec![assistant(&message)]);
        assert_eq!(
            fixture.stored().await,
            [
                json!({"assistant":"Draft."}),
                json!({"notice":"script-request"}),
                json!({"row": "run-ended"}),
                json!({"assistant": "Draft."}),
                json!({"notice": "script-request"}),
                json!({"row": "run-ended"}),
                json!({"assistant":"Draft."}),
                json!({"notice":"script-request"}),
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn a_malformed_signal_in_the_managed_run_leaves_a_notice_and_fails_the_turn() {
    run(async |fixture| {
        let malformed = r#"Draft.
<garcon-script>pass</garcon-script>\n<garcon-script>pass</garcon-script>"#;
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant(malformed)]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Draft.".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        assert!(signals.is_empty());
        assert_eq!(
            evidence,
            ManagedTurnEvidence::Failed {
                code: MALFORMED_WORKFLOW_SIGNAL_CODE.into(),
                message: Some("The agent emitted a malformed workflow signal".into()),
            }
        );
        assert_eq!(
            fixture.stored().await,
            [
                json!({"notice":"script-request"}),
                json!({"notice":"script-outcome"}),
                json!({"row":"run-ended"})
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn closing_the_observer_settles_pending_watches_and_refuses_new_ones() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.observer.close();
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::ObserverClosed,
            }
        );
        assert!(matches!(
            fixture.observer.watch(key()),
            Err(ManagedWatchError::ObserverClosed)
        ));
        let message = format!("Draft.\n{SIGNAL}");
        fixture.rows(vec![assistant(&message)]);
        fixture.end(RUN, AgentRunOutcome::Interrupted);
        assert_eq!(
            fixture.stored().await,
            [
                json!({"assistant":"Draft."}),
                json!({"notice":"script-request"}),
                json!({"row": "run-ended"})
            ]
        );
        assert!(watch.next().await.is_none());
    })
    .await;
}

#[tokio::test]
async fn command_output_beyond_the_retention_limit_is_incomplete() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let half = "x".repeat(MAX_COMMAND_OUTPUT_BYTES / 2 + 1);
        fixture.rows(vec![output("stdout", 0, &half)]);
        fixture.rows(vec![
            output("stderr", 0, &half),
            output("stdout", half.len() as u64, "tail"),
            command_result(0, CommandCapture::Complete),
        ]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::LiteralText { text: half.clone() }),
            },
        );
        let ManagedTurnEvidence::CommandSettled { outcome } = settle(&mut watch).await.1 else {
            panic!("expected a command outcome");
        };
        assert_eq!(outcome.capture, CommandCapture::Incomplete);
        assert_eq!(outcome.stdout, half);
        assert_eq!(
            outcome.stdout.len() + outcome.stderr.len(),
            MAX_COMMAND_OUTPUT_BYTES
        );
    })
    .await;
}

#[tokio::test]
async fn signals_beyond_the_per_turn_byte_limit_make_the_turn_unknown() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let payload = format!("\"{}\"", "x".repeat(16_000));
        let per_message = 40;
        for message in 0..2 {
            for item in 0..per_message {
                let source = format!("emit_signal('finding','F-{message}-{item}',{payload})");
                fixture.rows(vec![assistant(&format!(
                    "Batch {message}\n<garcon-script>{source}</garcon-script>"
                ))]);
            }
        }
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Batch 1".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        let per_signal = "emit_signal('finding','F-0-00',)".len() + payload.len();
        assert!(signals.len() < 2 * per_message);
        assert!(signals.len() >= MAX_SIGNAL_BYTES_PER_TURN / (per_signal + 1));
        assert_eq!(
            evidence,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::SignalSourceLimitExceeded,
            }
        );
    })
    .await;
}

#[tokio::test]
async fn signals_beyond_the_per_turn_count_limit_record_terminal_outcomes_and_settle_unknown() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let messages = (0..=MAX_SIGNALS_PER_TURN)
            .map(|index| {
                assistant(&format!(
                    "Batch {index}\n<garcon-script>emit_signal('finding', 'F-{index}', {{'claim':'Synthetic'}})</garcon-script>"
                ))
            })
            .collect();
        fixture.rows(messages);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Batch".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        assert_eq!(signals.len(), MAX_SIGNALS_PER_TURN);
        assert_eq!(
            evidence,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::SignalLimitExceeded,
            }
        );
        let rows = fixture
            .store
            .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
            .await
            .unwrap();
        let outcomes: Vec<_> = rows
            .iter()
            .filter_map(|row| match &row.data {
                LedgerRowData::Notice {
                    detail: LedgerNoticeDetail::Other(detail),
                    ..
                } if detail.as_value()["type"] == "script-outcome" => {
                    Some(detail.as_value().clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0]["status"], "error");
        assert_eq!(outcomes[0]["code"], "SIGNAL_LIMIT_EXCEEDED");
        assert!(outcomes[0].get("nativeResultInput").is_none());
    })
    .await;
}

#[tokio::test]
async fn an_agent_result_beyond_the_retention_limit_is_not_success() {
    run(async |fixture| {
        let mut watch = fixture
            .observer
            .watch_turn(key(), ManagedSignalIntake::None)
            .unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant("Large")]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "x".repeat(MAX_AGENT_RESULT_BYTES + 1),
                }),
            },
        );
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::ResultTooLarge,
            }
        );
    })
    .await;
}

#[tokio::test]
async fn core_terminals_without_provider_proof_stay_unknown() {
    for interrupt in [false, true] {
        run(async |fixture| {
            let mut watch = fixture
                .observer
                .watch_turn(key(), ManagedSignalIntake::None)
                .unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            fixture.rows(vec![assistant("Partial before the core terminal")]);
            if interrupt {
                fixture.ledger.interrupt_run(CHAT).unwrap();
            } else {
                fixture
                    .ledger
                    .fail_run(
                        CHAT,
                        RUN,
                        Some(AgentRunFailureDetail {
                            code: "OUTCOME_UNKNOWN".into(),
                            message: Some("Synthetic executor disconnect".into()),
                        }),
                    )
                    .unwrap();
            }
            fixture.end(
                RUN,
                AgentRunOutcome::Finished {
                    final_response: Some(AgentFinalResponse::Text {
                        text: "Late".into(),
                    }),
                },
            );
            assert_eq!(
                settle(&mut watch).await.1,
                ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::CoreTerminal,
                }
            );
        })
        .await;
    }
}

#[tokio::test]
async fn a_definite_pre_begin_dispatch_failure_settles_the_reserved_turn() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.dispatch.fail(DirectDispatchCertainty::Definite);
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Failed {
                code: "EXECUTOR_UNAVAILABLE".into(),
                message: Some("Synthetic dispatch failure".into()),
            }
        );
    })
    .await;
}

#[tokio::test]
async fn an_uncertain_dispatch_is_reported_and_reconciled_by_the_exact_terminal() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.dispatch.fail(DirectDispatchCertainty::Unknown);
        fixture.dispatch.fail(DirectDispatchCertainty::Unknown);
        fixture.rows(vec![assistant("Recovered reply")]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Recovered reply".into(),
                }),
            },
        );
        let (_, evidence, uncertain) = settle(&mut watch).await;
        assert_eq!(uncertain, [ManagedUnknownReason::DispatchUncertain]);
        assert!(matches!(
            evidence,
            ManagedTurnEvidence::AgentSucceeded { .. }
        ));
    })
    .await;
}

#[tokio::test]
async fn a_late_watch_never_claims_complete_intake_or_consumes_signal_text() {
    run(async |fixture| {
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let mut watch = fixture.observer.watch(key()).unwrap();
        let message = format!("Draft.\n{SIGNAL}");
        fixture.rows(vec![assistant(&message)]);
        fixture.end(
            RUN,
            AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text {
                    text: "Draft.".into(),
                }),
            },
        );
        let (signals, evidence, _) = settle(&mut watch).await;
        assert!(signals.is_empty());
        assert_eq!(
            evidence,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::LateAttach,
            }
        );
        assert_eq!(
            fixture.stored().await,
            [
                json!({"assistant":"Draft."}),
                json!({"notice":"script-request"}),
                json!({"row": "run-ended"})
            ]
        );
    })
    .await;
}

#[tokio::test]
async fn a_malformed_signal_does_not_make_a_core_terminal_definite() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant(
            r#"Draft.
<garcon-script>pass</garcon-script><garcon-script>pass</garcon-script>"#,
        )]);
        fixture
            .ledger
            .fail_run(
                CHAT,
                RUN,
                Some(AgentRunFailureDetail {
                    code: "OUTCOME_UNKNOWN".into(),
                    message: Some("Synthetic executor disconnect".into()),
                }),
            )
            .unwrap();
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::CoreTerminal,
            }
        );
    })
    .await;
}

fn finished(text: Option<&str>) -> AgentRunOutcome {
    AgentRunOutcome::Finished {
        final_response: text.map(|text| AgentFinalResponse::Text { text: text.into() }),
    }
}

#[tokio::test]
async fn managed_script_waits_for_the_owned_reply_even_with_initial_text() {
    for initial in [None, Some("Checking context")] {
        run(async |fixture| {
            let mut watch = fixture
                .observer
                .watch_turn(key(), ManagedSignalIntake::None)
                .unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            fixture.rows(vec![assistant("Checking context")]);
            let script = fixture
                .observer
                .begin_script(CHAT, RUN, 1, &Default::default())
                .unwrap();
            fixture.end(RUN, finished(initial));
            fixture.ledger.drain_commit_notifications().await;
            assert!(watch.events.is_empty());
            fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
            fixture.rows(vec![assistant("Other")]);
            fixture.end(OTHER_RUN, finished(Some("Other")));
            fixture.ledger.drain_commit_notifications().await;
            assert!(watch.events.is_empty());
            script.launch("reply").unwrap();
            fixture.ledger.begin_run(CHAT, Some("reply")).unwrap();
            fixture.rows(vec![assistant("Final")]);
            fixture.end("reply", finished(Some("Final")));
            let (_, evidence, _) = settle(&mut watch).await;
            let ManagedTurnEvidence::AgentSucceeded { text, checkpoint } = evidence else {
                panic!("{evidence:?}")
            };
            assert_eq!(text, "Final");
            assert_eq!(checkpoint.source, key());
            assert!(checkpoint.anchor_ordinal > 3);
        })
        .await;
    }
}

#[tokio::test]
async fn silent_scripts_release_only_after_all_finish_and_lost_replies_are_unknown() {
    for lost in [false, true] {
        run(async |fixture| {
            let mut watch = fixture.observer.watch(key()).unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            fixture.rows(vec![assistant("Done")]);
            let first = fixture
                .observer
                .begin_script(CHAT, RUN, 1, &Default::default())
                .unwrap();
            let second = fixture
                .observer
                .begin_script(CHAT, RUN, 2, &Default::default())
                .unwrap();
            fixture.end(RUN, finished(Some("Done")));
            fixture.ledger.drain_commit_notifications().await;
            first.complete();
            assert!(watch.events.is_empty());
            if !lost {
                second.complete();
            }
            drop(second);
            let (_, evidence, _) = settle(&mut watch).await;
            if lost {
                assert_eq!(
                    evidence,
                    ManagedTurnEvidence::Unknown {
                        reason: ManagedUnknownReason::PublicationGap
                    }
                );
            } else {
                assert!(matches!(
                    evidence,
                    ManagedTurnEvidence::AgentSucceeded { .. }
                ));
            }
        })
        .await;
    }
}

#[tokio::test]
async fn stop_fences_pending_scripts_and_targets_only_the_owned_continuation() {
    for (launched, notified) in [(false, false), (false, true), (true, true)] {
        run(async |fixture| {
            let mut watch = fixture.observer.watch(key()).unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            let script = fixture
                .observer
                .begin_script(CHAT, RUN, 1, &Default::default())
                .unwrap();
            fixture.end(RUN, finished(None));
            if notified {
                fixture.ledger.drain_commit_notifications().await;
            }
            if launched {
                script.launch("reply").unwrap();
                fixture.ledger.begin_run(CHAT, Some("reply")).unwrap();
            }
            let target = fixture.observer.stop_target(&key());
            if launched {
                assert_eq!(target.turn_id, "reply");
                fixture.end("reply", AgentRunOutcome::Interrupted);
            } else {
                assert!(script.lifetime().is_cancelled());
                assert!(script.launch("reply").is_err());
            }
            assert_eq!(settle(&mut watch).await.1, ManagedTurnEvidence::Interrupted);
        })
        .await;
    }
}

#[tokio::test]
async fn a_failed_reply_dispatch_cannot_reuse_initial_text() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant("Draft")]);
        let script = fixture
            .observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        fixture.end(RUN, finished(Some("Draft")));
        fixture.ledger.drain_commit_notifications().await;
        script.launch("reply").unwrap();
        script.dispatch_failed(OTHER_RUN);
        assert!(watch.events.is_empty());
        script.dispatch_failed("reply");
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::Unknown {
                reason: ManagedUnknownReason::DispatchUncertain
            }
        );
    })
    .await;
}

#[tokio::test]
async fn direct_handoff_requires_idle_until_the_managed_script_reply_finishes() {
    use crate::{
        agent_handoff_command::assert_direct_handoff_idle,
        control_state::empty_stored_chat_execution_control,
    };
    use garcon_contract::error_codes::ErrorCode;
    run(async |fixture| {
        let control = empty_stored_chat_execution_control("server");
        let check =
            |chat| assert_direct_handoff_idle(&control, false, Some(&fixture.observer), chat);
        let mut watch = fixture
            .observer
            .watch_workflow_turn(key(), ManagedSignalIntake::None)
            .unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let script = fixture
            .observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        assert!(!script.lifetime().is_cancelled());
        fixture.end(RUN, finished(None));
        fixture.ledger.drain_commit_notifications().await;
        assert!(!fixture.ledger.is_run_active(CHAT, None));
        assert_eq!(
            check(CHAT).unwrap_err().validation.code,
            ErrorCode::AGENT_HANDOFF_REQUIRES_IDLE
        );
        check("1795810498302001").unwrap();
        script.launch("reply").unwrap();
        assert!(check(CHAT).is_err());
        fixture.ledger.begin_run(CHAT, Some("reply")).unwrap();
        fixture.rows(vec![assistant("Final")]);
        fixture.end("reply", finished(Some("Final")));
        assert!(matches!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::AgentSucceeded { .. }
        ));
        check(CHAT).unwrap();
    })
    .await;
}

#[tokio::test]
async fn queued_handoff_wakes_once_after_the_managed_watch_settles_or_is_dropped() {
    use crate::queued_handoffs::queued_handoff_barrier;
    use garcon_contract::chat_command_contracts::AgentHandoffRequest;
    for (workflow, abandon) in [(false, false), (false, true), (true, false), (true, true)] {
        run(async |fixture| {
            let source = fixture.observer.chats.get_chat(CHAT).unwrap();
            let request: AgentHandoffRequest = serde_json::from_value(json!({
                "target":{"agentId":"other","model":"model"},
                "expectedAgentOwnershipEpoch":"managed-epoch"
            }))
            .unwrap();
            let barrier =
                |target| queued_handoff_barrier(Some(&fixture.observer), CHAT, target, &source);
            let mut watch = if workflow {
                fixture
                    .observer
                    .watch_workflow_turn(key(), ManagedSignalIntake::None)
            } else {
                fixture
                    .observer
                    .watch_turn(key(), ManagedSignalIntake::None)
            }
            .unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            let script = fixture
                .observer
                .begin_script(CHAT, RUN, 1, &Default::default())
                .unwrap();
            fixture.end(RUN, finished(None));
            fixture.ledger.drain_commit_notifications().await;
            let mut same = request.target.clone();
            same.agent_id.clone_from(&source.agent_id);
            assert!(barrier(&same).is_none());
            let wakes = Rc::new(Cell::new(0));
            for _ in 0..2 {
                let count = wakes.clone();
                barrier(&request.target)
                    .unwrap()
                    .resume_handoff_on_settlement(move || count.set(count.get() + 1));
            }
            assert_eq!(wakes.get(), 0);
            if abandon {
                drop(watch);
                assert_eq!(script.lifetime().is_cancelled(), !workflow);
                if workflow {
                    script.launch("independent-reply").unwrap();
                }
            } else {
                script.launch("reply").unwrap();
                fixture.ledger.begin_run(CHAT, Some("reply")).unwrap();
                assert_eq!(wakes.get(), 0);
                fixture.end("reply", AgentRunOutcome::Interrupted);
                assert_eq!(settle(&mut watch).await.1, ManagedTurnEvidence::Interrupted);
            }
            assert_eq!(wakes.get(), 1);
            assert!(barrier(&request.target).is_none());
        })
        .await;
    }
}

#[tokio::test]
async fn deferred_script_completion_and_stop_record_pending_signal_receipts_once() {
    for stop in [false, true] {
        run(async |fixture| {
            let mut watch = fixture.observer.watch(key()).unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            let script = fixture
                .observer
                .begin_script(CHAT, RUN, 1, &Default::default())
                .unwrap();
            fixture.rows(vec![assistant(SIGNAL)]);
            let pending = fixture.observer.pending(CHAT).unwrap();
            let delayed = std::mem::take(&mut pending.state.borrow_mut().pending_signals);
            assert_eq!(delayed.len(), 1);
            let writer = Rc::downgrade(&delayed.values().next().unwrap()._writer);
            fixture.end(RUN, finished(None));
            fixture.ledger.drain_commit_notifications().await;
            assert!(watch.events.is_empty());
            assert!(pending.state.borrow().terminal.is_some());
            assert!(writer.upgrade().is_some());
            pending.state.borrow_mut().pending_signals = delayed;
            if stop {
                fixture.observer.stop_target(&key());
            } else {
                script.complete();
            }
            drop(script);
            assert!(writer.upgrade().is_none());
            let (signals, evidence, _) = settle(&mut watch).await;
            assert!(signals.is_empty());
            assert_eq!(
                evidence,
                if stop {
                    ManagedTurnEvidence::Interrupted
                } else {
                    ManagedTurnEvidence::MissingResponse
                }
            );
            fixture.ledger.drain_commit_notifications().await;
            let rows = fixture
                .store
                .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                .await
                .unwrap();
            let statuses: Vec<_> = rows
                .iter()
                .filter_map(|row| match &row.data {
                    LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::Other(detail),
                        ..
                    } if detail.as_value()["type"] == "script-outcome" => {
                        Some(detail.as_value()["status"].clone())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(statuses, [json!("unknown")]);
        })
        .await;
    }
}

#[tokio::test]
async fn passive_steers_share_the_exact_terminal_before_delivery_returns() {
    run(async |fixture| {
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let mut first = fixture.observer.observe_active(key()).unwrap();
        let mut second = fixture.observer.observe_active(key()).unwrap();
        drop(fixture.observer.observe_active(key()).unwrap());
        fixture.rows(vec![assistant("A")]);
        fixture.end(RUN, finished(Some("A")));
        fixture.ledger.drain_commit_notifications().await;
        assert!(fixture.observer.watches.borrow().is_empty());
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        assert!(matches!(fixture.observer.observe_active(key()), Err(ManagedWatchError::Inactive)));
        fixture.rows(vec![assistant("B")]);
        fixture.end(OTHER_RUN, finished(Some("B")));
        let evidence = settle(&mut first).await.1;
        assert_eq!(evidence, settle(&mut second).await.1);
        assert!(matches!(evidence,ManagedTurnEvidence::AgentSucceeded{text, checkpoint} if text == "A" && checkpoint.source == key()));
    }).await;
}

#[tokio::test]
async fn detached_passive_script_can_continue_and_does_not_block_handoff() {
    run(async |fixture| {
        let watch = fixture.observer.watch_passive(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let script = fixture
            .observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        fixture.end(RUN, finished(None));
        fixture.ledger.drain_commit_notifications().await;
        assert!(fixture.observer.pending(CHAT).is_some());
        drop(watch);
        assert!(fixture.observer.pending(CHAT).is_none());
        assert!(!script.lifetime().is_cancelled());
        script.launch("reply").unwrap();
    })
    .await;
}

#[tokio::test]
async fn passive_completion_preserves_empty_text_without_an_anchor() {
    run(async |fixture| {
        let mut watch = fixture.observer.watch_passive(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.end(RUN, finished(Some("")));
        assert_eq!(
            settle(&mut watch).await.1,
            ManagedTurnEvidence::AgentText {
                text: String::new()
            }
        );
    })
    .await;
}

#[tokio::test]
async fn steering_refuses_untracked_scripts_and_cannot_cancel_a_passive_reply() {
    run(async |fixture| {
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let mut lifetime = tokio_util::sync::CancellationToken::new();
        let untracked = fixture.observer.track_script(CHAT, RUN, 1, &mut lifetime).unwrap();
        assert!(matches!(fixture.observer.observe_active(key()),Err(ManagedWatchError::UntrackedScript)));
        drop(untracked);
        let mut watch = fixture.observer.observe_active(key()).unwrap();
        let _script = fixture.observer.track_script(CHAT,RUN,2,&mut lifetime).unwrap();
        fixture.end(RUN,finished(Some("draft")));
        fixture.ledger.drain_commit_notifications().await;
        assert!(fixture.observer.pending(CHAT).is_none());
        fixture.observer.stop_target(&key());
        assert!(!lifetime.is_cancelled());
        fixture.observer.script(CHAT,RUN,2).unwrap().launch("reply").unwrap();
        fixture.ledger.begin_run(CHAT,Some("reply")).unwrap();
        fixture.rows(vec![assistant("final")]);
        fixture.end("reply",finished(Some("final")));
        assert!(matches!(settle(&mut watch).await.1, ManagedTurnEvidence::AgentSucceeded{text,..} if text=="final"));
    }).await;
}

#[tokio::test]
async fn shared_managed_reply_and_stop_are_scoped_to_one_chat_and_turn() {
    run(async |fixture| {
        let observer = &fixture.observer;
        let other = ManagedTurnKey {
            chat_id: ChatId::parse_str("1795810498302001").unwrap(),
            ..key()
        };
        let unrelated = observer.watch(other.clone()).unwrap();
        let sibling = observer
            .watch_passive(ManagedTurnKey {
                turn_id: OTHER_RUN.into(),
                ..key()
            })
            .unwrap();
        let mut managed = observer
            .watch_turn(key(), ManagedSignalIntake::None)
            .unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let mut steer = observer.observe_active(key()).unwrap();
        assert_eq!(observer.for_chat(CHAT).len(), 2);
        assert_eq!(observer.for_chat(&other.chat_id).len(), 1);
        fixture.rows(vec![assistant("Draft")]);
        let anchor = |chat: &str| {
            observer
                .exact(chat, RUN)
                .unwrap()
                .state
                .borrow()
                .anchor_ordinal
        };
        assert!(anchor(CHAT).is_some());
        assert!(anchor(&other.chat_id).is_none());
        let script = observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        fixture.end(RUN, finished(Some("Draft")));
        fixture.ledger.drain_commit_notifications().await;
        script.launch("linked").unwrap();
        fixture.ledger.begin_run(CHAT, Some("linked")).unwrap();
        assert_eq!(observer.stop_target(&other), other);
        assert_eq!(observer.stop_target(&key()).turn_id, "linked");
        observer.note_exact_stop(CHAT, "linked");
        fixture.ledger.interrupt_run(CHAT).unwrap().unwrap();
        fixture.ledger.drain_commit_notifications().await;
        assert_eq!(
            settle(&mut managed).await.1,
            ManagedTurnEvidence::Interrupted
        );
        assert_eq!(settle(&mut steer).await.1, ManagedTurnEvidence::Interrupted);
        assert!(sibling.events.is_empty());
        assert!(unrelated.events.is_empty());
        assert_eq!(observer.for_chat(CHAT).len(), 1);
        assert!(observer.exact(CHAT, OTHER_RUN).is_some());
        drop(sibling);
        assert!(!observer.watches.borrow().contains_key(CHAT));
        assert!(observer.exact(&other.chat_id, RUN).is_some());
        drop(unrelated);
        assert!(observer.watches.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn active_observers_share_capacity_and_release_it_on_drop() {
    run(async |fixture| {
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let mut subscribers: Vec<_> = (0..MAX_PENDING_WATCHES)
            .map(|_| fixture.observer.observe_active(key()).unwrap())
            .collect();
        assert!(matches!(
            fixture.observer.observe_active(key()),
            Err(ManagedWatchError::TooManyWatches)
        ));
        let other = ManagedTurnKey {
            chat_id: ChatId::parse_str("1795810498302001").unwrap(),
            ..key()
        };
        assert!(matches!(
            fixture.observer.watch_passive(other.clone()),
            Err(ManagedWatchError::TooManyWatches)
        ));
        subscribers.pop();
        let other_watch = fixture.observer.watch_passive(other).unwrap();
        assert!(matches!(
            fixture.observer.observe_active(key()),
            Err(ManagedWatchError::TooManyWatches)
        ));
        drop(other_watch);
        let mut remaining = fixture.observer.observe_active(key()).unwrap();
        drop(subscribers);
        fixture.end(RUN, AgentRunOutcome::Interrupted);
        fixture.ledger.drain_commit_notifications().await;
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        fixture.rows(vec![assistant("later")]);
        fixture.end(OTHER_RUN, finished(Some("later")));
        assert_eq!(
            settle(&mut remaining).await.1,
            ManagedTurnEvidence::Interrupted
        );
    })
    .await;
}

#[tokio::test]
async fn steering_a_linked_reply_preserves_each_subscribers_checkpoint_source() {
    run(async |fixture| {
        let mut original = fixture.observer.watch_passive(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant("Draft")]);
        let script = fixture
            .observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        fixture.end(RUN, finished(Some("Draft")));
        fixture.ledger.drain_commit_notifications().await;
        script.launch(OTHER_RUN).unwrap();
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        let reply = ManagedTurnKey {
            chat_id: chat(),
            turn_id: OTHER_RUN.into(),
        };
        let mut steer = fixture.observer.observe_active(reply.clone()).unwrap();
        assert_eq!(steer.key(), &reply);
        assert_eq!(original.key(), &key());
        fixture.rows(vec![assistant("Final")]);
        fixture.end(OTHER_RUN, finished(Some("Final")));
        let ManagedTurnEvidence::AgentSucceeded {
            text,
            mut checkpoint,
        } = settle(&mut steer).await.1
        else {
            panic!("Missing steered reply");
        };
        assert_eq!(text, "Final");
        assert_eq!(checkpoint.source, reply);
        checkpoint.source = key();
        assert_eq!(
            settle(&mut original).await.1,
            ManagedTurnEvidence::AgentSucceeded { text, checkpoint }
        );
    })
    .await;
}

#[tokio::test]
async fn dropping_the_last_linked_steer_releases_the_original_registration() {
    run(async |fixture| {
        let original = fixture.observer.watch_passive(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let script = fixture
            .observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        fixture.end(RUN, finished(None));
        fixture.ledger.drain_commit_notifications().await;
        script.launch(OTHER_RUN).unwrap();
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        let steer = fixture
            .observer
            .observe_active(ManagedTurnKey {
                chat_id: chat(),
                turn_id: OTHER_RUN.into(),
            })
            .unwrap();
        drop(original);
        assert_eq!(fixture.observer.watches.borrow().len(), 1);
        drop(steer);
        assert!(fixture.observer.watches.borrow().is_empty());
    })
    .await;
}

#[tokio::test]
async fn uncertain_new_resume_retains_only_its_reserved_watch_for_late_completion() {
    use crate::{
        command_ledger::{CommandLedger, LedgerAcceptInput, command_ledger_key},
        managed_operation::ManagedDispatchError,
        workflow_control::WorkflowObservedResume,
    };
    use garcon_js::clock::SystemClock;
    run(async |fixture| {
        let ledger = CommandLedger::new(Default::default(), Rc::new(SystemClock)).unwrap();
        ledger.accept(&LedgerAcceptInput {
            command_type: "agent-run".into(),
            chat_id: CHAT.into(),
            client_request_id: "resume".into(),
            payload: json!({}).into(),
            turn_id: Some(RUN.into()),
            entry_id: None,
        }).await.unwrap();
        let record = ledger.get_record(&command_ledger_key("agent-run", CHAT, "resume")).await.unwrap();
        let observe = |turn, record: Option<&crate::command_ledger::CommandLedgerRecord>| {
            WorkflowObservedResume::after_start_error(
                fixture.observer.watch_passive(turn).unwrap(),
                record,
                "Synthetic lost acknowledgement".into(),
            )
        };
        assert!(matches!(observe(key(), None), Err(ManagedDispatchError::Refused(_))));
        assert!(matches!(observe(ManagedTurnKey{chat_id:chat(),turn_id:OTHER_RUN.into()},Some(&record)),Err(ManagedDispatchError::Uncertain(_))));
        assert!(fixture.observer.watches.borrow().is_empty());
        let limited = WorkflowObservedResume::after_start_error(
            fixture.observer.watch_passive(key()).unwrap(),
            Some(&record),
            garcon_interface::domain_error::DomainError::new(
                garcon_contract::error_codes::ErrorCode::SESSION_LIMIT,
                "Session limit reached",
                429,
                true,
            ).into(),
        );
        assert!(matches!(limited, Err(ManagedDispatchError::Uncertain(error)) if error.to_string() == "Session limit reached"));
        assert!(fixture.observer.watches.borrow().is_empty());
        let mut pending = observe(key(),Some(&record)).unwrap();
        assert!(pending.uncertain_start && !pending.steered);
        assert_eq!(pending.turn,key());
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        fixture.rows(vec![assistant("Late")]);
        fixture.end(RUN, finished(Some("Late")));
        assert!(matches!(settle(&mut pending.watch).await.1,ManagedTurnEvidence::AgentSucceeded{text,checkpoint} if text=="Late" && checkpoint.source==key()));
    }).await;
}

#[tokio::test]
async fn core_stop_requires_the_exact_active_run_and_no_dispatch_uncertainty() {
    for (target, uncertain) in [(RUN, false), (OTHER_RUN, false), (RUN, true)] {
        run(async |fixture| {
            let mut watch = fixture.observer.watch_passive(key()).unwrap();
            fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
            if uncertain {
                fixture.dispatch.fail(DirectDispatchCertainty::Unknown);
            }
            fixture.observer.note_exact_stop(CHAT, target);
            assert!(fixture.ledger.interrupt_run(CHAT).unwrap().is_some());
            fixture.ledger.drain_commit_notifications().await;
            fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
            fixture.rows(vec![assistant("Replacement")]);
            fixture.end(OTHER_RUN, finished(Some("Replacement")));
            let expected = if target == RUN && !uncertain {
                ManagedTurnEvidence::Interrupted
            } else {
                ManagedTurnEvidence::Unknown {
                    reason: ManagedUnknownReason::CoreTerminal,
                }
            };
            assert_eq!(settle(&mut watch).await.1, expected);
        })
        .await;
    }
}

#[tokio::test]
async fn detached_scripts_block_steer_reattachment_until_the_last_script_releases() {
    run(async |fixture| {
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let observer = &fixture.observer;
        let first = observer.observe_active(key()).unwrap();
        let mut lifetime = tokio_util::sync::CancellationToken::new();
        let invocation = observer.track_script(CHAT, RUN, 1, &mut lifetime).unwrap();
        let second = observer
            .begin_script(CHAT, RUN, 2, &Default::default())
            .unwrap();
        let shared = observer.observe_active(key()).unwrap();
        drop(first);
        assert!(observer.untracked_scripts.borrow().is_empty());
        drop(shared);
        assert!(observer.watches.borrow().is_empty());
        assert!(!lifetime.is_cancelled());
        assert!(matches!(
            observer.observe_active(key()),
            Err(ManagedWatchError::UntrackedScript)
        ));
        second.complete();
        assert!(matches!(
            observer.observe_active(key()),
            Err(ManagedWatchError::UntrackedScript)
        ));
        drop(second);
        assert_eq!(observer.untracked_scripts.borrow().get(&key()), Some(&1));
        drop(invocation);
        assert!(observer.untracked_scripts.borrow().is_empty());
        let mut reattached = observer.observe_active(key()).unwrap();
        fixture.rows(vec![assistant("Final")]);
        fixture.end(RUN, finished(Some("Final")));
        let evidence = settle(&mut reattached).await.1;
        assert!(matches!(
            evidence,
            ManagedTurnEvidence::AgentSucceeded { text, .. } if text == "Final"
        ));
    })
    .await;
}

#[tokio::test]
async fn detaching_during_a_linked_reply_fences_only_that_run_until_launch() {
    run(async |fixture| {
        let observer = &fixture.observer;
        let watch = observer.watch_passive(key()).unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let initial = observer
            .begin_script(CHAT, RUN, 1, &Default::default())
            .unwrap();
        fixture.end(RUN, finished(None));
        fixture.ledger.drain_commit_notifications().await;
        initial.launch(OTHER_RUN).unwrap();
        fixture.ledger.begin_run(CHAT, Some(OTHER_RUN)).unwrap();
        let pending = observer
            .begin_script(CHAT, OTHER_RUN, 2, &Default::default())
            .unwrap();
        drop(watch);
        assert!(!observer.untracked_scripts.borrow().contains_key(&key()));
        let linked = ManagedTurnKey {
            chat_id: chat(),
            turn_id: OTHER_RUN.into(),
        };
        assert!(matches!(
            observer.observe_active(linked),
            Err(ManagedWatchError::UntrackedScript)
        ));
        fixture.end(OTHER_RUN, finished(Some("Provisional")));
        fixture.ledger.drain_commit_notifications().await;
        pending.launch("follow-up").unwrap();
        assert!(observer.untracked_scripts.borrow().is_empty());
        fixture.ledger.begin_run(CHAT, Some("follow-up")).unwrap();
        let mut next = observer
            .observe_active(ManagedTurnKey {
                chat_id: chat(),
                turn_id: "follow-up".into(),
            })
            .unwrap();
        fixture.end("follow-up", AgentRunOutcome::Interrupted);
        assert_eq!(settle(&mut next).await.1, ManagedTurnEvidence::Interrupted);
    })
    .await;
}

#[tokio::test]
async fn workflow_detachment_wakes_handoff_even_when_a_steer_still_waits() {
    use crate::{
        agent_handoff_command::assert_direct_handoff_idle,
        control_state::empty_stored_chat_execution_control,
        queued_handoffs::queued_handoff_barrier,
    };
    use garcon_contract::chat_command_contracts::AgentHandoffRequest;
    run(async |fixture| {
        let observer = &fixture.observer;
        let source = observer.chats.get_chat(CHAT).unwrap();
        let request: AgentHandoffRequest = serde_json::from_value(json!({
            "target":{"agentId":"other","model":"model"},
            "expectedAgentOwnershipEpoch":"managed-epoch"
        }))
        .unwrap();
        let barrier = || queued_handoff_barrier(Some(observer), CHAT, &request.target, &source);
        let control = empty_stored_chat_execution_control("server");
        let direct = || assert_direct_handoff_idle(&control, false, Some(observer), CHAT);
        let owner = observer
            .watch_workflow_turn(key(), ManagedSignalIntake::None)
            .unwrap();
        fixture.ledger.begin_run(CHAT, Some(RUN)).unwrap();
        let mut steer = observer.observe_active(key()).unwrap();
        let mut lifetime = tokio_util::sync::CancellationToken::new();
        let _approval = observer.track_script(CHAT, RUN, 1, &mut lifetime).unwrap();
        fixture.end(RUN, finished(Some("Provisional")));
        fixture.ledger.drain_commit_notifications().await;
        assert!(direct().is_err());
        let wakes = Rc::new(Cell::new(0));
        let count = wakes.clone();
        barrier()
            .unwrap()
            .resume_handoff_on_settlement(move || count.set(count.get() + 1));
        drop(owner);
        assert_eq!(wakes.get(), 1);
        direct().unwrap();
        assert!(barrier().is_none());
        assert!(!lifetime.is_cancelled());
        observer
            .script(CHAT, RUN, 1)
            .unwrap()
            .launch("reply")
            .unwrap();
        assert!(barrier().is_none());
        fixture.ledger.begin_run(CHAT, Some("reply")).unwrap();
        fixture.rows(vec![assistant("Final")]);
        fixture.end("reply", finished(Some("Final")));
        let evidence = settle(&mut steer).await.1;
        assert!(matches!(evidence, ManagedTurnEvidence::AgentSucceeded {text,..} if text=="Final"));
        assert_eq!(wakes.get(), 1);
    })
    .await;
}
