use crate::{acp_runtime_harness::*, fake_antigravity_agent::FakeAntigravityAgent, support};
use garcon_agent_antigravity::run_single_query::{
    AntigravitySingleQueryOptions, run_antigravity_single_query,
};
use garcon_contract::chat_modes::ThinkingMode;
use garcon_interface::{errors::AgentIntegrationErrorCode, resources::ExecutorResult};
use serde_json::{Value, json};
use tokio::{
    task::spawn_local,
    time::{Duration, sleep},
};

fn query(
    agent: &FakeAntigravityAgent,
    timeout_ms: Option<f64>,
    request_timeout_ms: Option<f64>,
) -> AntigravitySingleQueryOptions {
    AntigravitySingleQueryOptions {
        project_path: "/work".into(),
        model: None,
        thinking_mode: ThinkingMode::None,
        timeout_ms,
        signal: Default::default(),
        create_transport: Some(fake_transport(agent, request_timeout_ms)),
    }
}

async fn sends_no_prompt_without_confirmation(config_reply: Value, reason: &str) {
    let agent = FakeAntigravityAgent::new();
    agent.config_reply.replace(Some(config_reply));
    agent.on_prompt(|fake, _| fake.end_prompt("end_turn", None));
    let error = run_antigravity_single_query(
        "Name this chat.".into(),
        query(&agent, None, None),
        &config(),
    )
    .await
    .unwrap_err();
    let integration =
        garcon_interface::errors::executor_disconnect::as_agent_integration_error(error.as_ref())
            .expect("an integration error");
    assert_eq!(
        integration.code,
        AgentIntegrationErrorCode::PROVIDER_FAILURE
    );
    assert!(integration.message.contains(reason), "{integration:?}");
    assert!(agent.requests("session/prompt").is_empty());
    assert_eq!(agent.processes_killed.get(), 1);
}

#[tokio::test]
async fn applies_the_requested_thinking_level_before_plan_mode() {
    support::bounded(async {
        let agent = FakeAntigravityAgent::new();
        let select = |id: &str, current: &str, values: &[&str]| {
            json!({
                "id": id, "type": "select", "currentValue": current,
                "options": values.iter().map(|value| json!({ "value": value })).collect::<Vec<_>>(),
            })
        };
        agent.new_session_config_options.replace(Some(json!([
            select("model", "gemini-test", &["gemini-test"]),
            select("thought_level", "high", &["low", "medium", "high"]),
            select("mode", "default", &["default", "plan"]),
        ])));
        agent.on_prompt(|fake, _| fake.end_prompt("end_turn", None));
        let mut options = query(&agent, None, None);
        options.model = Some("gemini-test".into());
        options.thinking_mode = ThinkingMode::Low;
        run_antigravity_single_query("Name this chat.".into(), options, &config())
            .await
            .unwrap();
        let writes: Vec<Value> = agent
            .requests("session/set_config_option")
            .into_iter()
            .map(|frame| json!([frame["params"]["configId"], frame["params"]["value"]]))
            .collect();
        assert_eq!(
            writes,
            [json!(["thought_level", "low"]), json!(["mode", "plan"])]
        );
    })
    .await;
}

#[tokio::test]
async fn sends_no_prompt_without_confirmation_of_plan_mode_when_the_default_mode_is_reported() {
    support::bounded(sends_no_prompt_without_confirmation(
        json!({
            "configOptions": [{
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": "default",
                "options": [{ "value": "default" }, { "value": "accept-edits" }, { "value": "plan" }],
            }],
        }),
        "expected plan, got default",
    ))
    .await;
}

#[tokio::test]
async fn sends_no_prompt_without_confirmation_of_plan_mode_on_an_empty_reply() {
    support::bounded(sends_no_prompt_without_confirmation(
        json!({}),
        "did not confirm",
    ))
    .await;
}

#[tokio::test]
async fn sends_no_prompt_without_confirmation_of_plan_mode_on_empty_options() {
    support::bounded(sends_no_prompt_without_confirmation(
        json!({ "configOptions": [] }),
        "did not confirm",
    ))
    .await;
}

#[tokio::test]
async fn sends_no_prompt_without_confirmation_of_plan_mode_on_an_option_without_a_value() {
    support::bounded(sends_no_prompt_without_confirmation(
        json!({ "configOptions": [{ "id": "mode" }] }),
        "did not confirm",
    ))
    .await;
}

#[tokio::test]
async fn sends_no_prompt_without_confirmation_of_plan_mode_on_malformed_options() {
    support::bounded(sends_no_prompt_without_confirmation(
        json!({ "configOptions": false }),
        "config options",
    ))
    .await;
}

#[tokio::test]
async fn bounds_the_one_shot_prompt_by_the_query_timeout() {
    support::bounded(async {
        let agent = FakeAntigravityAgent::new();
        agent.on_prompt(|_, _| {});

        assert!(
            run_antigravity_single_query(
                "Name this chat.".into(),
                query(&agent, Some(50.0), Some(2_000.0)),
                &config(),
            )
            .await
            .is_err()
        );
    })
    .await;
}

