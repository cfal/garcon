use garcon_base::domain_error::TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE;
use garcon_chats::{
    native_activity::NATIVE_TRANSCRIPT_DRIFT_NOTICE, registry_contracts::CarryOverSegmentRef,
    store::ChatRegistryPatch,
};
use garcon_interface::native_history::{AgentNativeActivity, AgentNativeActivityResult};

use super::{
    read_fold_matrix::enable_search_and_wait_for_the_index, transcript_publication::Browser, *,
};

async fn read_history(f: &Fixture, chat: &str, activate: bool) -> (u16, Value) {
    let purpose = if activate { "&purpose=activation" } else { "" };
    let (status, _, body) = f
        .http(
            "GET",
            &format!("messages?chatId={chat}{purpose}"),
            Value::Null,
        )
        .await;
    (status, body)
}

#[tokio::test]
async fn tlv5_l09_04_a10_only_newer_valid_native_activity_publishes_an_operational_notice() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            timeout(WAIT, async {
                f.publish("Synthetic committed answer");
                let (status, before) = read_history(&f, CHAT, false).await;
                assert_eq!(status, 200, "{before}");
                let mut browser = Browser::connect(&f.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"attach","sentAt":0}))
                    .await;
                assert_eq!(
                    browser.next_matching(&["ws-pong"]).await["clientRequestId"],
                    "attach"
                );

                for (case, result) in [
                    ("unavailable", Ok(AgentNativeActivityResult::Unavailable)),
                    (
                        "same-watermark",
                        Ok(AgentNativeActivityResult::Ready {
                            value: AgentNativeActivity {
                                last_entry_at: Some(AT.into()),
                            },
                        }),
                    ),
                    (
                        "empty",
                        Ok(AgentNativeActivityResult::Ready {
                            value: AgentNativeActivity {
                                last_entry_at: None,
                            },
                        }),
                    ),
                    (
                        "invalid",
                        Ok(AgentNativeActivityResult::Ready {
                            value: AgentNativeActivity {
                                last_entry_at: Some("invalid-timestamp".into()),
                            },
                        }),
                    ),
                    ("failed", Err("Synthetic private provider failure".into())),
                ] {
                    f.provider.native_probe_result.set(Some(result));
                    assert_eq!(read_history(&f, CHAT, true).await, (200, before.clone()));
                    f.provider.probed.notified().await;
                    browser
                        .send(json!({"type":"ws-ping","clientRequestId":case,"sentAt":0}))
                        .await;
                    let next = browser
                        .next_matching(&["ws-pong", "chat-operational-notice"])
                        .await;
                    assert_eq!(next["type"], "ws-pong", "{case}: {next}");
                    assert_eq!(next["clientRequestId"], case);
                }

                f.provider.native_at.set(Some(RESULT_AT));
                assert_eq!(read_history(&f, CHAT, true).await, (200, before.clone()));
                let notice = browser.next_matching(&["chat-operational-notice"]).await;
                assert_eq!(notice["chatId"], CHAT);
                assert_eq!(notice["noticeType"], "warning");
                assert_eq!(notice["content"], NATIVE_TRANSCRIPT_DRIFT_NOTICE);
                assert_eq!(read_history(&f, CHAT, false).await, (200, before));
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_adopt_02_failed_prefix_and_legacy_reads_create_no_view_and_retry_in_place() {
    const PEER: &str = "2222222222222222";
    const RESTORED: &str = "Synthetic restored legacy answer";

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let registry = f.controller.chats().registry();
            let entry = registry.get_chat(CHAT).unwrap();
            assert!(
                registry
                    .add_chat(NewChatRegistryEntry::new(
                        ChatId::parse_str(PEER).unwrap(),
                        AGENT.into(),
                        MODEL.into(),
                        entry.project_path,
                        entry.preamble_selection,
                    ))
                    .unwrap()
            );
            let (status, peer) = read_history(&f, PEER, false).await;
            assert_eq!(status, 200, "{peer}");
            f.store.delete_chat(CHAT).unwrap();

            let patch = |segments| ChatRegistryPatch {
                carry_over_segments: Some(segments),
                ..Default::default()
            };
            registry
                .update_chat(
                    CHAT,
                    patch(vec![CarryOverSegmentRef {
                        id: "44444444-4444-4444-8444-444444444444".into(),
                        agent_id: AGENT.into(),
                        model: MODEL.into(),
                        captured_at: AT.into(),
                        stored_message_count: 1,
                        visible_message_count: 1,
                        trailing_handoff: None,
                    }]),
                )
                .unwrap();
            f.provider
                .import_failure
                .set(Some("Synthetic private legacy source failure"));

            *f.provider.history.borrow_mut() = vec![imported(
                "assistant-message",
                RESULT_AT,
                "Synthetic incomplete history",
            )];
            for failure in [
                "missing frozen segment",
                "legacy read failure",
                "legacy iteration failure",
            ] {
                let (status, body) = read_history(&f, CHAT, false).await;
                assert_eq!(status, 503, "{failure}: {body}");
                assert_eq!(body["errorCode"], "TRANSCRIPT_UNAVAILABLE");
                assert_eq!(body["retryable"], true);
                assert_eq!(body["error"], TRANSCRIPT_TEMPORARILY_UNAVAILABLE_MESSAGE);
                assert!(
                    f.store.existing_current_view(CHAT).unwrap().is_none(),
                    "{failure}"
                );
                assert_eq!(read_history(&f, PEER, false).await, (200, peer.clone()));
                if failure == "missing frozen segment" {
                    assert_eq!(
                        f.provider.import_failure.get(),
                        Some("Synthetic private legacy source failure")
                    );
                    registry.update_chat(CHAT, patch(vec![])).unwrap();
                }
                if failure == "legacy read failure" {
                    f.provider
                        .import_trailing_failure
                        .set(Some("Synthetic private iteration failure"));
                }
            }

            *f.provider.history.borrow_mut() =
                vec![imported("assistant-message", RESULT_AT, RESTORED)];
            let (status, repaired) = read_history(&f, CHAT, false).await;
            assert_eq!(status, 200, "{repaired}");
            let view = f.store.existing_current_view(CHAT).unwrap().unwrap();
            assert_ne!(view.view_id, f.view);
            assert_eq!(repaired["transcriptViewId"], view.view_id.as_str());
            let rows = repaired["messages"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{repaired}");
            assert_eq!(rows[0]["message"]["content"], RESTORED);
            assert_eq!(read_history(&f, CHAT, false).await, (200, repaired));
            f.close().await;
        })
        .await;
}

