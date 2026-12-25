use std::{io::Write, time::Instant};

use super::*;

const TARGET: &str = "1111111111111112";
const ABSENT: &str = "1111111111111113";

#[tokio::test]
async fn fork_run_rejects_persistent_for_a_literal_routed_model_before_adoption() {
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let provider = http_settings::persistent_provider();
            provider.forking_enabled.set(true);
            let f = Fixture::open_using(true, provider).await;
            http_continuation::seed_literal_persistent_source(&f);
            let input = browser_fork_run_body(&f);
            f.remove_fixture_view(CHAT).await;
            let (status, _, body) = f.http("POST", "fork-run", input).await;
            assert_eq!(status, 422, "{body}");
            assert_eq!(body["errorCode"], "VALIDATION_FAILED");
            assert!(
                body["error"]
                    .as_str()
                    .unwrap()
                    .contains("Persistent reasoning requires")
            );
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            assert!(
                ledger
                    .get_record(&command_ledger_key("fork-run", TARGET, "fork-run-request"))
                    .await
                    .is_none()
            );
            assert_not_created(&f);
            f.assert_no_view(CHAT);
            assert!(f.provider.forks.borrow().is_empty());
            assert!(f.provider.validated_endpoints.borrow().is_empty());
            f.close().await;
        })
        .await;
}

async fn with_source(check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            check(&f).await;
            f.close().await;
        })
        .await;
}

fn assert_not_created(f: &Fixture) {
    assert!(!f.controller.chats().registry().has_chat(TARGET));
    f.assert_no_view(TARGET);
    assert_eq!(f.provider.start_count.get(), 0);
}

async fn validates(input: Value, expected: &str) {
    with_source(async |f| {
        let (status, _, body) = f.http("POST", "fork", input).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "VALIDATION_FAILED");
        assert!(body["error"].as_str().unwrap().contains(expected), "{body}");
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_400_for_missing_source_chat_id() {
    validates(json!({"chatId":TARGET}), "sourceChatId").await;
}

#[tokio::test]
async fn returns_400_for_non_numeric_source_chat_id() {
    validates(
        json!({"sourceChatId":"abc","chatId":TARGET}),
        "sourceChatId",
    )
    .await;
}

#[tokio::test]
async fn returns_400_for_missing_chat_id() {
    validates(json!({"sourceChatId":CHAT}), "chatId").await;
}

#[tokio::test]
async fn returns_400_when_source_chat_id_equals_chat_id() {
    validates(
        json!({"sourceChatId":CHAT,"chatId":CHAT}),
        "sourceChatId and chatId must differ",
    )
    .await;
}

#[tokio::test]
async fn returns_400_for_malformed_json() {
    with_source(async |f| {
        let (status, _, body) = http_runs::request_raw(&f.controller, "POST", "fork", "{").await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"], "Malformed JSON");
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_404_when_source_chat_not_found() {
    with_source(async |f| {
        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":ABSENT,"chatId":TARGET}),
            )
            .await;
        assert_eq!(status, 404, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "SESSION_NOT_FOUND");
        assert!(body["error"].as_str().unwrap().contains("not found"));
        assert_not_created(f);
    })
    .await;
}

async fn add_chat(f: &Fixture, id: &str, agent: &str) {
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(id).unwrap(),
        agent.into(),
        MODEL.into(),
        f._root.path().to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    let mut envelope = settings();
    envelope.owner_id = agent.into();
    entry
        .entry
        .agent_settings_by_id
        .insert(agent.into(), envelope);
    let registry = f.controller.chats().registry();
    assert!(registry.add_chat(entry).unwrap());
    registry.flush().await.unwrap();
}

#[tokio::test]
async fn returns_422_for_unsupported_agent() {
    with_source(async |f| {
        add_chat(f, ABSENT, "unsupported-agent").await;
        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":ABSENT,"chatId":TARGET}),
            )
            .await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "UNSUPPORTED_AGENT");
        assert_eq!(
            body["error"],
            "Fork unsupported for agent: unsupported-agent"
        );
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_409_when_target_chat_already_exists() {
    with_source(async |f| {
        add_chat(f, TARGET, AGENT).await;
        let (status, _, body) = f
            .http("POST", "fork", json!({"sourceChatId":CHAT,"chatId":TARGET}))
            .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["errorCode"], "CHAT_ID_COLLISION");
        assert_eq!(body["error"], format!("Session already exists: {TARGET}"));
        f.assert_no_view(TARGET);
    })
    .await;
}

#[tokio::test]
async fn returns_200_on_successful_fork() {
    with_source(async |f| {
        f.publish("Synthetic fork source row");
        let source = f.watermark(CHAT).unwrap();
        assert_eq!(source.ordinal, 1);
        let (status, _, body) = f
            .http("POST", "fork", json!({"sourceChatId":CHAT,"chatId":TARGET}))
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["success"], true);
        assert_eq!(body["chat"]["id"], TARGET);
        assert_eq!(body["chat"]["agentId"], AGENT);
        assert_eq!(body["chat"]["projectPath"], json!(f._root.path()));
        assert_eq!(body["chat"]["orderGroup"], "normal");
        assert_eq!(
            body["chat"]["lineage"],
            json!({"kind":"fork","sourceChatId":CHAT,
            "transcriptViewId":source.view_id,"ordinal":source.ordinal})
        );
        let target = f.store.existing_current_view(TARGET).unwrap().unwrap();
        assert_eq!(target.content_start_ordinal, 2);
        assert_eq!(f.watermark(TARGET).unwrap().ordinal, 1);
        assert_eq!(f.provider.start_count.get(), 0);
    })
    .await;
}

#[tokio::test]
async fn returns_a_structured_422_when_the_selected_transcript_is_unavailable() {
    with_source(async |f| {
        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":CHAT,"chatId":TARGET,
                    "transcriptViewId":f.view.as_str(),"upToOrdinal":20,
                }),
            )
            .await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            body,
            json!({"success":false,"errorCode":"TRANSCRIPT_UNAVAILABLE",
            "error":"Fork message is outside the source transcript","retryable":false})
        );
        assert_not_created(f);
    })
    .await;
}

