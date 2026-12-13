use garcon_contract::{
    chat_id::ChatId,
    chat_row_contracts::{AddChatRowRequest, parse_add_chat_row_request},
    chat_tags_contracts::SetChatTagsRequest,
    chat_title_contracts::UpdateChatTitleRequest,
};
use http::Method;
use serde_json::{Value, json};

use crate::{
    client::fake_runtime::{CHAT_ID, FakeRuntime, Reply, amended, failure, repeated},
    errors::{CliErrorPhase, CliExitCode},
};

const OTHER_CHAT_ID: &str = "1785337200123457";
const UNKNOWN_OUTCOME: &str = "mutation outcome is unknown; inspect the current value or operation status before retrying. No automatic retry was made.";

fn row_request(presentation: Value) -> AddChatRowRequest {
    parse_add_chat_row_request(&json!({
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": CHAT_ID,
        "transcriptViewId": "view-1",
        "presentation": presentation,
        "format": "markdown",
        "disclosure": "collapsed",
        "content": "Deployed"
    }))
    .unwrap()
}

fn row_acceptance(presentation: Value) -> Value {
    json!({
        "success": true,
        "commandType": "chat-row-add",
        "clientRequestId": "request-1",
        "clientMessageId": "message-1",
        "chatId": CHAT_ID,
        "transcriptViewId": "view-1",
        "ordinal": 7,
        "presentation": presentation,
        "format": "markdown",
        "disclosure": "collapsed",
        "status": "appended",
        "timestamp": "2026-08-18T00:00:00.000Z"
    })
}

#[tokio::test]
async fn accepts_an_added_row_only_when_the_response_confirms_the_request() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    for presentation in [
        json!({"style": "info"}),
        json!({"style": "notice"}),
        json!({"style": "error"}),
        json!({"style": "custom", "customStyle": {"lightAccent": "#7c3aed", "darkAccent": "#c4b5fd"}}),
    ] {
        let request = row_request(presentation.clone());
        let acceptance = row_acceptance(presentation);
        let (result, requests) = runtime
            .serve(
                [Reply::ok(acceptance.clone())],
                client.add_chat_row(&request, None),
            )
            .await;
        assert_eq!(json!(result.unwrap()), acceptance);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, Method::POST);
        assert_eq!(requests[0].path(), "/api/v1/chats/rows");
        assert_eq!(requests[0].body, serde_json::to_value(&request).unwrap());
    }
}

