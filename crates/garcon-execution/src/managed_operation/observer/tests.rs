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
    contracts::{
        LedgerNoticeDetail, LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRowData,
        transcript_view_id,
    },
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
        self.watch_with_intake(key, ManagedSignalIntake::EmitOnly)
    }

    fn watch_with_intake(
        self: &Rc<Self>,
        key: ManagedTurnKey,
        intake: ManagedSignalIntake,
    ) -> Result<ManagedTurnWatch, ManagedWatchError> {
        self.watch_turn(key, intake, None)
    }
}

#[derive(Default)]
struct FakeDispatch(RefCell<Option<Rc<DirectDispatchFailureListener>>>);

impl DirectDispatchFailures for FakeDispatch {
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

#[tokio::test]
async fn only_commits_for_the_watched_turn_arm_independent_permission_deadlines() {
    LocalSet::new()
        .run_until(async {
            use garcon_contract::chat_types::ToolUseChatMessage;
            use std::time::Duration;

            let fixture = fixture(tempfile::tempdir().unwrap()).await;
            let permissions = ManagedPermissionWatch::new(Duration::from_secs(30));
            let _watch = fixture
                .observer
                .watch_turn(key(), ManagedSignalIntake::None, Some(permissions.clone()))
                .unwrap();
            let commit = |run_id: Option<&str>, view: &str, data| {
                let view_id = transcript_view_id(view).unwrap();
                fixture
                    .observer
                    .transcript_committed(&TranscriptCommitEvent::Permission {
                        chat_id: CHAT.into(),
                        run_id: run_id.map(str::to_owned),
                        view_id: view_id.clone(),
                        row: Box::new(LedgerRow {
                            view_id,
                            ordinal: 1,
                            at: AT.into(),
                            provider_meta: None,
                            data,
                        }),
                    });
            };
            let request = |id: &str| LedgerRowData::PermissionRequested {
                lifecycle: LedgerPermissionLifecycle::Requested {
                    permission_occurrence_id: id.into(),
                    requested_tool: LedgerPermissionTool::ToolUse(Box::new(
                        ToolUseChatMessage::Bash {
                            timestamp: AT.into(),
                            tool_id: id.into(),
                            command: "true".into(),
                            description: None,
                        },
                    )),
                    options: Vec::new(),
                    reason: None,
                },
            };
            let expire = |id: &str| LedgerRowData::PermissionExpired {
                lifecycle: LedgerPermissionLifecycle::Expired {
                    permission_occurrence_id: id.into(),
                },
            };
            tokio::time::pause();
            commit(Some(OTHER_RUN), VIEW, request("other"));
            tokio::time::advance(Duration::from_secs(31)).await;
            assert!(!permissions.expired());
            commit(Some(RUN), VIEW, request("first"));
            tokio::time::advance(Duration::from_secs(10)).await;
            commit(Some(RUN), VIEW, request("second"));
            commit(None, VIEW, expire("first"));
            commit(Some(OTHER_RUN), VIEW, expire("second"));
            commit(None, "another-view", expire("second"));
            tokio::time::advance(Duration::from_secs(29)).await;
            assert!(!permissions.expired());
            tokio::time::advance(Duration::from_secs(1)).await;
            commit(None, VIEW, expire("second"));
            assert!(permissions.expired());
            tokio::time::resume();
        })
        .await;
}

fn assistant(content: &str) -> ChatMessage {
    ChatMessage::Assistant(AssistantMessage {
        timestamp: AT.into(),
        content: content.into(),
        questions: None,
    })
}

fn output(channel: &str, offset: u64, content: &str) -> ChatMessage {
    parse_chat_message(&json!({
        "type": "command-output", "timestamp": AT, "commandId": "synthetic-command",
        "channel": channel, "format": "plain", "content": content, "context": null, "offset": offset,
    }))
    .unwrap()
    .unwrap()
}

fn command_result(exit_code: u64, capture: CommandCapture) -> ChatMessage {
    ChatMessage::CommandResult(CommandResultMessage::new(
        AT.into(),
        "synthetic-command".into(),
        CommandOutcome {
            outcome: if exit_code == 0 {
                CommandOutcomeKind::Finished
            } else {
                CommandOutcomeKind::Failed
            },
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
            .watch_with_intake(key(), ManagedSignalIntake::EmitOnly)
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
            let mut watch = fixture.observer.watch_with_intake(key(), intake).unwrap();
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
                reason: ManagedUnknownReason::SignalLimitExceeded,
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
        let permissions = ManagedPermissionWatch::new(std::time::Duration::from_secs(30));
        let mut watch = fixture
            .observer
            .watch_turn(key(), ManagedSignalIntake::None, Some(permissions.clone()))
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
        assert!(permissions.provider_terminal_committed());
    })
    .await;
}

#[tokio::test]
async fn core_terminals_without_provider_proof_stay_unknown() {
    for interrupt in [false, true] {
        run(async |fixture| {
            let permissions = ManagedPermissionWatch::new(std::time::Duration::from_secs(30));
            let mut watch = fixture
                .observer
                .watch_turn(key(), ManagedSignalIntake::None, Some(permissions.clone()))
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
            assert!(!permissions.provider_terminal_committed());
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