#[tokio::test]
async fn returns_500_for_unexpected_errors() {
    with_source(async |f| {
        let blocked = f.db.parent().unwrap().parent().unwrap().join(TARGET);
        std::fs::write(&blocked, "Synthetic path collision").unwrap();
        let (status, _, body) = f
            .http("POST", "fork", json!({"sourceChatId":CHAT,"chatId":TARGET}))
            .await;
        assert_eq!(status, 500, "{body}");
        assert_eq!(body["success"], false);
        assert_eq!(body["error"], "Internal server error");
        assert!(blocked.is_file());
        assert!(!f.controller.chats().registry().has_chat(TARGET));
    })
    .await;
}

#[tokio::test]
async fn refuses_a_source_model_its_endpoint_does_not_expose_with_the_selection_reply() {
    use super::http_runs::request_response;
    use garcon_chats::store::ChatRegistryPatch;
    use garcon_contract::trimmed_string::NonEmptyTrimmedString;

    LocalSet::new()
        .run_until(async {
            let provider = http_settings::persistent_provider();
            provider.forking_enabled.set(true);
            let f = Fixture::open_using(true, provider).await;
            f.controller
                .chats()
                .registry()
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        model: Some("unexposed-model".into()),
                        api_provider_id: Some(NonEmptyTrimmedString::new(http_settings::PROFILE)),
                        model_endpoint_id: Some(NonEmptyTrimmedString::new(
                            http_settings::ENDPOINT,
                        )),
                        ..Default::default()
                    },
                )
                .unwrap();
            let (status, _, body) =
                request_response(&f.controller, "POST", "fork", &fork_body().to_string()).await;
            assert_eq!(
                (status, body.as_str()),
                (
                    422,
                    r#"{"success":false,"error":"Model is not exposed by endpoint fixture_endpoint: unexposed-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
                )
            );
            assert_not_created(&f);
            assert!(f.provider.forks.borrow().is_empty());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn tlv5_fork_05_removes_the_seeded_child_when_activation_fails() {
    use garcon_chats::store::RegistryEvent;
    use garcon_stores::settings::SettingsChange;

    with_source(async |f| {
        f.publish("Synthetic fork source row");
        let source = f.rows(CHAT).unwrap();
        let workspace = f._root.path().join("workspace");
        let target_directory = workspace.join("transcript-ledgers").join(TARGET);
        let announced = Rc::new(Cell::new(false));
        let registry = f.controller.chats().registry();
        let _registration = registry.subscribe(Rc::new({
            let store = f.store.clone();
            let announced = announced.clone();
            let target_directory = target_directory.clone();
            move |event| {
                if let RegistryEvent::ChatAdded(id) = event
                    && id.as_str() == TARGET
                {
                    assert!(target_directory.join("ledger-v4.sqlite").is_file());
                    assert_eq!(fixture_watermark(&store, TARGET).unwrap().ordinal, 1);
                    announced.set(true);
                }
                Ok(())
            }
        }));
        let settings = &f.controller.chats().execution.start_commands.settings;
        let failed_activation = Rc::new(Cell::new(false));
        let _activation = settings.on_change(Rc::new({
            let failed_activation = failed_activation.clone();
            move |change| {
                if matches!(change, SettingsChange::List { reason, chat_id }
                    if reason == "chat-added" && chat_id == TARGET)
                {
                    failed_activation.set(true);
                    return Err("Synthetic fork activation listener failure".into());
                }
                Ok(())
            }
        }));
        let (status, _, body) = f.http("POST", "fork", fork_body()).await;

        assert_eq!(status, 500, "{body}");
        assert_eq!(body["error"], "Internal server error");
        assert!(failed_activation.get());
        assert!(
            announced.get(),
            "activation failed before the seeded child was registered"
        );
        assert_not_created(f);
        assert!(
            !target_directory.exists(),
            "failed activation left a target ledger on disk"
        );
        assert_eq!(f.rows(CHAT).unwrap(), source);
        let persisted: Value =
            garcon_js::json::from_slice(&std::fs::read(workspace.join("chats.json")).unwrap())
                .unwrap();
        assert!(persisted["sessions"].get(TARGET).is_none());
        assert!(persisted["sessions"].get(CHAT).is_some());
        let persisted: Value = garcon_js::json::from_slice(
            &std::fs::read(workspace.join("project-settings.json")).unwrap(),
        )
        .unwrap();
        assert!(
            !persisted["normalChatIds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == TARGET)
        );
    })
    .await;
}

#[tokio::test]
async fn tlv5_chat_row_03_forks_conversation_without_cli_rows_or_provider_errors() {
    use garcon_contract::cli_presentation::{
        CliBodyDisclosure, CliCustomStyle, CliPresentation, CliRowFormat,
    };
    use garcon_ledger::service::AppendChatRowInput;

    with_source(async |f| {
        f.publish("Synthetic answer before audit rows");
        for (id, presentation) in [
            ("info", CliPresentation::Info),
            ("notice", CliPresentation::Notice),
            ("error", CliPresentation::Error),
            (
                "custom",
                CliPresentation::Custom {
                    custom_style: CliCustomStyle {
                        light_accent: "#123456".into(),
                        dark_accent: "#abcdef".into(),
                    },
                },
            ),
        ] {
            f.with_writer(CHAT, || {
                f.ledger.append_chat_row(
                    CHAT,
                    AppendChatRowInput {
                        view_id: &f.view,
                        client_message_id: id,
                        presentation: &presentation,
                        format: CliRowFormat::Plain,
                        disclosure: CliBodyDisclosure::Expanded,
                        title: None,
                        content: "Synthetic audit content",
                    },
                )
            })
            .unwrap();
        }
        let producer = f.producer().unwrap();
        producer
            .sink()
            .publish(AgentProducerEvent::Rows {
                rows: vec![AgentProducedRow {
                    message: message("error", AT, "Synthetic provider failure"),
                    provider_meta: None,
                }],
            })
            .unwrap();
        producer.close().unwrap();
        f.publish("Synthetic answer after audit rows");
        let source = f.rows(CHAT).unwrap();
        assert_eq!(source.len(), 7);

        let (status, _, body) = f.http("POST", "fork", fork_body()).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["chat"]["lineage"]["ordinal"], 7);
        let frozen = f.rows(TARGET).unwrap();
        assert_eq!(
            frozen.iter().map(|row| &row.data).collect::<Vec<_>>(),
            [&source[0].data, &source[6].data]
        );
        assert_eq!(
            f.store
                .existing_current_view(TARGET)
                .unwrap()
                .unwrap()
                .content_start_ordinal,
            3
        );
        assert_eq!(f.rows(CHAT).unwrap(), source);
    })
    .await;
}

async fn with_forking(delay: Duration, check: impl AsyncFnOnce(&Fixture)) {
    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            provider.forking_enabled.set(true);
            provider.fork_delay.set(delay);
            let f = Fixture::open_using(true, provider).await;
            check(&f).await;
            f.close().await;
        })
        .await;
}

