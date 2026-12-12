use garcon_chats::{
    agent_ownership_journal::DecideHandoff,
    agent_ownership_journal_format::{
        HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
    },
};
use garcon_contract::chat_modes::{PermissionMode, ThinkingMode};
use garcon_js::OptionalNullable;
use garcon_ledger::{
    directories::V4_LEDGER_FILENAME,
    storage_gate::{IoKind, hold_io_for_test},
};
use garcon_search::query::SEARCH_QUERY_MATCH_ROW_LIMIT;

use super::{
    read_fold_matrix::enable_search_and_wait_for_the_index, transcript_publication::Browser, *,
};

#[tokio::test]
async fn tlv5_search_11_mounted_results_disclose_only_matches_beyond_the_row_budget_as_truncated() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let browser = &mut Browser::connect(&f.controller).await;
            timeout(Duration::from_secs(30), async {
                let rows = (0..=SEARCH_QUERY_MATCH_ROW_LIMIT)
                    .map(|ordinal| {
                        let content = if ordinal == 0 {
                            "syntheticbroadterm"
                        } else {
                            "syntheticbroadterm syntheticboundedterm"
                        };
                        LedgerRowDraft {
                            at: AT.into(),
                            provider_meta: None,
                            data: LedgerRowData::ProviderRow {
                                message: message("assistant-message", AT, content),
                            },
                        }
                    })
                    .collect::<Vec<_>>();
                f.append(CHAT, &f.view, &rows).unwrap();
                enable_search_and_wait_for_the_index(&f, browser).await;

                for (query, truncated) in [
                    ("syntheticboundedterm", false),
                    ("syntheticbroadterm", true),
                ] {
                    let (status, _, body) = f
                        .http(
                            "POST",
                            "search",
                            json!({
                                "query": query, "chatIds": [CHAT], "limit": 1, "snippetLimit": 1,
                            }),
                        )
                        .await;
                    assert_eq!(status, 200, "{body}");
                    assert_eq!(body["index"]["indexedChatCount"], 1, "{body}");
                    assert_eq!(body["index"]["pendingChatCount"], 0, "{body}");
                    assert_eq!(body["index"]["failedChatCount"], 0, "{body}");
                    assert_eq!(body["index"]["unindexedChatCount"], 0, "{body}");
                    assert_eq!(body["index"]["resultsTruncated"], truncated, "{body}");
                    assert_eq!(body["page"]["total"], 1, "{body}");
                    assert_eq!(body["page"]["hasMore"], false, "{body}");
                    let hits = body["results"].as_array().unwrap();
                    assert_eq!(hits.len(), 1, "{body}");
                    assert_eq!(hits[0]["chatId"], CHAT);
                    assert_eq!(hits[0]["transcriptViewId"], f.view.as_str());
                    assert_eq!(hits[0]["matchedMessageCount"], SEARCH_QUERY_MATCH_ROW_LIMIT);
                    let snippets = hits[0]["snippets"].as_array().unwrap();
                    assert_eq!(snippets.len(), 1);
                    let ordinal = snippets[0]["ordinal"].as_u64().unwrap() as usize;
                    assert!(ordinal > 1 && ordinal <= rows.len(), "{query}: {body}");
                }
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_search_09_serves_the_committed_prefix_while_a_rebuild_adopts_another_chat() {
    const PEER: &str = "2222222222222222";
    const TERM: &str = "syntheticrebuildprefix";
    const CHILD: &str = "GARCON_TLV5_SEARCH_09_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let (_, module) = module_path!().split_once("::").unwrap();
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                &format!(
                    "{module}::tlv5_search_09_serves_the_committed_prefix_while_a_rebuild_adopts_another_chat"
                ),
                "--nocapture",
            ])
            .env(CHILD, "1");
        garcon_cases::child_test::run_passing_child_test(child).await;
        return;
    }
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            timeout(Duration::from_secs(30), async {
                let registry = f.controller.chats().registry();
                let source = registry.get_chat(CHAT).unwrap();
                let mut peer = NewChatRegistryEntry::new(
                    ChatId::parse_str(PEER).unwrap(),
                    AGENT.into(),
                    MODEL.into(),
                    source.project_path,
                    source.preamble_selection,
                );
                let native = session();
                peer.entry.agent_session_id = Some(native.agent_session_id);
                peer.entry.native_session = native.native_session;
                assert!(registry.add_chat(peer).unwrap());
                let old = {
                    let _pin = seed_fixture_writer(&f.store, PEER).await;
                    f.store
                        .initialize_current_view(
                            PEER,
                            InitializeViewInput {
                                view_id: None,
                                rows: &[],
                                content_start_ordinal: 1,
                            },
                        )
                        .unwrap()
                };
                f.publish(TERM);
                let mut browser = Browser::connect(&f.controller).await;
                let ready = async |browser: &mut Browser| {
                    loop {
                        let status = browser.next_matching(&["transcript-search-status"]).await;
                        if status["status"]["chats"]["indexed"] == 2
                            && status["status"]["resync"].is_null()
                        {
                            return;
                        }
                    }
                };
                let (status, _, settings) = super::http_runs::request_response_at(
                    &f.controller,
                    "PUT",
                    "/fixture/api/v1/app/settings",
                    r#"{"features":{"transcriptSearch":{"enabled":true}}}"#,
                )
                .await;
                assert_eq!(status, 200, "{settings}");
                ready(&mut browser).await;

                f.remove_fixture_view(PEER).await;
                let ledgers = garcon_ledger::directories::ensure_ledger_root_directory(
                    f.db.parent().unwrap().parent().unwrap().to_str().unwrap(),
                )
                .unwrap();
                let peer_database = PathBuf::from(ledgers).join(PEER).join(V4_LEDGER_FILENAME);
                let mut adopting = hold_io_for_test(IoKind::BulkStage, peer_database).unwrap();
                let (status, _, rebuild) = f.http("POST", "search/rebuild", Value::Null).await;
                assert_eq!(status, 200, "{rebuild}");
                adopting.entered().await.unwrap();
                assert!(f.store.existing_current_view(PEER).unwrap().is_none());
                loop {
                    let status = browser.next_matching(&["transcript-search-status"]).await;
                    if status["status"]["resync"].is_object()
                        && status["status"]["chats"]["indexed"] == 1
                    {
                        assert_eq!(status["status"]["chats"]["total"], 2);
                        break;
                    }
                }

                for (scope, indexed, total) in
                    [([CHAT, PEER].as_slice(), 1, 1), ([PEER].as_slice(), 0, 0)]
                {
                    let (status, _, result) = f
                        .http("POST", "search", json!({"query":TERM,"chatIds":scope}))
                        .await;
                    assert_eq!(status, 200, "{result}");
                    assert_eq!(result["index"]["indexedChatCount"], indexed, "{result}");
                    assert_eq!(result["index"]["unindexedChatCount"], 1, "{result}");
                    assert_eq!(result["index"]["failedChatCount"], 0, "{result}");
                    assert_eq!(result["page"]["total"], total, "{result}");
                    let hits = result["results"].as_array().unwrap();
                    assert_eq!(hits.len(), total);
                    if let Some(hit) = hits.first() {
                        assert_eq!(hit["chatId"], CHAT);
                        assert_eq!(hit["transcriptViewId"], f.view.as_str());
                        assert_eq!(hit["snippets"][0]["ordinal"], 1);
                    }
                }
                assert!(f.store.existing_current_view(PEER).unwrap().is_none());
                adopting.release();
                ready(&mut browser).await;
                let next = f.store.existing_current_view(PEER).unwrap().unwrap();
                assert_ne!(next.view_id, old.view_id);
                let (status, _, repaired) = f
                    .http("POST", "search", json!({"query":TERM,"chatIds":[PEER]}))
                    .await;
                assert_eq!(status, 200, "{repaired}");
                assert_eq!(repaired["index"]["unindexedChatCount"], 0, "{repaired}");
                assert_eq!(repaired["index"]["failedChatCount"], 0, "{repaired}");
                assert_eq!(repaired["page"]["total"], 0, "{repaired}");
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_chat_row_04_the_mounted_append_refuses_the_current_view_during_pending_ownership() {
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f =
                Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex")))
                    .await;
            let surface = f.controller.chats();
            timeout(WAIT, async {
                while !surface.startup_tasks().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let append = async |identity: &str| {
                f.http(
                    "POST",
                    "rows",
                    json!({
                        "chatId": CHAT, "transcriptViewId": f.view.as_str(),
                        "clientRequestId": identity, "clientMessageId": identity,
                        "presentation": {"style":"info"}, "format": "markdown",
                        "disclosure": "collapsed", "content": "Synthetic mounted row",
                    }),
                )
                .await
            };
            let (status, _, admitted) = append("before-handoff").await;
            assert_eq!(status, 200, "{admitted}");
            let before = f.rows(CHAT).unwrap();
            let watermark = {
                let key = f.store.capture_chat_key(CHAT).unwrap();
                f.store
                    .checkpoint_managed_for_handoff(&key, f.watermark(CHAT).unwrap())
                    .await
                    .unwrap()
            };
            let mut agent_settings = settings();
            agent_settings.owner_id = "codex".into();
            surface
                .ownership
                .decide_handoff(DecideHandoff {
                    operation_id: "synthetic-pending-handoff".into(),
                    client_request_id: "synthetic-handoff-request".into(),
                    submitted_target_hash: "a".repeat(64),
                    chat_id: CHAT.into(),
                    source: HandoffSource {
                        executor_id: OptionalNullable::ABSENT,
                        agent_id: AGENT.into(),
                        agent_ownership_epoch: "synthetic-epoch".into(),
                    },
                    target: ResolvedAgentHandoffTarget {
                        executor_id: OptionalNullable::ABSENT,
                        project_path: None,
                        agent_id: "codex".into(),
                        model: MODEL.into(),
                        api_provider_id: None,
                        model_endpoint_id: None,
                        model_protocol: None,
                        permission_mode: PermissionMode::Default,
                        thinking_mode: ThinkingMode::None,
                        agent_settings,
                    },
                    target_agent_ownership_epoch: "synthetic-target-epoch".into(),
                    watermark: TranscriptWatermark {
                        view_id: watermark.view_id.to_string(),
                        ordinal: watermark.ordinal,
                    },
                })
                .await
                .unwrap();
            assert!(surface.ownership.has_pending(CHAT));
            assert!(!f.execution().owns_execution(CHAT));

            let (status, _, pending) = append("while-handoff-pending").await;
            assert_eq!(status, 409, "{pending}");
            assert_eq!(pending["errorCode"], "OWNERSHIP_TRANSFER_PENDING");
            assert_eq!(pending["retryable"], true);
            assert_eq!(f.rows(CHAT).unwrap(), before);
            let after = f.watermark(CHAT).unwrap();
            assert_eq!(after.view_id, watermark.view_id);
            assert_eq!(after.ordinal, watermark.ordinal);
            assert!(
                f.submission(&f.view, "while-handoff-pending")
                    .unwrap()
                    .is_none()
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_l09_03_startup_snapshot_replay_and_native_resume_do_not_probe_an_existing_binding() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.publish("Synthetic existing native reply");
            let Fixture { controller, provider, view, _root: root, .. } = f;
            controller.shutdown().await.unwrap();

            let mut restart = config(root.path());
            restart.auth_disabled = true;
            let project = root.path().to_str().unwrap().to_owned();
            restart.project_base_path = project.clone();
            let reopened = Controller::start_with_test_local(restart, Rc::new(Local::new(project, &provider))).await.unwrap();
            let coordinator = &reopened.chats().execution.runtime.coordinator;
            let request = super::http_runs::request;
            let probe_seen = || provider.probed.notified().now_or_never().is_some();
            timeout(WAIT, async {
                while !reopened.chats().startup_tasks().is_empty() {
                    tokio::task::yield_now().await;
                }
                assert!(!probe_seen(), "startup probed the persisted binding");
                let (status, _, snapshot) = request(
                    &reopened, "GET", &format!("snapshot?chatId={CHAT}"), Value::Null,
                ).await;
                assert_eq!(status, 200, "{snapshot}");
                assert_eq!(snapshot["chat"]["canReloadFromNativeHistory"], true);
                assert!(!probe_seen(), "background snapshot activated history");

                let mut browser = Browser::connect(&reopened).await;
                browser.send(json!({
                    "type":"chat-subscribe", "chatId":CHAT, "clientRequestId":"background-replay",
                    "transcriptViewId":view.as_str(), "afterOrdinal":0,
                })).await;
                let replay = browser.next_matching(&["chat-subscribed", "client-request-error"]).await;
                assert_eq!(replay["type"], "chat-subscribed", "{replay}");
                assert_eq!(replay["transcriptViewId"], view.as_str());
                assert_eq!(replay["throughOrdinal"], 2);
                assert!(!probe_seen(), "socket replay activated history");

                let (status, _, resume) = request(&reopened, "POST", "run", json!({
                    "chatId":CHAT, "transcriptViewId":view.as_str(),
                    "clientRequestId":"synthetic-resume", "clientMessageId":"synthetic-resume-message",
                    "command":"Synthetic native Resume",
                })).await;
                assert_eq!(status, 202, "{resume}");
                coordinator.wait_for_dispatches().await.unwrap();
                assert_eq!(provider.resumed.borrow().len(), 1);
                assert!(!probe_seen(), "native Resume activated history");
                let (status, _, activation) = request(
                    &reopened, "GET", &format!("messages?chatId={CHAT}&purpose=activation"), Value::Null,
                ).await;
                assert_eq!(status, 200, "{activation}");
                provider.probed.notified().await;
            }).await.unwrap();
            reopened.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l11_03_a_corrupt_replay_does_not_block_a_peer_provider_or_its_socket_replay() {
    const DAMAGED: &str = "2222222222222222";
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            timeout(WAIT, async {
                let registry = f.controller.chats().registry();
                let source = registry.get_chat(CHAT).unwrap();
                assert!(
                    registry
                        .add_chat(NewChatRegistryEntry::new(
                            ChatId::parse_str(DAMAGED).unwrap(),
                            AGENT.into(),
                            MODEL.into(),
                            source.project_path,
                            source.preamble_selection,
                        ))
                        .unwrap()
                );
                let view = {
                    let _pin = seed_fixture_writer(&f.store, DAMAGED).await;
                    f.store
                        .initialize_current_view(
                            DAMAGED,
                            InitializeViewInput {
                                view_id: None,
                                content_start_ordinal: 1,
                                rows: &[LedgerRowDraft {
                                    at: AT.into(),
                                    provider_meta: None,
                                    data: LedgerRowData::ProviderRow {
                                        message: message(
                                            "assistant-message",
                                            AT,
                                            "Synthetic row to damage",
                                        ),
                                    },
                                }],
                            },
                        )
                        .unwrap()
                };
                let db = rusqlite::Connection::open(
                    f.db.parent()
                        .unwrap()
                        .parent()
                        .unwrap()
                        .join(DAMAGED)
                        .join("ledger-v4.sqlite"),
                )
                .unwrap();
                db.execute_batch(
                    "UPDATE transcript_rows SET payload_json = 'invalid' WHERE (id & 4294967295) = 1",
                )
                .unwrap();
                db.close().unwrap();

                let mut browser = Browser::connect(&f.controller).await;
                let (turn, release) = super::http_queue::start_held_run(&f).await;
                assert!(f.ledger.is_run_active(CHAT, Some(&turn)));
                browser.send(json!({
                "type":"chat-subscribe", "chatId":DAMAGED, "clientRequestId":"damaged-replay",
                "transcriptViewId":view.view_id.as_str(), "afterOrdinal":0,
            })).await;
                let failed = browser
                    .next_matching(&[
                        "client-request-error",
                        "chat-subscribed",
                        "agent-run-finished",
                    ])
                    .await;
                assert_eq!(failed["type"], "client-request-error", "{failed}");
                assert_eq!(failed["clientRequestId"], "damaged-replay");
                assert_eq!(failed["chatId"], DAMAGED);
                assert_eq!(failed["code"], "HISTORY_LOAD_FAILED");
                assert!(matches!(
                    f.store
                        .existing_current_view(DAMAGED)
                        .unwrap_err()
                        .downcast_ref(),
                    Some(garcon_ledger::errors::LedgerError::Fenced { .. })
                ));
                assert!(f.ledger.is_run_active(CHAT, Some(&turn)));

                release.send(()).unwrap();
                let finished = browser
                    .next_matching(&["agent-run-finished", "agent-run-failed"])
                    .await;
                assert_eq!(finished["type"], "agent-run-finished", "{finished}");
                assert_eq!(finished["chatId"], CHAT);
                assert_eq!(finished["turnId"], turn);
                browser
                    .send(json!({
                        "type":"chat-subscribe", "chatId":CHAT, "clientRequestId":"healthy-replay",
                        "transcriptViewId":f.view.as_str(), "afterOrdinal":0,
                    }))
                    .await;
                let reply = browser
                    .next_matching(&["chat-subscribed", "client-request-error"])
                    .await;
                assert_eq!(reply["type"], "chat-subscribed", "{reply}");
                assert_eq!(reply["clientRequestId"], "healthy-replay");
                assert_eq!(reply["chatId"], CHAT);
                assert_eq!(reply["transcriptViewId"], f.view.as_str());
                assert_eq!(
                    reply["messages"][0]["message"]["content"],
                    "Synthetic setup prompt"
                );
                assert_eq!(reply["throughOrdinal"], f.watermark(CHAT).unwrap().ordinal);
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

struct TranscriptModel {
    chat: &'static str,
    view: TranscriptViewId,
    rows: Vec<Option<&'static str>>,
}

impl TranscriptModel {
    fn assert_messages(&self, observed: &Value, start: usize, end: usize, case: &str) {
        let expected = (start..end)
            .filter_map(|index| self.rows[index].map(|content| (index + 1, content)))
            .collect::<Vec<_>>();
        let actual = observed
            .as_array()
            .unwrap_or_else(|| panic!("{case}: expected addressed messages, got {observed}"))
            .iter()
            .map(|row| {
                assert_eq!(row["message"]["type"], "assistant-message", "{case}");
                (
                    row["ordinal"].as_u64().unwrap() as usize,
                    row["message"]["content"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "{case}: {} {}", self.chat, self.view);
    }
}

#[tokio::test]
async fn tlv5_test_06_seeded_mounted_transcripts_match_after_native_import_and_chat_switches() {
    const PEER: &str = "2222222222222222";
    const TEXT: [&str; 3] = [
        "Synthetic repeat",
        "Synthetic alternate",
        "Synthetic repeat",
    ];

    LocalSet::new()
        .run_until(async {
            for seed in [0xc7c7_u64, 0x8a82] {
                let f = Fixture::open(true).await;
                timeout(WAIT, async {
                    let registry = f.controller.chats().registry();
                    let source = registry.get_chat(CHAT).unwrap();
                    assert!(registry.add_chat(NewChatRegistryEntry::new(
                        ChatId::parse_str(PEER).unwrap(), AGENT.into(), MODEL.into(),
                        source.project_path, source.preamble_selection,
                    )).unwrap());
                    let peer_view = {
                        let _pin = seed_fixture_writer(&f.store, PEER).await;
                        f.store.initialize_current_view(PEER, InitializeViewInput {
                            view_id: None, rows: &[], content_start_ordinal: 1,
                        }).unwrap().view_id
                    };
                    let mut models = [
                        TranscriptModel { chat: CHAT, view: f.view.clone(), rows: vec![None] },
                        TranscriptModel { chat: PEER, view: peer_view, rows: vec![] },
                    ];
                    let mut browser = Browser::connect(&f.controller).await;
                    let mut random = seed;
                    let mut sample = || {
                        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                        (random >> 32) as usize
                    };
                    for step in 0..12 {
                        let case = format!("seed={seed:#x} step={step}");
                        let selected = step % 2;
                        let model = &mut models[selected];
                        let count = 3 + sample() % 5;
                        let texts = (0..count).map(|_| TEXT[sample() % TEXT.len()]).collect::<Vec<_>>();
                        if step % 4 == 2 {
                            *f.provider.history.borrow_mut() = texts.iter()
                                .map(|content| imported("assistant-message", AT, content)).collect();
                            browser.send(json!({
                                "type":"chat-reload", "chatId":model.chat, "clientRequestId":format!("reload-{step}"),
                            })).await;
                            let reply = browser.next_matching(&["chat-reloaded", "client-request-error"]).await;
                            assert_eq!(reply["type"], "chat-reloaded", "{case}: {reply}");
                            assert_eq!(reply["clientRequestId"], format!("reload-{step}"), "{case}");
                            assert_eq!(reply["chatId"], model.chat, "{case}");
                            let replacement = garcon_ledger::contracts::transcript_view_id(reply["transcriptViewId"].as_str().unwrap()).unwrap();
                            let previous = std::mem::replace(&mut model.view, replacement);
                            assert_ne!(model.view, previous, "{case}");
                            model.rows = std::iter::once(None).chain(texts.into_iter().map(Some)).collect();
                            assert_eq!(reply["lastOrdinal"], model.rows.len(), "{case}");
                            model.assert_messages(&reply["messages"], 0, model.rows.len(), &case);

                            let (status, _, stale) = f.http("GET", &format!(
                                "messages?chatId={}&transcriptViewId={previous}&beforeOrdinal=3", model.chat,
                            ), Value::Null).await;
                            assert_eq!(status, 409, "{case}: {stale}");
                            assert_eq!(stale["errorCode"], "STALE_TRANSCRIPT_VIEW", "{case}: {stale}");
                        } else {
                            let drafts = texts.iter().map(|content| LedgerRowDraft {
                                at: AT.into(),
                                data: LedgerRowData::ProviderRow {
                                    message: message("assistant-message", AT, content),
                                },
                                provider_meta: None,
                            }).collect::<Vec<_>>();
                            f.append(model.chat, &model.view, &drafts).unwrap();
                            model.rows.extend(texts.into_iter().map(Some));
                        }

                        let high = model.rows.len();
                        let limit = 1 + sample() % 3;
                        let (status, _, snapshot) = f.http("GET", &format!(
                            "snapshot?chatId={}&limit={limit}", model.chat,
                        ), Value::Null).await;
                        assert_eq!(status, 200, "{case}: {snapshot}");
                        let transcript = &snapshot["transcript"];
                        assert_eq!(transcript["transcriptViewId"], model.view.as_str(), "{case}: {snapshot}");
                        assert_eq!(transcript["lastOrdinal"], high, "{case}: {snapshot}");
                        model.assert_messages(&transcript["messages"], high.saturating_sub(limit), high, &case);

                        let older_end = 1 + sample() % (high - 1);
                        let (status, _, page) = f.http("GET", &format!(
                            "messages?chatId={}&transcriptViewId={}&beforeOrdinal={}&limit={limit}",
                            model.chat, model.view, older_end + 1,
                        ), Value::Null).await;
                        assert_eq!(status, 200, "{case}: {page}");
                        assert_eq!(page["transcriptViewId"], model.view.as_str(), "{case}: {page}");
                        assert_eq!(page["pageNewestOrdinal"], older_end, "{case}: {page}");
                        model.assert_messages(&page["messages"], older_end.saturating_sub(limit), older_end, &case);

                        let replay_id = format!("replay-{step}");
                        browser.send(json!({
                            "type":"chat-subscribe", "chatId":model.chat, "clientRequestId":replay_id,
                            "transcriptViewId":model.view, "afterOrdinal":older_end,
                        })).await;
                        let replay = browser.next_matching(&["chat-subscribed", "client-request-error"]).await;
                        assert_eq!(replay["type"], "chat-subscribed", "{case}: {replay}");
                        assert_eq!(replay["clientRequestId"], replay_id, "{case}");
                        assert_eq!(replay["chatId"], model.chat, "{case}");
                        assert_eq!(replay["transcriptViewId"], model.view.as_str(), "{case}");
                        assert_eq!(replay["throughOrdinal"], high, "{case}");
                        assert_eq!(replay["nextAfterOrdinal"], high, "{case}");
                        assert_eq!(replay["hasMore"], false, "{case}");
                        model.assert_messages(&replay["messages"], older_end, high, &case);
                    }
                }).await.unwrap();
                f.close().await;
            }
        })
        .await;
}
