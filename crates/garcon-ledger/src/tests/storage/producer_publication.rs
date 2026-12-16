use std::{
    cell::{Cell, RefCell},
    future::ready,
    path::Path,
    rc::Rc,
    time::Instant,
};

use crate::{
    codec::StoredLedgerRow,
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    garcon_command_publication::{GarconCommandDispatch, canonicalize_garcon_producer_rows},
    garcon_command_request::notice,
    imported_drafts::{ImportedRow, imported_drafts},
    presentation::ledger_rows_to_transcript_messages,
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions, TranscriptNoticeInput},
    store::{LedgerPin, StageViewInput, TranscriptLedgerStore},
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage, TranscriptNoticeMessage, UserMessage},
    chat_view::TranscriptMessage,
    garcon_command_results::{
        agent_command_outcome_content, garcon_command_result_content, parse_agent_command_outcome,
    },
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_interface::producer::{AgentProducedRow, AgentProducerEvent};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::task::LocalSet;

use super::bulk_views::{initialize, store};

const AT: &str = "2026-11-28T09:00:00.000Z";
const PUBLICATION_VIEW: &str = "publication-view";
const VIEW: &str = "11111111-1111-4111-8111-111111111111";
const CHAT: &str = "producer";
const LATER: &str = "2026-11-28T10:00:00.000Z";
const RESUME: &str = "<garcon-resume-agent ref=\"followup\" chat-id=\"2000000000000000\">Continue.</garcon-resume-agent>";
const STOP: &str = "<garcon-stop-agent chat-id=\"2000000000000000\" remove=\"true\" />";

async fn native(root: &Path, write: bool) -> String {
    let store = store(root);
    let pin = if write {
        let pin = initialize(&store, CHAT, PUBLICATION_VIEW, &[]).await;
        let message = |content: &str| {
            ChatMessage::Assistant(AssistantMessage {
                timestamp: AT.into(),
                content: content.into(),
                questions: None,
            })
        };
        let mut publication = canonicalize_garcon_producer_rows(vec![
            AgentProducedRow {
                message: message("<garcon-get-chat-id />\n\nSynthetic answer."),
                provider_meta: Some(json!({"source":"synthetic"}).into()),
            },
            AgentProducedRow {
                message: message("<garcon-ticket-read />"),
                provider_meta: None,
            },
        ]);
        publication.drafts.insert(
            2,
            notice(
                AT,
                "Agent requested ticket management",
                json!({
                    "type": "ticket-command-request",
                    "command": {"type":"ticket","payload":{"action":"read","query":{
                        "ticketId":"G-1","commentLimit":50,"includeDescription":true
                    }}}
                }),
            ),
        );
        publication.drafts.push(notice(
            AT,
            garcon_contract::garcon_command_rejection::garcon_command_rejection_notice(
                "ticket-read",
            ),
            json!({"title":"Agent command"}),
        ));
        store
            .append(
                CHAT,
                &transcript_view_id(PUBLICATION_VIEW).unwrap(),
                &publication.drafts,
            )
            .unwrap();
        let batch = (0..2_000)
            .map(|_| AgentProducedRow {
                message: message("<garcon-get-chat-id />\nSynthetic answer."),
                provider_meta: None,
            })
            .collect();
        let start = Instant::now();
        let wide = canonicalize_garcon_producer_rows(batch);
        let elapsed = start.elapsed();
        assert_eq!(wide.drafts.len(), 4_000);
        eprintln!(
            "Rust command canonicalization (2,000 rows): {:.2} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        pin
    } else {
        store.pin_chat_for_test(CHAT).await.unwrap()
    };
    let head = store.high_watermark(CHAT).unwrap();
    let stored = store
        .with_stored_rows_through(CHAT, &head, |rows| ready(Ok(rows)), None)
        .await
        .unwrap();
    let visible = ledger_rows_to_transcript_messages(CHAT, &store.current_rows(CHAT).unwrap());
    assert_eq!(stored.len(), 5);
    assert_eq!(
        visible
            .iter()
            .map(|entry| entry.ordinal.0)
            .collect::<Vec<_>>(),
        [1.0, 4.0, 5.0]
    );
    drop(pin);
    store.close_for_test().await.unwrap();
    #[derive(Serialize)]
    struct ObservedPublication {
        stored: Vec<StoredLedgerRow>,
        visible: Vec<TranscriptMessage>,
    }
    serde_json::to_string(&ObservedPublication { stored, visible }).unwrap()
}

#[tokio::test]
async fn command_evidence_stays_private_on_ledgers_written_by_either_runtime() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let expected = include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/producer-publication-oracle-write.json"
            ))
            .trim_end();
            assert_eq!(native(root.path(), true).await, expected);
            assert_eq!(native(root.path(), false).await, expected);
        })
        .await;
}

