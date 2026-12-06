use garcon_contract::{
    chat_command_contracts::PermissionDecisionPayload,
    chat_transient_feed::ChatTransientControlAction,
};
use garcon_interface::producer::{
    AgentProducerPermission, AgentRunOutcome, AgentTerminalPermission,
};
use garcon_ledger::{
    contracts::{LedgerAgentSwitchDetail, LedgerNoticeDetail, LedgerUserInputDetail},
    input_submission::input_detail,
    service::AppendInput,
};

use super::{http_runs::request_response_at, transcript_publication::Browser, *};

const RUN: &str = "synthetic-fold-run";
const CANCELLED: &str = "11111111-1111-4111-8111-111111111111";
const RESOLVED: &str = "22222222-2222-4222-8222-222222222222";
const EXPIRED: &str = "33333333-3333-4333-8333-333333333333";
const PERMISSION_ROWS: [(usize, &str, &str); 5] = [
    (7, "permission-request", CANCELLED),
    (8, "permission-cancelled", CANCELLED),
    (9, "permission-request", RESOLVED),
    (10, "permission-resolved", RESOLVED),
    (11, "permission-expired", EXPIRED),
];
const INPUT: &str = "foldmarker synthetic prompt";
const ANSWER: &str = "foldmarker synthetic reply";
const LATE: &str = "foldmarker late synthetic reply";

fn requested_permission(occurrence: &str) -> AgentProducerEvent {
    serde_json::from_value(json!({
        "type":"permission","runId":RUN,
        "lifecycle":{
            "kind":"requested","permissionOccurrenceId":occurrence,
            "requestedTool":{"type":"bash-tool-use","timestamp":AT,"toolId":occurrence,
                "command":"printf foldmarker"},
            "options":[],
        },
        "decision":{"permissionOccurrenceId":occurrence,"response":{
            "executorId":"local","instanceId":"synthetic-executor","integrationId":AGENT,
            "kind":"permission-response","id":occurrence,
        }},
    }))
    .unwrap()
}

async fn assert_live_matrix(f: &Fixture, browser: &mut Browser) {
    let ChatMessage::User(input) = message("user-message", AT, INPUT) else {
        unreachable!()
    };
    f.with_writer(CHAT, || {
        f.ledger.append_input_and_compose(
            CHAT,
            AppendInput {
                view_id: &f.view,
                detail: &LedgerUserInputDetail {
                    client_message_id: Some("synthetic-fold-input".into()),
                    message: input,
                    attachments: vec![],
                    steer: false,
                    preamble_boundary: None,
                    preamble_prefix_receipt: None,
                },
                excluded_ordinals: None,
                preamble_boundary: None,
                preambles: &[],
            },
        )
    })
    .unwrap();
    assert_frame(f, browser, 1, Some("user-message")).await;
    let lease = f.producer().unwrap();
    let sink = lease.sink();
    let publish = |event| sink.publish(event).unwrap();
    let provider_row = |kind, at, content| AgentProducerEvent::Rows {
        rows: vec![AgentProducedRow {
            message: message(kind, at, content),
            provider_meta: None,
        }],
    };
    f.ledger.begin_run(CHAT, Some(RUN)).unwrap();
    publish(provider_row("assistant-message", AT, ANSWER));
    assert_frame(f, browser, 2, Some("assistant-message")).await;
    let chat = ChatId::parse_str(CHAT).unwrap();
    let metadata = &f.controller.chats().execution.start_commands.metadata;
    let baseline = metadata.get_chat_metadata(&chat).unwrap();
    assert_eq!(baseline.first_message, INPUT);
    assert_eq!(baseline.last_message, ANSWER);

    publish(provider_row(
        "error",
        RESULT_AT,
        "foldmarker provider failure",
    ));
    publish(AgentProducerEvent::Notice {
        run_id: RUN.into(),
        content: "foldmarker public notice".into(),
        title: None,
    });
    f.ledger
        .append_notice(
            CHAT,
            &f.view,
            TranscriptNoticeInput {
                title: None,
                content: "foldmarker quarantine notice",
                detail: Some(&TranscriptNoticeDetail::CarryoverMigrationQuarantine {
                    artifact_id: "synthetic-artifact".into(),
                    error_code: "CARRYOVER_PARSE_FAILED".into(),
                }),
                at: Some(RESULT_AT),
            },
        )
        .unwrap();
    f.ledger
        .append_agent_switch(
            CHAT,
            &f.view,
            LedgerAgentSwitchDetail {
                from_agent_id: "synthetic-previous".into(),
                to_agent_id: AGENT.into(),
                from_model: None,
                to_model: None,
                from_executor_id: None,
                to_executor_id: None,
            },
        )
        .unwrap();
    publish(requested_permission(CANCELLED));
    publish(AgentProducerEvent::Permission {
        run_id: RUN.into(),
        permission: AgentProducerPermission::Terminal {
            lifecycle: AgentTerminalPermission::Cancelled {
                permission_occurrence_id: CANCELLED.into(),
                reason: Some("foldmarker cancelled".into()),
            },
        },
    });
    publish(requested_permission(RESOLVED));
    let claim = f
        .ledger
        .claim_permission_resolution(&ChatTransientControlAction {
            chat_id: CHAT.into(),
            run_id: RUN.into(),
            server_instance_id: f.controller.instance_id.clone(),
            permission_occurrence_id: RESOLVED.into(),
        })
        .unwrap();
    f.ledger
        .complete_permission_resolution(
            &claim,
            PermissionDecisionPayload {
                allow: true,
                always_allow: None,
                response: None,
            },
        )
        .unwrap();
    publish(AgentProducerEvent::Permission {
        run_id: RUN.into(),
        permission: AgentProducerPermission::Terminal {
            lifecycle: AgentTerminalPermission::Expired {
                permission_occurrence_id: EXPIRED.into(),
            },
        },
    });
    publish(AgentProducerEvent::Session { session: session() });
    publish(AgentProducerEvent::RunEnded {
        run_id: RUN.into(),
        outcome: AgentRunOutcome::Finished {
            final_response: None,
        },
        working_directory: None,
    });
    for (i, kind) in [
        Some("error"),
        Some("transcript-notice"),
        Some("transcript-notice"),
        Some("agent-switch"),
        Some("permission-request"),
        Some("permission-cancelled"),
        Some("permission-request"),
        Some("permission-resolved"),
        Some("permission-expired"),
        None,
        None,
    ]
    .into_iter()
    .enumerate()
    {
        assert_frame(f, browser, i + 3, kind).await;
    }
    assert_eq!(metadata.get_chat_metadata(&chat), Some(baseline));

    publish(provider_row("assistant-message", RESULT_AT, LATE));
    lease.close().unwrap();
    assert_frame(f, browser, 14, Some("assistant-message")).await;
    let updated = metadata.get_chat_metadata(&chat).unwrap();
    assert_eq!(updated.first_message, INPUT);
    assert_eq!(updated.last_message, LATE);
}

