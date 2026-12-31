use std::cell::Cell;

use garcon_contract::chat_command_contracts::{CommandAcceptedResponse, CommandStatus};
use garcon_execution::control_state::empty_stored_chat_execution_control;
use http::Request;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{http_route::invoke_raw_route, http_route_types::RouteBody, listener::RequestBody};

use super::*;

const CHAT: &str = "1000000000000001";

fn create_body(images: Value) -> Value {
    json!({
        "chatId":CHAT,"transcriptViewId":"view-1","clientRequestId":"queue-request",
        "clientMessageId":"queue-input","content":"","images":images
    })
}

async fn post(route: &Route, images: Value) -> (StatusCode, Value) {
    post_body(route, create_body(images)).await
}

async fn post_body(route: &Route, body: Value) -> (StatusCode, Value) {
    post_from(
        route,
        body,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
    .await
}

async fn post_from(route: &Route, body: Value, context: HttpRouteContext) -> (StatusCode, Value) {
    let url = Url::parse("http://localhost/api/v1/chats/queue/entries").unwrap();
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::new(
            http_body_util::Full::new(serde_json::to_vec(&body).unwrap().into()),
            CancellationToken::new(),
        ))
        .unwrap();
    let reply = invoke_raw_route(route, request, url, context)
        .await
        .unwrap();
    let RouteBody::Buffered(Some(body)) = reply.body() else {
        panic!("expected a JSON reply");
    };
    (reply.status(), garcon_js::json::from_slice(body).unwrap())
}

