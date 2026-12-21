use garcon_contract::chat_command_contracts::{
    AgentRunCommandRequest, AgentStopCommandRequest, ForkChatCommandRequest, ForkRunCommandRequest,
    PermissionDecisionCommandRequest, StartChatCommandRequest, SteerAcknowledgement,
    SteerCommandRequest,
};
use http::Method;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    client::{
        GarconClientError,
        fake_runtime::{
            CHAT_ID, FakeRuntime, INSTANCE_ID, Reply, acceptance, chat_entry, control, failure,
            fork_lineage, repeated,
        },
    },
    errors::{CliErrorPhase, CliExitCode},
};

const SOURCE_CHAT_ID: &str = "1785337200123400";
const OTHER_CHAT_ID: &str = "1785337200123401";

fn run_request() -> AgentRunCommandRequest {
    serde_json::from_value(json!({
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": CHAT_ID,
        "transcriptViewId": "view-1",
        "command": "Continue",
    }))
    .unwrap()
}

fn steer_request() -> SteerCommandRequest {
    serde_json::from_value(json!({
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": CHAT_ID,
        "transcriptViewId": "view-1",
        "content": "Also check the tests",
    }))
    .unwrap()
}

fn permission_request() -> PermissionDecisionCommandRequest {
    serde_json::from_value(json!({
        "clientRequestId": "request-1",
        "chatId": CHAT_ID,
        "permissionOccurrenceId": "permission-1",
        "allow": true,
        "alwaysAllow": false,
        "control": {
            "serverInstanceId": INSTANCE_ID,
            "chatId": CHAT_ID,
            "runId": "run-1",
            "permissionOccurrenceId": "permission-1",
        },
    }))
    .unwrap()
}

fn unavailable() -> Reply {
    Reply::error(503, "EXECUTOR_UNAVAILABLE", "Unavailable")
}

fn busy() -> Reply {
    Reply::error(409, "SESSION_BUSY", "Busy")
}

#[tokio::test]
async fn posts_a_run_and_returns_its_correlated_acceptance() {
    let request = run_request();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(acceptance("agent-run", "request-1"))],
            client.run_chat(&request, None),
        )
        .await;
    assert_eq!(result.unwrap().accepted.turn_id, "turn-1");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::POST);
    assert_eq!(requests[0].target, "/api/v1/chats/run");
    assert_eq!(requests[0].instance.as_deref(), Some(INSTANCE_ID));
    assert_eq!(requests[0].body, serde_json::to_value(&request).unwrap());
}

#[tokio::test]
async fn resends_an_unconfirmed_submission_with_the_same_identity() {
    let request = run_request();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [
                Reply::hang_up(),
                unavailable(),
                Reply::ok(acceptance("agent-run", "request-1")),
            ],
            client.run_chat(&request, None),
        )
        .await;
    assert!(result.is_ok());
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|sent| sent.body == requests[0].body));
}

#[tokio::test]
async fn recovers_a_blank_turn_id_with_the_original_run_identity() {
    let request = run_request();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let mut blank = acceptance("agent-run", "request-1");
    blank["turnId"] = json!(" \t");
    let mut duplicate = acceptance("agent-run", "request-1");
    duplicate["status"] = json!("duplicate");
    let (result, requests) = runtime
        .serve(
            [Reply::ok(blank), Reply::ok(duplicate)],
            client.run_chat(&request, None),
        )
        .await;
    assert_eq!(result.unwrap().accepted.turn_id, "turn-1");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, serde_json::to_value(&request).unwrap());
    assert_eq!(requests[1].body, requests[0].body);
}

#[tokio::test]
async fn reports_an_exhausted_recovery_as_possibly_running() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [unavailable(), unavailable(), unavailable()],
            client.run_chat(&run_request(), None),
        )
        .await;
    assert_eq!(requests.len(), 3);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::TransportRecovery,
            format!(
                "the command for chat {CHAT_ID} may still be running in Garcon; exact submission recovery was exhausted"
            ),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn stops_recovery_at_a_definite_refusal_after_an_unconfirmed_attempt() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::hang_up(), busy()],
            client.run_chat(&run_request(), None),
        )
        .await;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::TransportRecovery,
            format!(
                "the command for chat {CHAT_ID} may have been accepted; recovery stopped: Busy (HTTP 409, SESSION_BUSY)"
            ),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn returns_a_first_definite_refusal_unchanged() {
    for refusal in [
        busy(),
        Reply::error(503, "CLI_SERVICE_BUSY", "Gateway busy"),
    ] {
        let mut runtime = FakeRuntime::start().await;
        let client = runtime.client().await;
        let (result, requests) = runtime
            .serve([refusal], client.run_chat(&run_request(), None))
            .await;
        assert_eq!(requests.len(), 1);
        assert!(matches!(result, Err(GarconClientError::Http(_))));
    }
}