struct CommandLedger {
    store: Rc<TranscriptLedgerStore>,
    service: Rc<TranscriptLedgerService>,
    dispatched: Rc<Cell<usize>>,
    pin: RefCell<Option<LedgerPin>>,
    _root: tempfile::TempDir,
}

impl CommandLedger {
    async fn new(rows: &[LedgerRowDraft]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = store(root.path());
        let pin = initialize(&store, CHAT, VIEW, rows).await;
        let dispatched = Rc::new(Cell::new(0));
        let observe = dispatched.clone();
        let committed = store.clone();
        let service = Rc::new(TranscriptLedgerService::new(
            store.clone(),
            TranscriptLedgerServiceOptions {
                command_sink: Some(Rc::new(move |event| {
                    let GarconCommandDispatch::ChatIdRequest {
                        chat_id,
                        view_id,
                        request_ordinal,
                        at,
                        ..
                    } = event;
                    assert_eq!((chat_id, view_id.as_str()), (CHAT, VIEW));
                    let rows = committed.current_rows(CHAT)?;
                    let row = &rows[request_ordinal as usize - 1];
                    assert_eq!(
                        (row.view_id.as_str(), row.ordinal, row.at.as_str()),
                        (VIEW, request_ordinal, at)
                    );
                    assert_eq!(notice_detail(&row.data), &json!({"type":"chat-id-request"}));
                    observe.set(observe.get() + 1);
                    Ok(())
                })),
                ..Default::default()
            },
        ));
        Self {
            store,
            service,
            dispatched,
            pin: RefCell::new(Some(pin)),
            _root: root,
        }
    }

    fn append_outcome(&self, title: &str, detail: &Value) {
        let typed = parse_agent_command_outcome(detail).unwrap();
        let content = agent_command_outcome_content(&typed).unwrap();
        self.service
            .append_notice(
                CHAT,
                &transcript_view_id(VIEW).unwrap(),
                TranscriptNoticeInput {
                    title: Some(title),
                    content: &content,
                    detail: Some(&TranscriptNoticeDetail::AgentCommandOutcome(typed)),
                    at: Some(AT),
                },
            )
            .unwrap();
    }

    fn append_imported(&self, rows: &[LedgerRowDraft]) {
        self.store
            .append(CHAT, &transcript_view_id(VIEW).unwrap(), rows)
            .unwrap();
    }

    fn publish(&self, message: ChatMessage) {
        self.service
            .open_producer(CHAT, "codex")
            .unwrap()
            .sink()
            .publish(AgentProducerEvent::Rows {
                rows: vec![AgentProducedRow {
                    message,
                    provider_meta: None,
                }],
            })
            .unwrap();
    }

    async fn replace_with_imported(&self, rows: &[LedgerRowDraft]) {
        let replacement = transcript_view_id("imported-view").unwrap();
        self.service.close_producer(CHAT).unwrap();
        self.pin.take();
        let mut staged = self
            .store
            .stage_view_for_test(
                CHAT,
                StageViewInput {
                    view_id: replacement.clone(),
                    content_start_ordinal: 1,
                    rows,
                },
            )
            .await
            .unwrap();
        let pin = self.store.pin_chat_for_test(CHAT).await.unwrap();
        let view = self
            .service
            .replace_managed_current_view(&mut staged, &pin)
            .unwrap();
        assert_eq!(view.view_id, replacement);
        self.pin.replace(Some(pin));
    }

    async fn reopen(&self) {
        self.pin.take();
        self.service.close_managed_chat(CHAT).await.unwrap();
        self.pin
            .replace(Some(self.store.pin_chat_for_test(CHAT).await.unwrap()));
    }

    async fn project_after_reopen(&self) -> Vec<TranscriptMessage> {
        self.reopen().await;
        ledger_rows_to_transcript_messages(CHAT, &self.store.current_rows(CHAT).unwrap())
    }
}

fn command_assistant(content: &str) -> ChatMessage {
    ChatMessage::Assistant(AssistantMessage {
        timestamp: AT.into(),
        content: content.into(),
        questions: None,
    })
}