#[tokio::test]
async fn post_queue_entries_validates_attachments_with_the_direct_send_rules() {
    let calls = Rc::new(Cell::new(0));
    let dispatched = calls.clone();
    let route = queue_entry_create_route(async move |input, profile| {
        assert_eq!(profile, ScriptTurnProfile::Unattended);
        dispatched.set(dispatched.get() + 1);
        assert_eq!(input.chat_id.as_str(), CHAT);
        assert_eq!(input.content, "");
        assert_eq!(
            serde_json::to_value(input.images).unwrap(),
            json!([
                {"data":"data:image/png;base64,iVBORw0K","name":"screen.png","mimeType":"image/png"}
            ])
        );
        Ok(QueueEntryResponse {
            accepted: CommandAcceptedResponse {
                success: true,
                command_type: "queue-entry-create".into(),
                client_request_id: input.client_request_id,
                chat_id: Some(input.chat_id),
                turn_id: None,
                status: CommandStatus::Accepted,
                accepted_at: "2026-01-01T00:00:00.000Z".into(),
                tag_mutation: None,
            },
            entry_id: "entry-1".into(),
            control: to_client_chat_execution_control_state(&empty_stored_chat_execution_control(
                "fixture-instance",
            )),
        })
    });
    let (status, error) = post(
        &route,
        json!([
            {"data":"not-a-data-url","name":"screen.png","mimeType":"image/png"}
        ]),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(error["errorCode"], "VALIDATION_FAILED");
    assert_eq!(calls.get(), 0);
    let (status, body) = post(
        &route,
        json!([
            {"data":"data:image/png;base64,iVBORw0K","name":"screen.png"}
        ]),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(body["status"], "accepted");
    assert_eq!(body["entryId"], "entry-1");
    assert_eq!(calls.get(), 1);
}

#[tokio::test]
async fn post_queue_entries_refuses_invalid_bodies_before_dispatch() {
    let route = queue_entry_create_route(async |_, _| panic!("an invalid body reached the queue"));
    let image = json!([{"data":"data:image/png;base64,iVBORw0K"}]);
    for (field, value) in [
        ("images", json!([])),
        ("images", json!([{"data":""}])),
        ("questionReply", Value::Null),
        ("excludedResendOrdinals", json!([0])),
        ("expectedAgentId", json!(" ")),
        ("clientRequestId", json!("x".repeat(257))),
        ("chatId", json!("chat")),
    ] {
        let mut body = create_body(image.clone());
        if field != "images" {
            body["content"] = json!("text");
        }
        body[field] = value;
        let (status, error) = post_body(&route, body).await;
        assert_eq!(status, 400, "{field}");
        assert_eq!(error["errorCode"], "VALIDATION_FAILED", "{field}");
    }
}

#[tokio::test]
async fn queue_profile_comes_from_browser_ingress_not_the_local_principal_alone() {
    use crate::http_route_types::ServerPrincipal;

    let recorded = Rc::new(std::cell::RefCell::new(Vec::new()));
    let profiles = recorded.clone();
    let route = queue_entry_create_route(async move |_, profile| {
        profiles.borrow_mut().push(profile);
        Err(DomainError::new_validation("Synthetic queue refusal").into())
    });
    let peer = ([127, 0, 0, 1], 0).into();
    for context in [
        HttpRouteContext::new(Some(ServerPrincipal::Local), peer),
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("synthetic-executor".into(), || Ok(())),
    ] {
        let mut body = create_body(json!([{"data":"data:image/png;base64,iVBORw0K"}]));
        body["content"] = json!("Synthetic prompt");
        body["scriptProfile"] = json!("interactive");
        assert_eq!(post_from(&route, body, context).await.0, 400);
    }
    for context in [
        HttpRouteContext::private_cli(None),
        HttpRouteContext::delegated("synthetic-executor".into(), || Ok(())),
    ] {
        let mut body = create_body(json!([]));
        body["content"] = json!("Synthetic prompt");
        body["addPreambleIds"] = json!(["3502b645-222b-49d2-ac39-1c91f9fb1174"]);
        let (status, reply) = post_from(&route, body, context).await;
        assert_eq!(status, 400);
        assert_eq!(
            reply["error"],
            "addPreambleIds is only available in browser requests"
        );
    }
    assert_eq!(
        recorded.borrow().as_slice(),
        [
            ScriptTurnProfile::Interactive,
            ScriptTurnProfile::Unattended,
            ScriptTurnProfile::Unattended,
        ]
    );
}

#[test]
fn a_move_refuses_the_object_form_of_its_placement_before_dispatch() {
    let mut body = json!({
        "clientRequestId":"queue-request","chatId":CHAT,"entryId":"entry-a","targetEntryId":"entry-b",
        "placement":"before","expectedReorderRevision":0,"expectedSourceRevision":1,
        "expectedTargetRevision":1
    });
    assert!(typed::<QueueEntryMoveCommandRequest>(&body).is_ok());
    for placement in [json!({"before": null}), json!({"after": null})] {
        body["placement"] = placement.clone();
        let error = typed::<QueueEntryMoveCommandRequest>(&body).unwrap_err();
        let reply = queue_error(error).unwrap();
        assert_eq!(reply.status(), StatusCode::BAD_REQUEST, "{placement}");
        let reply: Value = garcon_js::json::from_slice(reply.body().as_ref().unwrap()).unwrap();
        assert_eq!(reply["errorCode"], "VALIDATION_FAILED", "{placement}");
    }
}

#[test]
fn typed_reports_an_unsupported_request_shape_as_a_server_error() {
    #[derive(Debug, serde::Deserialize)]
    #[expect(dead_code, reason = "only the refusal is read")]
    struct Shapeless {
        raw: Value,
    }

    for (error, status, code) in [
        (
            typed::<Shapeless>(&json!({"raw": 1})).unwrap_err(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
        ),
        (
            typed::<QueueEntryDeleteCommandRequest>(&json!({})).unwrap_err(),
            StatusCode::BAD_REQUEST,
            "VALIDATION_FAILED",
        ),
    ] {
        let reply = command_error(error).unwrap();
        assert_eq!(reply.status(), status);
        let reply: Value = garcon_js::json::from_slice(reply.body().as_ref().unwrap()).unwrap();
        assert_eq!(reply["errorCode"], code);
    }
}
