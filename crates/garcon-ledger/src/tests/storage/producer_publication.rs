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
    imported_drafts::{ImportedRow, imported_drafts},
    presentation::ledger_rows_to_transcript_messages,
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions, TranscriptNoticeInput},
    store::{LedgerPin, StageViewInput, TranscriptLedgerStore},
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    chat_types::{
        AssistantMessage, AssistantProgressMessage, ChatMessage, TranscriptNoticeMessage,
        UserMessage, parse_chat_message,
    },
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
        let publication = canonicalize_garcon_producer_rows(vec![
            AgentProducedRow {
                message: message("<garcon-get-chat-id />\n\nSynthetic answer.\n<garcon-ticket-read ticket-id=\"G-1\" />"),
                provider_meta: Some(json!({"source":"synthetic"}).into()),
            },
            AgentProducedRow { message: message("<garcon-ticket-read />"), provider_meta: None },
        ]).unwrap();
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
        let wide = canonicalize_garcon_producer_rows(batch).unwrap();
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
                    let GarconCommandDispatch::Request { source, command } = event else {
                        panic!("expected an addressed command request");
                    };
                    assert_eq!((source.chat_id, source.view_id.as_str()), (CHAT, VIEW));
                    let rows = committed.current_rows(CHAT)?;
                    let row = &rows[source.request_ordinal as usize - 1];
                    assert_eq!(
                        (row.view_id.as_str(), row.ordinal),
                        (VIEW, source.request_ordinal)
                    );
                    let command =
                        garcon_js::json::Opaque::from_value(serde_json::to_value(command)?);
                    assert_eq!(&notice_detail(&row.data)["command"], command.as_value());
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

async fn assert_imported_user_text(content: String) {
    let drafts = import_commands([command_user(content.clone())]).await;
    assert_eq!(drafts.len(), 1);
    let LedgerRowData::UserInput { detail } = &drafts[0].data else {
        panic!("expected ordinary user text");
    };
    assert_eq!(detail.message.content, content);
}

#[tokio::test]
async fn imported_message_envelopes_keep_the_original_body_and_optional_sender() {
    for (attributes, sender) in [
        ("from=\"1787974832309199\"", Some("1787974832309199")),
        (
            "from=\"1787974832309199\" name=\"A &amp; B\"",
            Some("1787974832309199"),
        ),
        ("name=\"QA &amp; UX\"", None),
    ] {
        let text =
            format!("<garcon-message {attributes}>\nPrint &lt;/garcon-message>\n</garcon-message>");
        let rows = import_commands([command_user(text)]).await;
        let LedgerRowData::Notice {
            message,
            detail: LedgerNoticeDetail::Other(detail),
        } = &rows[0].data
        else {
            panic!("expected a received message");
        };
        assert_eq!(message, "Print </garcon-message>");
        assert_eq!(detail["type"], "inter-agent-message-received");
        assert_eq!(detail["fromChatId"], json!(sender));
        if sender.is_none() {
            assert_eq!(detail["title"], "Message from QA & UX");
        }
    }
    assert_imported_user_text("Reply from child chat 1787974832309199:\nLegacy".into()).await;
}

#[tokio::test]
async fn imported_messages_reach_agent_switches_and_copied_history() {
    use crate::projection::{frozen_conversation_drafts, preview_messages};
    use garcon_contract::transcript_seed::create_carryover_transcript;
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let ledger = TranscriptLedgerService::new(store.clone(), Default::default());
            let drafts = import_commands([
                command_user(
                    "<garcon-message from=\"1787974832309199\">\nFirst reply\n</garcon-message>"
                        .into(),
                ),
                command_user(
                    "<garcon-message name=\"Review\">\nSecond reply\n</garcon-message>".into(),
                ),
            ])
            .await;
            let _pin = initialize(&store, CHAT, VIEW, &drafts).await;
            let edges = store
                .preview_edges(CHAT, &transcript_view_id(VIEW).unwrap())
                .unwrap();
            assert!(preview_messages(&edges).is_none());
            let rows = store.current_rows(CHAT).unwrap();
            let copy = frozen_conversation_drafts(&rows, &transcript_view_id("copy-view").unwrap());
            let _copy = initialize(&store, "copy", "copy-view", &copy).await;
            for chat in [CHAT, "copy"] {
                let messages = ledger
                    .carryover_messages(chat, &Default::default(), None)
                    .await
                    .unwrap();
                let history = create_carryover_transcript(&messages, 0.0, None)
                    .unwrap()
                    .unwrap();
                assert!(history.prefix.contains("First reply"));
                assert!(history.prefix.contains("Second reply"));
                let retained = ledger
                    .carryover_messages(chat, &[1].into(), None)
                    .await
                    .unwrap();
                assert_eq!(retained, messages[1..]);
            }
        })
        .await;
}

