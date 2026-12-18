use garcon_contract::scheduled_prompts::{
    ScheduleForChatFirstRun, ScheduleForChatRequest, ScheduledPromptBusyBehavior,
};
use garcon_js::{
    Clock,
    clock::{ManualClock, SystemClock, to_iso_string},
};

use super::*;
use crate::server::{ControllerResources, bind_listener};

#[tokio::test]
async fn new_chat_schedule_rejects_persistent_for_a_literal_routed_model_without_saving() {
    use super::http_runs::request_json_at;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(false, http_settings::persistent_provider()).await;
            let route = "/scheduled-prompts";
            let (status, before) = request_json_at(&f.controller, "GET", route, &Value::Null).await;
            assert_eq!(status, 200, "{before}");
            let fire_at = (SystemClock.now_ms().div_euclid(60_000) + 60) * 60_000;
            let mut definition = json!({
                "schedule":{"type":"once","runAtUtc":to_iso_string(fire_at).unwrap()},
                "target":{
                    "type":"new-chat","agentId":AGENT,"projectPath":f._root.path(),
                    "model":http_settings::LITERAL_ASTRA,"apiProviderId":http_settings::PROFILE,
                    "modelEndpointId":http_settings::ENDPOINT,"modelProtocol":"openai-compatible",
                    "permissionMode":"default","thinkingMode":"persistent",
                    "agentSettingsById":{(AGENT):settings()},"preambleChoice":{"mode":"defaults"},
                },
                "prompt":"Synthetic new chat schedule",
            });
            let create = |definition: &Value| json!({
                "expectedRevision":before["revision"],"scheduledPrompt":definition,
            });
            let (status, rejected) = request_json_at(&f.controller, "POST", route, &create(&definition)).await;
            assert_eq!(status, 422, "{rejected}");
            assert_eq!(rejected["errorCode"], "VALIDATION_FAILED");
            assert_eq!(
                request_json_at(&f.controller, "GET", route, &Value::Null).await,
                (200, before.clone())
            );
            definition["target"]["model"] = json!(http_settings::ASTRA_ALIAS);
            let (status, saved) = request_json_at(&f.controller, "POST", route, &create(&definition)).await;
            assert_eq!(status, 201, "{saved}");
            assert_eq!(saved["scheduledPrompt"]["target"]["model"], http_settings::ASTRA_ALIAS);
            let file = f._root.path().join("workspace/scheduled-prompts.json");
            let saved_bytes = tokio::fs::read(&file).await.unwrap();
            definition["target"]["model"] = json!(http_settings::LITERAL_ASTRA);
            let (status, rejected) = request_json_at(&f.controller, "PUT", route, &json!({
                "id":saved["scheduledPrompt"]["id"],"expectedRevision":saved["snapshot"]["revision"],
                "scheduledPrompt":definition,
            })).await;
            assert_eq!(status, 422, "{rejected}");
            assert_eq!(rejected["errorCode"], "VALIDATION_FAILED");
            assert_eq!(
                request_json_at(&f.controller, "GET", route, &Value::Null).await,
                (200, saved["snapshot"].clone())
            );
            assert_eq!(tokio::fs::read(file).await.unwrap(), saved_bytes);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn new_chat_schedule_refuses_a_model_its_endpoint_does_not_expose_with_the_selection_reply() {
    use super::http_runs::{request_json_at, request_response_at};

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(false, http_settings::persistent_provider()).await;
            let route = "/scheduled-prompts";
            let (status, before) = request_json_at(&f.controller, "GET", route, &Value::Null).await;
            assert_eq!(status, 200, "{before}");
            let fire_at = (SystemClock.now_ms().div_euclid(60_000) + 60) * 60_000;
            let create = json!({
                "expectedRevision":before["revision"],
                "scheduledPrompt":{
                    "schedule":{"type":"once","runAtUtc":to_iso_string(fire_at).unwrap()},
                    "target":{
                        "type":"new-chat","agentId":AGENT,"projectPath":f._root.path(),
                        "model":"unexposed-model","apiProviderId":http_settings::PROFILE,
                        "modelEndpointId":http_settings::ENDPOINT,"modelProtocol":"openai-compatible",
                        "permissionMode":"default","thinkingMode":"persistent",
                        "agentSettingsById":{(AGENT):settings()},"preambleChoice":{"mode":"defaults"},
                    },
                    "prompt":"Synthetic refused schedule",
                },
            });
            let (status, _, body) = request_response_at(
                &f.controller,
                "POST",
                "/fixture/api/v1/scheduled-prompts",
                &create.to_string(),
            )
            .await;
            assert_eq!(
                (status, body.as_str()),
                (
                    422,
                    r#"{"success":false,"error":"Model is not exposed by endpoint fixture_endpoint: unexposed-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
                )
            );
            assert_eq!(
                request_json_at(&f.controller, "GET", route, &Value::Null).await,
                (200, before)
            );
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn existing_chat_schedule_rejects_incompatible_saved_effort_before_admitting_input() {
    use garcon_chats::store::ChatRegistryPatch;
    use garcon_contract::{chat_modes::ThinkingMode, error_codes::ErrorCode};
    use garcon_execution::{
        command_ledger::command_ledger_key,
        scheduled_prompts::dispatcher::{ScheduledExistingChatInput, ScheduledPromptCommands},
    };
    use garcon_interface::domain_error::as_domain_error;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            f.controller
                .chats()
                .registry()
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        thinking_mode: Some(ThinkingMode::Persistent),
                        ..Default::default()
                    },
                )
                .unwrap();
            let before = f.rows(CHAT).unwrap();
            let error = f
                .controller
                .chats()
                .scheduled_prompt_commands()
                .submit_scheduled_existing_chat(ScheduledExistingChatInput {
                    chat_id: CHAT.into(),
                    transcript_view_id: Some(f.view.to_string()),
                    command: "Synthetic scheduled follow-up".into(),
                    busy_behavior: ScheduledPromptBusyBehavior::Skip,
                    expected_selection: None,
                    workflow_grant: None,
                    client_request_id: "scheduled-persistent-request".into(),
                    client_message_id: "scheduled-persistent-message".into(),
                })
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::VALIDATION_FAILED
            );
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            assert!(
                ledger
                    .get_record(&command_ledger_key(
                        "agent-run",
                        CHAT,
                        "scheduled-persistent-request"
                    ))
                    .await
                    .is_none()
            );
            assert_eq!(f.rows(CHAT).unwrap(), before);
            assert!(f.provider.resumed.borrow().is_empty());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn installs_terminal_consumers_before_scheduled_producers_start() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let fire_at = (SystemClock.now_ms().div_euclid(60_000) + 2) * 60_000;
            let scheduled = fixture
                .controller
                .resources
                .scheduled
                .as_ref()
                .unwrap()
                .script_scheduler()
                .schedule_for_chat_checked(
                    &ScheduleForChatRequest {
                        chat_id: CHAT.into(),
                        first_run: ScheduleForChatFirstRun::At {
                            at_utc: to_iso_string(fire_at).unwrap(),
                        },
                        interval_minutes: None,
                        end_at_utc: None,
                        busy_behavior: ScheduledPromptBusyBehavior::Queue,
                        prompt: "Synthetic startup schedule".into(),
                    },
                    None,
                    || Ok(()),
                )
                .await;
            assert!(scheduled.is_ok(), "startup schedule fixture must be saved");

            let Fixture {
                controller,
                provider,
                _root: root,
                ..
            } = fixture;
            controller.shutdown().await.unwrap();

            let mut config = config(root.path());
            config.auth_disabled = true;
            let base = root.path().to_str().unwrap().to_owned();
            config.project_base_path = base.clone();
            let store = Rc::new(
                TranscriptLedgerStore::new_managed(
                    &PathBuf::from(&config.workspace_dir)
                        .join("transcript-ledgers")
                        .to_string_lossy(),
                    Default::default(),
                )
                .unwrap(),
            );
            let local = Rc::new(Local::new(base, &provider));
            let clock = Rc::new(ManualClock::new(fire_at - 1));
            let (resumed, launch) = oneshot::channel();
            provider.before_resume.set(Some(Box::new(move |request| {
                assert_eq!(request.prompt, "Synthetic startup schedule");
                resumed.send(request.context.run_id.clone()).unwrap();
            })));
            let turn = Rc::new(RefCell::new(None));
            let observed = turn.clone();
            let mut resources = ControllerResources::default();
            resources.test.clock.replace(clock.clone());
            let controller = Controller::start_with_resources(
                config,
                async move |_| {
                    Ok(Some(
                        local as Rc<dyn garcon_interface::execution_runtime::ExecutionRuntimeApi>,
                    ))
                },
                resources,
                Rc::new(garcon_base::log::create_logger("server")),
                async move |config| {
                    clock.set(fire_at);
                    let run = timeout(WAIT, launch).await??;
                    timeout(WAIT, async {
                        loop {
                            let rows = store
                                .with_pin_for_test(CHAT, |pinned| pinned.current_rows(CHAT))
                                .await
                                .unwrap();
                            if rows.iter().any(|row| {
                                matches!(
                                    &row.data,
                                    LedgerRowData::RunEnded {
                                        outcome: RunOutcome::Finished,
                                        ..
                                    }
                                )
                            }) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    })
                    .await?;
                    store.close_for_test().await?;
                    observed.replace(Some(run));
                    bind_listener(config).await
                },
            )
            .await
            .unwrap();

            let turn = turn.take().unwrap();
            let ledger = &controller.chats().execution.runtime.command_ledger;
            let receipt = timeout(WAIT, async {
                loop {
                    if let Some(record) = ledger.get_turn_record(CHAT, &turn).await
                        && record.status == CommandLedgerStatus::Finished
                    {
                        break record;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the scheduled terminal must settle its real command receipt");
            assert_eq!(receipt.turn_id.as_deref(), Some(turn.as_str()));
            controller.shutdown().await.unwrap();
        })
        .await;
}
