use std::net::Ipv4Addr;

use garcon_chats::store::ChatRemovalReason;
use garcon_contract::chat_transient_feed::ChatTransientControlAction;
use garcon_contract::pull_request_reviews::{
    DEFAULT_PULL_REQUEST_REVIEW_SETTINGS, PullRequestReviewRunState, PullRequestReviewScan,
    PullRequestReviewScanStatus,
};
use garcon_execution::command_ledger::{InterruptionReason, LedgerAcceptInput};
use garcon_ledger::{contracts::transcript_view_id, store::StageViewInput};
use garcon_stores::pull_request_reviews::store::{
    PullRequestReviewStore, StoredRepository, StoredRun,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::{
    super::{
        http_queue::{enqueue, start_held_run},
        transcript_publication::Browser,
        *,
    },
    AgentExecutionContextV5, AgentProducerNotificationEvent, publish,
};
use crate::telegram::original_event_wiring::RecordingTelegram;
use garcon_interface::producer::{AgentFinalResponse, AgentProducerControlEvent, AgentRunOutcome};

async fn api(fixture: &Fixture, method: &str, path: &str, body: Value) -> Value {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, fixture.controller.address.port()))
        .await
        .unwrap();
    socket.write_all(format!(
        "{method} /fixture/api/v1/{path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    ).as_bytes()).await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with("HTTP/1.1 200 ") || headers.starts_with("HTTP/1.1 201 "),
        "{reply}"
    );
    garcon_js::json::from_str(body).unwrap()
}

async fn browser(fixture: &Fixture) -> Browser {
    let mut browser = Browser::connect(&fixture.controller).await;
    browser
        .send(json!({"type":"ws-ping","clientRequestId":"attached","sentAt":0}))
        .await;
    assert_eq!(
        browser.next_matching(&["ws-pong"]).await["clientRequestId"],
        "attached"
    );
    browser
}