fn result_input(detail: &Value) -> ChatMessage {
    command_user(garcon_command_result_content(detail).unwrap())
}

#[tokio::test]
async fn managed_scripts_and_legacy_dispatch_follow_only_the_marked_turn() {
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
                    seen.borrow_mut()
                        .push((event.managed, event.emit_only, event.scripts.len()));
                    Ok(())
                }));
            let publish = || {
                producer
                    .sink()
                    .publish(AgentProducerEvent::Rows {
                        rows: [STOP, "<garcon-script>return 1</garcon-script>"]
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
                [(true, true, 1), (true, false, 1), (false, false, 1)]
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
                        assert_eq!(event.rows.len(), 3);
                        assert_eq!(event.scripts.len(), 1);
                        let request = &event.scripts[0];
                        assert_eq!(request.source, Ok("return chat_id()"));
                        assert_eq!(request.at, AT);
                        assert_eq!(request.request_ordinal, event.rows[1].ordinal);
                        assert_eq!(
                            request.kind,
                            garcon_contract::script_frame::ScriptKind::Ordinary
                        );
                        assert!(uuid::Uuid::parse_str(request.invocation_id).is_ok());
                        assert_eq!(
                            notice_detail(&event.rows[1].data),
                            &json!({
                                "type":"script-request",
                                "invocationId": request.invocation_id,
                                "source":{"code":"return chat_id()"},
                                "kind":"ordinary",
                            })
                        );
                        seen.set(seen.get() + 1);
                        Ok(())
                    }));
            let text = "Before.\n<garcon-script>return chat_id()</garcon-script>\nAfter.";
            ledger.publish(command_assistant(text));
            assert_eq!(calls.get(), 1);
            let live_visible = ledger.project_after_reopen().await;
            assert_eq!(live_visible.len(), 3);
            assert_eq!(
                live_visible
                    .iter()
                    .map(|row| row.ordinal.0)
                    .collect::<Vec<_>>(),
                [1.0, 2.0, 3.0]
            );
            assert!(matches!(
                &live_visible[0].message,
                ChatMessage::Assistant(message) if message.content == "Before."
            ));
            assert!(matches!(
                &live_visible[2].message,
                ChatMessage::Assistant(message) if message.content == "After."
            ));
            let drafts = imported_drafts(
                [ImportedRow {
                    message: command_assistant(text),
                    provider_meta: Some(json!({"position":"last-text"}).into()),
                    preamble_application: None,
                }],
                &|| Ok(AT.into()),
                &mut EventLoopSteps::new("test:import-command-evidence"),
                None,
            )
            .await
            .unwrap();
            assert_eq!(drafts.len(), 3);
            assert!(drafts[0].provider_meta.is_none());
            assert_eq!(
                drafts[2].provider_meta.as_ref().unwrap()["position"],
                "last-text"
            );
            let imported = notice_detail(&drafts[1].data);
            assert_eq!(imported["type"], "script-request");
            assert_eq!(imported["source"], json!({"code":"return chat_id()"}));
            assert_eq!(imported["kind"], "ordinary");
            assert!(uuid::Uuid::parse_str(imported["invocationId"].as_str().unwrap()).is_ok());
            ledger.replace_with_imported(&drafts).await;
            let visible = ledger.project_after_reopen().await;
            let normalize = |rows: &[garcon_contract::chat_view::TranscriptMessage]| {
                let mut value = serde_json::to_value(rows).unwrap();
                value[1]["message"]["toolId"] = "synthetic-tool".into();
                value
            };
            let visible = normalize(&visible);
            assert_eq!(visible, normalize(&live_visible));
            assert!(!visible.to_string().contains("chat_id()"));
            assert_eq!(
                visible[1]["message"]["source"],
                json!({"unavailable":"redacted"})
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

#[test]
fn only_the_last_text_around_a_script_keeps_the_native_position() {
    let script = "<garcon-script>return 1</garcon-script>";
    for (text, positions) in [
        (format!("Before.\n{script}"), &[true, false][..]),
        (format!("Before.\n{script}\nAfter."), &[false, false, true]),
    ] {
        let publication =
            crate::garcon_command_publication::canonicalize_garcon_producer_rows(vec![
                AgentProducedRow {
                    message: command_assistant(&text),
                    provider_meta: Some(json!({"position":"last-text"}).into()),
                },
            ])
            .unwrap();
        let kept = publication
            .drafts
            .iter()
            .map(|draft| draft.provider_meta.is_some());
        assert!(kept.eq(positions.iter().copied()), "{text}");
    }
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
            ])
            .unwrap();
        assert!(publication.emit_only);
        assert_eq!(publication.workflow_signal_rejected, rejected);
        assert!(publication.commands.is_empty());
        assert_eq!(publication.drafts.len(), 1);
        let detail = notice_detail(&publication.drafts[0].data);
        assert_eq!(detail["type"], "script-request");
        assert_eq!(detail["kind"], "signal");
        assert!(uuid::Uuid::parse_str(detail["invocationId"].as_str().unwrap()).is_ok());
        if rejected {
            assert_eq!(
                detail["source"],
                json!({"unavailable":"rejected","code":"MIXED_SCRIPT_COMMANDS"})
            );
        } else {
            assert_eq!(
                detail["source"],
                json!({"code":"emit_signal('item', 'key', {})"})
            );
        }
    }
}