fn fork_body() -> Value {
    json!({"sourceChatId":CHAT,"chatId":TARGET})
}

pub(super) fn expected_source(
    controller: &Controller,
    chat: &str,
    view: &TranscriptViewId,
) -> Value {
    let source = controller.chats().registry().get_chat(chat).unwrap();
    json!({
        "agentId":source.agent_id,
        "agentOwnershipEpoch":source.agent_ownership_epoch,
        "transcriptViewId":view,
        "executorId":garcon_contract::executors::effective_executor_id(source.executor_id.as_deref()),
        "projectPath":source.project_path,
        "permissionMode":source.permission_mode,
        "model":source.model,
        "apiProviderId":source.api_provider_id.as_deref(),
        "modelEndpointId":source.model_endpoint_id.as_deref(),
        "modelProtocol":source.model_protocol,
        "providerRevision":source.api_provider_id.as_deref().map(|_| http_settings::PROFILE_REVISION),
    })
}

fn browser_fork_run_body(f: &Fixture) -> Value {
    let mut input = fork_run_body();
    input["expectedSource"] = expected_source(&f.controller, CHAT, &f.view);
    input
}

fn fork_run_body() -> Value {
    json!({"sourceChatId":CHAT,"chatId":TARGET,"clientRequestId":"fork-run-request",
        "clientMessageId":"fork-run-message","command":"Continue the synthetic fork",
    })
}

