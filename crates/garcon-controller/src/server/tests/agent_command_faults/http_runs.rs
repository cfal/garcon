use std::net::SocketAddr;

use garcon_chats::agent_ownership_journal_format::HandoffPhase;

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use super::*;

pub(super) const ROUTES: &str = "/fixture/api/v1/chats";
const PROMPT: &str = "Synthetic direct prompt";
const REQUEST: &str = "run-request";
const MESSAGE: &str = "run-message";

#[tokio::test]
async fn persistent_run_preserves_owner_and_agent_mode_errors_before_adoption() {
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.remove_fixture_view(CHAT).await;
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            for (epoch, agent, status, code, message) in [
                (
                    "stale-epoch",
                    "codex",
                    409,
                    "STALE_CHAT_OWNERSHIP",
                    "Chat ownership changed while selecting execution settings",
                ),
                (
                    "synthetic-epoch",
                    "codex",
                    409,
                    "EXPECTED_AGENT_MISMATCH",
                    "Expected agent codex, but chat uses test",
                ),
                (
                    "synthetic-epoch",
                    AGENT,
                    422,
                    "VALIDATION_FAILED",
                    "Thinking mode persistent is not supported by test",
                ),
            ] {
                let mut input = f.direct_input(REQUEST, MESSAGE);
                input["thinkingMode"] = json!("persistent");
                input["expectedAgentOwnershipEpoch"] = json!(epoch);
                input["expectedAgentId"] = json!(agent);
                let (actual, _, body) = f.http("POST", "run", input).await;
                assert_eq!(actual, status, "{body}");
                assert_eq!(body["errorCode"], code);
                assert_eq!(body["error"], message);
                assert!(
                    ledger
                        .get_record(&command_ledger_key("agent-run", CHAT, REQUEST))
                        .await
                        .is_none()
                );
                f.assert_no_view(CHAT);
            }
            assert!(f.provider.resumed.borrow().is_empty());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn delegated_resume_checks_accepted_payload_before_persistent_effort() {
    use garcon_chats::agent_resume_controller::{
        AgentResumeCommands, AgentResumeFailureKind, AgentResumeRequest,
    };
    use garcon_contract::{
        chat_command_contracts::AgentRunCommandRequest, chat_modes::ThinkingMode,
        error_codes::ErrorCode,
    };
    use garcon_execution::{
        agent_run_command_input::agent_run_command_payload,
        command_ledger::{LedgerAcceptInput, LedgerAcceptResult},
    };

    LocalSet::new()
        .run_until(async {
            const CHILD: &str = "1111111111111112";
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            let commands = &f.controller.chats().execution.session_commands;
            let mut child = NewChatRegistryEntry::new(
                ChatId::parse_str(CHILD).unwrap(), AGENT.into(), MODEL.into(),
                f._root.path().to_str().unwrap().into(),
                ChatPreambleSelection { revision: 0, ordered_preamble_ids: vec![] },
            );
            child.entry.parent_chat_id = Some(ChatId::parse_str(CHAT).unwrap());
            child.entry.thinking_mode = ThinkingMode::Persistent;
            child.entry.agent_settings_by_id.insert(AGENT.into(), settings());
            commands.support.chats.add_chat(child).unwrap();
            let key = f.store.register_chat_key(CHILD).unwrap();
            let view = commands.support.adoption.ensure(&key, None).await.unwrap();
            let before = f.rows(CHILD).unwrap();
            let original: AgentRunCommandRequest = serde_json::from_value(json!({
                "chatId":CHILD,"transcriptViewId":view.view_id,"command":PROMPT,"images":[],
                "clientRequestId":REQUEST,"clientMessageId":MESSAGE,
            })).unwrap();
            let LedgerAcceptResult::Accepted { record } = commands.ledger.accept(&LedgerAcceptInput {
                command_type: "agent-run".into(), chat_id: CHILD.into(), client_request_id: REQUEST.into(),
                payload: agent_run_command_payload(&original, MESSAGE).unwrap(),
                turn_id: Some("unscheduled-turn".into()), entry_id: None,
            }).await.unwrap() else {
                panic!("expected unscheduled acceptance");
            };

            for (command, expected) in [
                ("Different synthetic prompt", ErrorCode::IDEMPOTENCY_CONFLICT),
                (PROMPT, ErrorCode::VALIDATION_FAILED),
            ] {
                let signal = CancellationToken::new();
                let result = commands.support.chat_mutation_lock.run_exclusive_many(
                    &[&format!("chat:{CHAT}"), &format!("chat:{CHILD}")],
                    || commands.submit_agent_command_resume_locked(AgentResumeRequest {
                        source_chat_id: CHAT, source_view_id: &f.view, chat_id: CHILD, command,
                        user_message_presentation: None,
                        inter_agent_message: None,
                        client_request_id: REQUEST.into(), client_message_id: MESSAGE.into(),
                    }, &signal, garcon_base::interactive_deadline::interactive_deadline()),
                ).await;
                let Err(failure) = result else { panic!("retry must be refused") };
                assert!(matches!(failure.kind, AgentResumeFailureKind::DomainOrValidation(code) if code == expected), "{}", failure.cause);
                assert_eq!(commands.ledger.get_record(&record.key).await.as_ref(), Some(&record));
                assert_eq!(f.rows(CHILD).unwrap(), before);
            }
            assert_eq!(f.provider.start_count.get(), 0);
            assert!(f.provider.resumed.borrow().is_empty());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn resume_rejects_persistent_for_a_literal_routed_model_before_adoption() {
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            let mut input = f.direct_input(REQUEST, MESSAGE);
            input["thinkingMode"] = json!("persistent");
            input["model"] = json!(http_settings::LITERAL_ASTRA);
            input["apiProviderId"] = json!(http_settings::PROFILE);
            input["modelEndpointId"] = json!(http_settings::ENDPOINT);
            let before = f.rows(CHAT).unwrap();
            for has_view in [true, false] {
                if !has_view {
                    f.remove_fixture_view(CHAT).await;
                }
                let (status, _, body) = f.http("POST", "run", input.clone()).await;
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
                        .get_record(&command_ledger_key("agent-run", CHAT, REQUEST))
                        .await
                        .is_none()
                );
                if has_view {
                    assert_eq!(f.rows(CHAT).unwrap(), before);
                } else {
                    f.assert_no_view(CHAT);
                }
            }
            assert!(f.provider.resumed.borrow().is_empty());
            assert!(f.provider.validated_endpoints.borrow().is_empty());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn persistent_resume_keeps_endpoint_resolution_errors_typed() {
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            let mut input = f.direct_input(REQUEST, MESSAGE);
            input["thinkingMode"] = json!("persistent");
            input["model"] = json!("unexposed-model");
            input["modelEndpointId"] = json!(http_settings::ENDPOINT);
            let before = f.rows(CHAT).unwrap();
            for (provider, status, code, error) in [
                (
                    http_settings::PROFILE,
                    422,
                    "MODEL_SELECTION_ERROR",
                    "Model is not exposed by endpoint fixture_endpoint: unexposed-model",
                ),
                (
                    "unassigned-profile",
                    409,
                    "API_PROVIDER_UNAVAILABLE",
                    "This provider is unavailable on the selected executor.",
                ),
            ] {
                input["apiProviderId"] = json!(provider);
                let (actual, _, body) = f.http("POST", "run", input.clone()).await;
                assert_eq!(actual, status, "{body}");
                assert_eq!(body["errorCode"], code);
                assert_eq!(body["error"], error);
                assert_eq!(body["retryable"], false);
            }
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            assert!(
                ledger
                    .get_record(&command_ledger_key("agent-run", CHAT, REQUEST))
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
async fn persistent_run_on_an_unreported_executor_answers_executor_unavailable() {
    use garcon_chats::store::ChatRegistryPatch;
    use garcon_contract::chat_modes::ThinkingMode;
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let provider = http_settings::persistent_provider();
            provider.unreported_local.set(true);
            let f = Fixture::open_using(true, provider).await;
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
            let mut input = f.direct_input(REQUEST, MESSAGE);
            input["model"] = json!(http_settings::ASTRA);
            input["apiProviderId"] = json!(http_settings::PROFILE);
            input["modelEndpointId"] = json!(http_settings::ENDPOINT);
            let before = f.rows(CHAT).unwrap();
            let (status, _, body) =
                request_response(&f.controller, "POST", "run", &input.to_string()).await;
            assert_eq!(
                (status, body.as_str()),
                (
                    503,
                    r#"{"success":false,"error":"Executor is unavailable","errorCode":"EXECUTOR_UNAVAILABLE","retryable":true}"#
                )
            );
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            assert!(
                ledger
                    .get_record(&command_ledger_key("agent-run", CHAT, REQUEST))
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
async fn script_resume_refuses_an_unexposed_child_selection_as_a_definitive_rejection() {
    use std::cell::Cell;

    use garcon_chats::agent_resume_controller::{AgentResumeFailureKind, AgentResumeRequest};
    use garcon_contract::{
        chat_modes::ThinkingMode, error_codes::ErrorCode, trimmed_string::NonEmptyTrimmedString,
    };
    use garcon_execution::{command_ledger::command_ledger_key, control_state::ScriptControlCheck};
    use garcon_stores::api_providers::endpoint_resolver::ModelSelectionError;

    LocalSet::new()
        .run_until(async {
            const CHILD: &str = "1111111111111112";
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            let commands = &f.controller.chats().execution.session_commands;
            let mut child = NewChatRegistryEntry::new(
                ChatId::parse_str(CHILD).unwrap(),
                AGENT.into(),
                "unexposed-model".into(),
                f._root.path().to_str().unwrap().into(),
                ChatPreambleSelection {
                    revision: 0,
                    ordered_preamble_ids: vec![],
                },
            );
            child.entry.parent_chat_id = Some(ChatId::parse_str(CHAT).unwrap());
            child.entry.executor_id = commands.support.chats.get_chat(CHAT).unwrap().executor_id;
            child.entry.thinking_mode = ThinkingMode::Persistent;
            child.entry.api_provider_id = NonEmptyTrimmedString::new(http_settings::PROFILE);
            child.entry.model_endpoint_id = NonEmptyTrimmedString::new(http_settings::ENDPOINT);
            child
                .entry
                .agent_settings_by_id
                .insert(AGENT.into(), settings());
            commands.support.chats.add_chat(child).unwrap();
            let dispatched = Cell::new(false);
            let signal = CancellationToken::new();
            let result = commands
                .support
                .chat_mutation_lock
                .run_exclusive_many(&[&format!("chat:{CHAT}"), &format!("chat:{CHILD}")], || {
                    commands.submit_script_resume_locked(
                        AgentResumeRequest {
                            source_chat_id: CHAT,
                            source_view_id: &f.view,
                            chat_id: CHILD,
                            command: PROMPT,
                            user_message_presentation: None,
                            inter_agent_message: None,
                            client_request_id: REQUEST.into(),
                            client_message_id: MESSAGE.into(),
                        },
                        &signal,
                        garcon_base::interactive_deadline::interactive_deadline(),
                        ScriptControlCheck::new(|| true),
                        Box::new(|_: &str| dispatched.set(true)),
                    )
                })
                .await;
            let Err(failure) = result else {
                panic!("a refused child selection must not resume the child");
            };
            assert!(matches!(
                failure.kind,
                AgentResumeFailureKind::DomainOrValidation(ErrorCode::MODEL_SELECTION_ERROR)
            ));
            assert_eq!(
                failure
                    .cause
                    .downcast_ref::<ModelSelectionError>()
                    .unwrap()
                    .message,
                "Model is not exposed by endpoint fixture_endpoint: unexposed-model"
            );
            assert!(!dispatched.get());
            assert!(
                commands
                    .ledger
                    .get_record(&command_ledger_key("agent-run", CHILD, REQUEST))
                    .await
                    .is_none()
            );
            f.assert_no_view(CHILD);
            assert_eq!(f.provider.start_count.get(), 0);
            assert!(f.provider.resumed.borrow().is_empty());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn terminal_run_replay_does_not_revalidate_changed_persistent_selection() {
    use garcon_chats::store::ChatRegistryPatch;
    use garcon_contract::chat_modes::ThinkingMode;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_using(true, http_settings::persistent_provider()).await;
            let registry = f.controller.chats().registry();
            registry
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        model: Some(http_settings::ASTRA.into()),
                        thinking_mode: Some(ThinkingMode::Persistent),
                        ..Default::default()
                    },
                )
                .unwrap();
            let input = f.direct_input(REQUEST, MESSAGE);
            let (status, _, body) = f.http("POST", "run", input.clone()).await;
            let turn = check_acknowledgement(status, &body);
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            let record = timeout(
                WAIT,
                ledger.wait_for_turn_terminal(
                    CHAT,
                    turn,
                    &CancellationToken::new(),
                    || "terminal wait canceled",
                ),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(record.status, CommandLedgerStatus::Finished);
            assert!(record.public_terminal_at().is_some());
            let rows = f.rows(CHAT).unwrap();
            registry
                .update_chat(
                    CHAT,
                    ChatRegistryPatch {
                        model: Some("gpt-6.2-sol".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            let (status, _, replay) = f.http("POST", "run", input.clone()).await;
            assert_eq!(status, 202, "{replay}");
            assert_eq!(replay["status"], "duplicate");
            assert_eq!(replay["turnId"], turn);

            let mut conflict = input;
            conflict["command"] = json!("Different synthetic prompt");
            let (status, _, body) = f.http("POST", "run", conflict).await;
            assert_eq!(status, 409, "{body}");
            assert_eq!(body["errorCode"], "IDEMPOTENCY_CONFLICT");
            assert_eq!(f.rows(CHAT).unwrap(), rows);
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn publishes_session_creation_before_resume_releases_its_reservation() {
    assert_launch_session_precedes_release("run").await;
}

#[tokio::test]
async fn publishes_session_creation_before_compaction_releases_its_reservation() {
    assert_launch_session_precedes_release("compact").await;
}

async fn assert_launch_session_precedes_release(route: &str) {
    use super::transcript_publication::Browser;

    LocalSet::new().run_until(async {
        let provider = Rc::new(Provider::default());
        let compacting = route == "compact";
        provider.compaction_enabled.set(compacting);
        let fixture = Fixture::open_using(true, provider.clone()).await;
        timeout(WAIT, async {
            let mut browser = Browser::connect(&fixture.controller).await;
            browser.send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0})).await;
            browser.next_matching(&["ws-pong"]).await;
            let (entered, held) = oneshot::channel();
            let (release, resume) = oneshot::channel();
            provider.session_fact_barrier.set(Some((entered, resume)));
            let input = if compacting {
                json!({ "chatId": CHAT, "clientRequestId": REQUEST, "instructions": "Synthetic summary" })
            } else {
                fixture.direct_input(REQUEST, MESSAGE)
            };
            let watch = async {
                held.await.unwrap();
                release.send(()).unwrap();
                let mut frames = Vec::new();
                while frames.len() < if compacting { 4 } else { 5 } {
                    let frame = browser.next_matching(&[
                        "chat-messages", "chat-session-created", "chat-processing-updated",
                    ]).await;
                    if frame["chatId"] == CHAT {
                        frames.push(frame);
                    }
                }
                let kinds: Vec<_> = frames.iter().map(|frame| frame["type"].as_str().unwrap()).collect();
                let expected = if compacting {
                    &["chat-processing-updated", "chat-messages", "chat-session-created", "chat-processing-updated"][..]
                } else {
                    &["chat-processing-updated", "chat-messages", "chat-messages", "chat-session-created", "chat-processing-updated"][..]
                };
                assert_eq!(kinds, expected, "{route} must publish the session before releasing the reservation");
                assert_eq!(frames[1]["firstOrdinal"], 2);
                if !compacting {
                    assert_eq!(frames[2]["firstOrdinal"], 3);
                }
            };
            let ((status, _, body), ()) = tokio::join!(fixture.http("POST", route, input), watch);
            assert_eq!(status, 202, "{body}");
        }).await.unwrap();
        fixture.close().await;
    }).await;
}

impl Fixture {
    pub(super) async fn http(
        &self,
        method: &str,
        suffix: &str,
        body: Value,
    ) -> (u16, String, Value) {
        request(&self.controller, method, suffix, body).await
    }

    fn direct_input(&self, client_request_id: &str, client_message_id: &str) -> Value {
        json!({"chatId":CHAT,"transcriptViewId":self.view.as_str(),"command":PROMPT,
            "clientRequestId":client_request_id,"clientMessageId":client_message_id})
    }

    fn hold_resume(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, enter) = oneshot::channel();
        let (release, held) = oneshot::channel();
        self.provider.resume_barrier.set(Some((entered, held)));
        (enter, release)
    }
}

pub(super) async fn request(
    controller: &Controller,
    method: &str,
    suffix: &str,
    body: Value,
) -> (u16, String, Value) {
    request_with_watchdog(controller, method, suffix, body, WAIT)
        .await
        .unwrap()
}

pub(super) async fn request_with_watchdog(
    controller: &Controller,
    method: &str,
    suffix: &str,
    body: Value,
    watchdog: Duration,
) -> Result<(u16, String, Value), tokio::time::error::Elapsed> {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let path = format!("{ROUTES}/{suffix}");
    let (status, headers, body) =
        timeout(watchdog, exchange_at(controller, method, &path, &body)).await?;
    Ok((status, headers, garcon_js::json::from_str(&body).unwrap()))
}

pub(super) async fn request_raw(
    controller: &Controller,
    method: &str,
    suffix: &str,
    body: &str,
) -> (u16, String, Value) {
    let (status, headers, body) = request_response(controller, method, suffix, body).await;
    (status, headers, garcon_js::json::from_str(&body).unwrap())
}

pub(super) async fn request_response(
    controller: &Controller,
    method: &str,
    suffix: &str,
    body: &str,
) -> (u16, String, String) {
    request_response_at(controller, method, &format!("{ROUTES}/{suffix}"), body).await
}

pub(super) async fn request_response_at(
    controller: &Controller,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, String, String) {
    timeout(WAIT, exchange_at(controller, method, path, body))
        .await
        .unwrap()
}

pub(super) async fn request_json_at(
    controller: &Controller,
    method: &str,
    path: &str,
    body: &Value,
) -> (u16, Value) {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let (status, _, reply) =
        request_response_at(controller, method, &format!("/fixture/api/v1{path}"), &body).await;
    (status, garcon_js::json::from_str(&reply).unwrap())
}

async fn exchange_at(
    controller: &Controller,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, String, String) {
    let address = SocketAddr::from(([127, 0, 0, 1], controller.address.port()));
    let wire = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(wire.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    let status = headers
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, headers.into(), body.into())
}

fn check_acknowledgement(status: u16, reply: &Value) -> &str {
    assert_eq!(status, 202, "{reply}");
    assert_eq!(reply["success"], true);
    assert_eq!(reply["commandType"], "agent-run");
    assert_eq!(reply["chatId"], CHAT);
    assert_eq!(reply["clientRequestId"], REQUEST);
    assert_eq!(reply["status"], "accepted");
    reply["turnId"].as_str().unwrap()
}

#[tokio::test]
async fn post_run_validates_content_and_session_existence() {
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let mut blank = f.direct_input(REQUEST, MESSAGE);
            blank["command"] = json!("   ");
            let (status, _, reply) = f.http("POST", "run", blank).await;
            assert_eq!(status, 400, "{reply}");
            assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
            assert!(
                reply["error"]
                    .as_str()
                    .unwrap()
                    .contains("command or images")
            );

            let missing = "1111111111111112";
            let mut absent = f.direct_input(REQUEST, MESSAGE);
            absent["chatId"] = json!(missing);
            let (status, _, reply) = f.http("POST", "run", absent).await;
            assert_eq!(status, 500, "{reply}");
            assert_eq!(reply["errorCode"], "INTERNAL_ERROR");
            assert_eq!(reply["error"], "Internal server error");
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            for chat in [CHAT, missing] {
                assert!(
                    ledger
                        .get_record(&command_ledger_key("agent-run", chat, REQUEST))
                        .await
                        .is_none()
                );
            }
            assert!(f.provider.resumed.borrow().is_empty());
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_run_rejects_a_handoff_before_preparation_when_the_chat_is_not_idle() {
    use super::http_queue::{control, enqueue, start_held_run};
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f =
                Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex")))
                    .await;
            let (_, release) = start_held_run(&f).await;
            let queued = enqueue(&f, "pending").await;
            let current = control(&f).await;
            let mut input = f.direct_input("handoff-request", "handoff-message");
            input["handoff"] = handoff_target();
            let (status, _, reply) = f.http("POST", "run", input).await;
            assert_eq!(status, 409, "{reply}");
            assert_eq!(reply["errorCode"], "AGENT_HANDOFF_REQUIRES_IDLE");
            assert_eq!(reply["retryable"], true);
            assert_eq!(reply["control"], current);
            assert_eq!(reply["control"]["queue"]["entries"][0]["id"], queued);
            let ledger = &f.controller.chats().execution.runtime.command_ledger;
            assert!(
                ledger
                    .get_record(&command_ledger_key("agent-run", CHAT, "handoff-request"))
                    .await
                    .is_none()
            );
            assert_eq!(
                f.controller
                    .chats()
                    .registry()
                    .get_chat(CHAT)
                    .unwrap()
                    .agent_id,
                AGENT
            );
            assert_eq!(f.provider.start_count.get(), 0);
            assert_eq!(target.start_count.get(), 0);
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            release.send(()).unwrap();
            f.close().await;
        })
        .await;
}

pub(super) fn handoff_target() -> Value {
    json!({"expectedAgentOwnershipEpoch":"synthetic-epoch",
        "target":{"agentId":"codex","model":MODEL,"executorId":"local"},
    })
}

#[tokio::test]
async fn script_handoff_rechecks_authority_after_switch_before_launch() {
    use garcon_chats::agent_resume_controller::AgentResumeFailureKind;
    use garcon_execution::{control_state::ScriptControlCheck, handoff_commands::HandoffCommands};
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f = Fixture::open_fixture(
                false,
                Rc::new(Provider::default()),
                Some((&target, "codex")),
            )
            .await;
            let surface = f.controller.chats();
            let execution = &surface.execution;
            let commands = Rc::new(HandoffCommands {
                session: execution.session_commands.clone(),
                service: execution.handoffs.clone(),
                coordinator: f.execution().clone(),
                projector: execution.command_chat_projection.clone(),
            });
            let mut input = f.direct_input(REQUEST, MESSAGE);
            input["handoff"] = handoff_target();
            let registry = commands.session.support.chats.clone();
            let guard =
                ScriptControlCheck::new(move || registry.get_chat(CHAT).unwrap().agent_id == AGENT);
            let input = serde_json::from_value(input).unwrap();
            let deadline = garcon_base::interactive_deadline::interactive_deadline();
            let lock = &commands.session.support.chat_mutation_lock;
            let result = lock
                .run_exclusive_many(&[&format!("chat:{CHAT}")], || {
                    commands.submit_script_run_locked(input, guard, deadline)
                })
                .await;
            assert_eq!(surface.registry().get_chat(CHAT).unwrap().agent_id, "codex");
            let Err(error) = result else {
                panic!("Launched after authority expired")
            };
            assert!(matches!(error.kind, AgentResumeFailureKind::Unknown));
            assert_eq!(target.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_agent_handoff_returns_the_durable_chat_without_a_turn_receipt() {
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f = Fixture::open_fixture(
                false,
                Rc::new(Provider::default()),
                Some((&target, "codex")),
            )
            .await;
            let (status, headers, reply) = f.http("POST","agent-handoff",json!({
            "chatId":CHAT,"clientRequestId":"settings-handoff","handoff":handoff_target(),
        })).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["success"], true);
            assert_eq!(reply["chatId"], CHAT);
            assert_eq!(reply["chat"]["id"], CHAT);
            assert_eq!(reply["chat"]["agentId"], "codex");
            assert!(reply.get("turnId").is_none());
            assert!(!headers.to_ascii_lowercase().contains("\r\nlocation:"));
            let registry = f.controller.chats().registry();
            let disk = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap())
                .await
                .unwrap();
            let chat = disk.get_chat(CHAT).unwrap();
            assert_eq!(chat.agent_id, "codex");
            assert_ne!(chat.agent_ownership_epoch, "synthetic-epoch");
            assert_eq!(f.watermark(CHAT).unwrap().view_id, f.view);
            assert_eq!(target.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_agent_handoff_applies_target_bypass_mode_without_permission_review() {
    use garcon_contract::chat_modes::PermissionMode;

    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f = Fixture::open_fixture(
                false,
                Rc::new(Provider::default()),
                Some((&target, "codex")),
            )
            .await;
            let mut handoff = handoff_target();
            handoff["target"]["permissionMode"] = json!("manualBypass");
            let body = json!({
                "chatId":CHAT,"clientRequestId":"bypass-handoff","handoff":handoff,
            });
            let (status, _, reply) = f.http("POST", "agent-handoff", body).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["success"], true);
            assert_eq!(reply["chat"]["agentId"], "codex");
            assert_eq!(reply.get("permissionReview"), None);
            let registry = f.controller.chats().registry();
            let disk = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap())
                .await
                .unwrap();
            let chat = disk.get_chat(CHAT).unwrap();
            assert_eq!(chat.agent_id, "codex");
            assert_eq!(chat.permission_mode, PermissionMode::ManualBypass);
            assert_eq!(target.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn agent_handoff_refuses_a_target_model_its_endpoint_does_not_expose() {
    LocalSet::new()
        .run_until(async {
            let target = http_settings::persistent_provider();
            let f = Fixture::open_fixture(
                false,
                http_settings::persistent_provider(),
                Some((&target, "codex")),
            )
            .await;
            let mut handoff = handoff_target();
            handoff["target"]["model"] = json!("unexposed-model");
            handoff["target"]["apiProviderId"] = json!(http_settings::PROFILE);
            handoff["target"]["modelEndpointId"] = json!(http_settings::ENDPOINT);
            let request = json!({
                "chatId":CHAT,"clientRequestId":"refused-handoff","handoff":handoff,
            });
            let (status, _, body) =
                request_response(&f.controller, "POST", "agent-handoff", &request.to_string())
                    .await;
            assert_eq!(
                (status, body.as_str()),
                (
                    422,
                    r#"{"success":false,"error":"Model is not exposed by endpoint fixture_endpoint: unexposed-model","errorCode":"MODEL_SELECTION_ERROR","retryable":false}"#
                )
            );
            let chat = f.controller.chats().registry().get_chat(CHAT).unwrap();
            assert_eq!(chat.agent_id, AGENT);
            assert_eq!(target.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn return_handoff_fences_a_closed_binding_reply_for_the_finished_turn() {
    use super::transcript_publication::Browser;
    use crate::test_support::with_watchdog;
    use garcon_interface::errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode,
    };

    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let (settle_reply, held_reply) = oneshot::channel();
            target.start_reply_after_terminal.set(Some(held_reply));
            let f =
                Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex")))
                    .await;
            with_watchdog("return handoff", WAIT, "connect browser", async |phases| {
                let mut browser = Browser::connect(&f.controller).await;
                phases.enter("wait for initial browser pong");
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0}))
                    .await;
                browser.next_matching(&["ws-pong"]).await;
                phases.enter("submit run with handoff");
                let mut input = f.direct_input(REQUEST, MESSAGE);
                input["handoff"] = handoff_target();
                let (status, _, reply) = f.http("POST", "run", input).await;
                let turn = check_acknowledgement(status, &reply);
                phases.enter("wait for first turn terminal");
                let finished = browser
                    .next_matching(&["agent-run-finished", "agent-run-failed"])
                    .await;
                assert_eq!(finished["type"], "agent-run-finished", "{finished}");
                assert_eq!(finished["turnId"], turn);

                phases.enter("handoff back to the original agent");
                let registry = f.controller.chats().registry();
                let epoch = registry.get_chat(CHAT).unwrap().agent_ownership_epoch;
                let old_producer = f
                    .controller
                    .chats()
                    .execution
                    .runtime
                    .registry
                    .runtime_sessions()
                    .producer(CHAT)
                    .unwrap();
                assert!(!old_producer.closed());
                let (status, _, returned) = f
                    .http(
                        "POST",
                        "agent-handoff",
                        json!({
                            "chatId":CHAT, "clientRequestId":"return-handoff",
                            "handoff":{"expectedAgentOwnershipEpoch":epoch,
                                "target":{"agentId":AGENT,"model":MODEL,"executorId":"local"}},
                        }),
                    )
                    .await;
                assert_eq!(status, 200, "{returned}");
                assert_eq!(returned["chat"]["agentId"], AGENT);
                assert!(old_producer.closed());

                phases.enter("settle late start reply and drain dispatches");
                let failures = Rc::new(RefCell::new(Vec::new()));
                let _observe = f.execution().on_turn_failed({
                    let failures = failures.clone();
                    move |_, message, _| {
                        failures.borrow_mut().push(message.to_owned());
                        Ok(())
                    }
                });
                settle_reply
                    .send(Err(AgentCallError::with_code(
                        AgentDeliveryOutcome::Rejected,
                        "Producer binding has closed",
                        AgentIntegrationErrorCode::STALE_RESOURCE,
                    )
                    .into()))
                    .unwrap();
                f.execution().wait_for_dispatches().await.unwrap();
                phases.enter("wait for browser pong after the late reply");
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"after-reply","sentAt":0}))
                    .await;
                let next = browser
                    .next_matching(&["ws-pong", "agent-run-finished", "agent-run-failed"])
                    .await;
                assert_eq!(
                    next["type"], "ws-pong",
                    "late reply published another terminal: {next}"
                );
                assert!(
                    failures.borrow().is_empty(),
                    "late reply emitted a turn failure: {:?}",
                    failures.borrow()
                );
            })
            .await;
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn a_committed_terminal_fences_a_launch_rejection_before_settlement() {
    use super::transcript_publication::Browser;
    use garcon_execution::listener_dispatch::ListenerWork;
    use garcon_interface::errors::{
        AgentCallError, AgentDeliveryOutcome, AgentIntegrationErrorCode,
    };
    use garcon_ledger::service::TranscriptCommitEvent;

    LocalSet::new()
        .run_until(async {
            let provider = Rc::new(Provider::default());
            let (reject_launch, held_reply) = oneshot::channel();
            provider.start_reply_after_terminal.set(Some(held_reply));
            let f = Fixture::open_using(false, provider).await;

            let (entered, terminal_committed) = oneshot::channel();
            let (release_fanout, held_fanout) = oneshot::channel();
            let barrier = Cell::new(Some((entered, held_fanout)));
            let _hold = f
                .controller
                .chats()
                .execution
                .runtime
                .registry
                .subscribe_transcript_commits(Rc::new(move |event| {
                    if let TranscriptCommitEvent::RunEnded {
                        chat_id, run_id, ..
                    } = event.as_ref()
                        && chat_id == CHAT
                        && let Some((entered, held)) = barrier.take()
                    {
                        entered.send(run_id.clone()).unwrap();
                        return ListenerWork::Pending(Box::pin(async move {
                            held.await?;
                            Ok(())
                        }));
                    }
                    ListenerWork::Synchronous(Ok(()))
                }));
            let settled = Rc::new(Cell::new(false));
            let _settled = f.execution().on_turn_settled({
                let settled = settled.clone();
                move |chat, _| {
                    if chat == CHAT {
                        settled.set(true);
                    }
                    Ok(())
                }
            });
            let failure = Rc::new(RefCell::new(None));
            let _failed = f.execution().on_turn_failed({
                let failure = failure.clone();
                move |chat, message, _| {
                    if chat == CHAT {
                        failure.replace(Some(message.to_owned()));
                    }
                    Ok(())
                }
            });
            timeout(WAIT, async {
                let mut browser = Browser::connect(&f.controller).await;
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"ready","sentAt":0}))
                    .await;
                browser.next_matching(&["ws-pong"]).await;
                let (status, _, reply) = f
                    .http("POST", "run", f.direct_input(REQUEST, MESSAGE))
                    .await;
                let turn = check_acknowledgement(status, &reply);
                assert_eq!(terminal_committed.await.unwrap(), turn);
                assert!(!f.ledger.is_run_active(CHAT, Some(turn)));
                assert!(!settled.get(), "the committed terminal still awaits fanout");

                reject_launch
                    .send(Err(AgentCallError::with_code(
                        AgentDeliveryOutcome::Rejected,
                        "Producer binding has closed",
                        AgentIntegrationErrorCode::STALE_RESOURCE,
                    )
                    .into()))
                    .unwrap();
                f.execution().wait_for_dispatches().await.unwrap();
                assert!(
                    !settled.get(),
                    "the rejection completed while fanout was held"
                );
                assert_eq!(
                    failure.borrow().as_deref(),
                    None,
                    "late launch rejection emitted TurnFailed for a committed terminal"
                );

                release_fanout.send(()).unwrap();
                let terminal = browser
                    .next_matching(&["agent-run-finished", "agent-run-failed"])
                    .await;
                assert_eq!(terminal["type"], "agent-run-finished", "{terminal}");
                assert_eq!(terminal["turnId"], turn);
                assert!(settled.get());
                browser
                    .send(json!({"type":"ws-ping","clientRequestId":"after-terminal","sentAt":0}))
                    .await;
                let next = browser
                    .next_matching(&["ws-pong", "agent-run-finished", "agent-run-failed"])
                    .await;
                assert_eq!(next["type"], "ws-pong", "second terminal: {next}");
            })
            .await
            .unwrap();
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn handoff_details_expose_ledger_metadata_only_after_startup_repair() {
    use garcon_ledger::{input_submission::input_detail, service::AppendInput};

    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f =
                Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex")))
                    .await;
            let ChatMessage::User(prompt) = message("user-message", AT, "Synthetic source input")
            else {
                panic!("Expected a user message");
            };
            f.with_writer(CHAT, || {
                f.ledger.append_input_and_compose(
                    CHAT,
                    AppendInput {
                        view_id: &f.view,
                        detail: &input_detail(prompt, vec![], None, false),
                        excluded_ordinals: None,
                        preamble_boundary: None,
                        preambles: &[],
                    },
                )
            })
            .unwrap();
            let (status, _, reply) = f.http("POST", "agent-handoff", json!({
                "chatId":CHAT, "clientRequestId":"metadata-handoff", "handoff":handoff_target(),
            })).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(
                f.controller
                    .chats()
                    .registry()
                    .get_chat(CHAT)
                    .unwrap()
                    .agent_session_id,
                None
            );
            let Fixture {
                controller,
                provider,
                _root: root,
                ..
            } = f;
            controller.shutdown().await.unwrap();

            let mut config = config(root.path());
            config.auth_disabled = true;
            let base = root.path().to_str().unwrap().to_owned();
            config.project_base_path = base.clone();
            let repair = hold_metadata_repair(root.path()).await;
            let restarted = start_local_fixture(
                config,
                Rc::new(Local::new(base, &provider).with_agent(&target, "codex")),
                None,
            )
            .await;
            let details = async || {
                let route = format!("details?chatId={CHAT}");
                let (status, _, body) = request(&restarted, "GET", &route, Value::Null).await;
                assert_eq!(status, 200, "{body}");
                assert_eq!(body["agentSessionId"], Value::Null);
                assert_eq!(body["transcriptSource"], Value::Null);
                body
            };
            timeout(WAIT, async {
                let mut browser = transcript_publication::Browser::connect(&restarted).await;
                browser
                    .send(json!({"type":"ws-ping", "clientRequestId":"cold-details", "sentAt":0}))
                    .await;
                browser.next_matching(&["ws-pong"]).await;
                let cold = details().await;
                assert_eq!(cold["createdAt"], Value::Null);
                assert_eq!(cold["firstMessage"], "");
                assert_eq!(cold["lastActivityAt"], Value::Null);

                repair.release();
                let frame = browser
                    .next_matching(&["chat-list-refresh-requested"])
                    .await;
                assert_eq!(frame["reason"], "metadata-repaired");
                let repaired = details().await;
                assert_eq!(repaired["createdAt"], AT);
                assert_eq!(repaired["firstMessage"], "Synthetic source input");
                assert_eq!(repaired["lastActivityAt"], AT);
            })
            .await
            .unwrap();
            restarted.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn tlv5_handoff_03_restart_retains_the_source_after_a_predecision_checkpoint_failure() {
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f =
                Fixture::open_fixture(true, Rc::new(Provider::default()), Some((&target, "codex")))
                    .await;
            f.checkpoint_fixture_prefix();
            let reader = rusqlite::Connection::open(&f.db).unwrap();
            reader.execute_batch("BEGIN").unwrap();
            let count = || {
                reader
                    .query_row("SELECT count(*) FROM transcript_rows", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .unwrap()
            };
            assert_eq!(count(), 1);
            f.publish("Synthetic source output after the reader opened");
            assert_eq!(count(), 1);
            let registry = f.controller.chats().registry();
            let entry = registry.get_chat(CHAT).unwrap();
            let durable_source =
                garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap())
                    .await
                    .unwrap()
                    .get_chat(CHAT)
                    .unwrap();
            let rows = f.rows(CHAT).unwrap();
            assert_eq!(rows.len(), 2);
            let journal_path = f
                ._root
                .path()
                .join("workspace/agent-ownership-journal.json");
            let journal = || match std::fs::read(&journal_path) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("Could not read ownership journal: {error}"),
            };
            let journal_before = journal();
            let (status, _, reply) = f.http("POST", "agent-handoff", json!({
                "chatId":CHAT, "clientRequestId":"blocked-checkpoint", "handoff":handoff_target(),
            })).await;
            assert_eq!(status, 500, "{reply}");
            assert_eq!(registry.get_chat(CHAT), Some(entry));
            assert_eq!(f.rows(CHAT).unwrap(), rows);
            assert_eq!(journal(), journal_before);
            reader.execute_batch("ROLLBACK").unwrap();
            drop(reader);

            let Fixture {
                controller,
                _root: root,
                ..
            } = f;
            controller.shutdown().await.unwrap();
            let mut config = config(root.path());
            config.auth_disabled = true;
            let project = root.path().to_str().unwrap().to_owned();
            config.project_base_path = project.clone();
            let provider = Rc::new(Provider::default());
            let local = Local::new(project, &provider).with_agent(&target, "codex");
            let restarted = Controller::start_with_test_local(config, Rc::new(local))
                .await
                .unwrap();
            let chats = restarted.chats();
            assert_eq!(chats.registry().get_chat(CHAT), Some(durable_source));
            {
                let store = &chats.execution.start_commands.transcript_store;
                let _pin = probe_fixture_writer(store, CHAT).await;
                assert_eq!(store.current_rows(CHAT).unwrap(), rows);
            }
            assert_eq!(journal(), journal_before);
            restarted.shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn post_run_disables_the_bun_idle_timeout_for_an_accepted_handoff() {
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let provider = Rc::new(Provider::default());
            provider.project_delay.set(Duration::from_millis(4_500));
            let f = Fixture::open_fixture(false, provider, Some((&target, "codex"))).await;
            let (entered, wait) = oneshot::channel();
            target.start.set(Some(entered));
            let mut input = f.direct_input(REQUEST, MESSAGE);
            input["handoff"] = handoff_target();
            assert_eq!(f.provider.project_delay.get(), Duration::from_millis(4_500));
            let (status, _, reply) = f.http("POST", "run", input).await;
            let turn = check_acknowledgement(status, &reply);
            assert!(f.provider.project_delay.get().is_zero());
            let launch = timeout(WAIT, wait).await.unwrap().unwrap();
            assert_eq!(launch.chat, CHAT);
            assert_eq!(launch.run, turn);
            assert_eq!(
                f.controller
                    .chats()
                    .registry()
                    .get_chat(CHAT)
                    .unwrap()
                    .agent_id,
                "codex"
            );
            assert_eq!(target.start_count.get(), 1);
            assert_eq!(f.provider.start_count.get(), 0);
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn maps_an_unimported_carryover_refusal_to_the_typed_run_response() {
    use garcon_chats::{
        registry_contracts::CarryOverMigrationQuarantine, store::ChatRegistryPatch,
    };
    use garcon_execution::command_ledger::command_ledger_key;
    use garcon_ledger::adoption::LAST_RELEASE_IMPORTING_CARRYOVER;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.remove_fixture_view(CHAT).await;
            let quarantine = |value| ChatRegistryPatch {
                carry_over_migration_quarantine: Some(value),
                ..Default::default()
            };
            let registry = f.controller.chats().registry();
            registry
                .update_chat(
                    CHAT,
                    quarantine(Some(CarryOverMigrationQuarantine {
                        artifact_id: "synthetic-artifact".into(),
                        error_code: "CARRYOVER_PARSE_FAILED".into(),
                    })),
                )
                .unwrap();
            let input = f.direct_input(REQUEST, MESSAGE);
            let (status, headers, body) = f.http("POST", "run", input.clone()).await;
            assert_eq!(status, 422, "{body}");
            assert_eq!(
                body,
                json!({
                    "success":false,"errorCode":"TRANSCRIPT_UNAVAILABLE","retryable":false,
                    "error":format!("This chat has earlier history that this release cannot import. Open it once with Garcon {LAST_RELEASE_IMPORTING_CARRYOVER} to import it."),
                })
            );
            assert!(!headers.to_ascii_lowercase().contains("\r\nlocation:"));
            let runtime = &f.controller.chats().execution.runtime;
            let key = command_ledger_key("agent-run", CHAT, REQUEST);
            assert!(runtime.command_ledger.get_record(&key).await.is_none());
            assert!(f.store.existing_current_view(CHAT).unwrap().is_none());
            assert!(f.provider.resumed.borrow().is_empty());
            assert_eq!(f.provider.start_count.get(), 0);

            registry.update_chat(CHAT, quarantine(None)).unwrap();
            {
                let _pin = seed_fixture_writer(&f.store, CHAT).await;
                f.store
                    .initialize_current_view(
                        CHAT,
                        InitializeViewInput {
                            view_id: Some(f.view.clone()),
                            content_start_ordinal: 1,
                            rows: &[LedgerRowDraft {
                                at: AT.into(),
                                provider_meta: None,
                                data: LedgerRowData::Session { detail: session() },
                            }],
                        },
                    )
                    .unwrap();
            }
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(f.execution(), idle);
            let (status, _, body) = f.http("POST", "run", input).await;
            let turn = check_acknowledgement(status, &body);
            timeout(WAIT, drained).await.unwrap().unwrap();
            assert!(
                runtime
                    .command_ledger
                    .get_turn_record(CHAT, turn)
                    .await
                    .is_some()
            );
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            f.close().await;
        })
        .await;
}

pub(super) fn location(headers: &str) -> &str {
    headers
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case("location"))
        .unwrap()
        .1
        .trim()
}

#[tokio::test]
async fn returns_a_receipt_location_under_the_incoming_http_mount() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(fixture.execution(), idle);
            let (status, headers, reply) = fixture
                .http("POST", "run", fixture.direct_input(REQUEST, MESSAGE))
                .await;
            let turn = check_acknowledgement(status, &reply);
            assert_eq!(
                location(&headers),
                format!("{ROUTES}/turn-receipt?chatId={CHAT}&turnId={turn}")
            );
            timeout(WAIT, drained).await.unwrap().unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_run_returns_before_agent_completion_and_persists_before_running() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let (entered, release) = fixture.hold_resume();
            let store = fixture.store.clone();
            fixture
                .provider
                .before_resume
                .set(Some(Box::new(move |request| {
                    assert_eq!(request.prompt, PROMPT);
                    let rows = fixture_rows(&store, CHAT).unwrap();
                    let inputs: Vec<_> = rows
                        .iter()
                        .filter_map(|row| match &row.data {
                            LedgerRowData::UserInput { detail } => Some(detail),
                            _ => None,
                        })
                        .collect();
                    let [input] = inputs.as_slice() else {
                        panic!("exactly one durable input must precede dispatch");
                    };
                    assert_eq!(input.client_message_id.as_deref(), Some(MESSAGE));
                    assert_eq!(input.message.content, PROMPT);
                })));
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(fixture.execution(), idle);
            let (status, _, reply) = fixture
                .http("POST", "run", fixture.direct_input(REQUEST, MESSAGE))
                .await;
            let turn = check_acknowledgement(status, &reply);
            timeout(WAIT, entered).await.unwrap().unwrap();
            let (status, _, receipt) = fixture
                .http(
                    "GET",
                    &format!("turn-receipt?chatId={CHAT}&turnId={turn}"),
                    Value::Null,
                )
                .await;
            assert_eq!(status, 200, "{receipt}");
            assert_eq!(receipt["state"], "pending");
            release.send(()).unwrap();
            timeout(WAIT, drained).await.unwrap().unwrap();
            fixture.close().await;
        })
        .await;
}

#[tokio::test]
async fn does_not_duplicate_a_handoff_notice_when_accepted_input_is_replayed() {
    LocalSet::new().run_until(async {
        let f = Fixture::open(false).await;
        f.publish("Synthetic previous work");
        let (launch, launched) = oneshot::channel();
        f.provider.start.set(Some(launch));
        let request = f.direct_input(REQUEST, MESSAGE);
        let (status, _, accepted) = f.http("POST", "run", request.clone()).await;
        let turn = check_acknowledgement(status, &accepted);
        assert_eq!(timeout(WAIT, launched).await.unwrap().unwrap().run, turn);
        let notices = || f.rows(CHAT).unwrap().into_iter()
            .filter(|row| matches!(row.data, LedgerRowData::Notice { .. })).collect::<Vec<_>>();
        let before = notices();
        assert!(matches!(&before[..], [row] if matches!(&row.data, LedgerRowData::Notice { message, .. }
            if message == "Earlier chat history was small enough to carry over as context.")));

        let (status, _, replay) = f.http("POST", "run", request).await;
        assert_eq!(status, 202, "{replay}");
        assert_eq!(replay["status"], "duplicate");
        assert_eq!(replay["turnId"], turn);
        assert_eq!(notices(), before);
        assert_eq!(f.provider.start_count.get(), 1);
        f.close().await;
    }).await;
}

#[tokio::test]
async fn tlv5_l04_06_rejects_a_stale_run_before_deduplicating_into_the_replacement_view() {
    use garcon_execution::command_ledger::command_ledger_key;

    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            *f.provider.history.borrow_mut() = vec![imported("assistant-message", AT, "Imported reply.")];
            let replacement = f.reload().reload(CHAT, TranscriptReloadOptions::default()).await.unwrap();
            assert_ne!(replacement.view_id, f.view);

            let (entered, release) = f.hold_resume();
            let mut current = f.direct_input(REQUEST, MESSAGE);
            current["transcriptViewId"] = json!(replacement.view_id.as_str());
            let (status, _, reply) = f.http("POST", "run", current).await;
            check_acknowledgement(status, &reply);
            timeout(WAIT, entered).await.unwrap().unwrap();
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(f.execution(), idle);
            release.send(()).unwrap();
            timeout(WAIT, drained).await.unwrap().unwrap();

            let durable = f.rows(CHAT).unwrap();
            let input = durable.iter().find(|row| matches!(&row.data,
                LedgerRowData::UserInput { detail }
                if detail.client_message_id.as_deref() == Some(MESSAGE) && detail.message.content == PROMPT
            )).expect("the replacement view already owns the submitted message identity");
            assert_eq!(input.view_id, replacement.view_id);

            let (status, _, reply) = f.http("POST", "run", f.direct_input("stale-request", MESSAGE)).await;
            assert_eq!(status, 409, "{reply}");
            assert_eq!(reply["errorCode"], "STALE_TRANSCRIPT_VIEW");
            assert_eq!(f.rows(CHAT).unwrap(), durable);
            assert_eq!(f.provider.resumed.borrow().len(), 1);
            let commands = &f.controller.chats().execution.runtime.command_ledger;
            assert!(commands.get_record(&command_ledger_key("agent-run", CHAT, "stale-request")).await.is_none());
            f.close().await;
        })
        .await;
}

#[tokio::test]
async fn post_run_returns_current_execution_control_when_direct_admission_is_busy() {
    LocalSet::new()
        .run_until(async {
            let fixture = Fixture::open(true).await;
            let (entered, release) = fixture.hold_resume();
            let (idle, drained) = oneshot::channel();
            let _listener = idle_once(fixture.execution(), idle);
            let (status, _, reply) = fixture
                .http("POST", "run", fixture.direct_input(REQUEST, MESSAGE))
                .await;
            check_acknowledgement(status, &reply);
            timeout(WAIT, entered).await.unwrap().unwrap();
            let (status, _, queue) = fixture
                .http("GET", &format!("queue?chatId={CHAT}"), Value::Null)
                .await;
            assert_eq!(status, 200, "{queue}");
            let (status, _, error) = fixture
                .http(
                    "POST",
                    "run",
                    fixture.direct_input("busy-request", "busy-message"),
                )
                .await;
            assert_eq!(status, 409, "{error}");
            assert_eq!(error["errorCode"], "SESSION_BUSY");
            assert_eq!(error["retryable"], true);
            assert_eq!(error["control"], queue["control"]);
            assert_eq!(*fixture.provider.resumed.borrow(), [PROMPT]);
            release.send(()).unwrap();
            timeout(WAIT, drained).await.unwrap().unwrap();
            fixture.close().await;
        })
        .await;
}

const LEGACY_CHAT: &str = "2222222222222222";

async fn add_legacy_only_chat(f: &Fixture) -> std::path::PathBuf {
    let directory = f.db.parent().unwrap().parent().unwrap().join(LEGACY_CHAT);
    std::fs::create_dir_all(&directory).unwrap();
    let db = rusqlite::Connection::open(directory.join("ledger.sqlite")).unwrap();
    garcon_ledger::connection_setup::create_legacy_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('legacy-view', 'current', ?1, 1)",
        [AT],
    )
    .unwrap();
    let notice = [LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: "Synthetic legacy notice".into(),
            detail: garcon_ledger::contracts::LedgerNoticeDetail::Other(json!({}).into()),
        },
    }];
    let encoded = garcon_ledger::staging_views::encode_drafts(&notice).unwrap();
    db.execute(
        "INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
         VALUES ('legacy-view', 1, ?1, ?2, NULL, ?3)",
        rusqlite::params![
            encoded[0].draft.data.kind(),
            encoded[0].draft.at,
            encoded[0].encoded.payload_json
        ],
    )
    .unwrap();
    db.close().unwrap();
    let mut entry = NewChatRegistryEntry::new(
        ChatId::parse_str(LEGACY_CHAT).unwrap(),
        AGENT.into(),
        MODEL.into(),
        f._root.path().to_str().unwrap().to_owned(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    );
    entry
        .entry
        .agent_settings_by_id
        .insert(AGENT.into(), settings());
    entry.entry.agent_ownership_epoch = "synthetic-epoch".into();
    let registry = f.controller.chats().registry();
    registry.add_chat(entry).unwrap();
    registry.flush().await.unwrap();
    f.store.register_chat_key(LEGACY_CHAT).unwrap();
    directory
}

async fn hand_off_legacy_chat(f: &Fixture) -> (u16, Value) {
    let (status, _, reply) = f
        .http(
            "POST",
            "agent-handoff",
            json!({
                "chatId": LEGACY_CHAT,
                "clientRequestId": "legacy-handoff",
                "handoff": handoff_target(),
            }),
        )
        .await;
    (status, reply)
}

#[tokio::test]
async fn a_handoff_on_a_legacy_only_chat_migrates_it_first_and_then_proceeds() {
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f = Fixture::open_fixture(
                false,
                Rc::new(Provider::default()),
                Some((&target, "codex")),
            )
            .await;
            let directory = add_legacy_only_chat(&f).await;

            let (status, reply) = hand_off_legacy_chat(&f).await;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply["success"], true);
            assert_eq!(reply["chat"]["agentId"], "codex");
            assert!(directory.join("ledger-v4.sqlite").is_file());
            assert!(!directory.join("ledger.sqlite").exists());
            let rows = f.rows(LEGACY_CHAT).unwrap();
            assert!(matches!(
                &rows[0].data,
                LedgerRowData::Notice { message, .. } if message == "Synthetic legacy notice"
            ));
            assert!(
                rows.iter()
                    .any(|row| matches!(row.data, LedgerRowData::AgentSwitch { .. }))
            );
            let chat = f
                .controller
                .chats()
                .registry()
                .get_chat(LEGACY_CHAT)
                .unwrap();
            assert_eq!(chat.agent_id, "codex");
            assert_ne!(chat.agent_ownership_epoch, "synthetic-epoch");
            f.close().await;
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_handoff_on_a_legacy_only_chat_that_cannot_migrate_keeps_reads_and_decides_nothing() {
    LocalSet::new()
        .run_until(async {
            let target = Rc::new(Provider::default());
            let f = Fixture::open_fixture(
                false,
                Rc::new(Provider::default()),
                Some((&target, "codex")),
            )
            .await;
            let directory = add_legacy_only_chat(&f).await;
            let legacy = directory.join("ledger.sqlite");
            let before = std::fs::read(&legacy).unwrap();
            let stray = directory.join("ledger-v4.sqlite-wal");
            std::fs::write(&stray, b"synthetic orphaned WAL").unwrap();

            let (status, reply) = hand_off_legacy_chat(&f).await;
            let pin = probe_fixture_writer(&f.store, LEGACY_CHAT).await;
            let rows = f.store.current_rows(LEGACY_CHAT);
            drop(pin);
            assert_transcript_unavailable(status, &reply, false);
            assert_eq!(rows.unwrap().len(), 1);
            assert!(!f.controller.chats().ownership.has_pending(LEGACY_CHAT));
            let chat = f
                .controller
                .chats()
                .registry()
                .get_chat(LEGACY_CHAT)
                .unwrap();
            assert_eq!(chat.agent_id, AGENT);
            assert_eq!(chat.agent_ownership_epoch, "synthetic-epoch");
            assert_eq!(std::fs::read(&legacy).unwrap(), before);
            assert_eq!(std::fs::read(&stray).unwrap(), b"synthetic orphaned WAL");
            assert!(!directory.join("ledger-v4.sqlite").exists());
            f.close().await;
        })
        .await;
}

#[cfg(unix)]
fn assert_transcript_unavailable(status: u16, reply: &Value, retryable: bool) {
    assert_eq!(status, if retryable { 503 } else { 422 }, "{reply}");
    assert_eq!(reply["success"], false, "{reply}");
    assert_eq!(reply["errorCode"], "TRANSCRIPT_UNAVAILABLE", "{reply}");
    assert_eq!(reply["retryable"], retryable, "{reply}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_send_to_a_legacy_only_chat_that_cannot_migrate_reports_the_transcript_unavailable() {
    use std::os::unix::fs::PermissionsExt;
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            let directory = add_legacy_only_chat(&f).await;
            let legacy = directory.join("ledger.sqlite");
            let before = std::fs::read(&legacy).unwrap();
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o500)).unwrap();

            let (status, _, reply) = f
                .http(
                    "POST",
                    "run",
                    json!({
                        "chatId": LEGACY_CHAT, "transcriptViewId": "legacy-view",
                        "command": PROMPT, "clientRequestId": REQUEST,
                        "clientMessageId": MESSAGE,
                    }),
                )
                .await;
            let pin = probe_fixture_writer(&f.store, LEGACY_CHAT).await;
            let rows = f.store.current_rows(LEGACY_CHAT);
            drop(pin);
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();

            assert_transcript_unavailable(status, &reply, true);
            assert_eq!(rows.unwrap().len(), 1);
            assert_eq!(std::fs::read(&legacy).unwrap(), before);
            assert!(!directory.join("ledger-v4.sqlite").exists());
            assert_eq!(f.provider.start_count.get(), 0);
            assert!(f.provider.resumed.borrow().is_empty());
            f.close().await;
        })
        .await;
}

