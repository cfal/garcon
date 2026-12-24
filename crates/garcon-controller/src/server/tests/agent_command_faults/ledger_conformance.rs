use std::time::SystemTime;

use garcon_cases::child_test::run_child_test;
use garcon_chats::{
    native_activity::NATIVE_TRANSCRIPT_DRIFT_NOTICE, registry_contracts::CarryOverSegmentRef,
    store::ChatRegistryPatch,
};
use garcon_contract::chat_view::CARRYOVER_NOT_IMPORTED;
use garcon_interface::native_history::{AgentNativeActivity, AgentNativeActivityResult};
use garcon_ledger::adoption::{HISTORY_NOT_IMPORTED_NOTICE, LAST_RELEASE_IMPORTING_CARRYOVER};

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
async fn tlv5_obs_01_test_09_native_activity_logs_context_but_never_probe_contents() {
    const CAPTURE: &str = "GARCON_TEST_CAPTURE_NATIVE_ACTIVITY_DIAGNOSTICS";
    const PRIVATE: [&str; 5] = [
        "SYNTHETIC_PRIVATE_PROMPT",
        "SYNTHETIC_PRIVATE_ASSISTANT_TEXT",
        "SYNTHETIC_PRIVATE_TOOL_RESULT",
        "SYNTHETIC_PRIVATE_PERMISSION_ARGUMENT",
        "SYNTHETIC_PRIVATE_NATIVE_ENTRY",
    ];
    if std::env::var_os(CAPTURE).is_some() {
        let mark = |stage| eprintln!("native-activity child {:?}: {stage}", SystemTime::now());
        mark("entered test");
        LocalSet::new()
            .run_until(async {
                let f = Fixture::open(true).await;
                for (stage, result) in [
                    (
                        "activating with an invalid timestamp",
                        Ok(AgentNativeActivityResult::Ready {
                            value: AgentNativeActivity {
                                last_entry_at: Some(PRIVATE.join(" ")),
                            },
                        }),
                    ),
                    (
                        "activating with a probe error",
                        Err(PRIVATE.join(" ").into()),
                    ),
                ] {
                    mark(stage);
                    f.provider.native_probe_result.set(Some(result));
                    let (status, body) = read_history(&f, CHAT, true).await;
                    assert_eq!(status, 200, "{body}");
                    mark("waiting for probe notification");
                    timeout(WAIT, f.provider.probed.notified())
                        .await
                        .expect("native activity probe did not notify");
                }
                mark("closing fixture");
                f.close().await;
                mark("fixture closed");
            })
            .await;
        return;
    }

    let (_, module) = module_path!().split_once("::").unwrap();
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            &format!("{module}::tlv5_obs_01_test_09_native_activity_logs_context_but_never_probe_contents"),
            "--nocapture",
        ])
        .env(CAPTURE, "1")
        .env("GARCON_LOG_LEVEL", "warn");
    let output = run_child_test(child).await;
    let logs = format!(
        "child stdout:\n{}\nchild stderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{logs}");
    for secret in PRIVATE {
        assert!(
            !logs.contains(secret),
            "a provider sentinel was included in the process output"
        );
    }
    let warnings = logs
        .lines()
        .filter(|line| line.contains("[ledger:native-activity]"))
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    for (line, code) in warnings.into_iter().zip([
        "NATIVE_ACTIVITY_INVALID_TIMESTAMP",
        "NATIVE_ACTIVITY_PROBE_FAILED",
    ]) {
        assert!(
            line.contains(&format!(
                "chatId: {CHAT}, reason: activation, code: {code}, agentId: {AGENT}"
            )),
            "{line}"
        );
    }
}