async fn replay_page(
    browser: &mut Browser,
    f: &Fixture,
    after: u64,
    through: Option<u64>,
) -> Value {
    let request_id = format!("replay-{after}");
    let mut request = json!({
        "type": "chat-subscribe",
        "clientRequestId": request_id,
        "chatId": CHAT,
        "transcriptViewId": f.view.as_str(),
        "afterOrdinal": after,
    });
    if let Some(ordinal) = through {
        request["throughOrdinal"] = json!(ordinal);
    }
    browser.send(request).await;
    let frame = browser
        .next_matching(&["chat-subscribed", "client-request-error", "chat-messages"])
        .await;
    assert_eq!(frame["type"], "chat-subscribed", "{frame}");
    assert_eq!(frame["clientRequestId"], request_id);
    assert_eq!(frame["chatId"], CHAT);
    assert_eq!(frame["transcriptViewId"], f.view.as_str());
    frame
}

#[tokio::test]
async fn tlv5_l08_01_replay_05_qualify_live_replay_page_and_search_addresses_by_view() {
    use garcon_contract::chat_snapshot::CHAT_SNAPSHOT_MAX_MESSAGE_LIMIT;

    const LIVE: &str = "Synthetic conformanceaddress reply";
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(WAIT, async {
                let through = CHAT_SNAPSHOT_MAX_MESSAGE_LIMIT + 3;
                let initial = (1..=through)
                    .map(|ordinal| LedgerRowDraft {
                        at: AT.into(),
                        provider_meta: None,
                        data: LedgerRowData::ProviderRow {
                            message: message("assistant-message", AT, &format!("Synthetic replay row {ordinal}")),
                        },
                    })
                    .collect::<Vec<_>>();
                let committed = f.store.append(CHAT, &f.view, &initial).unwrap();
                let expected = serde_json::to_value(ledger_rows_to_transcript_messages(CHAT, &committed)).unwrap();
                let mut browser = Browser::connect(&f.controller).await;
                let first = replay_page(&mut browser, &f, 0, None).await;
                assert_eq!(first["throughOrdinal"], through);
                assert_eq!(first["hasMore"], true);

                f.publish(LIVE);
                let live = browser.next_matching(&["chat-messages"]).await;
                let live_ordinal = through + 1;
                assert_eq!(live["chatId"], CHAT);
                assert_eq!(live["transcriptViewId"], f.view.as_str());
                let live_rows = live["messages"].as_array().unwrap();
                assert_eq!(live_rows.len(), 1);
                assert_eq!(live_rows[0]["ordinal"], live_ordinal);
                assert_eq!(live_rows[0]["message"]["content"], LIVE);

                let continuation = replay_page(
                    &mut browser, &f, first["nextAfterOrdinal"].as_u64().unwrap(), Some(through),
                ).await;
                assert_eq!(continuation["throughOrdinal"], through);
                assert_eq!(continuation["nextAfterOrdinal"], through);
                assert_eq!(continuation["hasMore"], false);
                let mut replayed = first["messages"].as_array().unwrap().clone();
                replayed.extend(continuation["messages"].as_array().unwrap().iter().cloned());
                assert_eq!(Value::Array(replayed), expected);
                browser.send(json!({"type":"ws-ping","clientRequestId":"after-replay","sentAt":0})).await;
                let end = browser.next_matching(&["ws-pong", "chat-messages"]).await;
                assert_eq!(end["type"], "ws-pong", "{end}");
                assert_eq!(end["clientRequestId"], "after-replay");

                let (status, _, page) = f.http(
                    "GET", &format!("messages?chatId={CHAT}&limit=1"), Value::Null,
                ).await;
                assert_eq!(status, 200, "{page}");
                assert_eq!(page["transcriptViewId"], f.view.as_str());
                assert_eq!(page["messages"], live["messages"]);
                let cursor = page["nextBeforeOrdinal"].as_u64().unwrap();
                let (status, _, older) = f.http(
                    "GET",
                    &format!("messages?chatId={CHAT}&limit=1&beforeOrdinal={cursor}&transcriptViewId={}", f.view),
                    Value::Null,
                ).await;
                assert_eq!(status, 200, "{older}");
                assert_eq!(older["transcriptViewId"], f.view.as_str());
                assert_eq!(older["messages"][0]["ordinal"], through);

                enable_search_and_wait_for_the_index(&f, &mut browser).await;
                let (status, _, search) = f.http(
                    "POST", "search", json!({"query":"conformanceaddress","chatIds":[CHAT]}),
                ).await;
                assert_eq!(status, 200, "{search}");
                let hits = search["results"].as_array().unwrap();
                assert_eq!(hits.len(), 1, "{search}");
                assert_eq!(hits[0]["chatId"], CHAT);
                assert_eq!(hits[0]["transcriptViewId"], f.view.as_str());
                assert_eq!(hits[0]["snippets"][0]["ordinal"], live_ordinal);
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}