fn command_user(content: String) -> ChatMessage {
    ChatMessage::User(UserMessage {
        timestamp: LATER.into(),
        content,
        images: None,
        metadata: None,
        presentation: None,
    })
}

async fn import_commands(messages: impl IntoIterator<Item = ChatMessage>) -> Vec<LedgerRowDraft> {
    imported_drafts(
        messages.into_iter().map(|message| ImportedRow {
            message,
            provider_meta: None,
            preamble_application: None,
        }),
        &|| Ok(AT.into()),
        &mut EventLoopSteps::new("test:import-command-evidence"),
        None,
    )
    .await
    .unwrap()
}

fn result_input(detail: &Value) -> ChatMessage {
    command_user(garcon_command_result_content(detail).unwrap())
}

#[tokio::test]
async fn managed_scripts_and_chat_id_dispatch_follow_only_the_marked_turn() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            let producer = ledger.service.open_producer(CHAT, "codex").unwrap();
            let terminals = Rc::new(Cell::new(0));
            let seen_terminal = terminals.clone();
            let _ends = ledger
                .service
                .subscribe_run_ended_committed(Rc::new(move |event| {
                    use crate::contracts::{RunOrigin, RunOutcome};
                    assert_eq!(
                        event
                            .terminal
                            .as_ref()
                            .map(|terminal| (terminal.origin, terminal.outcome)),
                        Some((RunOrigin::Core, RunOutcome::Interrupted))
                    );
                    seen_terminal.set(seen_terminal.get() + 1);
                    Ok(())
                }));
            let turns = Rc::new(RefCell::new(Vec::new()));
            let seen = turns.clone();
            let _listen = ledger
                .service
                .subscribe_provider_rows_committed(Rc::new(move |event| {
                    seen.borrow_mut().push((
                        event.managed,
                        event.emit_only,
                        event.scripts.len(),
                        event.chat_id_requests.len(),
                    ));
                    Ok(())
                }));
            let publish = || {
                producer
                    .sink()
                    .publish(AgentProducerEvent::Rows {
                        rows: [
                            STOP,
                            "<garcon-get-chat-id />",
                            "<garcon-script>return 1</garcon-script>",
                        ]
                        .map(|content| AgentProducedRow {
                            message: command_assistant(content),
                            provider_meta: None,
                        })
                        .into(),
                    })
                    .unwrap();
            };
            let managed = ledger.service.begin_run(CHAT, Some("managed")).unwrap();
            assert!(ledger.service.mark_managed_run(CHAT, "wrong").is_err());
            ledger.service.mark_managed_run(CHAT, &managed).unwrap();
            let signals = ledger.service.accept_workflow_signals(CHAT, &managed);
            publish();
            drop(signals);
            publish();
            assert_eq!(ledger.dispatched.get(), 0);
            ledger.service.interrupt_run(CHAT).unwrap();
            assert_eq!(terminals.get(), 1);
            ledger.service.begin_run(CHAT, Some("ordinary")).unwrap();
            assert!(ledger.service.mark_managed_run(CHAT, &managed).is_err());
            publish();
            assert_eq!(ledger.dispatched.get(), 1);
            assert_eq!(
                *turns.borrow(),
                [
                    (true, true, 1, 0),
                    (true, false, 1, 0),
                    (false, false, 1, 1)
                ]
            );
            ledger.service.interrupt_run(CHAT).unwrap();
        })
        .await;
}