#[tokio::test]
async fn tlv5_l01_02_fork_looks_up_the_last_conversational_provider_anchor_within_the_cursor() {
    use garcon_ledger::service::TranscriptNoticeInput;

    with_forking(Duration::ZERO, async |f| {
        let producer = f.producer().unwrap();
        let anchor = json!({"nativeMessageId":"synthetic-anchor"});
        producer
            .sink()
            .publish(AgentProducerEvent::Rows {
                rows: vec![
                    AgentProducedRow {
                        message: message("assistant-message", AT, "Synthetic anchor"),
                        provider_meta: Some(anchor.clone().into()),
                    },
                    AgentProducedRow {
                        message: message("error", AT, "Synthetic provider failure"),
                        provider_meta: Some(json!({"nativeMessageId":"synthetic-error"}).into()),
                    },
                ],
            })
            .unwrap();
        producer.close().unwrap();
        let selected = f
            .with_writer(CHAT, || {
                f.ledger.append_notice(
                    CHAT,
                    &f.view,
                    TranscriptNoticeInput {
                        title: None,
                        content: "Synthetic presentation notice",
                        detail: None,
                        at: Some(AT),
                    },
                )
            })
            .unwrap();
        f.publish("Synthetic answer beyond the cursor");
        let source = f.rows(CHAT).unwrap();
        assert_eq!(source.last().unwrap().ordinal, selected.ordinal + 1);

        let (status, _, body) = f
            .http(
                "POST",
                "fork",
                json!({"sourceChatId":CHAT,"chatId":TARGET,"transcriptViewId":f.view.as_str(),
                    "upToOrdinal":selected.ordinal,"allowHandoffFork":true}),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["chat"]["lineage"]["ordinal"], selected.ordinal);
        let calls = f.provider.forks.borrow();
        let [request] = calls.as_slice() else {
            panic!("expected one native fork attempt, got {}", calls.len());
        };
        assert_eq!(
            request.provider_meta.as_ref().map(|meta| meta.as_value()),
            Some(&anchor)
        );
        assert_eq!(f.rows(CHAT).unwrap(), source);
    })
    .await;
}