#[tokio::test]
async fn rejects_added_rows_whose_response_does_not_decode_or_confirm_the_request() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = row_request(json!({"style": "info"}));
    let acceptance = row_acceptance(json!({"style": "info"}));
    let invalid = "server returned an invalid add-row response";
    let uncorrelated = "server returned an uncorrelated command acceptance";
    let exhausted = format!(
        "the add-row command for chat {CHAT_ID} may still be running in Garcon; exact submission recovery was exhausted"
    );
    for (member, replacement, cause) in [
        ("/ordinal", Some(json!(0)), invalid),
        ("/status", Some(json!("accepted")), invalid),
        ("/timestamp", Some(json!("")), invalid),
        (
            "/presentation",
            Some(
                json!({"style": "custom", "customStyle": {"lightAccent": "#7C3AED", "darkAccent": "#c4b5fd"}}),
            ),
            invalid,
        ),
        ("/presentation", Some(json!({"style": "custom"})), invalid),
        (
            "/presentation",
            Some(json!({"style": "info", "customStyle": null})),
            invalid,
        ),
        ("/success", Some(json!(false)), invalid),
        ("/clientRequestId", Some(json!("")), invalid),
        ("/chatId", Some(json!("")), invalid),
        ("/transcriptViewId", Some(json!("")), invalid),
        ("/success", None, invalid),
        ("/ordinal", None, invalid),
        ("/presentation", None, invalid),
        ("/clientRequestId", Some(json!("request-2")), uncorrelated),
        ("/clientMessageId", Some(json!("message-2")), uncorrelated),
        ("/chatId", Some(json!(OTHER_CHAT_ID)), uncorrelated),
        ("/transcriptViewId", Some(json!("view-2")), uncorrelated),
        (
            "/presentation",
            Some(json!({"style": "notice"})),
            uncorrelated,
        ),
        ("/format", Some(json!("plain")), uncorrelated),
        ("/disclosure", Some(json!("expanded")), uncorrelated),
    ] {
        let body = amended(&acceptance, member, replacement);
        let (result, requests) = runtime
            .serve(repeated(3, &body), client.add_chat_row(&request, None))
            .await;
        let error = result.expect_err("the call fails");
        let diagnostic = error.diagnostic();
        assert_eq!(
            (
                diagnostic.phase,
                diagnostic.message.as_str(),
                diagnostic.exit_code,
            ),
            (
                CliErrorPhase::TransportRecovery,
                exhausted.as_str(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(
            diagnostic.cause.as_ref().map(ToString::to_string),
            Some(cause.to_owned()),
            "{member}"
        );
        assert_eq!(requests.len(), 3, "{member}");
        assert!(requests.iter().all(|sent| sent.body == requests[0].body));
    }
}

#[tokio::test]
async fn accepts_a_chat_row_target_only_for_the_requested_chat() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let chat: ChatId = CHAT_ID.parse().unwrap();
    let target = json!({"success": true, "chatId": CHAT_ID, "transcriptViewId": "view-1"});
    let (result, requests) = runtime
        .serve(
            [Reply::ok(amended(&target, "/extra", Some(json!(1))))],
            client.get_chat_row_target(&chat, None),
        )
        .await;
    assert_eq!(result.unwrap().transcript_view_id, "view-1");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::GET);
    assert_eq!(requests[0].path(), "/api/v1/chats/rows");
    assert_eq!(requests[0].param("chatId").as_deref(), Some(CHAT_ID));
    let invalid = "server returned an invalid chat row target";
    for (member, replacement) in [
        ("/success", Some(json!(false))),
        ("/success", None),
        ("/chatId", Some(json!(OTHER_CHAT_ID))),
        ("/chatId", Some(json!(""))),
        ("/chatId", Some(json!(5))),
        ("/chatId", None),
        ("/transcriptViewId", Some(json!(""))),
        ("/transcriptViewId", None),
    ] {
        let body = amended(&target, member, replacement);
        let (result, requests) = runtime
            .serve([Reply::ok(body)], client.get_chat_row_target(&chat, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Submission,
                invalid.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 1, "{member}");
    }
    let (result, _) = runtime
        .serve(
            [Reply::ok(json!([]))],
            client.get_chat_row_target(&chat, None),
        )
        .await;
    assert_eq!(
        failure(result),
        (
            CliErrorPhase::Submission,
            invalid.into(),
            CliExitCode::ConnectionFailure,
        )
    );
}

#[tokio::test]
async fn accepts_a_title_update_only_when_the_response_confirms_the_requested_title() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = UpdateChatTitleRequest {
        chat_id: CHAT_ID.into(),
        title: "New title".into(),
    };
    let confirmation = json!({
        "success": true, "chatId": CHAT_ID, "title": "New title", "changed": true
    });
    let (result, requests) = runtime
        .serve(
            [Reply::ok(confirmation.clone())],
            client.update_chat_title(&request, None),
        )
        .await;
    assert_eq!(json!(result.unwrap()), confirmation);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, Method::PUT);
    assert_eq!(requests[0].path(), "/api/v1/app/session-name");
    let padded = UpdateChatTitleRequest {
        chat_id: CHAT_ID.into(),
        title: "  New title ".into(),
    };
    let (result, _) = runtime
        .serve(
            [Reply::ok(confirmation.clone())],
            client.update_chat_title(&padded, None),
        )
        .await;
    assert_eq!(result.unwrap().title, "New title");
    for (member, replacement) in [
        ("/success", Some(json!(false))),
        ("/success", None),
        ("/chatId", Some(json!(OTHER_CHAT_ID))),
        ("/chatId", Some(json!(""))),
        ("/chatId", Some(json!(" 1785337200123456"))),
        ("/title", Some(json!("Another title"))),
        ("/title", Some(json!(""))),
        ("/title", Some(json!(" New title"))),
        ("/title", Some(json!("New title "))),
        ("/changed", Some(json!("false"))),
        ("/changed", None),
        ("/extra", Some(json!(true))),
    ] {
        let body = amended(&confirmation, member, replacement);
        let (result, requests) = runtime
            .serve([Reply::ok(body)], client.update_chat_title(&request, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::TitleUpdate,
                UNKNOWN_OUTCOME.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 1, "{member}");
    }
}