#[tokio::test]
async fn resends_after_an_uncorrelated_acceptance() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [
                Reply::ok(acceptance("steer", "request-1")),
                Reply::ok(acceptance("agent-run", "request-1")),
            ],
            client.run_chat(&run_request(), None),
        )
        .await;
    assert!(result.is_ok());
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn sends_nothing_after_cancellation() {
    let signal = CancellationToken::new();
    signal.cancel();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve([], client.run_chat(&run_request(), Some(&signal)))
        .await;
    assert!(requests.is_empty());
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            "terminal interrupted".into(),
            CliExitCode::Interrupted
        )
    );
}

#[tokio::test]
async fn steers_and_resends_only_after_an_uncoded_server_failure() {
    let request = steer_request();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [
                Reply::text(503, ""),
                Reply::ok(acceptance("steer", "request-1")),
            ],
            client.steer_chat(&request, None),
        )
        .await;
    assert_eq!(result.unwrap().1, None);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/api/v1/chats/steer");
    assert_eq!(requests[0].body, serde_json::to_value(&request).unwrap());

    let (result, requests) = runtime
        .serve([unavailable()], client.steer_chat(&request, None))
        .await;
    assert_eq!(requests.len(), 1);
    assert!(matches!(result, Err(GarconClientError::Http(_))));
}

#[tokio::test]
async fn decodes_only_recognized_steering_acknowledgements() {
    let request = steer_request();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let mut accepted = acceptance("steer", "request-1");
    for (value, expected) in [
        ("submitted", SteerAcknowledgement::Submitted),
        ("confirmed", SteerAcknowledgement::Confirmed),
    ] {
        accepted["steerAcknowledgement"] = json!(value);
        let (result, requests) = runtime
            .serve(
                [Reply::ok(accepted.clone())],
                client.steer_chat(&request, None),
            )
            .await;
        assert_eq!(requests.len(), 1);
        assert_eq!(result.unwrap().1, Some(expected));
    }
    for invalid in [Value::Null, json!("unexpected"), json!(true)] {
        accepted["steerAcknowledgement"] = invalid;
        let (result, requests) = runtime
            .serve(repeated(3, &accepted), client.steer_chat(&request, None))
            .await;
        assert_eq!(requests.len(), 3);
        let Err(GarconClientError::Cli(error)) = result else {
            panic!("expected a recovery error, got {result:?}");
        };
        assert_eq!(error.phase, CliErrorPhase::TransportRecovery);
        assert_eq!(
            error.cause.unwrap().to_string(),
            "server returned an invalid steering acknowledgement"
        );
    }
}

#[tokio::test]
async fn decides_a_permission_without_resending_a_reported_unknown_outcome() {
    let request = permission_request();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let mut accepted = acceptance("permission-decision", "request-1");
    accepted.as_object_mut().unwrap().remove("turnId");
    let (result, requests) = runtime
        .serve(
            [Reply::ok(accepted)],
            client.decide_permission(&request, None),
        )
        .await;
    assert_eq!(result.unwrap().command_type, "permission-decision");
    assert_eq!(requests[0].target, "/api/v1/chats/permissions/decision");

    for code in [
        "PERMISSION_DECISION_OUTCOME_UNKNOWN",
        "PERMISSION_DECISION_NOT_DELIVERED",
    ] {
        let (result, requests) = runtime
            .serve(
                [Reply::error(503, code, "Unknown")],
                client.decide_permission(&request, None),
            )
            .await;
        assert_eq!(requests.len(), 1);
        assert!(matches!(result, Err(GarconClientError::Http(_))));
    }
}

fn stop_acceptance(command_type: &str) -> Value {
    let mut value = acceptance(command_type, "request-1");
    value.as_object_mut().unwrap().remove("turnId");
    value["outcome"] = json!("interrupt-requested");
    value["control"] = control();
    value
}

#[tokio::test]
async fn stops_a_chat_and_correlates_its_stop_receipt() {
    let request: AgentStopCommandRequest = serde_json::from_value(json!({
        "clientRequestId": "request-1",
        "chatId": CHAT_ID,
    }))
    .unwrap();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(stop_acceptance("agent-stop"))],
            client.stop_chat(&request, None),
        )
        .await;
    assert!(result.is_ok());
    assert_eq!(requests[0].target, "/api/v1/chats/stop");

    let wrong = || Reply::ok(stop_acceptance("agent-run"));
    let (result, requests) = runtime
        .serve(
            [wrong(), wrong(), wrong()],
            client.stop_chat(&request, None),
        )
        .await;
    assert_eq!(requests.len(), 3);
    assert_eq!(
        failure(result).1,
        format!(
            "the stop command for chat {CHAT_ID} may still be running in Garcon; exact submission recovery was exhausted"
        )
    );
}