#[tokio::test]
async fn broadcasts_preamble_catalog_invalidations_without_catalog_content() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                let initial = api(&fixture, "GET", "preambles", Value::Null).await;
                let definition = |content| {
                    json!({"title":"Synthetic preamble","content":content,
                "enabled":false,"scope":{"type":"global"}})
                };
                let added = api(
                    &fixture,
                    "POST",
                    "preambles",
                    json!({
                        "expectedRevision":initial["revision"], "preamble":definition("First")
                    }),
                )
                .await;
                assert_eq!(
                    browser.next_matching(&["preambles-invalidated"]).await,
                    json!({"type":"preambles-invalidated","reason":"created"})
                );
                let entry = added["snapshot"]["preambles"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["title"] == "Synthetic preamble")
                    .unwrap();
                api(
                    &fixture,
                    "PUT",
                    "preambles",
                    json!({
                        "expectedRevision":added["snapshot"]["revision"], "id":entry["id"],
                        "preamble":definition("Changed")
                    }),
                )
                .await;
                assert_eq!(
                    browser.next_matching(&["preambles-invalidated"]).await,
                    json!({"type":"preambles-invalidated","reason":"updated"})
                );
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_search_09_ws_03_broadcasts_workspace_transcript_search_status() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                let initial = api(&fixture, "GET", "chats/search/status", Value::Null).await;
                assert_eq!(initial["phase"], "disabled");
                api(
                    &fixture,
                    "PUT",
                    "app/settings",
                    json!({
                        "features":{"transcriptSearch":{"enabled":true}}
                    }),
                )
                .await;
                loop {
                    let event = browser.next_matching(&["transcript-search-status"]).await;
                    let status = &event["status"];
                    let phase = status["phase"].as_str().unwrap();
                    assert_ne!(phase, "failed", "{event}");
                    if phase == "ready" {
                        let mut snapshot =
                            api(&fixture, "GET", "chats/search/status", Value::Null).await;
                        assert!(
                            snapshot
                                .as_object_mut()
                                .unwrap()
                                .remove("queryStats")
                                .is_some()
                        );
                        assert_eq!(
                            event,
                            json!({"type":"transcript-search-status", "status":snapshot})
                        );
                        assert_eq!(event["status"]["version"], 1);
                        assert_eq!(event["status"]["chats"]["total"], 1);
                        break;
                    }
                }
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn orders_parent_invalidation_after_pending_transcript_publication_and_skips_deleted_chats() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            let registry = fixture.controller.chats().registry();
            let parent = "1111111111111112";
            registry
                .add_chat(NewChatRegistryEntry::new(
                    ChatId::parse_str(parent).unwrap(),
                    AGENT.into(),
                    MODEL.into(),
                    registry.get_chat(CHAT).unwrap().project_path,
                    ChatPreambleSelection {
                        revision: 0,
                        ordered_preamble_ids: vec![],
                    },
                ))
                .unwrap();
            registry.flush().await.unwrap();

            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                fixture.publish("Synthetic prior transcript row");
                let (status, _, body) = fixture
                    .http(
                        "PUT",
                        "parent",
                        json!({"chatId":CHAT,"parentChatId":parent}),
                    )
                    .await;
                assert_eq!(status, 200, "{body}");
                let mut row_seen = false;
                loop {
                    let event = browser
                        .next_matching(&["chat-messages", "chat-list-refresh-requested"])
                        .await;
                    if event["type"] == "chat-messages" && event["chatId"] == CHAT {
                        assert_eq!(
                            event["messages"][0]["message"]["content"],
                            "Synthetic prior transcript row"
                        );
                        row_seen = true;
                    }
                    if event["reason"] == "parent-updated" {
                        assert!(row_seen);
                        assert_eq!(event["chatId"], CHAT);
                        break;
                    }
                }
                assert!(
                    registry
                        .remove_chat(CHAT, ChatRemovalReason::UserDeletion)
                        .unwrap()
                );
                let (status, _, body) = fixture
                    .http("PUT", "parent", json!({"chatId":CHAT,"parentChatId":null}))
                    .await;
                assert_eq!(status, 404, "{body}");
                assert_eq!(
                    browser.next_matching(&["chat-session-deleted"]).await["chatId"],
                    CHAT
                );
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"after-removal","sentAt":0}))
                    .await;
                loop {
                    let event = browser
                        .next_matching(&["ws-pong", "chat-list-refresh-requested"])
                        .await;
                    if event["type"] == "ws-pong" {
                        assert_eq!(event["clientRequestId"], "after-removal");
                        break;
                    }
                    assert_ne!(event["reason"], "parent-updated");
                }
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn rebuilds_preview_metadata_from_the_complete_replacement_view() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(false).await;
            timeout(WAIT, async {
                let mut browser = browser(&fixture).await;
                fixture.publish("Old preview");
                browser.next_matching(&["chat-messages"]).await;
                let old = api(&fixture, "GET", "chats", Value::Null).await;
                assert_eq!(old["sessions"][0]["preview"]["lastMessage"], "Old preview");
                let first = "Replacement first prompt";
                let last = "Replacement final output";
                let row = |kind, text| LedgerRowDraft {
                    at: AT.into(),
                    provider_meta: None,
                    data: LedgerRowData::ProviderRow {
                        message: message(kind, AT, text),
                    },
                };
                let entries = std::iter::once(row("user-message", first))
                    .chain((0..129).map(|_| row("assistant-message", "Synthetic middle row")))
                    .chain(std::iter::once(row("assistant-message", last)))
                    .collect::<Vec<_>>();
                let view = fixture
                    .store
                    .stage_view(
                        CHAT,
                        StageViewInput {
                            view_id: transcript_view_id("synthetic-replacement").unwrap(),
                            content_start_ordinal: 1,
                            rows: &entries,
                        },
                    )
                    .await
                    .unwrap();
                fixture
                    .ledger
                    .replace_current_view(CHAT, &fixture.view, &view.view_id)
                    .unwrap();
                let event = browser
                    .next_matching(&["chat-transcript-replaced", "chat-messages"])
                    .await;
                assert_eq!(event["type"], "chat-transcript-replaced");
                assert_eq!(event["previousTranscriptViewId"], fixture.view.as_str());
                assert_eq!(event["transcriptViewId"], view.view_id.as_str());
                let new = api(&fixture, "GET", "chats", Value::Null).await;
                let preview = &new["sessions"][0]["preview"];
                assert_eq!(preview["firstMessage"], first);
                assert_eq!(preview["lastMessage"], last);
                let activity = browser
                    .next_matching(&["chat-activity-updated", "chat-messages"])
                    .await;
                assert_eq!(
                    activity,
                    json!({"type":"chat-activity-updated","chatId":CHAT,"activityStatus":null})
                );
            })
            .await
            .unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn notifies_review_snapshots_when_an_idle_completed_review_chat_is_removed() {
    LocalSet::new().run_until(async {
        let fixture = Fixture::open(false).await;
        let registry = fixture.controller.chats().registry();
        let workspace = fixture.db.parent().unwrap().parent().unwrap().parent().unwrap();
        let reviews = PullRequestReviewStore::open(workspace).unwrap();
        let repository: StoredRepository = serde_json::from_value(json!({
            "id":"review-repo",
            "target":{"type":"new-chat","agentId":AGENT,"model":MODEL,
                "projectPath":registry.get_chat(CHAT).unwrap().project_path,"apiProviderId":null,
                "modelEndpointId":null,"modelProtocol":null,"permissionMode":"default","thinkingMode":"none",
                "agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"}},
            "settings":DEFAULT_PULL_REQUEST_REVIEW_SETTINGS,
            "nameWithOwner":"example/app","url":"https://github.com/example/app","viewerLogin":null,
            "createdAt":AT,"updatedAt":AT,
        })).unwrap();
        reviews.insert_repository(&repository, &PullRequestReviewScan {
            status: PullRequestReviewScanStatus::Ok, scanned_at: Some(AT.into()), message: None,
        }, &[]).unwrap();
        let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        reviews.insert_run(&StoredRun {
            id: "review-run".into(), repository_id: repository.id, number: garcon_js::Number(7.0),
            head_sha: sha.into(), state: PullRequestReviewRunState::Completed, created_at: AT.into(),
            payload: serde_json::from_value(json!({
                "title":"Synthetic review","reviewedSha":sha,"trigger":"manual","message":null,
                "chatId":CHAT,"turnId":"review-turn","startedAt":AT,"finishedAt":RESULT_AT,
                "post":{"status":"none","actor":null,"commentUrl":null,"postedAt":null,"message":null},
                "chatArchived":false,
            })).unwrap(),
        }).unwrap();
        let before = reviews.revision().unwrap();
        timeout(WAIT, async {
            let mut browser = browser(&fixture).await;
            let commands = &fixture.controller.chats().execution.runtime.command_ledger;
            commands.accept(&LedgerAcceptInput {
                command_type: "agent-run".into(), chat_id: CHAT.into(), client_request_id: "review-request".into(),
                payload: json!({}).into(), turn_id: Some("review-turn".into()), entry_id: None,
            }).await.unwrap();
            let receipt = commands.wait_for_turn_terminal(CHAT, "review-turn", &CancellationToken::new(), || "canceled");
            assert!(!fixture.execution().owns_execution(CHAT));
            assert!(registry.remove_chat(CHAT, ChatRemovalReason::UserDeletion).unwrap());
            let event = browser.next_matching(&["pull-request-reviews-invalidated"]).await;
            assert_eq!(event, json!({"type":"pull-request-reviews-invalidated","revision":before + 1}));
            let run = reviews.get_run("review-run").unwrap().unwrap().run;
            assert_eq!(run.state, PullRequestReviewRunState::Completed);
            assert!(run.payload.chat_id.is_none());
            assert!(run.payload.chat_archived);
            assert_eq!(receipt.await.unwrap().unwrap().interruption_reason(), Some(&InterruptionReason::ChatDeleted));
            browser.send(json!({"type":"ws-ping","clientRequestId":"after-review-removal","sentAt":0})).await;
            let next = browser.next_matching(&["ws-pong","pull-request-reviews-invalidated"]).await;
            assert_eq!(next["clientRequestId"], "after-review-removal");
        }).await.unwrap();
        fixture.close().await;
    }).await;
}