#[tokio::test]
async fn script_source_is_available_only_at_live_commit() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            let calls = Rc::new(Cell::new(0));
            let seen = calls.clone();
            let _subscription =
                ledger
                    .service
                    .subscribe_provider_rows_committed(Rc::new(move |event| {
                        assert!(!event.emit_only);
                        assert_eq!(event.rows.len(), 2);
                        assert_eq!(event.scripts.len(), 1);
                        let request = &event.scripts[0];
                        assert_eq!(request.source, Ok("return chat_id()"));
                        assert_eq!(request.at, AT);
                        assert_eq!(request.request_ordinal, event.rows[1].ordinal);
                        assert_eq!(
                            notice_detail(&event.rows[1].data),
                            &json!({"type":"script-request"})
                        );
                        seen.set(seen.get() + 1);
                        Ok(())
                    }));
            let text = "Report.\n<garcon-script>return chat_id()</garcon-script>";
            ledger.publish(command_assistant(text));
            assert_eq!(calls.get(), 1);
            let drafts = import_commands([command_assistant(text)]).await;
            assert_eq!(drafts.len(), 2);
            assert_eq!(
                notice_detail(&drafts[1].data),
                &json!({"type":"script-request"})
            );
            ledger.replace_with_imported(&drafts).await;
            let visible = ledger.project_after_reopen().await;
            assert_eq!(visible.len(), 1);
            assert!(
                !serde_json::to_string(&visible)
                    .unwrap()
                    .contains("chat_id()")
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

#[test]
fn managed_producers_only_stage_isolated_script_frames() {
    for (text, rejected) in [
        (
            "<garcon-script>emit_signal('item', 'key', {})</garcon-script>".to_owned(),
            false,
        ),
        (format!("{STOP}\n<garcon-script>pass</garcon-script>"), true),
    ] {
        let publication =
            crate::garcon_command_publication::canonicalize_managed_producer_rows(vec![
                AgentProducedRow {
                    message: command_assistant(&text),
                    provider_meta: None,
                },
            ]);
        assert!(publication.emit_only);
        assert_eq!(publication.workflow_signal_rejected, rejected);
        assert!(publication.commands.is_empty());
        assert_eq!(publication.drafts.len(), 1);
        assert_eq!(
            notice_detail(&publication.drafts[0].data),
            &json!({"type":"script-request"})
        );
    }
}

#[test]
fn mixed_or_incomplete_scripts_never_dispatch_nested_commands() {
    for text in [
        format!("<garcon-script>\n{STOP}"),
        format!("{STOP}\n<garcon-script>return 1</garcon-script>"),
    ] {
        let publication = canonicalize_garcon_producer_rows(vec![AgentProducedRow {
            message: command_assistant(&text),
            provider_meta: None,
        }]);
        assert!(publication.commands.is_empty());
        assert_eq!(publication.drafts.len(), 1);
        assert_eq!(
            notice_detail(&publication.drafts[0].data),
            &json!({"type":"script-request"})
        );
    }
}

#[tokio::test]
async fn imported_script_child_completion_preserves_correlation_without_the_output() {
    let payload = json!({
        "requestViewId": VIEW,
        "requestOrdinal": 72,
        "callIndex": 0,
        "kind": "start_chat",
        "chatId": "1796000000000001",
        "turnId": "11111111-1111-4111-8111-111111111112",
        "status": "completed",
        "output": {"availability": "available", "completeness": "complete", "text": "synthetic-private-output"}
    });
    let result = format!("<garcon-child-result>\n{payload}\n</garcon-child-result>");
    let drafts = import_commands([command_user(result)]).await;
    assert_eq!(drafts.len(), 1);
    let detail = notice_detail(&drafts[0].data);
    assert_eq!(detail["nativeResultInput"], true);
    assert_eq!(detail["type"], "script-outcome");
    assert_eq!(detail["requestViewId"], VIEW);
    assert_eq!(detail["requestOrdinal"], 72.0);
    assert!(!detail.to_string().contains("synthetic-private-output"));
}

#[tokio::test]
async fn imported_script_results_preserve_original_correlation_without_private_data() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            let payload = json!({
                "requestViewId":VIEW,
                "requestOrdinal":72,
                "value":{"sample":"synthetic-private-value"},
                "status":"ok",
                "persistStatus":"unchanged",
                "effects":[]
            });
            let result = format!("<garcon-script-result>\n{payload}\n</garcon-script-result>");
            let drafts = import_commands([
                command_assistant("<garcon-script>return persist.sample</garcon-script>"),
                command_user(result),
            ])
            .await;
            assert_eq!(drafts.len(), 2);
            assert_eq!(notice_detail(&drafts[1].data)["nativeResultInput"], true);
            ledger.replace_with_imported(&drafts).await;
            let public = ledger.project_after_reopen().await;
            assert_eq!(public.len(), 1);
            let expected = json!({
                "type":"script-outcome",
                "requestViewId":VIEW,
                "requestOrdinal":72,
                "status":"ok",
                "effectCount":0
            });
            assert_eq!(
                assert_notice(&public[0], "Script", &expected, LATER),
                "Script completed."
            );
            assert!(
                !serde_json::to_string(&public)
                    .unwrap()
                    .contains("synthetic-private-value")
            );
            let watermark = ledger
                .service
                .native_activity_state(CHAT)
                .unwrap()
                .provider_watermark
                .unwrap();
            assert_eq!((watermark.ordinal, watermark.at.as_str()), (2, LATER));
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

fn outcome_cases() -> [(&'static str, Value); 3] {
    [
        (
            "Start agent",
            json!({"type":"agent-start-outcome", "ref":"task", "async":true,
            "requestViewId":VIEW, "requestOrdinal":1, "status":"rejected", "reason":"action-failed"}),
        ),
        (
            "Resume agent",
            json!({"type":"agent-resume-outcome", "ref":"task", "async":true,
            "requestViewId":VIEW, "requestOrdinal":1, "status":"rejected", "reason":"action-failed"}),
        ),
        (
            "Schedule prompt",
            json!({"type":"agent-schedule-outcome", "requestViewId":VIEW,
            "requestOrdinal":1, "status":"failed", "reason":"action-failed"}),
        ),
    ]
}

fn completed(kind: &str, text: &str, reference: &str, ordinal: u64) -> Value {
    json!({"type":kind, "ref":reference, "async":false, "requestViewId":VIEW,
        "requestOrdinal":ordinal, "status":"completed", "chatId":"2000000000000000",
        "output":{"availability":"available", "completeness":"complete", "text":text}})
}

fn assert_notice<'a>(
    row: &'a TranscriptMessage,
    title: &str,
    expected: &Value,
    at: &str,
) -> &'a str {
    let ChatMessage::Notice(TranscriptNoticeMessage {
        title: actual,
        detail,
        timestamp,
        content,
        ..
    }) = &row.message
    else {
        panic!("expected a public command outcome notice");
    };
    assert_eq!(actual.as_deref(), Some(title));
    assert_eq!(timestamp, at);
    assert_eq!(serde_json::to_value(detail).unwrap(), *expected);
    content
}