#[tokio::test]
async fn starts_a_chat_through_the_start_route() {
    let request = garcon_contract::strict_json::decode::<StartChatCommandRequest>(&json!({
        "origin": "cli",
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": CHAT_ID,
        "agentId": "codex",
        "command": "Start",
        "agentSettings": { "ownerId": "codex", "schemaVersion": 1, "values": {} },
        "projectPath": "/work/project",
        "model": "gpt-5.4",
    }))
    .unwrap();
    let mut started = acceptance("chat-start", "request-1");
    started["chat"] = Value::Null;
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve([Reply::ok(started)], client.start_chat(&request, None))
        .await;
    assert!(result.unwrap().chat.is_none());
    assert_eq!(requests[0].target, "/api/v1/chats/start");
    assert_eq!(requests[0].body, serde_json::to_value(&request).unwrap());
}

fn fork_request() -> ForkChatCommandRequest {
    serde_json::from_value(json!({
        "sourceChatId": SOURCE_CHAT_ID,
        "chatId": CHAT_ID,
    }))
    .unwrap()
}

#[tokio::test]
async fn forks_a_chat_once_and_checks_its_lineage() {
    let request = fork_request();
    let forked = json!({
        "success": true,
        "chat": chat_entry(CHAT_ID, fork_lineage(SOURCE_CHAT_ID)),
    });
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve([Reply::ok(forked)], client.fork_chat(&request, None))
        .await;
    assert_eq!(result.unwrap().chat.id.as_str(), CHAT_ID);
    assert_eq!(requests[0].target, "/api/v1/chats/fork");
    assert_eq!(
        requests[0].body,
        json!({ "sourceChatId": SOURCE_CHAT_ID, "chatId": CHAT_ID })
    );

    let mut handoff = fork_lineage(SOURCE_CHAT_ID);
    handoff["kind"] = json!("handoff");
    for chat in [
        chat_entry(CHAT_ID, Value::Null),
        chat_entry(CHAT_ID, fork_lineage(OTHER_CHAT_ID)),
        chat_entry(CHAT_ID, handoff),
        chat_entry(OTHER_CHAT_ID, fork_lineage(SOURCE_CHAT_ID)),
    ] {
        let reply = Reply::ok(json!({ "success": true, "chat": chat }));
        let (result, requests) = runtime
            .serve([reply], client.fork_chat(&request, None))
            .await;
        assert_eq!(requests.len(), 1);
        let Err(GarconClientError::Cli(error)) = result else {
            panic!("expected a recovery error, got {result:?}");
        };
        assert_eq!(error.phase, CliErrorPhase::TransportRecovery);
        assert_eq!(
            error.cause.unwrap().to_string(),
            "server returned an uncorrelated forked chat"
        );
    }
}

#[tokio::test]
async fn reports_an_unconfirmed_fork_without_resending_it() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve([Reply::hang_up()], client.fork_chat(&fork_request(), None))
        .await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::TransportRecovery,
            format!(
                "the fork into chat {CHAT_ID} may have reached Garcon; inspect that chat before retrying"
            ),
            CliExitCode::ConnectionFailure
        )
    );

    let (result, requests) = runtime
        .serve([busy()], client.fork_chat(&fork_request(), None))
        .await;
    assert_eq!(requests.len(), 1);
    assert!(matches!(result, Err(GarconClientError::Http(_))));
}

#[tokio::test]
async fn fork_runs_and_requires_consistent_relationships() {
    let request: ForkRunCommandRequest = serde_json::from_value(json!({
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "sourceChatId": SOURCE_CHAT_ID,
        "chatId": CHAT_ID,
        "command": "Review it",
    }))
    .unwrap();
    let mut accepted = acceptance("fork-run", "request-1");
    let object = accepted.as_object_mut().unwrap();
    object.remove("parentChatId");
    object.remove("lineage");
    accepted["chat"] = chat_entry(CHAT_ID, fork_lineage(SOURCE_CHAT_ID));
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(accepted.clone())],
            client.fork_run(&request, None),
        )
        .await;
    assert!(result.is_ok());
    assert_eq!(requests[0].target, "/api/v1/chats/fork-run");

    accepted["parentChatId"] = Value::Null;
    accepted["lineage"] = Value::Null;
    let mismatched = || Reply::ok(accepted.clone());
    let (result, requests) = runtime
        .serve(
            [mismatched(), mismatched(), mismatched()],
            client.fork_run(&request, None),
        )
        .await;
    assert_eq!(requests.len(), 3);
    let Err(GarconClientError::Cli(error)) = result else {
        panic!("expected a recovery error, got {result:?}");
    };
    assert_eq!(
        error.cause.unwrap().to_string(),
        "server returned an uncorrelated fork-run response"
    );
}