async fn assert_malformed_consent(f: &Fixture, suffix: &str, mut input: Value) {
    input["allowHandoffFork"] = json!("yes");
    let (status, _, body) = f.http("POST", suffix, input).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["errorCode"], "VALIDATION_FAILED");
    assert!(
        body["error"].as_str().unwrap().contains("allowHandoffFork"),
        "{body}"
    );
    assert!(f.provider.forks.borrow().is_empty());
    assert_not_created(f);
}

#[tokio::test]
async fn post_fork_carries_handoff_fork_consent_and_rejects_a_non_boolean() {
    with_forking(Duration::ZERO, async |f| {
        assert_malformed_consent(f, "fork", fork_body()).await;
        let (status, _, body) = f.http("POST", "fork", fork_body()).await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["errorCode"], "TRANSCRIPT_NOT_YET_PERSISTED");
        assert_not_created(f);
        let mut consent = fork_body();
        consent["allowHandoffFork"] = json!(true);
        let (status, _, body) = f.http("POST", "fork", consent).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["chat"]["id"], TARGET);
        assert_eq!(f.provider.forks.borrow().len(), 2);
        assert!(f.controller.chats().registry().has_chat(TARGET));
    })
    .await;
}

#[tokio::test]
async fn post_fork_run_carries_handoff_fork_consent_and_rejects_a_non_boolean() {
    with_forking(Duration::ZERO, async |f| {
        assert_malformed_consent(f, "fork-run", browser_fork_run_body(f)).await;
        let (status, _, body) = f.http("POST", "fork-run", browser_fork_run_body(f)).await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["errorCode"], "TRANSCRIPT_NOT_YET_PERSISTED");
        assert_not_created(f);
        let mut consent = browser_fork_run_body(f);
        consent["clientRequestId"] = json!("fork-run-consent");
        consent["allowHandoffFork"] = json!(true);
        let (status, _, body) = f.http("POST", "fork-run", consent).await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["chatId"], TARGET);
        assert_eq!(f.provider.forks.borrow().len(), 2);
        assert!(f.controller.chats().registry().has_chat(TARGET));
    })
    .await;
}

#[tokio::test]
async fn post_fork_disables_the_bun_idle_timeout_and_preserves_retryable_refusals() {
    with_forking(Duration::from_millis(4_500),async |f| {
        let (status, _, body) = f.http("POST","fork",fork_body()).await;
        assert_eq!(status,409,"{body}");
        assert_eq!(body,json!({"success":false,"errorCode":"TRANSCRIPT_NOT_YET_PERSISTED",
            "error":"The native fork is not materialized yet. Try again shortly or confirm a handoff fork.",
            "retryable":true,
        }));
        assert_eq!(f.provider.forks.borrow().len(),1);
        assert_not_created(f);
    }).await;
}

#[tokio::test]
async fn post_fork_run_disables_the_bun_idle_timeout_forks_once_and_schedules_the_target_turn() {
    const FORK_DELAY: Duration = Duration::from_millis(4_500);
    const IO_HANG_GUARD: Duration = Duration::from_secs(30);

    with_forking(FORK_DELAY, async |f| {
        let (entered, wait) = oneshot::channel();
        f.provider.start.set(Some(entered));
        let mut input = browser_fork_run_body(f);
        input["allowHandoffFork"] = json!(true);
        let (status, body) = measured_fork_run(
            f,
            "first request",
            input.clone(),
            FORK_DELAY + IO_HANG_GUARD,
        )
        .await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["commandType"], "fork-run");
        assert_eq!(body["chatId"], TARGET);
        assert_eq!(body["chat"]["id"], TARGET);
        assert_eq!(body["chat"]["orderGroup"], "normal");
        let started = Instant::now();
        let launch = timeout(WAIT, wait).await;
        let _ = writeln!(
            std::io::stderr().lock(),
            "fork-run launch wait after reply: {:?}, received={}",
            started.elapsed(),
            matches!(&launch, Ok(Ok(_))),
        );
        let launch = launch.unwrap().unwrap();
        assert_eq!(launch.chat, TARGET);
        assert_eq!(body["turnId"], launch.run.as_str());
        let (status, duplicate) = measured_fork_run(f, "duplicate", input, IO_HANG_GUARD).await;
        assert_eq!(status, 202, "{duplicate}");
        assert_eq!(duplicate["status"], "duplicate");
        assert_eq!(duplicate["turnId"], launch.run.as_str());
        assert_eq!(f.provider.forks.borrow().len(), 1);
        assert_eq!(f.provider.start_count.get(), 1);
    })
    .await;
}