async fn configure_telegram(fixture: &Fixture, script: &RecordingTelegram) {
    api(
        fixture,
        "PUT",
        "app/telegram/token",
        json!({"botToken":"123:token"}),
    )
    .await;
    let link = api(fixture, "POST", "app/telegram/recipient/link", Value::Null).await;
    let (_, code) = link["linkUrl"]
        .as_str()
        .unwrap()
        .split_once("start=")
        .unwrap();
    script.answer_updates(json!([{
        "update_id":7,
        "message":{"text":format!("/start {code}"),
            "chat":{"id":4242,"type":"private"},"from":{"username":"Someone"}},
    }]));
    api(
        fixture,
        "POST",
        "app/telegram/recipient/resolve",
        Value::Null,
    )
    .await;
    telegram_enabled(fixture, true).await;
}

async fn telegram_enabled(fixture: &Fixture, enabled: bool) {
    api(
        fixture,
        "PUT",
        "app/settings",
        json!({
            "ui":{"notifications":{"telegram":{"enabled":enabled}}}
        }),
    )
    .await;
}

#[tokio::test]
async fn removes_a_validated_permission_without_a_terminal_after_one_attention_callback() {
    LocalSet::new().run_until(async {
        let script = RecordingTelegram::install();
        let fixture = Fixture::open(true).await;
        timeout(WAIT, async {
            configure_telegram(&fixture, &script).await;
            let mut browser = browser(&fixture).await;
            fixture.provider.request_permission.set(true);
            let (turn, release_provider) = start_held_run(&fixture).await;
            let upsert = browser.next_matching(&["chat-transient-feed-mutation"]).await;
            assert_eq!(upsert["mutation"]["kind"], "upsert");
            let delivery = script.first_message().await;
            assert_eq!(delivery["chat_id"], "4242");
            assert_eq!(delivery["parse_mode"], "HTML");
            let control = ChatTransientControlAction {
                server_instance_id: fixture.controller.instance_id.clone(),
                chat_id: CHAT.into(), run_id: turn.clone(),
                permission_occurrence_id: upsert["mutation"]["row"]["permissionOccurrenceId"].as_str().unwrap().into(),
            };
            let claim = fixture.ledger.claim_permission_resolution(&control).unwrap();
            fixture.ledger.retire_permission_resolution(&claim);
            let retired = browser.next_matching(&["chat-transient-feed-mutation"]).await;
            assert_eq!(retired["mutation"], json!({"kind":"remove", "permissionOccurrenceId":control.permission_occurrence_id}));
            assert_eq!(retired["transientRevision"], upsert["transientRevision"].as_u64().unwrap() + 1);
            assert!(fixture.ledger.is_run_active(CHAT, Some(&turn)));
            assert!(fixture.store.current_rows(CHAT).unwrap().iter().all(|row|
                !matches!(row.data, LedgerRowData::RunEnded { .. })));
            telegram_enabled(&fixture, false).await;
            release_provider.send(()).unwrap();
        }).await.unwrap();
        fixture.close().await;
        assert_eq!(script.count(), 1);
    }).await;
}