#[test]
fn mixed_or_incomplete_scripts_never_dispatch_nested_commands() {
    for (text, code) in [
        (format!("<garcon-script>\n{STOP}"), "INVALID_SCRIPT_FRAME"),
        (
            format!("{STOP}\n<garcon-script>return 1</garcon-script>"),
            "MIXED_SCRIPT_COMMANDS",
        ),
    ] {
        let publication = canonicalize_garcon_producer_rows(vec![AgentProducedRow {
            message: command_assistant(&text),
            provider_meta: None,
        }])
        .unwrap();
        assert!(publication.commands.is_empty());
        assert_eq!(publication.drafts.len(), 1);
        let detail = notice_detail(&publication.drafts[0].data);
        assert_eq!(detail["type"], "script-request");
        assert_eq!(detail["kind"], "ordinary");
        assert!(uuid::Uuid::parse_str(detail["invocationId"].as_str().unwrap()).is_ok());
        assert_eq!(
            detail["source"],
            json!({"unavailable":"rejected","code":code})
        );
    }
}

#[tokio::test]
async fn progress_updates_with_garcon_markup_publish_no_command_script_or_signal() {
    LocalSet::new()
        .run_until(async {
            let note = ChatMessage::AssistantProgress(AssistantProgressMessage {
                timestamp: LATER.into(),
                content: format!(
                    "<garcon-get-chat-id />\n{STOP}\n<garcon-script>emit_signal('item', 'key', {{}})</garcon-script>\nSynthetic progress note."
                ),
            });
            let row = || AgentProducedRow {
                message: note.clone(),
                provider_meta: None,
            };
            for managed in [false, true] {
                let publication = if managed {
                    crate::garcon_command_publication::canonicalize_managed_producer_rows(vec![
                        row(),
                    ])
                } else {
                    canonicalize_garcon_producer_rows(vec![row()])
                }
                .unwrap();
                assert!(publication.commands.is_empty());
                assert!(publication.rejections.is_empty());
                assert!(!publication.workflow_signal_rejected);
                assert_eq!(publication.drafts.len(), 1);
                assert_eq!(
                    publication.drafts[0].data,
                    LedgerRowData::ProviderRow {
                        message: note.clone()
                    }
                );
            }
            let drafts = import_commands([note.clone()]).await;
            assert_eq!(drafts.len(), 1);
            assert_eq!(
                drafts[0].data,
                LedgerRowData::ProviderRow {
                    message: note.clone()
                }
            );
            assert_eq!(drafts[0].at, LATER);
        })
        .await;
}