fn notice_detail(data: &LedgerRowData) -> &Value {
    let LedgerRowData::Notice {
        detail: LedgerNoticeDetail::Other(detail),
        ..
    } = data
    else {
        panic!("expected stored notice detail");
    };
    detail
}

#[tokio::test]
async fn retired_actions_are_literal_on_publication_and_native_import() {
    LocalSet::new().run_until(async {
        for text in [
            "<garcon-start-agent ref=\"inherited\">Synthetic child task.</garcon-start-agent>",
            "<garcon-start-agent ref=\"task\" model=\"example\">Synthetic task.</garcon-start-agent>",
            "<garcon-start-agent ref=\"task\" provider=\"example\" model=\"example\">Synthetic task.</garcon-start-agent>",
            RESUME,
            STOP,
            "<garcon-schedule every=\"5m\" />",
            "<garcon-send-message to=\"2000000000000000\" hide-sender=\"true\">Synthetic</garcon-send-message>",
            "<garcon-ticket-read ticket-id=\"G-1\" />",
            "<garcon-ticket-read />",
        ] {
            let ledger = CommandLedger::new(&[]).await;
            let message = command_assistant(text);
            ledger.publish(message.clone());
            let committed = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(committed.len(), 1);
            assert!(matches!(&committed[0].data, LedgerRowData::ProviderRow { message: stored } if stored == &message));
            let drafts = import_commands([message.clone()]).await;
            assert_eq!(drafts.len(), 1);
            assert_eq!(drafts[0].data, committed[0].data);
            ledger.replace_with_imported(&drafts).await;
            let visible = ledger.project_after_reopen().await;
            assert_eq!(visible.len(), 1);
            assert_eq!(visible[0].message, message);
            assert_eq!(ledger.dispatched.get(), 0);
        }
    }).await;
}

#[tokio::test]
async fn imports_historical_rejections_without_reinterpreting_the_assistant_text() {
    let payload = json!({
        "sourceViewId": VIEW,
        "sourceOrdinal": 17,
        "message": "Synthetic historical rejection",
        "issues": [{"command":"ticket-read","reason":"malformed","edge":"leading"}]
    });
    let original = command_assistant("<garcon-ticket-read />");
    let rejection = command_user(format!(
        "<garcon-command-rejected>\n{payload}\n</garcon-command-rejected>"
    ));
    let drafts = import_commands([original.clone(), rejection]).await;
    assert_eq!(drafts.len(), 2);
    assert_eq!(
        drafts[0].data,
        LedgerRowData::ProviderRow { message: original }
    );
    assert_eq!(
        notice_detail(&drafts[1].data)["type"],
        "garcon-command-rejection-input"
    );
}