#[tokio::test]
async fn chat_details_report_carry_over_only_until_the_chat_has_a_ledger() {
    const SEGMENT: &str = "44444444-4444-4444-8444-444444444444";
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.controller
                .chats()
                .registry()
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        carry_over_segments: Some(vec![CarryOverSegmentRef {
                            id: SEGMENT.into(),
                            agent_id: AGENT.into(),
                            model: MODEL.into(),
                            captured_at: AT.into(),
                            stored_message_count: 3,
                            visible_message_count: 2,
                            trailing_handoff: None,
                        }]),
                        ..Default::default()
                    },
                )
                .unwrap();
            let path = format!("details?chatId={CHAT}");

            let (status, _, imported) = f.http("GET", &path, Value::Null).await;
            assert_eq!(status, 200, "{imported}");
            assert_eq!(imported["carryOver"], Value::Null, "{imported}");

            f.remove_fixture_view(CHAT).await;
            let (status, _, refused) = f.http("GET", &path, Value::Null).await;
            assert_eq!(status, 200, "{refused}");
            assert_eq!(refused["carryOver"]["archivedMessageCount"], 2, "{refused}");
            assert_eq!(refused["carryOver"]["segments"][0]["id"], SEGMENT);
            assert!(f.store.existing_current_view(CHAT).unwrap().is_none());

            let key = f.store.capture_chat_key(CHAT).unwrap();
            f.store.delete_chat(&key).await.unwrap();
            let (status, _, missing) = f.http("GET", &path, Value::Null).await;
            assert_eq!(status, 404, "{missing}");
            assert_eq!(missing["errorCode"], "SESSION_NOT_FOUND", "{missing}");
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn refuses_unimported_carryover_and_seeds_other_unopened_chats_with_a_reload_notice() {
    const PEER: &str = "2222222222222222";

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let registry = f.controller.chats().registry();
            let entry = registry.get_chat(CHAT).unwrap();
            f.store.register_chat_key(PEER).unwrap();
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
            f.remove_fixture_view(CHAT).await;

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
            *f.provider.history.borrow_mut() = vec![imported(
                "assistant-message",
                RESULT_AT,
                "Synthetic native answer",
            )];
            let (status, refused) = read_history(&f, CHAT, false).await;
            assert_eq!(status, 200, "{refused}");
            let history = refused["historyState"].clone();
            assert_eq!(
                (
                    &history["kind"],
                    &history["errorCode"],
                    &history["retryable"]
                ),
                (
                    &json!("degraded"),
                    &json!(CARRYOVER_NOT_IMPORTED),
                    &json!(false)
                )
            );
            let remedy = format!("Open it once with Garcon {LAST_RELEASE_IMPORTING_CARRYOVER}");
            assert!(
                history["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(&remedy)),
                "{history}"
            );
            assert_eq!(refused["messages"], json!([]));
            let (status, _, combined) = f
                .http(
                    "POST",
                    "combined-messages",
                    json!({"chatId": CHAT, "direction": "backward", "anchorsRemaining": 10}),
                )
                .await;
            assert_eq!(status, 200, "{combined}");
            assert_eq!(combined["historyState"], history);
            assert!(f.store.existing_current_view(CHAT).unwrap().is_none());
            assert_eq!(read_history(&f, PEER, false).await, (200, peer.clone()));

            registry.update_chat(CHAT, patch(vec![])).unwrap();
            let (status, seeded) = read_history(&f, CHAT, false).await;
            assert_eq!(status, 200, "{seeded}");
            let view = f.store.existing_current_view(CHAT).unwrap().unwrap();
            assert_ne!(view.view_id, f.view);
            assert_eq!(seeded["transcriptViewId"], view.view_id.as_str());
            let rows = seeded["messages"].as_array().unwrap();
            assert_eq!(rows.len(), 1, "{seeded}");
            assert_eq!(rows[0]["message"]["type"], "transcript-notice");
            assert_eq!(rows[0]["message"]["content"], HISTORY_NOT_IMPORTED_NOTICE);
            assert_eq!(
                rows[0]["message"]["detail"],
                json!({"type": "history-not-imported"})
            );
            assert_eq!(read_history(&f, CHAT, false).await, (200, seeded));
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
                let committed = f.append(CHAT, &f.view, &initial).unwrap();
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

const STRANDED_MESSAGE: &str = "synthetic-stranded-message";
const STRANDED_CONTENT: &str = "Synthetic committed but undispatched prompt";

fn stranded_request(view: &TranscriptViewId) -> Value {
    json!({
        "chatId": CHAT, "transcriptViewId": view.as_str(),
        "clientRequestId": "synthetic-stranded-request",
        "clientMessageId": STRANDED_MESSAGE, "command": STRANDED_CONTENT,
    })
}

#[tokio::test]
async fn tlv5_a03_retries_a_submission_after_crashing_between_commit_and_dispatch() {
    const CHILD_ROOT: &str = "GARCON_TEST_STRANDED_SUBMISSION_ROOT";
    const EXIT_AFTER_COMMIT: i32 = 77;
    LocalSet::new()
        .run_until(async {
            if let Some(root) = std::env::var_os(CHILD_ROOT) {
                let f = Fixture::open_in(
                    tempfile::TempDir::new_in(&root).unwrap(),
                    true,
                    Rc::new(Provider::default()),
                    None,
                    None,
                )
                .await;
                std::fs::write(PathBuf::from(root).join("workspace-path"), f._root.path().to_str().unwrap()).unwrap();
                let _commit = f.execution().on_input_accepted({
                    let store = f.store.clone();
                    let provider = f.provider.clone();
                    let view = f.view.clone();
                    move |chat, _| {
                        assert_eq!(chat, CHAT);
                        let _pin = fixture_writer(&store, CHAT)?;
                        let committed = store.find_submission_row(CHAT, &view, STRANDED_MESSAGE)?.unwrap();
                        assert!(matches!(committed.data, LedgerRowData::UserInput { detail }
                            if detail.message.content == STRANDED_CONTENT));
                        assert!(provider.resumed.borrow().is_empty());
                        assert_eq!(provider.start_count.get(), 0);
                        std::process::exit(EXIT_AFTER_COMMIT);
                    }
                });
                let (_, _, body) = f.http("POST", "run", stranded_request(&f.view)).await;
                panic!("The controller replied before the commit observer exited: {body}");
            }

            let root = tempfile::tempdir().unwrap();
            let (_, module) = module_path!().split_once("::").unwrap();
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", &format!("{module}::tlv5_a03_retries_a_submission_after_crashing_between_commit_and_dispatch"), "--nocapture"])
                .env(CHILD_ROOT, root.path());
            let output = run_child_test(child).await;
            assert_eq!(output.status.code(), Some(EXIT_AFTER_COMMIT), "{}\n{}",
                String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));

            let child_root = std::fs::read_to_string(root.path().join("workspace-path")).unwrap();
            let mut resumed_config = config(child_root.as_ref());
            resumed_config.auth_disabled = true;
            resumed_config.project_base_path = child_root.clone();
            for directory in [&resumed_config.config_dir, &resumed_config.workspace_dir] {
                std::fs::remove_dir(PathBuf::from(directory).join(garcon_base::workspace_lease::WORKSPACE_LOCK_NAME)).unwrap();
            }
            let provider = Rc::new(Provider::default());
            let restarted = Controller::start_with_test_local(resumed_config, Rc::new(Local::new(child_root, &provider))).await.unwrap();
            let chats = restarted.chats();
            let store = &chats.execution.start_commands.transcript_store;
            let coordinator = &chats.execution.runtime.coordinator;
            let view = store.existing_current_view(CHAT).unwrap().unwrap().view_id;
            let before = {
                let _pin = probe_fixture_writer(store, CHAT).await;
                store.current_rows(CHAT).unwrap()
            };
            assert_eq!(before.len(), 2, "{before:?}");
            assert!(matches!(&before[1].data, LedgerRowData::UserInput { detail }
                if detail.message.content == STRANDED_CONTENT));

            let (status, _, retry) = super::http_runs::request(&restarted, "POST", "run", stranded_request(&view)).await;
            assert_eq!(status, 202, "{retry}");
            coordinator.wait_for_dispatches().await.unwrap();
            assert_eq!(fixture_rows(store, CHAT).unwrap(), before);
            assert!(provider.resumed.borrow().is_empty());
            assert_eq!(provider.start_count.get(), 0);
            assert!(!coordinator.owns_execution(CHAT));

            let mut fresh = stranded_request(&view);
            fresh["clientRequestId"] = json!("synthetic-fresh-request");
            fresh["clientMessageId"] = json!("synthetic-fresh-message");
            fresh["command"] = json!("Synthetic fresh prompt");
            let (status, _, next) = super::http_runs::request(&restarted, "POST", "run", fresh).await;
            assert_eq!(status, 202, "{next}");
            coordinator.wait_for_dispatches().await.unwrap();
            assert_eq!(provider.resumed.borrow().len(), 1);
            assert!(provider.resumed.borrow()[0].contains("Synthetic fresh prompt"));
            restarted.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_l10_03_mounted_chat_projection_requires_a_native_source_and_import_facet() {
    LocalSet::new()
        .run_until(async {
            for has_session in [false, true] {
                for can_import in [false, true] {
                    let provider = Rc::new(Provider::default());
                    provider.native_history_disabled.set(!can_import);
                    let f = Fixture::open_using(has_session, provider).await;
                    let (status, _, snapshot) = f
                        .http("GET", &format!("snapshot?chatId={CHAT}"), Value::Null)
                        .await;
                    assert_eq!(status, 200, "{snapshot}");
                    let expected = json!(has_session && can_import);
                    assert_eq!(snapshot["chat"]["id"], CHAT);
                    assert_eq!(snapshot["chat"]["canReloadFromNativeHistory"], expected);
                    let (status, _, list) = super::http_runs::request_response_at(
                        &f.controller,
                        "GET",
                        "/fixture/api/v1/chats",
                        "",
                    )
                    .await;
                    assert_eq!(status, 200, "{list}");
                    let list: Value = garcon_js::json::from_str(&list).unwrap();
                    assert_eq!(list["sessions"][0]["id"], CHAT);
                    assert_eq!(list["sessions"][0]["canReloadFromNativeHistory"], expected);
                    f.close().await;
                }
            }
        })
        .await;
}

#[tokio::test]
async fn tlv5_handoff_01_refuses_busy_and_queued_sources_then_closes_before_checkpoint() {
    use garcon_execution::turn_identity::TurnIdentity;

    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f = Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex"))).await;
            let post_handoff = async |id: &str| {
                let (status, _, body) = f.http("POST", "agent-handoff", json!({
                    "chatId":CHAT, "clientRequestId":id, "handoff":super::http_runs::handoff_target(),
                })).await;
                (status, body)
            };
            let journal = f._root.path().join("workspace/agent-ownership-journal.json");
            let journal_before = std::fs::read(&journal).ok();
            let producer = f.producer().unwrap();
            let coordinator = f.execution();
            let held = coordinator.reserve_direct_turn(&garcon_contract::chat_id::ChatId::parse_str(CHAT).unwrap(), &TurnIdentity {
                turn_id: Some("synthetic-reservation".into()),
                client_request_id: Some("synthetic-reservation-request".into()),
            }).unwrap();
            let (status, busy) = post_handoff("while-owned").await;
            assert_eq!(status, 409, "{busy}");
            assert_eq!(busy["errorCode"], "AGENT_HANDOFF_REQUIRES_IDLE");
            assert!(!producer.closed());

            let queued = super::http_queue::enqueue(&f, "queued during handoff").await;
            let (status, _, pause) = f.http("POST", "queue/pause", json!({"chatId":CHAT})).await;
            assert_eq!(status, 200, "{pause}");
            assert_eq!(pause["control"]["queue"]["pause"]["kind"], "manual", "{pause}");
            coordinator.release_direct_turn(&held).await.unwrap();
            assert!(!coordinator.owns_execution(CHAT));
            let (status, queued_refusal) = post_handoff("with-queued-input").await;
            assert_eq!(status, 409, "{queued_refusal}");
            assert_eq!(queued_refusal["errorCode"], "AGENT_HANDOFF_REQUIRES_IDLE");
            assert_eq!(super::http_queue::control(&f).await["queue"]["entries"][0]["id"], queued);
            assert!(!producer.closed());
            assert_eq!(std::fs::read(&journal).ok(), journal_before);
            let (status, _, cleared) = f.http("POST", "queue/clear", json!({"chatId":CHAT})).await;
            assert_eq!(status, 200, "{cleared}");
            assert_eq!(cleared["control"]["queue"]["entries"], json!([]), "{cleared}");
            assert!(cleared["control"]["queue"]["pause"].is_null(), "{cleared}");

            f.checkpoint_fixture_prefix();
            let reader = rusqlite::Connection::open(&f.db).unwrap();
            reader.execute_batch("BEGIN").unwrap();
            let read_count = || reader.query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get::<_, i64>(0)).unwrap();
            assert_eq!(read_count(), 1);
            producer.sink().publish(AgentProducerEvent::Rows { rows: vec![AgentProducedRow {
                message: message("assistant-message", RESULT_AT, "Synthetic pre-handoff output"),
                provider_meta: None,
            }]}).unwrap();
            assert_eq!(read_count(), 1);
            let before = f.rows(CHAT).unwrap();
            assert_eq!(before.len(), 2);
            let (status, blocked_checkpoint) = post_handoff("with-pinned-checkpoint").await;
            assert_eq!(status, 500, "{blocked_checkpoint}");
            assert!(producer.closed());
            assert_eq!(std::fs::read(&journal).ok(), journal_before);
            assert_eq!(f.rows(CHAT).unwrap(), before);
            assert_eq!(f.controller.chats().registry().get_chat(CHAT).unwrap().agent_id, AGENT);
            reader.execute_batch("ROLLBACK").unwrap();

            let (status, completed) = post_handoff("after-checkpoint-release").await;
            assert_eq!(status, 200, "{completed}");
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(&rows[..2], before.as_slice());
            assert!(matches!(&rows[2].data, LedgerRowData::AgentSwitch { .. }));
            assert_eq!(rows.len(), 3);
            assert_eq!(f.watermark(CHAT).unwrap().view_id, f.view);
            let registry = f.controller.chats().registry();
            let durable = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap()).await.unwrap();
            assert_eq!(durable.get_chat(CHAT).unwrap().agent_id, "codex");
            assert_eq!(target.start_count.get(), 0);
            f.close().await;
        })
        .await;
}