#[tokio::test]
async fn imported_script_child_completion_preserves_correlation_without_the_output() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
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
            assert_imported_user_text(result.replace(r#""callIndex":0"#, r#""callIndex":1,"callIndex":0"#)).await;
            let drafts = import_commands([command_user(result)]).await;
            assert_eq!(drafts.len(), 1);
            let detail = notice_detail(&drafts[0].data);
            assert_eq!(detail["nativeResultInput"], true);
            assert_eq!(detail["type"], "script-update");
            assert_eq!(detail["kind"], "child");
            assert_eq!(detail["status"], "ok");
            assert_eq!(detail["count"].as_f64(), Some(1.0));
            assert_eq!(detail["updateId"], "child:0");
            assert_eq!(detail["requestViewId"], VIEW);
            assert_eq!(detail["requestOrdinal"], 72.0);
            assert!(detail.get("invocationId").is_none());
            assert!(!detail.to_string().contains("synthetic-private-output"));
            ledger.replace_with_imported(&drafts).await;
            let public = ledger.project_after_reopen().await;
            assert!(public.is_empty());
            let watermark = ledger
                .service
                .native_activity_state(CHAT)
                .unwrap()
                .provider_watermark
                .unwrap();
            assert_eq!((watermark.ordinal, watermark.at.as_str()), (1, LATER));
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn imported_script_child_failure_projects_standalone_row_keyed_update_after_reopen() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            let payload = json!({
                "requestViewId": VIEW,
                "requestOrdinal": 72,
                "callIndex": 1,
                "kind": "start_chat",
                "chatId": "1796000000000001",
                "turnId": "11111111-1111-4111-8111-111111111112",
                "status": "failed",
                "output": {"availability": "unavailable", "reason": "no-final-response"},
                "errorCode": "VALIDATION_FAILED"
            });
            let result = format!("<garcon-child-result>\n{payload}\n</garcon-child-result>");
            let drafts = import_commands([command_user(result)]).await;
            assert_eq!(drafts.len(), 1);
            let detail = notice_detail(&drafts[0].data);
            assert_eq!(detail["nativeResultInput"], true);
            assert_eq!(detail["type"], "script-update");
            assert_eq!(detail["status"], "error");
            assert_eq!(detail["code"], "VALIDATION_FAILED");
            ledger.replace_with_imported(&drafts).await;
            let public = ledger.project_after_reopen().await;
            assert_eq!(public.len(), 1);
            let update = serde_json::to_value(&public[0].message).unwrap();
            assert_eq!(update["type"], "garcon-script-update");
            assert_eq!(update["kind"], "child");
            assert_eq!(update["status"], "error");
            assert_eq!(update["count"], 1);
            assert_eq!(update["code"], "VALIDATION_FAILED");
            assert_eq!(update["toolId"], "garcon-script:legacy:imported-view:1");
            assert_eq!(update["updateId"], "legacy-child:imported-view:1");
            assert_eq!(update["requestViewId"], VIEW);
            assert_eq!(update["requestOrdinal"], 72);
            let watermark = ledger
                .service
                .native_activity_state(CHAT)
                .unwrap()
                .provider_watermark
                .unwrap();
            assert_eq!((watermark.ordinal, watermark.at.as_str()), (1, LATER));
            assert_eq!(ledger.dispatched.get(), 0);
        })
        .await;
}