#[tokio::test]
async fn stored_retired_request_evidence_remains_private_after_reopen() {
    LocalSet::new()
        .run_until(async {
            let drafts = [
                "agent-start-request",
                "agent-resume-request",
                "agent-stop-request",
                "agent-schedule-request",
                "inter-agent-send-request",
                "ticket-command-request",
            ]
            .map(|kind| {
                notice(
                    AT,
                    "Historical request",
                    json!({
                        "type":kind, "command":{"prompt":"Synthetic private evidence"}
                    }),
                )
            });
            let ledger = CommandLedger::new(&drafts).await;
            assert!(ledger.project_after_reopen().await.is_empty());
            let rows = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(rows.len(), drafts.len());
            for (row, draft) in rows.iter().zip(drafts) {
                assert_eq!(row.data, draft.data);
            }
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn duplicate_chat_id_markers_share_one_private_request_and_import_never_dispatches() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            ledger.publish(command_assistant(
                "<garcon-get-chat-id />\nRetained\n<garcon-get-chat-id />",
            ));
            let committed = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(committed.len(), 2);
            assert_eq!(notice_detail(&committed[1].data)["type"], "chat-id-request");
            let public = ledger_rows_to_transcript_messages(CHAT, &committed);
            assert_eq!(public.len(), 1);
            assert_eq!(public[0].message, command_assistant("Retained"));
            assert_eq!(ledger.dispatched.get(), 1);
            let mut imported = command_assistant("<garcon-get-chat-id />\n<garcon-get-chat-id />");
            let ChatMessage::Assistant(assistant) = &mut imported else {
                unreachable!()
            };
            assistant.timestamp = LATER.into();
            ledger
                .replace_with_imported(&import_commands([imported]).await)
                .await;
            assert!(ledger.project_after_reopen().await.is_empty());
            let rows = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(notice_detail(&rows[0].data)["type"], "chat-id-request");
            let mark = ledger
                .service
                .native_activity_state(CHAT)
                .unwrap()
                .provider_watermark
                .unwrap();
            assert_eq!((mark.ordinal, mark.at.as_str()), (1, LATER));
            assert_eq!(ledger.dispatched.get(), 1);
        })
        .await;
}

#[tokio::test]
async fn preserves_the_heading_through_native_import_and_reopen() {
    LocalSet::new()
        .run_until(async {
            for (title, detail) in outcome_cases() {
                let ledger = CommandLedger::new(&[]).await;
                ledger.append_outcome(title, &detail);
                ledger.append_imported(&import_commands([result_input(&detail)]).await);
                let public = ledger.project_after_reopen().await;
                assert_eq!(public.len(), 2);
                assert_notice(&public[0], title, &detail, AT);
                assert_notice(&public[1], title, &detail, LATER);
                assert_eq!(ledger.dispatched.get(), 0);
            }
        })
        .await;
}

#[tokio::test]
async fn preserves_trailing_carriage_returns_in_imported_output() {
    LocalSet::new()
        .run_until(async {
            let exact = "\nSynthetic answer.\r";
            for (kind, title) in [
                ("agent-start-outcome", "Start agent"),
                ("agent-resume-outcome", "Resume agent"),
            ] {
                let ledger = CommandLedger::new(&[]).await;
                let outcome = completed(kind, exact, "exact-output", 1);
                ledger.append_imported(&import_commands([result_input(&outcome)]).await);
                let public = ledger.project_after_reopen().await;
                assert_eq!(public.len(), 1);
                let content = assert_notice(&public[0], title, &outcome, LATER);
                assert!(content.ends_with(exact));
            }
        })
        .await;
}

