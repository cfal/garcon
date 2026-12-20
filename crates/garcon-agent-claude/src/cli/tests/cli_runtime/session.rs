use std::cell::{Cell, RefCell};
use std::time::Duration;

use garcon_contract::chat_modes::{ClaudeThinkingMode, PermissionMode, ThinkingMode};
use garcon_interface::{
    errors::{AgentIntegrationError, AgentIntegrationErrorCode},
    execution::AgentExecutionAdmission,
    resources::ExecutorResult,
};
use indexmap::IndexMap;
use tokio::{sync::oneshot, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::*;

const AUTO_COMPACT: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";

fn argument<'a>(arguments: &'a [String], flag: &str) -> &'a str {
    let index = arguments
        .iter()
        .position(|argument| argument == flag)
        .unwrap_or_else(|| panic!("no {flag} in {arguments:?}"));
    &arguments[index + 1]
}

fn control_requests(fake: &FakeClaude) -> Vec<serde_json::Value> {
    fake.writes()
        .into_iter()
        .filter(|message| message["type"] == "control_request")
        .map(|message| message["request"].clone())
        .collect()
}

async fn refusal(runtime: &ClaudeCli, chat_id: &str) -> (AgentIntegrationErrorCode, String) {
    let mut update = path_update();
    update.chat_id = chat_id.to_owned();
    let error = runtime
        .prepare_claude_project_path_update(update)
        .await
        .unwrap_err();
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    (error.code, error.message.clone())
}

async fn advance_retirement() {
    for grace in [PROCESS_EXIT_GRACE, PROCESS_EXIT_TERM] {
        tokio::time::advance(grace).await;
        tokio::task::yield_now().await;
    }
}

fn prepare(runtime: &Rc<ClaudeCli>) -> JoinHandle<ExecutorResult<()>> {
    let runtime = runtime.clone();
    let update = path_update();
    tokio::task::spawn_local(
        async move { runtime.prepare_claude_project_path_update(update).await },
    )
}

fn stubborn() -> Rc<FakeClaude> {
    FakeClaude::new()
        .holding_exit()
        .killing_with(|signal| (signal == ClaudeProcessSignal::Sigkill).then_some(137))
}