#[tokio::test]
async fn imported_workflow_report_keeps_the_run_link() {
    let drafts = import_commands([command_user(
        "<garcon-message from-run=\"1796000000000001\">\nFinished\n</garcon-message>".into(),
    )])
    .await;
    let detail = notice_detail(&drafts[0].data);
    assert_eq!(detail.get("fromChatId"), Some(&Value::Null));
    assert_eq!(detail["fromRunId"], "1796000000000001");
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
                "chatDataStatus":"unchanged",
                "effects":[
                    {"kind":"start_chat","callIndex":0,"status":"accepted","chatId":"1796000000000001","turnId":"11111111-1111-4111-8111-111111111112"},
                    {"kind":"ticket_write","callIndex":1,"status":"accepted","ref":"ticket-write","receipt":{"storeId":"store","ticketId":"G-1","revision":1,"collectionRevision":1,"status":"open"}},
                    {"kind":"workspace","callIndex":2,"status":"accepted","operation":"create_workflow"},
                    {"kind":"workspace","callIndex":3,"status":"accepted","operation":"update_workflow"},
                    {"kind":"workspace","callIndex":4,"status":"accepted","operation":"delete_workflow"}
                ]
            });
            let result = format!("<garcon-script-result>\n{payload}\n</garcon-script-result>");
            assert_imported_user_text(format!(
                r#"<garcon-script-result>{{"requestViewId":"{VIEW}","requestOrdinal":72,"status":"ok","chatDataStatus":"unchanged","effects":[],"value":false,"value":null}}</garcon-script-result>"#
            )).await;
            let drafts = import_commands([
                command_assistant("<garcon-script>return chat_data.sample</garcon-script>"),
                command_user(result),
            ])
            .await;
            assert_eq!(drafts.len(), 2);
            let imported = notice_detail(&drafts[1].data);
            assert_eq!(imported["type"], "script-outcome");
            assert_eq!(imported["nativeResultInput"], true);
            assert_eq!(imported["requestViewId"], VIEW);
            assert_eq!(imported["requestOrdinal"], 72.0);
            assert_eq!(imported["status"], "ok");
            assert_eq!(imported["returnKind"], "value");
            assert_eq!(imported["effectCount"], 5.0);
            assert!(imported.get("invocationId").is_none());
            ledger.replace_with_imported(&drafts).await;
            let public = ledger.project_after_reopen().await;
            assert_eq!(public.len(), 1);
            assert_eq!(
                serde_json::to_value(&public[0].message).unwrap()["type"],
                "garcon-script-tool-use"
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

#[tokio::test]
async fn imported_watch_and_primary_echoes_stay_watermark_evidence_without_orphan_completions() {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            let primary = json!({
                "requestViewId": VIEW,
                "requestOrdinal": 72,
                "value": {"sample": "synthetic-private-value"},
                "status": "ok",
                "chatDataStatus": "unchanged",
                "effects": []
            });
            let watch = json!({
                "requestViewId": VIEW,
                "requestOrdinal": 72,
                "value": {
                    "watch_id": "11111111-1111-4111-8111-111111111112",
                    "turns": [{
                        "chat_id": "1796000000000001",
                        "turn_id": "11111111-1111-4111-8111-111111111113",
                        "status": "completed",
                        "best_effort": false
                    }]
                },
                "status": "ok",
                "chatDataStatus": "unchanged",
                "effects": []
            });
            let frame =
                |value: Value| format!("<garcon-script-result>\n{value}\n</garcon-script-result>");
            let drafts = import_commands([
                command_assistant("<garcon-script>return watch_child_turns([])</garcon-script>"),
                command_user(frame(primary)),
                command_user(frame(watch)),
                command_user("<garcon-script-result status=\"ok\">\n\"synthetic-private-value\"\n</garcon-script-result>".into()),
                command_user("<garcon-script-result status=\"ok\" />".into()),
            ])
            .await;
            assert_eq!(drafts.len(), 5);
            for echo in &drafts[3..] {
                assert_eq!(notice_detail(&echo.data), &json!({"type": "script-outcome", "nativeResultInput": true, "status":"ok"}));
            }
            for echo in &drafts[1..3] {
                let detail = notice_detail(&echo.data);
                assert_eq!(detail["type"], "script-outcome");
                assert_eq!(detail["nativeResultInput"], true);
                assert_eq!(detail["requestViewId"], VIEW);
                assert_eq!(detail["requestOrdinal"], 72.0);
                assert!(detail.get("invocationId").is_none());
            }
            ledger.replace_with_imported(&drafts).await;
            let public = ledger.project_after_reopen().await;
            assert_eq!(public.len(), 1);
            assert_eq!(
                serde_json::to_value(&public[0].message).unwrap()["type"],
                "garcon-script-tool-use"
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
            assert_eq!((watermark.ordinal, watermark.at.as_str()), (5, LATER));
            let fork=crate::projection::frozen_conversation_drafts(&ledger.store.current_rows(CHAT).unwrap(), &transcript_view_id("fork-view").unwrap());
            assert_eq!(fork.len(),drafts.len());
            for (source,copy) in drafts[3..].iter().zip(&fork[3..]) {
                assert_eq!(notice_detail(&source.data),notice_detail(&copy.data));
            }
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

#[tokio::test]
async fn reserved_script_evidence_is_rejected_by_provider_and_import_ingress() {
    let reserved_tool_id = format!("garcon-script:{VIEW}");
    let messages = vec![
        parse_chat_message(&json!({
            "type": "bash-tool-use",
            "timestamp": AT,
            "toolId": reserved_tool_id,
            "command": "true",
        }))
        .unwrap()
        .unwrap(),
        parse_chat_message(&json!({
            "type": "tool-result",
            "timestamp": AT,
            "toolId": reserved_tool_id,
            "content": "result",
            "isError": false,
        }))
        .unwrap()
        .unwrap(),
        ChatMessage::ToolResult(garcon_contract::chat_types::ToolResultMessage::new(
            AT.into(),
            "ordinary-tool".into(),
            garcon_js::json::Opaque::from_value(json!({
                "type": "garcon-script-result",
                "requestViewId": VIEW,
                "requestOrdinal": 2,
                "status": "ok",
                "returnKind": "silent",
                "effectCount": 0,
            })),
            false,
            None,
        )),
        parse_chat_message(&json!({
            "type": "permission-request",
            "timestamp": AT,
            "permissionOccurrenceId": "occurrence",
            "requestedTool": {
                "type": "garcon-script-tool-use",
                "timestamp": AT,
                "toolId": reserved_tool_id,
                "source": {"code": "return 1"},
                "kind": "ordinary",
            },
        }))
        .unwrap()
        .unwrap(),
        parse_chat_message(&json!({
            "type": "permission-request",
            "timestamp": AT,
            "permissionOccurrenceId": "occurrence",
            "requestedTool": {
                "type": "bash-tool-use",
                "timestamp": AT,
                "toolId": reserved_tool_id,
                "command": "true",
            },
        }))
        .unwrap()
        .unwrap(),
        parse_chat_message(&json!({
            "type": "garcon-script-update",
            "timestamp": AT,
            "toolId": reserved_tool_id,
            "updateId": "child:0",
            "kind": "child",
            "status": "ok",
            "count": 1,
            "requestViewId": VIEW,
            "requestOrdinal": 2,
        }))
        .unwrap()
        .unwrap(),
    ];
    for message in messages {
        assert!(
            canonicalize_garcon_producer_rows(vec![AgentProducedRow {
                message: message.clone(),
                provider_meta: None,
            }])
            .is_err(),
            "{message:?}"
        );
        let error = imported_drafts(
            [ImportedRow {
                message: message.clone(),
                provider_meta: None,
                preamble_application: None,
            }],
            &|| Ok(AT.into()),
            &mut EventLoopSteps::new("test:reserved-script-import"),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("reserved Garcon Script evidence"),
            "{message:?}: {error}"
        );
    }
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
async fn preserves_omitted_start_selections_through_commit_and_native_import() {
    LocalSet::new().run_until(async {
        for (attrs, model, provider) in [
            ("", Value::Null, Value::Null),
            (r#"model="example""#, json!("example"), Value::Null),
            (r#"provider="example" model="example""#, json!("example"), json!("example")),
        ] {
            let ledger = CommandLedger::new(&[]).await;
            let message = command_assistant(&format!("<garcon-start-agent ref=\"inherited\" {attrs}>Synthetic child task.</garcon-start-agent>"));
            ledger.publish(message.clone());
            let committed = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(committed.len(), 1);
            let detail = notice_detail(&committed[0].data);
            assert_eq!(detail["type"], "agent-start-request");
            let command = detail["command"].as_object().unwrap();
            assert_eq!(command.get("agentId"), Some(&Value::Null));
            assert_eq!(command.get("model"), Some(&model));
            assert_eq!(command.get("providerId"), Some(&provider));
            assert_eq!(ledger.dispatched.get(), 1);

            let drafts = import_commands([message]).await;
            ledger.replace_with_imported(&drafts).await;
            assert!(ledger.project_after_reopen().await.is_empty());
            let imported = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(imported.len(), 1);
            assert_eq!(notice_detail(&imported[0].data), detail);
            assert_eq!(ledger.dispatched.get(), 1);
        }
    }).await;
}

#[tokio::test]
async fn commits_private_stop_evidence_before_dispatch_and_imports_it_without_dispatch_or_visible_outcomes()
 {
    LocalSet::new()
        .run_until(async {
            let ledger = CommandLedger::new(&[]).await;
            ledger.publish(command_assistant(&format!("Retained\n{STOP}")));
            let committed = ledger.store.current_rows(CHAT).unwrap();
            assert_eq!(committed.len(), 2);
            let detail = notice_detail(&committed[1].data);
            assert_eq!(
                (committed[1].view_id.as_str(), committed[1].ordinal),
                (VIEW, 2)
            );
            assert_eq!(
                detail["command"],
                json!({"type":"stop-agent", "chatId":"2000000000000000", "remove":true})
            );
            let public = ledger_rows_to_transcript_messages(CHAT, &committed);
            assert_eq!(public.len(), 1);
            assert_eq!(public[0].message, command_assistant("Retained"));
            assert_eq!(ledger.dispatched.get(), 1);

            let mut imported = command_assistant(STOP);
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
            assert_eq!(notice_detail(&rows[0].data)["type"], "agent-stop-request");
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
            let LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(request),
                ..
            } = &drafts[0].data
            else {
                panic!("expected a private resume request");
            };
            assert_eq!(request["type"], "agent-resume-request");
            ledger.replace_with_imported(&drafts).await;
            let after = ledger.project_after_reopen().await;
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].ordinal.0, 2.0);
            assert_eq!(
                assert_notice(&after[0], "Resume agent", &detail, LATER),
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
        assert_eq!(ledger.dispatched.get(), 2);
        let start = json!({"type":"agent-start-outcome", "ref":"task", "async":true,
            "requestViewId":VIEW, "requestOrdinal":2, "status":"accepted", "chatId":"2000000000000000"});
        let schedule = json!({"type":"agent-schedule-outcome", "requestViewId":VIEW,
            "requestOrdinal":3, "status":"failed", "reason":"limit-reached"});
        let action = command_user("<garcon-schedule-action />".into());
        let drafts = import_commands([requests, result_input(&start), result_input(&schedule), action.clone()]).await;
        assert_eq!(drafts.len(), 5);
        assert_eq!(drafts[2].at, LATER);
        assert_eq!(notice_detail(&drafts[2].data)["nativeResultInput"], true);
        ledger.replace_with_imported(&drafts).await;
        let persisted = ledger.store.current_rows(CHAT).unwrap();
        for (index, kind) in ["agent-start-request", "agent-schedule-request"].into_iter().enumerate() {
            assert_eq!(persisted[index].ordinal, index as u64 + 1);
            assert_eq!(notice_detail(&persisted[index].data)["type"], kind);
        }
        let public = ledger.project_after_reopen().await;
        assert_eq!(public.len(), 3);
        assert_notice(&public[0], "Start agent", &start, LATER);
        assert_notice(&public[1], "Schedule prompt", &schedule, LATER);
        assert_eq!(public[2].message, action);
        assert_eq!(ledger.dispatched.get(), 2);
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