async fn handoff_patch_fixture() -> Fixture {
    let target = Rc::new(Provider::default());
    target.project_path_updates.set(true);
    Fixture::open_fixture(
        false,
        Rc::new(Provider::default()),
        Some((&target, "codex")),
    )
    .await
}

async fn install_patch_target(f: &Fixture) -> (u16, Value) {
    let (status, _, reply) = f
        .http(
            "POST",
            "agent-handoff",
            json!({
                "chatId":CHAT, "clientRequestId":"patch-handoff", "handoff":handoff_target()
            }),
        )
        .await;
    (status, reply)
}

fn installed_target_patch(f: &Fixture, route: &str) -> Value {
    let entry = f.controller.chats().registry().get_chat(CHAT).unwrap();
    assert_eq!(entry.agent_id, "codex");
    assert_ne!(entry.agent_ownership_epoch, "synthetic-epoch");
    let mut body = json!({"chatId":CHAT,"expectedAgentOwnershipEpoch":entry.agent_ownership_epoch});
    match route {
        "execution-settings" => {
            body["thinkingMode"] = json!("ultra");
        }
        "project-path" => {
            let next = f._root.path().join("new project");
            std::fs::create_dir(&next).unwrap();
            body["projectPath"] = json!(next);
            body["expectedProjectPath"] = json!(entry.project_path);
            body["expectedExecutorId"] = json!("local");
        }
        _ => unreachable!(),
    }
    body
}

