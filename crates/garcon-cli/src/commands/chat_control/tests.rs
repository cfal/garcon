use std::cell::Cell;

use garcon_contract::{
    chat_command_contracts::SteerAcknowledgement, chat_id::parse_chat_id,
    user_message_presentation::parse_user_message_presentation,
};
use http::Method;
use serde_json::{Value, json};

use crate::{
    client::fake_runtime::{
        CHAT_ID, FakeRuntime, Recorded, Reply, acceptance, available_transcript, control, failure,
        snapshot,
    },
    errors::{CliErrorPhase, CliExitCode},
};

use super::*;

#[derive(Default)]
struct Ids(Cell<u32>);

impl Ids {
    fn next(&self) -> String {
        self.0.set(self.0.get() + 1);
        format!("id-{}", self.0.get())
    }
}

fn busy() -> Reply {
    Reply::error(409, "SESSION_BUSY", "Busy")
}

fn ready() -> Reply {
    Reply::ok(snapshot(1, available_transcript()))
}

fn presentation() -> Option<UserMessagePresentation> {
    parse_user_message_presentation(Some(&json!({
        "origin": "cli",
        "style": "info",
        "title": "New blocker",
    })))
    .unwrap()
}

async fn resume(
    replies: impl IntoIterator<Item = Reply>,
    allow_steer: bool,
) -> (
    Result<(AsyncDelivery, AgentTurnCommandResponse), GarconClientError>,
    Vec<Recorded>,
) {
    let chat_id = parse_chat_id(&json!(CHAT_ID)).unwrap();
    let ids = Ids::default();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let input = ResumeChatAsyncInput {
        chat_id: &chat_id,
        content: "Also update the test.",
        allow_steer,
        user_message_presentation: presentation(),
    };
    let (result, requests) = runtime
        .serve(
            replies,
            resume_chat_async(input, &client, None, || ids.next()),
        )
        .await;
    (
        result.map(|result| (result.delivery, result.response)),
        requests,
    )
}

#[tokio::test]
async fn resumes_with_a_new_turn_on_the_current_view() {
    let (result, requests) =
        resume([ready(), Reply::ok(acceptance("agent-run", "id-1"))], false).await;
    let (delivery, response) = result.unwrap();
    assert_eq!(delivery, AsyncDelivery::NewTurn);
    assert_eq!(response.accepted.turn_id, "turn-1");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, Method::GET);
    assert_eq!(
        requests[0].target,
        format!("/api/v1/chats/snapshot?chatId={CHAT_ID}&limit=1")
    );
    assert_eq!(requests[1].target, "/api/v1/chats/run");
    let run = &requests[1].body;
    assert_eq!(run["clientRequestId"], "id-1");
    assert_eq!(run["clientMessageId"], "id-2");
    assert_eq!(run["chatId"], CHAT_ID);
    assert_eq!(run["transcriptViewId"], "view-1");
    assert_eq!(run["command"], "Also update the test.");
    assert!(run.get("permissionFallbackPolicy").is_none());
    assert!(run.get("permissionMode").is_none());
    assert_eq!(run["userMessagePresentation"]["title"], "New blocker");
}

#[tokio::test]
async fn sends_nothing_while_the_transcript_is_unavailable() {
    let unavailable = snapshot(
        1,
        json!({
            "availability": "unavailable",
            "errorCode": "TRANSCRIPT_UNAVAILABLE",
            "retryable": true,
            "message": "Retry",
        }),
    );
    let (result, requests) = resume([Reply::ok(unavailable)], true).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            format!(
                "chat {CHAT_ID} transcript is unavailable; retry after transcript access is restored"
            ),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn reports_a_busy_chat_without_steering_unless_allowed() {
    let (result, requests) = resume([ready(), busy()], false).await;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            format!(
                "chat {CHAT_ID} cannot accept a new turn: Busy (HTTP 409, SESSION_BUSY); wait for the active turn, pass --allow-steer to steer it, or resolve paused or queued work in Garcon"
            ),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn steers_a_busy_chat_when_allowed() {
    let mut receipt = acceptance("steer", "id-3");
    receipt["steerAcknowledgement"] = json!("submitted");
    let (result, requests) = resume([ready(), busy(), Reply::ok(receipt)], true).await;
    assert_eq!(
        result.unwrap().0,
        AsyncDelivery::Steer(Some(SteerAcknowledgement::Submitted))
    );
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].target, "/api/v1/chats/steer");
    let steer = &requests[2].body;
    assert_eq!(steer["clientRequestId"], "id-3");
    assert_eq!(steer["clientMessageId"], "id-4");
    assert_eq!(steer["transcriptViewId"], "view-1");
    assert_eq!(steer["content"], "Also update the test.");
    assert_eq!(
        steer["userMessagePresentation"],
        requests[1].body["userMessagePresentation"]
    );
}