#[tokio::test]
async fn appends_a_48_kib_decoded_completion_notice_and_imports_paired_resume_results_without_executing()
 {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            let exact = "x".repeat(48 * 1024);
            let detail = completed("agent-resume-outcome", &exact, "followup", 3);
            ledger.append_outcome("Resume agent", &detail);
            let before = ledger.project_after_reopen().await;
            assert!(assert_notice(&before[0], "Resume agent", &detail, AT).ends_with(&exact));

            let drafts = import_commands([command_assistant(RESUME), result_input(&detail)]).await;
            assert_eq!(drafts.len(), 2);
            assert_eq!(
                drafts[0].data,
                LedgerRowData::ProviderRow {
                    message: command_assistant(RESUME)
                }
            );
            ledger.replace_with_imported(&drafts).await;
            let after = ledger.project_after_reopen().await;
            assert_eq!(after.len(), 2);
            assert_eq!(after[0].message, command_assistant(RESUME));
            assert_eq!(after[1].ordinal.0, 2.0);
            assert_eq!(
                assert_notice(&after[1], "Resume agent", &detail, LATER),
                assert_notice(&before[0], "Resume agent", &detail, AT)
            );
            let mark = ledger
                .service
                .native_activity_state(CHAT)
                .unwrap()
                .provider_watermark
                .unwrap();
            assert_eq!((mark.ordinal, mark.at.as_str()), (2, LATER));
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn imports_requests_without_actions_and_preserves_historical_correlation_when_ordinals_shift()
{
    LocalSet::new().run_until(async {
        let ledger = CommandLedger::new(&[LedgerRowDraft {
            at: AT.into(), provider_meta: None,
            data: LedgerRowData::Notice {
                message: "Synthetic local-only notice".into(), detail: LedgerNoticeDetail::Other(json!({}).into()),
            },
        }]).await;
        let requests = command_assistant("<garcon-start-agent ref=\"task\" async=\"true\">Synthetic task.</garcon-start-agent>\n<garcon-schedule every=\"5m\" />");
        ledger.publish(requests.clone());
        assert_eq!(ledger.dispatched.get(), 0);
        let start = json!({"type":"agent-start-outcome", "ref":"task", "async":true,
            "requestViewId":VIEW, "requestOrdinal":2, "status":"accepted", "chatId":"2000000000000000"});
        let schedule = json!({"type":"agent-schedule-outcome", "requestViewId":VIEW,
            "requestOrdinal":3, "status":"failed", "reason":"limit-reached"});
        let action = command_user("<garcon-schedule-action />".into());
        let drafts = import_commands([requests.clone(), result_input(&start), result_input(&schedule), action.clone()]).await;
        assert_eq!(drafts.len(), 4);
        for draft in &drafts[1..3] {
            assert_eq!(draft.at, LATER);
            assert_eq!(notice_detail(&draft.data)["nativeResultInput"], true);
        }
        ledger.replace_with_imported(&drafts).await;
        let public = ledger.project_after_reopen().await;
        assert_eq!(public.len(), 4);
        assert_eq!(public[0].message, requests);
        assert_notice(&public[1], "Start agent", &start, LATER);
        assert_notice(&public[2], "Schedule prompt", &schedule, LATER);
        assert_eq!(public[3].message, action);
        assert_eq!(ledger.dispatched.get(), 0);
    }).await;
}

#[tokio::test]
async fn counts_only_imported_results_as_native_evidence() {
    LocalSet::new()
        .run_until(async {
            for (_, detail) in outcome_cases() {
                let ledger = CommandLedger::new(&[LedgerRowDraft {
                    at: AT.into(),
                    data: LedgerRowData::ProviderRow {
                        message: command_assistant("Response"),
                    },
                    provider_meta: None,
                }])
                .await;
                let assert_mark = |ordinal, at| {
                    let mark = ledger
                        .service
                        .native_activity_state(CHAT)
                        .unwrap()
                        .provider_watermark
                        .unwrap();
                    assert_eq!((mark.ordinal, mark.at.as_str()), (ordinal, at));
                };
                let local_notice = |flag: Option<Value>, at: &str| {
                    let mut detail = detail.clone();
                    if let Some(flag) = flag {
                        detail["nativeResultInput"] = flag;
                    }
                    LedgerRowDraft {
                        at: at.into(),
                        provider_meta: None,
                        data: LedgerRowData::Notice {
                            message: "Ordinary local outcome".into(),
                            detail: LedgerNoticeDetail::Other(detail.into()),
                        },
                    }
                };
                for flag in [
                    None,
                    Some(json!(false)),
                    Some(json!("true")),
                    Some(json!(1)),
                ] {
                    ledger.append_imported(&[local_notice(flag, LATER)]);
                    assert_mark(1, AT);
                }
                ledger.append_imported(&import_commands([result_input(&detail)]).await);
                assert_mark(6, LATER);
                ledger.append_imported(&[local_notice(None, "2026-11-28T11:00:00.000Z")]);
                ledger.reopen().await;
                assert_mark(6, LATER);
            }
        })
        .await;
}