#[tokio::test]
async fn discharged_handoff_accepts_current_epoch_settings_and_path() {
    LocalSet::new()
        .run_until(async {
            let f = handoff_patch_fixture().await;
            let (status, reply) = install_patch_target(&f).await;
            assert_eq!(status, 200, "{reply}");
            assert!(!f.controller.chats().ownership.has_pending(CHAT));
            for route in ["execution-settings", "project-path"] {
                let body = installed_target_patch(&f, route);
                let (status, _, reply) = f.http("PATCH", route, body).await;
                assert_eq!(status, 200, "{reply}");
            }
            let entry = f.controller.chats().registry().get_chat(CHAT).unwrap();
            assert_eq!(
                entry.thinking_mode,
                garcon_contract::chat_modes::ThinkingMode::Ultra
            );
            assert_eq!(
                std::path::Path::new(&entry.project_path),
                f._root.path().join("new project")
            );
            f.close().await;
        })
        .await;
}

fn assert_pending_conflict(status: u16, reply: &Value) {
    assert_eq!(status, 409, "{reply}");
    assert_eq!(reply["errorCode"], "OWNERSHIP_TRANSFER_PENDING", "{reply}");
    assert_eq!(reply["retryable"], true, "{reply}");
}

type CheckPatchReply = fn(u16, &Value);