#[tokio::test]
async fn submits_no_tag_write_after_an_unconfirmed_recovery() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = SetChatTagsRequest {
        chat_id: CHAT_ID.into(),
        tags: vec!["review".into()],
    };
    let recovered = json!({"success": true, "chatId": CHAT_ID, "tags": []});
    for (member, replacement) in [
        ("/success", Some(json!(false))),
        ("/success", None),
        ("/chatId", Some(json!(OTHER_CHAT_ID))),
        ("/chatId", Some(json!(5))),
        ("/chatId", None),
        ("/tags", Some(json!("review"))),
        ("/tags", Some(json!(["Review"]))),
        ("/tags", Some(json!(["review", "review"]))),
        ("/tags", Some(json!(["z", "a"]))),
        ("/tags", None),
        ("/extra", Some(json!(true))),
    ] {
        let body = amended(&recovered, member, replacement);
        let (result, requests) = runtime
            .serve([Reply::ok(body)], client.set_chat_tags(&request, None))
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Submission,
                "server returned an invalid tag recovery response".into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 1, "{member}");
    }
}

#[tokio::test]
async fn accepts_a_tag_write_only_when_the_response_confirms_the_requested_tags() {
    let mut runtime = FakeRuntime::start().await;
    let client = runtime.client().await;
    let request = SetChatTagsRequest {
        chat_id: CHAT_ID.into(),
        tags: vec!["review".into()],
    };
    let recovered = json!({"success": true, "chatId": CHAT_ID, "tags": ["stale"]});
    let written = json!({"success": true, "chatId": CHAT_ID, "tags": ["review"], "changed": true});
    let (result, requests) = runtime
        .serve(
            [Reply::ok(recovered.clone()), Reply::ok(written.clone())],
            client.set_chat_tags(&request, None),
        )
        .await;
    assert_eq!(json!(result.unwrap()), written);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, Method::GET);
    assert_eq!(requests[0].path(), "/api/v1/chats/tags");
    assert_eq!(requests[0].param("chatId").as_deref(), Some(CHAT_ID));
    assert_eq!(requests[1].method, Method::PUT);
    assert_eq!(requests[1].path(), "/api/v1/chats/tags");
    assert_eq!(requests[1].body, serde_json::to_value(&request).unwrap());
    for (member, replacement) in [
        ("/success", Some(json!(false))),
        ("/success", None),
        ("/chatId", Some(json!(OTHER_CHAT_ID))),
        ("/chatId", Some(json!(""))),
        ("/chatId", Some(json!(" 1785337200123456"))),
        ("/tags", Some(json!(["other"]))),
        ("/tags", Some(json!(["Review"]))),
        ("/tags", Some(json!(["review", "review"]))),
        ("/tags", Some(json!(["z", "a"]))),
        ("/tags", None),
        ("/changed", Some(json!("false"))),
        ("/changed", None),
        ("/extra", Some(json!(true))),
    ] {
        let body = amended(&written, member, replacement);
        let (result, requests) = runtime
            .serve(
                [Reply::ok(recovered.clone()), Reply::ok(body)],
                client.set_chat_tags(&request, None),
            )
            .await;
        assert_eq!(
            failure(result),
            (
                CliErrorPhase::Submission,
                UNKNOWN_OUTCOME.into(),
                CliExitCode::ConnectionFailure,
            ),
            "{member}"
        );
        assert_eq!(requests.len(), 2, "{member}");
    }
}