async fn measured_fork_run(
    f: &Fixture,
    phase: &str,
    input: Value,
    watchdog: Duration,
) -> (u16, Value) {
    let started = Instant::now();
    let reply =
        http_runs::request_with_watchdog(&f.controller, "POST", "fork-run", input, watchdog).await;
    let _ = writeln!(
        std::io::stderr().lock(),
        "fork-run {phase}: {:?}, status={:?}",
        started.elapsed(),
        reply.as_ref().map(|(status, _, _)| status),
    );
    let (status, _, body) = reply.expect("fork-run HTTP exchange did not finish");
    (status, body)
}

#[tokio::test]
async fn post_fork_run_copies_committed_source_rows_while_the_source_is_running() {
    with_forking(Duration::ZERO, async |f| {
        f.publish("Synthetic committed source row");
        let (_, release) = http_queue::start_held_run(f).await;
        let mut input = browser_fork_run_body(f);
        input["allowHandoffFork"] = json!(true);
        let (status, _, body) = f.http("POST", "fork-run", input).await;
        assert_eq!(status, 202, "{body}");
        assert_eq!(body["chatId"], TARGET);
        assert!(f.execution().owns_execution(CHAT));
        let view = f.store.existing_current_view(TARGET).unwrap().unwrap();
        let rows = f.rows(TARGET).unwrap();
        let frozen = rows
            .into_iter()
            .take_while(|row| row.ordinal < view.content_start_ordinal)
            .collect::<Vec<_>>();
        let messages = ledger_rows_to_transcript_messages(TARGET, &frozen);
        assert!(messages.iter().any(
            |message| matches!(&message.message,ChatMessage::Assistant(message)
            if message.content == "Synthetic committed source row")
        ));
        assert_eq!(f.provider.forks.borrow().len(), 1);
        release.send(()).unwrap();
    })
    .await;
}

#[tokio::test]
async fn post_fork_run_reply_is_built_before_its_run_publishes_the_session_fact() {
    with_forking(Duration::ZERO, async |f| {
        let (committed, session) = oneshot::channel();
        let committed = Cell::new(Some(committed));
        let _session_commit = f.ledger.subscribe_session_committed(Rc::new(move |event| {
            if event.chat_id == TARGET
                && let Some(committed) = committed.take()
            {
                let _ = committed.send(());
            }
            Ok(())
        }));
        let mut input = browser_fork_run_body(f);
        input["allowHandoffFork"] = json!(true);
        let (status, _, accepted) = f.http("POST", "fork-run", input.clone()).await;
        assert_eq!(status, 202, "{accepted}");
        assert_eq!(accepted["status"], "accepted", "{accepted}");
        let turn = accepted["turnId"].as_str().unwrap();
        assert_eq!(
            accepted["chat"]["canReloadFromNativeHistory"], false,
            "{accepted}"
        );
        timeout(WAIT, session)
            .await
            .expect("fork-run did not commit the target session")
            .unwrap();
        let (status, _, duplicate) = f.http("POST", "fork-run", input).await;
        assert_eq!(status, 202, "{duplicate}");
        assert_eq!(duplicate["status"], "duplicate", "{duplicate}");
        assert_eq!(duplicate["turnId"], turn);
        assert_eq!(
            duplicate["chat"]["canReloadFromNativeHistory"], true,
            "{duplicate}"
        );
        assert_eq!(f.provider.start_count.get(), 1);
    })
    .await;
}