fn unapplied_patches(f: &Fixture, route: &str) -> Vec<(&'static str, Value, CheckPatchReply)> {
    let entry = f.controller.chats().registry().get_chat(CHAT).unwrap();
    match route {
        "execution-settings" => vec![
            (
                "execution-settings",
                json!({"chatId":CHAT,"expectedAgentOwnershipEpoch":"previous"}),
                unchanged_settings,
            ),
            ("model", json!({"chatId":CHAT,"model":" "}), model_required),
            (
                "execution-settings",
                json!({"chatId":CHAT,"agentSettingsPatch":[]}),
                agent_patch_object_required,
            ),
        ],
        "project-path" => vec![(
            "project-path",
            json!({"chatId":CHAT,"projectPath":entry.project_path,"expectedExecutorId":"local",
                "expectedAgentOwnershipEpoch":entry.agent_ownership_epoch,
                "expectedProjectPath":entry.project_path}),
            unchanged_path,
        )],
        _ => unreachable!(),
    }
}

fn unchanged_settings(status: u16, reply: &Value) {
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["thinkingMode"], "ultra");
}

fn model_required(status: u16, reply: &Value) {
    assert_eq!(status, 400, "{reply}");
    assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
    assert_eq!(reply["error"], "model is required");
}

fn agent_patch_object_required(status: u16, reply: &Value) {
    assert_eq!(status, 400, "{reply}");
    assert_eq!(reply["errorCode"], "VALIDATION_FAILED");
    assert_eq!(reply["error"], "agentSettingsPatch must be an object");
}