fn capture_resume(fixture: &Fixture) -> oneshot::Receiver<AgentExecutionContextV5> {
    let (sent, received) = oneshot::channel();
    fixture
        .provider
        .before_resume
        .set(Some(Box::new(move |request| {
            sent.send(request.context.clone()).unwrap();
        })));
    received
}

fn finish_with_response(fixture: &Fixture, context: &AgentExecutionContextV5, text: &str) {
    publish(
        &fixture.provider.listeners,
        context,
        AgentProducerNotificationEvent::Provider(AgentProducerEvent::RunEnded {
            run_id: context.run_id.clone(),
            outcome: AgentRunOutcome::Finished {
                final_response: Some(AgentFinalResponse::Text { text: text.into() }),
            },
            working_directory: None,
        }),
    )
    .unwrap();
}

#[tokio::test]
async fn offers_queued_steers_to_a_run_once_it_can_take_steering_input() {
    LocalSet::new().run_until(async {
        let provider = Rc::new(Provider::default());
        provider.steering_enabled.set(true);
        let fixture = Fixture::open_using(true, provider.clone()).await;
        timeout(WAIT, async {
            let mut browser = browser(&fixture).await;
            let context = capture_resume(&fixture);
            let (turn, release) = start_held_run(&fixture).await;
            let context = context.await.unwrap();
            assert_eq!(turn, context.run_id);
            let (status, _, reply) = fixture.http("POST", "steer", json!({
                "chatId":CHAT,"clientRequestId":"queued-guidance","clientMessageId":"guidance-input",
                "content":"Synthetic guidance","transcriptViewId":fixture.view.as_str(),
                "whenTurnUnavailable":"queue",
            })).await;
            assert_eq!(status, 202, "{reply}");
            assert_eq!(reply["delivery"], "queued");
            fixture.execution().wait_for_dispatches().await.unwrap();
            provider.steer_available.set(true);
            publish(&provider.listeners, &context,
                AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                    rows: vec![AgentProducedRow {
                        message: message("assistant-message", AT, "Ordinary provider output"),
                        provider_meta: None,
                    }],
                })
            ).unwrap();
            loop {
                let event = browser.next_matching(&["chat-messages"]).await;
                if event["messages"][0]["message"]["content"] == "Ordinary provider output" {
                    break;
                }
            }
            fixture.execution().wait_for_dispatches().await.unwrap();
            let control = fixture.execution().read_chat_execution_control(CHAT).await.unwrap();
            assert_eq!(control.entries.len(), 1);
            assert!(provider.steers.borrow().is_empty());

            let delivered = Rc::new(tokio::sync::Notify::new());
            let _listener = fixture.execution().on_execution_control_updated({
                let delivered = delivered.clone();
                move |chat, state| {
                    if chat == CHAT && state.entries.is_empty() {
                        delivered.notify_one();
                    }
                    Ok(())
                }
            });
            publish(&provider.listeners, &context,
                AgentProducerNotificationEvent::Control(AgentProducerControlEvent::Steerable {
                    run_id: turn,
                })
            ).unwrap();
            delivered.notified().await;
            assert_eq!(provider.steers.borrow().len(), 1);
            assert_eq!(provider.steers.borrow()[0].input, "Synthetic guidance");
            release.send(()).unwrap();
        }).await.unwrap();
        fixture.close().await;
    }).await;
}