mod request_boundaries;

#[tokio::test]
async fn native_fork_activation_failure_preserves_registered_history() {
    use garcon_base::json_file_store::testing::hold_rename;
    use garcon_stores::settings::SettingsChange;

    for route in ["fork", "fork-run"] {
        for (file, saved, retained) in [
            ("agent-ownership-journal.json", 0, true),
            ("agent-ownership-journal.json", 1, false),
            ("project-settings.json", 0, false),
        ] {
            let provider = Rc::new(Provider::default());
            provider.forking_enabled.set(true);
            let release = Rc::new(http_start::HeldRelease::default());
            provider.native_sessions.replace(Some(release.clone()));
            LocalSet::new()
                .run_until(async {
                    let fixture = Fixture::open_using(true, provider).await;
                    let f = &fixture;
                    f.publish("Synthetic fork source row");
                    let workspace = f._root.path().join("workspace");
                    let history = workspace.join("child.jsonl");
                    f.provider.fork_history.replace(Some(history.clone()));
                    let settings = &f.controller.chats().execution.start_commands.settings;
                    let path = workspace.join(file);
                    let (send, receive) = oneshot::channel();
                    let send = Cell::new(Some(send));
                    let listener = settings.on_change(Rc::new(move |change| {
                        if matches!(change, SettingsChange::List { reason, chat_id }
                        if reason == "chat-added" && chat_id == TARGET)
                            && let Some(send) = send.take()
                        {
                            assert!(send.send(hold_rename(&path, saved)).is_ok());
                            return Err("Synthetic activation failure".into());
                        }
                        Ok(())
                    }));
                    let rejected = Cell::new(false);
                    let faults = async {
                        let Ok(mut gate) = receive.await else { return };
                        loop {
                            assert!(gate.entered.await.is_ok());
                            let next = hold_rename(&workspace.join(file), 0);
                            rejected.set(true);
                            assert!(
                                gate.release
                                    .send(Err(std::io::Error::other("Synthetic write failure")))
                                    .is_ok()
                            );
                            gate = next;
                        }
                    };
                    let input = if route == "fork" {
                        fork_body()
                    } else {
                        browser_fork_run_body(f)
                    };
                    let (status, _, body) = tokio::select! {
                        response = f.http("POST", route, input.clone()) => response,
                        () = faults => (0, String::new(), Value::Null),
                    };
                    drop(listener);
                    assert_eq!(status, 500, "{body}");
                    assert!(rejected.get());
                    assert_eq!(f.controller.chats().registry().has_chat(TARGET), retained);
                    assert_eq!(history.is_file(), retained);
                    assert_eq!(
                        workspace.join("transcript-ledgers").join(TARGET).exists(),
                        retained
                    );
                    if retained {
                        let (send, resumed) = oneshot::channel();
                        f.provider.before_resume.set(Some(Box::new(move |_| {
                            let _ = send.send(std::fs::read_to_string(history));
                        })));
                        let view = f.watermark(TARGET).map(|watermark| watermark.view_id);
                        assert!(view.is_ok());
                        let input = json!({
                            "chatId": TARGET,
                            "transcriptViewId": view.ok(),
                            "command": "Continue retained fork",
                            "clientRequestId": "retained-request",
                            "clientMessageId": "retained-message",
                        });
                        let (status, _, body) = f.http("POST", "run", input).await;
                        assert_eq!(status, 202, "{body}");
                        assert!(matches!(
                            timeout(WAIT, resumed).await,
                            Ok(Ok(Ok(contents))) if contents == "synthetic child history"
                        ));
                    } else if saved == 0 {
                        assert_not_created(f);
                        assert!(timeout(WAIT, release.entered.notified()).await.is_ok());
                        let ownership = &f.controller.chats().ownership;
                        assert!(ownership.has_pending(TARGET));
                        release.proceed.notify_one();
                        ownership.wait_for_provider_cleanup().await;
                        let (status, _, body) = f.http("POST", route, input).await;
                        assert!((200..300).contains(&status), "{body}");
                    }
                    fixture.close().await;
                })
                .await;
        }
    }
}