fn unchanged_path(status: u16, reply: &Value) {
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["previousProjectPath"], reply["projectPath"]);
}

async fn pending_handoff_patch(route: &str, phase: HandoffPhase) {
    use garcon_base::json_file_store::testing::hold_rename;
    use garcon_chats::store::ChatRegistryPatch;

    let f = handoff_patch_fixture().await;
    let surface = f.controller.chats();
    let registry = surface.registry();
    let journal = registry
        .path()
        .with_file_name("agent-ownership-journal.json");
    let skip = match phase {
        HandoffPhase::CommitDecided => 1,
        HandoffPhase::RegistryCommitted => 2,
    };
    let mut browser = super::transcript_publication::Browser::connect(&f.controller).await;
    browser
        .send(json!({"type":"ws-ping","clientRequestId":"handoff-ready","sentAt":0}))
        .await;
    browser.next_matching(&["ws-pong"]).await;
    let first = hold_rename(&journal, skip);
    let failed_write = tokio::sync::Notify::new();
    let faults = async {
        let mut gate = first;
        loop {
            gate.entered.await.unwrap();
            let next = hold_rename(&journal, 0);
            gate.release
                .send(Err(std::io::Error::other("Synthetic journal failure")))
                .unwrap();
            gate = next;
            failed_write.notify_waiters();
        }
    };
    let exercise = async {
        let (status, reply) = install_patch_target(&f).await;
        assert_pending_conflict(status, &reply);
        for _ in 0..3 {
            failed_write.notified().await;
        }
        assert!(!f.execution().owns_execution(CHAT));
        let intents = surface.ownership.pending_handoffs();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0].phase, phase);
        let before = registry.get_chat(CHAT).unwrap();
        registry
            .update_chat(
                CHAT,
                ChatRegistryPatch {
                    tags: Some(vec!["synthetic".into()]),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(f.watermark(CHAT).unwrap().view_id, f.view);
        assert_eq!(
            f.rows(CHAT)
                .unwrap()
                .iter()
                .filter(|row| row.data.kind() == "agent-switch")
                .count(),
            1
        );
        let body = installed_target_patch(&f, route);
        let (status, _, reply) = f.http("PATCH", route, body.clone()).await;
        assert!(surface.ownership.has_pending(CHAT));
        let after = registry.get_chat(CHAT).unwrap();
        assert_eq!(
            after.thinking_mode, before.thinking_mode,
            "{status} {reply}"
        );
        assert_eq!(after.project_path, before.project_path, "{status} {reply}");
        assert_pending_conflict(status, &reply);
        for (suffix, request, _) in unapplied_patches(&f, route) {
            let (status, _, reply) = f.http("PATCH", suffix, request).await;
            assert_pending_conflict(status, &reply);
        }
        assert!(surface.ownership.has_pending(CHAT));
        let unchanged = registry.get_chat(CHAT).unwrap();
        assert_eq!(unchanged.thinking_mode, before.thinking_mode);
        assert_eq!(unchanged.project_path, before.project_path);
        body
    };
    let body = tokio::select! {
        body = exercise => body,
        _ = faults => unreachable!(),
    };
    loop {
        let event = browser
            .next_matching(&["chat-list-refresh-requested"])
            .await;
        if event["reason"] == "agent-handoff" && event["chatId"] == CHAT {
            break;
        }
    }
    drop(browser);
    assert!(!surface.ownership.has_pending(CHAT));
    let (status, _, reply) = f.http("PATCH", route, body.clone()).await;
    assert_eq!(status, 200, "{reply}");
    let disk = garcon_chats::store::ChatRegistry::open(registry.path().parent().unwrap())
        .await
        .unwrap();
    let entry = disk.get_chat(CHAT).unwrap();
    assert_eq!(entry.tags, ["synthetic"]);
    assert_eq!(
        body["expectedAgentOwnershipEpoch"],
        entry.agent_ownership_epoch
    );
    match route {
        "execution-settings" => assert_eq!(
            entry.thinking_mode,
            garcon_contract::chat_modes::ThinkingMode::Ultra
        ),
        "project-path" => assert_eq!(body["projectPath"], entry.project_path),
        _ => unreachable!(),
    }
    for (suffix, request, discharged) in unapplied_patches(&f, route) {
        let (status, _, reply) = f.http("PATCH", suffix, request).await;
        discharged(status, &reply);
    }
    f.close().await;
}

#[tokio::test]
async fn pending_handoff_fences_current_epoch_settings() {
    LocalSet::new()
        .run_until(timeout(
            WAIT,
            pending_handoff_patch("execution-settings", HandoffPhase::CommitDecided),
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn pending_handoff_fences_current_epoch_project_path() {
    LocalSet::new()
        .run_until(timeout(
            WAIT,
            pending_handoff_patch("project-path", HandoffPhase::RegistryCommitted),
        ))
        .await
        .unwrap();
}