#[tokio::test(start_paused = true)]
async fn preserves_existing_resume_options_when_the_caller_omits_unchanged_fields() {
    let fixture = fixture();
    let mut request = start_request(SESSION, quiet());
    request.execution.permission_mode = PermissionMode::AcceptEdits;
    request.execution.thinking_mode = ThinkingMode::Medium;
    request.execution.claude_thinking_mode = Some(ClaudeThinkingMode::Off);
    request.execution.env_overrides =
        Some(IndexMap::from([("SYNTHETIC_ENV".into(), "kept".into())]));
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        assert_eq!(fixture.spawner.count(), 1);

        let mut request = resume_request(SESSION, quiet());
        request.execution.command = "continue".into();
        request.execution.permission_mode = PermissionMode::AcceptEdits;
        request.execution.thinking_mode = ThinkingMode::Medium;
        let resumed = resume(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        resumed.await.unwrap().unwrap();
        assert!(fixture.fake.kill_signals().is_empty());
        assert_eq!(fixture.spawner.count(), 1);
        let session = fixture.runtime.session(SESSION).unwrap();
        assert_eq!(
            session.current_claude_thinking_mode(),
            ClaudeThinkingMode::Off
        );
        assert_eq!(
            session.options().env_overrides.as_ref().unwrap()["SYNTHETIC_ENV"],
            "kept"
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn updates_the_model_through_the_control_protocol_without_restarting() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);

        let mut request = resume_request(SESSION, quiet());
        request.execution.command = "switch model".into();
        request.execution.model = "opus".into();
        let resumed = resume(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        resumed.await.unwrap().unwrap();
        assert!(
            control_requests(&fixture.fake)
                .contains(&json!({"subtype": "set_model", "model": "opus"}))
        );
        assert_eq!(fixture.spawner.count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn resumes_the_same_session_when_adding_or_removing_a_context_cap_s_s() {
    for (from, to, wire_model, cap) in [
        ("custom", "custom[922k]", "custom[1m]", Some("922k")),
        ("custom[922k]", "custom", "custom", None),
        ("custom[922k]", "custom[1m]", "custom[1m]", None),
    ] {
        let spawner = Spawner::shared();
        let first = FakeClaude::new();
        let second = FakeClaude::new();
        spawner.then(first.clone()).then(second.clone());
        let runtime = runtime(Rc::new(Recorder::default()));
        run(spawner.clone(), async {
            let mut request = start_request(SESSION, quiet());
            request.execution.model = from.into();
            request.execution.env_overrides = Some(IndexMap::from([(
                AUTO_COMPACT.to_owned(),
                "700000".to_owned(),
            )]));
            let turn = start(&runtime, request);
            enqueue_result(&first).await;
            turn.await.unwrap().unwrap();

            let mut request = resume_request(SESSION, quiet());
            request.execution.model = to.into();
            let resumed = resume(&runtime, request);
            enqueue_result(&second).await;
            resumed.await.unwrap().unwrap();

            assert_eq!(first.end_count(), 1);
            assert_eq!(spawner.count(), 2);
            let arguments = spawner.arguments(1);
            assert!(arguments.contains(&"--resume=expected-session".to_owned()));
            assert_eq!(argument(&arguments, "--model"), wire_model);
            let environment = spawner.environment(1);
            match cap {
                Some(cap) => {
                    assert_eq!(argument(&arguments, "--autocompact"), cap);
                    assert!(environment.get(AUTO_COMPACT).is_none());
                }
                None => {
                    assert!(!arguments.contains(&"--autocompact".to_owned()));
                    assert_eq!(environment[AUTO_COMPACT], "700000");
                }
            }
            runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn verifies_numeric_cap_changes_before_sending_a_prompt_and_remembers_the_updated_selection()
{
    let spawner = Spawner::shared();
    let model = Rc::new(RefCell::new(String::from("first[1m]")));
    let cap = Rc::new(RefCell::new(String::from("922000")));
    let fake = FakeClaude::new().with_controls({
        let model = model.clone();
        let cap = cap.clone();
        move |request, written| {
            let mut response = json!({});
            match request["subtype"].as_str() {
                Some("get_settings") => response = json!({"sources":[{"source":"flagSettings","settings":{"env":{"KEEP":"value"}}}]}),
                Some("apply_flag_settings") => {
                    assert_eq!(request["settings"]["env"]["KEEP"], "value");
                    *cap.borrow_mut() = request["settings"]["env"][AUTO_COMPACT].as_str().unwrap().to_owned();
                }
                Some("set_model") => *model.borrow_mut() = request["model"].as_str().unwrap().to_owned(),
                Some("get_context_usage") => {
                    assert_eq!(written, if *cap.borrow() == "850000" { 1 } else { 2 });
                    response = json!({"model": *model.borrow(), "rawMaxTokens": cap.borrow().parse::<f64>().unwrap(), "autocompactSource":"env"});
                }
                _ => {}
            }
            Some(json!({"subtype":"success","response":response}))
        }
    });
    spawner.always(fake.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let mut request = start_request(SESSION, quiet());
        request.execution.model = "first[922k]".into();
        let turn = start(&runtime, request);
        enqueue_result(&fake).await;
        turn.await.unwrap().unwrap();
        for next in ["second[850k]", "second[950k]"] {
            let mut request = resume_request(SESSION, quiet());
            request.execution.model = next.into();
            let resumed = resume(&runtime, request);
            enqueue_result(&fake).await;
            resumed.await.unwrap().unwrap();
        }

        let controls_before = control_requests(&fake).len();
        let mut request = resume_request(SESSION, quiet());
        request.execution.command = "continue".into();
        request.execution.model = runtime.session(SESSION).unwrap().current_model();
        assert_eq!(request.execution.model, "second[950k]");
        let continued = resume(&runtime, request);
        enqueue_result(&fake).await;
        continued.await.unwrap().unwrap();
        assert_eq!(control_requests(&fake).len(), controls_before);
        assert_eq!(
            control_requests(&fake)
                .into_iter()
                .filter(|request| request["subtype"] == "set_model")
                .collect::<Vec<_>>(),
            [json!({"subtype": "set_model", "model": "second[1m]"})]
        );
        assert_eq!(spawner.count(), 1);
        assert_eq!(fake.end_count(), 0);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retires_and_resumes_before_delivering_the_prompt_after_a_failed_context_update_s() {
    for failure in [
        "get_settings",
        "apply_flag_settings",
        "set_model",
        "get_context_usage",
        "verification",
    ] {
        let spawner = Spawner::shared();
        let first = FakeClaude::new().with_controls(move |request, _| {
            if request["subtype"] == failure {
                Some(json!({"subtype": "error", "error": "synthetic-private-credential"}))
            } else {
                Some(json!({"subtype": "success", "response": {"sources": []}}))
            }
        });
        let second = FakeClaude::new();
        spawner.then(first.clone()).then(second.clone());
        let logger = Rc::new(Recorder::default());
        let runtime = runtime(logger.clone());
        run(spawner.clone(), async {
            let mut request = start_request(SESSION, quiet());
            request.execution.model = "first[922k]".into();
            let turn = start(&runtime, request);
            enqueue_result(&first).await;
            turn.await.unwrap().unwrap();

            let mut request = resume_request(SESSION, quiet());
            request.execution.model = "second[850k]".into();
            request.execution.command = "next prompt".into();
            let resumed = resume(&runtime, request);
            enqueue_result(&second).await;
            resumed.await.unwrap().unwrap();

            assert_eq!(first.end_count(), 1);
            assert_eq!(first.user_messages().len(), 1);
            let requests = second.writes();
            assert_eq!(
                requests
                    .iter()
                    .filter(|request| request["type"] == "user")
                    .count(),
                1
            );
            assert!(
                !requests
                    .iter()
                    .any(|request| request["request"]["subtype"] == "apply_flag_settings")
            );
            let arguments = spawner.arguments(1);
            assert!(arguments.contains(&"--resume=expected-session".to_owned()));
            assert_eq!(argument(&arguments, "--model"), "second[1m]");
            assert_eq!(argument(&arguments, "--autocompact"), "850k");
            assert!(
                !logger
                    .at("warn")
                    .iter()
                    .any(|(_, fields)| fields.to_string().contains("synthetic-private-credential"))
            );
            assert_eq!(spawner.count(), 2);
            runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn rejects_concurrent_cap_changes_without_retiring_the_winning_resume_process() {
    let spawner = Spawner::shared();
    let settings_requests = Rc::new(Cell::new(0));
    let first = FakeClaude::new().with_controls({
        let settings_requests = settings_requests.clone();
        move |request, _| {
            let mut response = json!({});
            match request["subtype"].as_str() {
                Some("get_settings") => {
                    settings_requests.set(settings_requests.get() + 1);
                    if settings_requests.get() == 2 {
                        return None;
                    }
                    response = json!({"sources": []});
                }
                Some("get_context_usage") => {
                    response = json!({"model": "second[1m]", "rawMaxTokens": 850000, "autocompactSource": "env"});
                }
                _ => {}
            }
            Some(json!({"subtype": "success", "response": response}))
        }
    });
    let second = FakeClaude::new();
    spawner.then(first.clone()).then(second.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let mut request = start_request(SESSION, quiet());
        request.execution.model = "first[922k]".into();
        let turn = start(&runtime, request);
        enqueue_result(&first).await;
        turn.await.unwrap().unwrap();

        let mut winning = resume_request(SESSION, quiet());
        winning.execution.model = "second[850k]".into();
        winning.execution.command = "winning prompt".into();
        let winning = resume(&runtime, winning);
        let mut competing = resume_request(SESSION, quiet());
        competing.execution.model = "second[850k]".into();
        competing.execution.command = "competing prompt".into();
        let competing = resume(&runtime, competing);
        until(|| first.user_messages().len() == 2).await;
        if let Some(held) = first
            .writes()
            .into_iter()
            .filter(|message| message["request"]["subtype"] == "get_settings")
            .nth(1)
        {
            first.push(json!({"type": "control_response", "response": {
                "request_id": held["request_id"], "subtype": "success", "response": {"sources": []},
            }}));
        }
        competing.await.unwrap().unwrap_err();
        assert_eq!(spawner.count(), 1);
        assert_eq!(settings_requests.get(), 1);
        assert_eq!(first.end_count(), 0);
        assert_eq!(first.user_messages().len(), 2);
        enqueue_result(&first).await;
        winning.await.unwrap().unwrap();

        let mut continued = resume_request(SESSION, quiet());
        continued.execution.model = "second[850k]".into();
        let continued = resume(&runtime, continued);
        enqueue_result(&first).await;
        continued.await.unwrap().unwrap();
        assert_eq!(spawner.count(), 1);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

struct Admission(CancellationToken);

#[async_trait::async_trait(?Send)]
impl AgentExecutionAdmission for Admission {
    fn signal(&self) -> &CancellationToken {
        &self.0
    }

    async fn mark_started(&self) -> ExecutorResult<()> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn handles_s_during_a_context_update_without_reusing_the_process() {
    for action in ["cancel", "shutdown", "exit"] {
        let spawner = Spawner::shared();
        let (pending, requested) = oneshot::channel();
        let pending = RefCell::new(Some(pending));
        let first =
            FakeClaude::new().with_controls(move |request, _| match request["subtype"].as_str() {
                Some("get_settings") => {
                    Some(json!({"subtype": "success", "response": {"sources": []}}))
                }
                Some("apply_flag_settings") => {
                    if let Some(pending) = pending.borrow_mut().take() {
                        let _ = pending.send(());
                    }
                    None
                }
                _ => Some(json!({"subtype": "success", "response": {}})),
            });
        let second = FakeClaude::new();
        spawner.then(first.clone()).then(second.clone());
        let runtime = runtime(Rc::new(Recorder::default()));
        run(spawner.clone(), async {
            let mut request = start_request(SESSION, quiet());
            request.execution.model = "first[922k]".into();
            let turn = start(&runtime, request);
            enqueue_result(&first).await;
            turn.await.unwrap().unwrap();

            let mut request = resume_request(SESSION, quiet());
            request.execution.model = "second[850k]".into();
            request.execution.execution_admission =
                Some(Rc::new(Admission(CancellationToken::new())));
            let token = request
                .execution
                .execution_admission
                .as_ref()
                .unwrap()
                .signal()
                .clone();
            let resumed = resume(&runtime, request);
            requested.await.unwrap();
            if action == "exit" {
                first.exit(1);
                enqueue_result(&second).await;
                resumed.await.unwrap().unwrap();
                assert_eq!(spawner.count(), 2);
            } else {
                if action == "shutdown" {
                    runtime.shutdown().await.unwrap();
                } else {
                    token.cancel();
                }
                resumed.await.unwrap().unwrap_err();
                assert_eq!(spawner.count(), 1);
            }
            assert_eq!(first.user_messages().len(), 1);
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn does_not_let_a_failed_context_update_revive_a_session_superseded_by_another_start() {
    let spawner = Spawner::shared();
    let (pending, requested) = oneshot::channel();
    let pending = RefCell::new(Some(pending));
    let first =
        FakeClaude::new().with_controls(move |request, _| match request["subtype"].as_str() {
            Some("get_settings") => {
                if let Some(pending) = pending.borrow_mut().take() {
                    let _ = pending.send(());
                }
                None
            }
            _ => Some(json!({"subtype": "success", "response": {}})),
        });
    let second = FakeClaude::new();
    spawner.then(first.clone()).then(second.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let mut request = start_request(SESSION, quiet());
        request.execution.model = "first[922k]".into();
        let turn = start(&runtime, request);
        enqueue_result(&first).await;
        turn.await.unwrap().unwrap();

        let mut request = resume_request(SESSION, quiet());
        request.execution.model = "second[850k]".into();
        let resumed = resume(&runtime, request);
        requested.await.unwrap();

        let mut request = start_request(SESSION, quiet());
        request.execution.model = "replacement[922k]".into();
        request.execution.command = "replacement".into();
        let replacement = start(&runtime, request);
        enqueue_result(&second).await;
        assert_eq!(replacement.await.unwrap().unwrap(), SESSION);

        resumed.await.unwrap().unwrap_err();
        assert_eq!(spawner.count(), 2);
        assert_eq!(
            argument(&spawner.arguments(1), "--model"),
            "replacement[1m]"
        );
        assert_eq!(first.user_messages().len(), 1);
        assert_eq!(second.user_messages().len(), 1);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn falls_back_after_a_context_control_timeout_without_submitting_to_the_stalled_process() {
    let spawner = Spawner::shared();
    let first = FakeClaude::new();
    let second = FakeClaude::new();
    spawner.then(first.clone()).then(second.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let mut request = start_request(SESSION, quiet());
        request.execution.model = "first[922k]".into();
        let turn = start(&runtime, request);
        enqueue_result(&first).await;
        turn.await.unwrap().unwrap();

        let mut request = resume_request(SESSION, quiet());
        request.execution.model = "second[850k]".into();
        let resumed = resume(&runtime, request);
        until(|| {
            control_requests(&first)
                .iter()
                .any(|request| request["subtype"] == "get_settings")
        })
        .await;
        tokio::time::advance(Duration::from_secs(10)).await;
        enqueue_result(&second).await;
        resumed.await.unwrap().unwrap();

        assert_eq!(first.end_count(), 1);
        assert_eq!(first.user_messages().len(), 1);
        assert_eq!(second.user_messages().len(), 1);
        assert_eq!(spawner.count(), 2);
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn uses_a_normalized_set_model_for_same_cap_changes_and_remembers_the_annotated_selection() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, quiet());
        request.execution.model = "first[922k]".into();
        let turn = start(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);

        fixture
            .runtime
            .set_internal_thinking_mode(SESSION, ThinkingMode::None);
        fixture
            .runtime
            .set_internal_claude_thinking_mode(SESSION, ClaudeThinkingMode::Auto);
        assert_eq!(fixture.fake.end_count(), 0);

        let mut request = resume_request(SESSION, quiet());
        request.execution.model = "second[922k]".into();
        let switched = resume(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        switched.await.unwrap().unwrap();

        let mut request = resume_request(SESSION, quiet());
        request.execution.command = "continue".into();
        request.execution.model = fixture.runtime.session(SESSION).unwrap().current_model();
        assert_eq!(request.execution.model, "second[922k]");
        let continued = resume(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        continued.await.unwrap().unwrap();

        assert_eq!(
            control_requests(&fixture.fake)
                .into_iter()
                .filter(|request| request["subtype"] == "set_model")
                .collect::<Vec<_>>(),
            [json!({"subtype": "set_model", "model": "second[1m]"})]
        );
        assert_eq!(fixture.spawner.count(), 1);
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn rejects_invalid_s_models_without_poisoning_subsequent_resumes() {
    for start_invalid in [true, false] {
        let fixture = fixture();
        let activated = Rc::new(Cell::new(false));
        run(fixture.spawner.clone(), async {
            let mut invalid = start_request(SESSION, quiet());
            invalid.execution.model = "custom[99k]".into();
            invalid.on_session_activated = Some(Rc::new({
                let activated = activated.clone();
                move || activated.set(true)
            }));
            let error = if start_invalid {
                start(&fixture.runtime, invalid).await.unwrap().unwrap_err()
            } else {
                let mut invalid = resume_request(SESSION, quiet());
                invalid.execution.model = "custom[99k]".into();
                resume(&fixture.runtime, invalid)
                    .await
                    .unwrap()
                    .unwrap_err()
            };
            assert!(error.to_string().contains("context suffix"), "{error}");
            assert!(!activated.get());
            assert_eq!(fixture.spawner.count(), 0);

            let mut request = resume_request(SESSION, quiet());
            request.execution.model = "custom[922k]".into();
            let resumed = resume(&fixture.runtime, request);
            enqueue_result(&fixture.fake).await;
            resumed.await.unwrap().unwrap();
            assert_eq!(fixture.spawner.count(), 1);
            fixture.runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn rejects_an_invalid_cap_before_changing_the_healthy_process_or_its_saved_options() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let mut request = start_request(SESSION, quiet());
        request.execution.model = "custom[922k]".into();
        let turn = start(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);

        let mut invalid = resume_request(SESSION, quiet());
        invalid.execution.model = "custom[99k]".into();
        assert!(
            resume(&fixture.runtime, invalid)
                .await
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("context suffix")
        );

        let session = fixture.runtime.session(SESSION).unwrap();
        assert_eq!(session.options().model, "custom[922k]");
        let mut request = resume_request(SESSION, quiet());
        request.execution.command = "continue".into();
        request.execution.model = "custom[922k]".into();
        let continued = resume(&fixture.runtime, request);
        enqueue_result(&fixture.fake).await;
        continued.await.unwrap().unwrap();
        assert_eq!(fixture.spawner.count(), 1);
        assert_eq!(fixture.fake.end_count(), 0);
        assert!(
            !control_requests(&fixture.fake)
                .iter()
                .any(|request| request["subtype"] == "set_model")
        );
        fixture.runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_the_previous_native_session_writer_before_restarting_for_j() {
    for change in 0..2 {
        let spawner = Spawner::shared();
        let first = FakeClaude::new().holding_exit();
        let second = FakeClaude::new();
        spawner.then(first.clone()).then(second.clone());
        let runtime = runtime(Rc::new(Recorder::default()));
        run(spawner.clone(), async {
            let turn = start(&runtime, start_request(SESSION, quiet()));
            enqueue_result(&first).await;
            turn.await.unwrap().unwrap();

            let mut request = resume_request(SESSION, quiet());
            request.execution.command = "restart after config change".into();
            match change {
                0 => request.execution.thinking_mode = ThinkingMode::High,
                _ => request.execution.model = "custom[922k]".into(),
            }
            let resumed = resume(&runtime, request);
            until(|| first.end_count() == 1).await;
            assert_eq!(first.end_count(), 1);
            assert_eq!(spawner.count(), 1);

            first.exit(0);
            enqueue_result(&second).await;
            resumed.await.unwrap().unwrap();
            assert_eq!(spawner.count(), 2);
            runtime.shutdown().await.unwrap();
        })
        .await;
    }
}

#[tokio::test(start_paused = true)]
async fn returns_typed_project_path_refusals_without_retiring_the_active_session() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        fixture.fake.wait_for_written_user_message().await;

        for (chat_id, message) in [
            ("other-chat", "Chat ID mismatch"),
            (
                CHAT_ID,
                "Cannot update project path while Claude is running",
            ),
        ] {
            assert_eq!(
                refusal(&fixture.runtime, chat_id).await,
                (AgentIntegrationErrorCode::SESSION_BUSY, message.to_owned())
            );
        }
        assert_eq!(fixture.fake.end_count(), 0);

        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        fixture
            .runtime
            .prepare_claude_project_path_update(path_update())
            .await
            .unwrap();
        assert_eq!(fixture.fake.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_the_idle_claude_process_to_exit_before_preparing_a_path_update() {
    let fixture = fixture();
    run(fixture.spawner.clone(), async {
        let turn = start(&fixture.runtime, start_request(SESSION, quiet()));
        enqueue_result(&fixture.fake).await;
        assert_eq!(turn.await.unwrap().unwrap(), SESSION);
        fixture
            .runtime
            .prepare_claude_project_path_update(path_update())
            .await
            .unwrap();
        assert_eq!(fixture.fake.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn force_kills_an_idle_process_that_ignores_graceful_termination() {
    let spawner = Spawner::shared();
    let stuck = stubborn();
    spawner.always(stuck.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&stuck).await;
        turn.await.unwrap().unwrap();

        let update = prepare(&runtime);
        tokio::task::yield_now().await;
        advance_retirement().await;
        update.await.unwrap().unwrap();
        assert_eq!(
            stuck.kill_signals(),
            [ClaudeProcessSignal::Sigterm, ClaudeProcessSignal::Sigkill]
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn keeps_repeated_releases_pending_until_the_retired_process_exits() {
    let spawner = Spawner::shared();
    let stuck = FakeClaude::new().holding_exit();
    spawner.always(stuck.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    let completed = Rc::new(RefCell::new(Vec::new()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&stuck).await;
        turn.await.unwrap().unwrap();

        let release = |label: &'static str| {
            let runtime = runtime.clone();
            let completed = completed.clone();
            tokio::task::spawn_local(async move {
                runtime
                    .release_session(CHAT_ID, Some(SESSION))
                    .await
                    .unwrap();
                completed.borrow_mut().push(label);
            })
        };
        let first = release("first");
        let second = release("second");
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(completed.borrow().is_empty());
        stuck.exit(0);
        first.await.unwrap();
        second.await.unwrap();
        assert_eq!(*completed.borrow(), ["first", "second"]);
        assert_eq!(stuck.end_count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_a_process_detached_by_a_thinking_mode_change() {
    let spawner = Spawner::shared();
    let stuck = stubborn();
    spawner.always(stuck.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&stuck).await;
        turn.await.unwrap().unwrap();

        runtime.set_internal_thinking_mode(SESSION, ThinkingMode::High);
        until(|| stuck.end_count() == 1).await;
        advance_retirement().await;
        runtime
            .prepare_claude_project_path_update(path_update())
            .await
            .unwrap();
        assert_eq!(
            stuck.kill_signals(),
            [ClaudeProcessSignal::Sigterm, ClaudeProcessSignal::Sigkill]
        );
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_a_process_detached_by_idle_session_eviction() {
    let spawner = Spawner::shared();
    let stuck = stubborn();
    spawner.always(stuck.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&stuck).await;
        turn.await.unwrap().unwrap();

        runtime.start_purge_timer();
        tokio::time::advance(Duration::from_secs(31 * 60)).await;
        until(|| stuck.end_count() == 1).await;
        advance_retirement().await;
        runtime
            .prepare_claude_project_path_update(path_update())
            .await
            .unwrap();
        assert_eq!(
            stuck.kill_signals(),
            [ClaudeProcessSignal::Sigterm, ClaudeProcessSignal::Sigkill]
        );
        runtime.idle_purger.stop();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_joins_an_evicted_process_even_after_retirement_expires() {
    let spawner = Spawner::shared();
    let child = FakeClaude::new().holding_exit().killing_with(|_| None);
    spawner.always(child.clone());
    let logger = Rc::new(Recorder::default());
    let runtime = runtime(logger.clone());
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&child).await;
        turn.await.unwrap().unwrap();

        runtime.start_purge_timer();
        tokio::time::advance(Duration::from_secs(31 * 60)).await;
        until(|| child.end_count() == 1).await;
        assert!(runtime.session(SESSION).is_none());
        advance_retirement().await;
        assert_eq!(
            child.kill_signals(),
            [ClaudeProcessSignal::Sigterm, ClaudeProcessSignal::Sigkill]
        );
        tokio::time::advance(crate::cli_process_transport::PROCESS_EXIT_KILL).await;
        until(|| {
            logger
                .at("error")
                .iter()
                .any(|(message, _)| message == "Claude idle process retirement failed")
        })
        .await;

        let mut shutdown = std::pin::pin!(runtime.shutdown());
        assert!(futures::poll!(&mut shutdown).is_pending());
        child.exit(0);
        shutdown.await.unwrap();
        assert_eq!(spawner.count(), 1);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_refuses_new_and_waiting_replacement_activations() {
    const HELD_SESSION: &str = "22222222-2222-4222-8222-222222222222";
    let spawner = Spawner::shared();
    let previous = FakeClaude::new().holding_exit();
    let held = FakeClaude::new().holding_exit();
    spawner.then(previous.clone()).then(held.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        for (id, child) in [(SESSION, &previous), (HELD_SESSION, &held)] {
            let turn = start(&runtime, start_request(id, quiet()));
            enqueue_result(child).await;
            turn.await.unwrap().unwrap();
        }
        let activations = Rc::new(Cell::new(0));
        let request = |id| {
            let mut request = start_request(id, quiet());
            let activations = activations.clone();
            request.on_session_activated = Some(Rc::new(move || {
                activations.set(activations.get() + 1);
            }));
            request
        };
        let mut replacement = std::pin::pin!(runtime.start_claude_cli_session(request(SESSION)));
        assert!(futures::poll!(&mut replacement).is_pending());
        until(|| previous.end_count() == 1).await;

        let mut shutdown = std::pin::pin!(runtime.shutdown());
        assert!(futures::poll!(&mut shutdown).is_pending());
        let current = runtime.session(HELD_SESSION).unwrap();
        let mut late = std::pin::pin!(runtime.start_claude_cli_session(request(HELD_SESSION)));
        let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut late) else {
            panic!("late start reached session registration");
        };
        assert_eq!(activations.get(), 0);
        assert_eq!(error.to_string(), "Claude runtime is shutting down");
        assert!(Rc::ptr_eq(
            &runtime.session(HELD_SESSION).unwrap(),
            &current
        ));

        previous.exit(0);
        let error = replacement.await.unwrap_err();
        assert_eq!(activations.get(), 0);
        assert_eq!(error.to_string(), "Claude runtime is shutting down");
        assert!(runtime.session(HELD_SESSION).is_some());
        held.exit(0);
        shutdown.await.unwrap();
        assert_eq!(spawner.count(), 2);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn drain_waits_for_other_children_and_reports_all_unconfirmed_exits() {
    use std::ffi::OsStr;

    use futures::FutureExt;

    use crate::cli_process_transport::{ClaudeSubprocess, override_subprocess_spawn};

    tokio::task::LocalSet::new()
        .run_until(async {
            let _spawn = override_subprocess_spawn(Rc::new(|options| {
                assert_eq!(options.arguments, ["--version"]);
                Ok(ClaudeSubprocess {
                    stdin: None,
                    stdout: None,
                    stderr: None,
                    exited: Box::pin(async { Err("synthetic version wait failure".into()) }),
                    pid: None,
                    kill: Rc::new(|_| Ok(())),
                })
            }));
            let runtime = runtime(Rc::new(Recorder::default()));
            assert!(
                runtime
                    .version_probe
                    .assert_compatible(OsStr::new("not-spawned"))
                    .await
                    .is_err()
            );
            for detail in [
                "synthetic first wait failure",
                "synthetic second wait failure",
            ] {
                let exit = Rc::new(
                    futures::future::ready(Err(detail.to_owned()))
                        .boxed_local()
                        .shared(),
                );
                runtime.retirements.track(SESSION, CHAT_ID, exit).unwrap();
            }
            let (child, status) = oneshot::channel();
            let held = Rc::new(
                async move { Ok(status.await.unwrap()) }
                    .boxed_local()
                    .shared(),
            );
            runtime.retirements.track(SESSION, CHAT_ID, held).unwrap();

            let mut drain = std::pin::pin!(runtime.shutdown());
            assert!(futures::poll!(&mut drain).is_pending());
            child.send(0).unwrap();
            let error = drain.await.unwrap_err().to_string();
            for observation in [
                "version probe: synthetic version wait failure",
                "session process: synthetic first wait failure",
                "session process: synthetic second wait failure",
            ] {
                assert!(error.contains(observation), "{error}");
            }
        })
        .await;
}

#[tokio::test(start_paused = true)]
async fn resume_waiting_for_initialization_cannot_register_after_shutdown() {
    use crate::runtime_state::ClaudeRunningSession;
    use std::ffi::OsStr;

    let spawner = Spawner::shared();
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        runtime
            .version_probe
            .assert_compatible(OsStr::new("not-spawned"))
            .await
            .unwrap();
        let request = resume_request(SESSION, quiet());
        let session = Rc::new(ClaudeRunningSession::new(
            request.execution.session_options(SESSION),
        ));
        session.begin_initialization();
        runtime.register_session(session);
        let mut resumed = std::pin::pin!(runtime.run_claude_turn(request));
        assert!(futures::poll!(&mut resumed).is_pending());

        runtime.shutdown().await.unwrap();
        assert!(runtime.session(SESSION).is_none());
        assert_eq!(
            resumed.await.unwrap_err().to_string(),
            "Claude runtime is shutting down"
        );
        assert!(
            runtime.session(SESSION).is_none(),
            "resume registered a session after shutdown"
        );
        assert_eq!(spawner.count(), 0);
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn waits_for_an_evicted_writer_before_recreating_the_native_session() {
    let spawner = Spawner::shared();
    let first = FakeClaude::new().holding_exit();
    let second = FakeClaude::new();
    spawner.then(first.clone()).then(second.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&first).await;
        turn.await.unwrap().unwrap();

        runtime.start_purge_timer();
        tokio::time::advance(Duration::from_secs(31 * 60)).await;
        let mut request = resume_request(SESSION, quiet());
        request.execution.command = "after eviction".into();
        let resumed = resume(&runtime, request);
        until(|| first.end_count() == 1).await;
        assert_eq!(first.end_count(), 1);
        assert_eq!(spawner.count(), 1);

        first.exit(0);
        enqueue_result(&second).await;
        resumed.await.unwrap().unwrap();
        assert_eq!(spawner.count(), 2);
        runtime.idle_purger.stop();
        runtime.shutdown().await.unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn blocks_retries_until_a_stuck_process_eventually_exits() {
    let spawner = Spawner::shared();
    let stuck = FakeClaude::new().holding_exit().killing_with(|_| None);
    spawner.always(stuck.clone());
    let runtime = runtime(Rc::new(Recorder::default()));
    run(spawner.clone(), async {
        let turn = start(&runtime, start_request(SESSION, quiet()));
        enqueue_result(&stuck).await;
        turn.await.unwrap().unwrap();

        let mut attempts = Vec::new();
        for _ in 0..2 {
            let attempt = prepare(&runtime);
            tokio::task::yield_now().await;
            advance_retirement().await;
            attempts.push(attempt);
        }
        for attempt in attempts {
            assert_eq!(
                attempt.await.unwrap().unwrap_err().to_string(),
                "Claude process did not exit after SIGKILL"
            );
        }
        assert_eq!(
            stuck.kill_signals(),
            [ClaudeProcessSignal::Sigterm, ClaudeProcessSignal::Sigkill]
        );

        stuck.exit(137);
        tokio::task::yield_now().await;
        prepare(&runtime).await.unwrap().unwrap();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn failed_bypass_resume_retires_the_child_before_a_default_turn() {
    for cancel in [true, false] {
        let spawner = Spawner::shared();
        let first = FakeClaude::new();
        let bypass = FakeClaude::new().with_controls(|_, _| None);
        let next = FakeClaude::new();
        spawner
            .then(first.clone())
            .then(bypass.clone())
            .then(next.clone());
        let runtime = runtime(Rc::new(Recorder::default()));
        run(spawner.clone(), async {
            let started = start(&runtime, start_request(SESSION, quiet()));
            enqueue_result(&first).await;
            started.await.unwrap().unwrap();

            let token = CancellationToken::new();
            let mut request = resume_request(SESSION, quiet());
            request.execution.permission_mode = PermissionMode::BypassPermissions;
            request.execution.execution_admission = Some(Rc::new(Admission(token.clone())));
            let resumed = resume(&runtime, request);
            until(|| !bypass.writes().is_empty()).await;
            let initialize = &bypass.writes()[0];
            assert_eq!(initialize["request"]["subtype"], "initialize");
            assert!(
                spawner
                    .arguments(1)
                    .iter()
                    .any(|arg| arg == "--dangerously-skip-permissions")
            );
            if cancel {
                token.cancel();
            }
            bypass.push(json!({"type":"control_response","response":{
                "request_id":initialize["request_id"],"subtype":"success","response":{"commands":[]}
            }}));
            if !cancel {
                until(|| bypass.writes().len() == 2).await;
                let change = &bypass.writes()[1];
                assert_eq!(change["request"]["subtype"], "set_permission_mode");
                bypass.push(json!({"type":"control_response","response":{
                    "request_id":change["request_id"],"subtype":"error","error":"denied"
                }}));
            }
            resumed.await.unwrap().unwrap_err();
            assert!(!runtime.session(SESSION).unwrap().has_process());
            let retried = resume(&runtime, resume_request(SESSION, quiet()));
            enqueue_result(&next).await;
            retried.await.unwrap().unwrap();
            assert!(bypass.user_messages().is_empty());
            assert!(
                !spawner
                    .arguments(2)
                    .iter()
                    .any(|arg| arg == "--dangerously-skip-permissions")
            );
            runtime.shutdown().await.unwrap();
        })
        .await;
    }
}