async fn assert_frame(f: &Fixture, browser: &mut Browser, ordinal: usize, kind: Option<&str>) {
    let frame = browser.next_matching(&["chat-messages"]).await;
    assert_eq!(frame["chatId"], CHAT);
    assert_eq!(frame["transcriptViewId"], f.view.as_str());
    assert_eq!(frame["firstOrdinal"], ordinal, "{frame}");
    assert_eq!(frame["lastOrdinal"], ordinal, "{frame}");
    let messages = frame["messages"].as_array().unwrap();
    assert_eq!(messages.len(), usize::from(kind.is_some()), "{frame}");
    if let Some(kind) = kind {
        assert_eq!(messages[0]["ordinal"], ordinal);
        assert_eq!(messages[0]["message"]["type"], kind, "{frame}");
    }
    if let Some(&(_, kind, occurrence)) = PERMISSION_ROWS
        .iter()
        .find(|(index, _, _)| *index == ordinal)
    {
        assert_permission_message(&messages[0]["message"], kind, occurrence);
    }
    garcon_js::json::drop_value(frame);
}

fn assert_permission_message(message: &Value, kind: &str, occurrence: &str) {
    assert_eq!(message["type"], kind);
    assert_eq!(message["permissionOccurrenceId"], occurrence);
    assert!(message.get("incarnation").is_none());
    assert!(message.get("requestId").is_none());
}

async fn assert_http_permission_matrix(f: &Fixture) {
    let (status, _, body) = request_response_at(
        &f.controller,
        "GET",
        &format!("/fixture/api/v1/chats/messages?chatId={CHAT}"),
        "",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let body: Value = garcon_js::json::from_str(&body).unwrap();
    assert_eq!(body["transcriptViewId"], f.view.as_str());
    let permissions = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["message"]["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("permission-"))
        })
        .collect::<Vec<_>>();
    assert_eq!(permissions.len(), PERMISSION_ROWS.len(), "{body}");
    for (row, (ordinal, kind, occurrence)) in permissions.into_iter().zip(PERMISSION_ROWS) {
        assert_eq!(row["ordinal"], ordinal);
        assert_permission_message(&row["message"], kind, occurrence);
    }
}