#[tokio::test]
async fn notifies_once_after_a_direct_turn_and_its_queued_follow_up_using_committed_live_context() {
    LocalSet::new()
        .run_until(async {
            let script = RecordingTelegram::install();
            let fixture = Fixture::open(true).await;
            timeout(WAIT, async {
                configure_telegram(&fixture, &script).await;
                let direct = capture_resume(&fixture);
                let (turn, release_direct) = start_held_run(&fixture).await;
                let direct = direct.await.unwrap();
                assert_eq!(turn, direct.run_id);
                enqueue(&fixture, "queued follow-up").await;

                let queued = capture_resume(&fixture);
                let (entered, started) = oneshot::channel();
                let (release_queued, held) = oneshot::channel();
                fixture.provider.resume_barrier.set(Some((entered, held)));
                finish_with_response(&fixture, &direct, "Initial result");
                release_direct.send(()).unwrap();
                let queued = queued.await.unwrap();
                started.await.unwrap();
                assert_ne!(queued.run_id, direct.run_id);
                assert!(fixture.ledger.is_run_active(CHAT, Some(&queued.run_id)));
                assert_eq!(script.count(), 0);
                publish(
                    &fixture.provider.listeners,
                    &queued,
                    AgentProducerNotificationEvent::Provider(AgentProducerEvent::Rows {
                        rows: vec![AgentProducedRow {
                            message: message("assistant-message", AT, "Intermediate output"),
                            provider_meta: None,
                        }],
                    }),
                )
                .unwrap();
                finish_with_response(&fixture, &queued, "Final queued result");
                release_queued.send(()).unwrap();
                let delivered = script.first_message().await;
                assert_eq!(delivered["chat_id"], "4242");
                assert_eq!(delivered["parse_mode"], "HTML");
                let html = delivered["text"].as_str().unwrap();
                assert!(html.contains("Synthetic queued follow-up"), "{html}");
                assert!(html.contains("Final queued result"), "{html}");
                assert!(!html.contains("Synthetic setup prompt"), "{html}");
                assert!(!html.contains("Intermediate output"), "{html}");
                fixture.execution().wait_for_execution_owners().await;
                assert!(!fixture.execution().owns_execution(CHAT));
                fixture.execution().trigger_drain(CHAT).await.unwrap();
            })
            .await
            .unwrap();
            fixture.close().await;
            assert_eq!(script.count(), 1);
        })
        .await;
}