fn chunk(text: &str) -> Value {
    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } })
}

fn on_prompt_ending_after(
    agent: &FakeAntigravityAgent,
    emit: impl Fn(&FakeAntigravityAgent, &str) + 'static,
) {
    agent.on_prompt(move |fake, session_id| {
        emit(fake, session_id);
        let fake = fake.clone();
        spawn_local(async move {
            sleep(Duration::from_millis(20)).await;
            fake.end_prompt("end_turn", None);
        });
    });
}

#[tokio::test]
async fn treats_a_marker_followed_by_thoughts_or_tool_calls_as_ordinary_text() {
    support::bounded(async {
        let agent = FakeAntigravityAgent::new();
        on_prompt_ending_after(&agent, |fake, session_id| {
            fake.update(session_id, chunk("\n\u{26a0} agent executor error: quoted\n"));
            fake.update(
                session_id,
                json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking" } }),
            );
        });

        let result = run_antigravity_single_query(
            "Name this chat.".into(),
            query(&agent, None, Some(2_000.0)),
            &config(),
        )
        .await
        .unwrap();
        assert_eq!(result, "\u{26a0} agent executor error: quoted");
    })
    .await;
}

#[tokio::test]
async fn treats_a_marker_followed_by_a_call_whose_first_frame_is_an_update_as_ordinary_text() {
    support::bounded(async {
        let agent = FakeAntigravityAgent::new();
        on_prompt_ending_after(&agent, |fake, session_id| {
            fake.update(session_id, chunk("\n\u{26a0} agent executor error: quoted\n"));
            fake.update(
                session_id,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-9", "status": "in_progress" }),
            );
        });

        let result = run_antigravity_single_query(
            "Name this chat.".into(),
            query(&agent, None, Some(2_000.0)),
            &config(),
        )
        .await
        .unwrap();
        assert_eq!(result, "\u{26a0} agent executor error: quoted");
    })
    .await;
}

#[tokio::test]
async fn fails_only_when_the_executor_error_is_the_final_output_keeping_earlier_text() {
    support::bounded(async {
        assert_eq!(
            run(&["Partial.\n\u{26a0} agent executor error: Error 429\n", ""])
                .await
                .unwrap_err()
                .to_string(),
            "Antigravity agent executor error: Error 429"
        );
        assert_eq!(
            run(&[
                "Quoted:",
                "\n\u{26a0} agent executor error: x\n",
                "and more."
            ])
            .await
            .unwrap(),
            "Quoted:\n\u{26a0} agent executor error: x\nand more."
        );
    })
    .await;
}

#[tokio::test]
async fn runs_in_plan_mode_and_rejects_every_permission_request() {
    support::bounded(async {
        let agent = FakeAntigravityAgent::new();
        on_prompt_ending_after(&agent, |fake, session_id| {
            fake.request_permission(session_id, "tool-1");
            fake.update(session_id, chunk("Title"));
        });

        let result = run_antigravity_single_query(
            "Name this chat.".into(),
            query(&agent, None, Some(2_000.0)),
            &config(),
        )
        .await
        .unwrap();

        assert_eq!(result, "Title");
        assert_eq!(
            pick(
                &agent.requests("session/set_config_option")[0]["params"],
                &["configId", "value"]
            ),
            json!({ "configId": "mode", "value": "plan" })
        );
        assert_eq!(
            agent.result_for("permission-1"),
            Some(json!({ "outcome": { "outcome": "selected", "optionId": "deny" } }))
        );
    })
    .await;
}

#[tokio::test]
async fn offers_no_forms_and_refuses_a_question_in_a_one_shot() {
    support::bounded(async {
        let agent = FakeAntigravityAgent::new();
        on_prompt_ending_after(&agent, |fake, session_id| {
            fake.request_elicitation("form-1", json!({ "sessionId": session_id, "mode": "form" }));
            fake.update(session_id, chunk("Title"));
        });
        let result = run_antigravity_single_query(
            "Name this chat.".into(),
            query(&agent, None, Some(2_000.0)),
            &config(),
        )
        .await
        .unwrap();
        assert_eq!(result, "Title");
        assert_eq!(
            agent.requests("initialize")[0]["params"]["clientCapabilities"],
            json!({})
        );
        assert_eq!(
            agent.answers("form-1")[0]["error"]["code"].as_f64(),
            Some(-32601.0)
        );
    })
    .await;
}

async fn run(chunks: &[&str]) -> ExecutorResult<String> {
    let agent = FakeAntigravityAgent::new();
    let texts: Vec<String> = chunks.iter().map(|text| (*text).to_owned()).collect();
    agent.on_prompt(move |fake, session_id| {
        fake.batch_output(|| {
            for text in &texts {
                fake.update(session_id, chunk(text));
            }
            fake.end_prompt("end_turn", None);
            fake.update(session_id, chunk("After the query."));
        });
    });
    run_antigravity_single_query(
        "Name this chat.".into(),
        query(&agent, None, Some(2_000.0)),
        &config(),
    )
    .await
}