pub(super) async fn enable_search_and_wait_for_the_index(f: &Fixture, browser: &mut Browser) {
    let (status, _, body) = request_response_at(
        &f.controller,
        "PUT",
        "/fixture/api/v1/app/settings",
        r#"{"features":{"transcriptSearch":{"enabled":true}}}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    loop {
        let frame = browser.next_matching(&["transcript-search-status"]).await;
        let status = &frame["status"];
        assert_ne!(status["phase"], "failed", "{frame}");
        assert_eq!(status["chats"]["failed"], 0, "{frame}");
        if status["phase"] == "ready" && status["chats"]["indexed"] == 1 {
            return;
        }
    }
}

async fn assert_search_matrix(f: &Fixture, browser: &mut Browser) {
    enable_search_and_wait_for_the_index(f, browser).await;
    let (status, _, body) = f
        .http(
            "POST",
            "search",
            json!({"query":"foldmarker","chatIds":[CHAT]}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{body}");
    assert_eq!(results[0]["chatId"], CHAT);
    assert_eq!(results[0]["transcriptViewId"], f.view.as_str());
    assert_eq!(results[0]["matchedMessageCount"], 3);
    let mut snippets = results[0]["snippets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["ordinal"].as_u64().unwrap(),
                row["role"].as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    snippets.sort_unstable();
    assert_eq!(snippets, [(1, "user"), (2, "assistant"), (14, "assistant")]);
}

#[tokio::test]
async fn tlv5_adopt_05_recovered_history_preserves_the_warning_only_for_display() {
    const PROMPT: &str = "foldmarker synthetic question";
    const REPLY: &str = "foldmarker synthetic answer";
    const ARTIFACT: &str = "foldmarker-artifact";
    const ERROR: &str = "CARRYOVER_PARSE_FAILED";
    let warning = format!(
        "Some earlier chat history could not be migrated. Quarantine reference: {ARTIFACT}."
    );

    LocalSet::new().run_until(async {
        let f = Fixture::open(true).await;
        timeout(WAIT, async {
            let mut browser = Browser::connect(&f.controller).await;
            browser.send(json!({"type":"ws-ping","clientRequestId":"recovery-attach","sentAt":0})).await;
            assert_eq!(browser.next_matching(&["ws-pong"]).await["clientRequestId"], "recovery-attach");

            let ChatMessage::User(prompt) = message("user-message", AT, PROMPT) else {
                panic!("expected a user message");
            };
            let draft = |data| LedgerRowDraft { at: AT.into(), provider_meta: None, data };
            f.append(CHAT, &f.view, &[
                draft(LedgerRowData::UserInput {
                    detail: input_detail(prompt, vec![], Some("synthetic-recovery-input".into()), false),
                }),
                draft(LedgerRowData::Notice {
                    message: "Synthetic ordinary notice.".into(),
                    detail: LedgerNoticeDetail::Other(json!({"type":"ordinary-notice"}).into()),
                }),
                draft(LedgerRowData::ProviderRow { message: message("assistant-message", AT, REPLY) }),
            ]).unwrap();
            f.with_writer(CHAT, || f.ledger.append_notice(CHAT, &f.view, TranscriptNoticeInput {
                title: None,
                content: &warning,
                detail: Some(&TranscriptNoticeDetail::CarryoverMigrationQuarantine {
                    artifact_id: ARTIFACT.into(),
                    error_code: ERROR.into(),
                }),
                at: Some(AT),
            })).unwrap();
            // The current binding starts after the frozen conversation and warning.
            let session_rows = f.append(CHAT, &f.view, &[
                draft(LedgerRowData::Session { detail: session() }),
            ]).unwrap();
            f.with_writer(CHAT, || f.store.advance_content_start(CHAT, &f.view, session_rows[0].ordinal)).unwrap();

            let recovered = f.reload().reload(CHAT, TranscriptReloadOptions::default()).await.unwrap();
            assert_ne!(recovered.view_id, f.view);
            let replacement = browser.next_matching(&["chat-transcript-replaced"]).await;
            assert_eq!(replacement["chatId"], CHAT);
            assert_eq!(replacement["transcriptViewId"], recovered.view_id.as_str());

            let rows = f.rows(CHAT).unwrap();
            let display = garcon_js::json::to_value(&ledger_rows_to_transcript_messages(CHAT, &rows)).unwrap();
            let display = display.as_array().unwrap();
            assert_eq!(display.len(), 3);
            assert_eq!(display[0]["ordinal"], 1);
            assert_eq!(display[0]["message"]["type"], "user-message");
            assert_eq!(display[0]["message"]["content"], PROMPT);
            assert_eq!(display[1]["ordinal"], 2);
            assert_eq!(display[1]["message"]["type"], "assistant-message");
            assert_eq!(display[1]["message"]["content"], REPLY);
            assert_eq!(display[2]["ordinal"], 3);
            assert_eq!(display[2]["message"]["type"], "transcript-notice");
            assert_eq!(display[2]["message"]["content"], warning);
            assert_eq!(display[2]["message"]["detail"], json!({
                "type":"carryover-migration-quarantine", "artifactId":ARTIFACT, "errorCode":ERROR,
            }));

            let metadata = f.controller.chats().execution.start_commands.metadata
                .get_chat_metadata(&ChatId::parse_str(CHAT).unwrap()).unwrap();
            assert_eq!(metadata.first_message, PROMPT);
            assert_eq!(metadata.last_message, REPLY);
            let context = f.ledger.carryover_messages(CHAT, &Default::default(), None).await.unwrap();
            assert_eq!(context, [
                message("user-message", AT, PROMPT),
                message("assistant-message", AT, REPLY),
            ]);

            enable_search_and_wait_for_the_index(&f, &mut browser).await;
            let (status, _, body) = f.http(
                "POST", "search", json!({"query":"foldmarker","chatIds":[CHAT]}),
            ).await;
            assert_eq!(status, 200, "{body}");
            let results = body["results"].as_array().unwrap();
            assert_eq!(results.len(), 1, "{body}");
            assert_eq!(results[0]["chatId"], CHAT);
            assert_eq!(results[0]["transcriptViewId"], recovered.view_id.as_str());
            assert_eq!(results[0]["matchedMessageCount"], 2, "{body}");
            let mut snippets = results[0]["snippets"].as_array().unwrap().iter().map(|entry| (
                entry["ordinal"].as_u64().unwrap(),
                entry["role"].as_str().unwrap(),
                entry["text"].as_str().unwrap(),
            )).collect::<Vec<_>>();
            snippets.sort_unstable();
            assert_eq!(snippets, [(1, "user", PROMPT), (2, "assistant", REPLY)]);
        }).await.unwrap();
        f.close().await;
    }).await;
}

#[test]
fn search_indexes_a_depth_limit_row_with_a_bounded_projection_on_a_small_stack() {
    std::thread::Builder::new().stack_size(1024 * 1024).spawn(|| {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(
            LocalSet::new().run_until(async {
                let f = Fixture::open(false).await;
                timeout(WAIT, async {
                    let mut browser = Browser::connect(&f.controller).await;
                    browser.send(json!({"type":"ws-ping","clientRequestId":"search-attach","sentAt":0})).await;
                    assert_eq!(browser.next_matching(&["ws-pong"]).await["clientRequestId"], "search-attach");

                    let depth = garcon_js::json::MAX_JSON_DEPTH - 3;
                    let wire = format!(
                        r#"{{"type":"tool-result","timestamp":"{AT}","toolId":"synthetic-tool","content":{{"output":"shallowsentinel","deep":{}"depthsentinel"{}}}}}"#,
                        r#"{"nested":"#.repeat(depth), "}".repeat(depth),
                    );
                    let message = parse_chat_message(&garcon_js::json::Opaque::parse(&wire).unwrap())
                        .unwrap().unwrap();
                    let lease = f.producer().unwrap();
                    lease.sink().publish(AgentProducerEvent::Rows {
                        rows: vec![AgentProducedRow { message, provider_meta: None }],
                    }).unwrap();
                    lease.close().unwrap();
                    assert_frame(&f, &mut browser, 1, Some("tool-result")).await;

                    enable_search_and_wait_for_the_index(&f, &mut browser).await;
                    let (status, _, found) = f.http(
                        "POST","search",json!({"query":"shallowsentinel","chatIds":[CHAT]}),
                    ).await;
                    assert_eq!(status, 200, "{found}");
                    assert_eq!(found["results"][0]["snippets"][0]["ordinal"], 1);
                    let (status, _, hidden) = f.http(
                        "POST","search",json!({"query":"depthsentinel","chatIds":[CHAT]}),
                    ).await;
                    assert_eq!(status, 200, "{hidden}");
                    assert_eq!(hidden["results"], json!([]));
                }).await.unwrap();
                f.close().await;
            })
        );
    }).unwrap().join().unwrap();
}

#[tokio::test]
async fn tlv5_l01_02_projects_every_row_kind_through_live_broadcast_preview_and_search() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = Browser::connect(&f.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"read-fold-attach","sentAt":0}))
                    .await;
                assert_eq!(
                    browser.next_matching(&["ws-pong"]).await["clientRequestId"],
                    "read-fold-attach"
                );
                assert_live_matrix(&f, &mut browser).await;
                assert_http_permission_matrix(&f).await;
                assert_search_matrix(&f, &mut browser).await;
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}