#[tokio::test]
async fn gives_up_when_the_route_keeps_changing() {
    let (result, requests) = resume(
        [
            ready(),
            busy(),
            Reply::error(409, "STEER_TURN_UNAVAILABLE", "The turn ended"),
            busy(),
        ],
        true,
    )
    .await;
    let routes = requests
        .iter()
        .map(|request| request.path())
        .collect::<Vec<_>>();
    assert_eq!(
        routes,
        [
            "/api/v1/chats/snapshot",
            "/api/v1/chats/run",
            "/api/v1/chats/steer",
            "/api/v1/chats/run",
        ]
    );
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            format!(
                "chat {CHAT_ID} could not find a valid delivery route; the message was not sent after 3 attempts; inspect its active turn and paused or queued work in Garcon before retrying; last result: Busy (HTTP 409, SESSION_BUSY)"
            ),
            CliExitCode::ConnectionFailure
        )
    );
}

#[tokio::test]
async fn denial_ends_delivery_without_a_route_change() {
    let denied = || Reply::error(403, "CLI_ACCESS_DENIED", "Denied");
    for replies in [vec![ready(), denied()], vec![ready(), busy(), denied()]] {
        let count = replies.len();
        let (result, requests) = resume(replies, true).await;
        assert_eq!(requests.len(), count);
        assert_eq!(requests[1].target, "/api/v1/chats/run");
        if count == 3 {
            assert_eq!(requests[2].target, "/api/v1/chats/steer");
        }
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Authentication,
                "Denied (HTTP 403, CLI_ACCESS_DENIED)".into(),
                CliExitCode::ConnectionFailure
            )
        );
    }
}

#[tokio::test]
async fn returns_other_refusals_unchanged() {
    let (result, requests) = resume(
        [
            ready(),
            Reply::error(404, "SESSION_NOT_FOUND", "Chat not found"),
        ],
        true,
    )
    .await;
    assert_eq!(requests.len(), 2);
    let Err(GarconClientError::Http(error)) = result else {
        panic!("expected an HTTP error, got {result:?}");
    };
    assert_eq!(error.error_code.as_deref(), Some("SESSION_NOT_FOUND"));
}

fn stop_receipt(outcome: &str) -> Value {
    let mut value = acceptance("agent-stop", "id-1");
    value.as_object_mut().unwrap().remove("turnId");
    value["outcome"] = json!(outcome);
    value["control"] = control();
    value
}

#[tokio::test]
async fn stops_a_chat_and_refuses_a_failed_stop() {
    let chat_id = parse_chat_id(&json!(CHAT_ID)).unwrap();
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let (result, requests) = runtime
        .serve(
            [Reply::ok(stop_receipt("already-idle"))],
            stop_chat(&chat_id, &client, None, || "id-1".into()),
        )
        .await;
    assert_eq!(result.unwrap().outcome, ChatStopOutcome::AlreadyIdle);
    assert_eq!(requests[0].target, "/api/v1/chats/stop");
    assert_eq!(requests[0].body["clientRequestId"], "id-1");
    assert_eq!(requests[0].body["chatId"], CHAT_ID);

    let (result, _) = runtime
        .serve(
            [Reply::ok(stop_receipt("failed"))],
            stop_chat(&chat_id, &client, None, || "id-1".into()),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            format!("Garcon could not stop chat {CHAT_ID}"),
            CliExitCode::ConnectionFailure
        )
    );
}
