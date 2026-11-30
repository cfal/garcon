use std::cell::Cell;

use garcon_contract::chat_command_contracts::{CommandAcceptedResponse, CommandStatus};
use garcon_execution::control_state::empty_stored_chat_execution_control;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{http_route::invoke_raw_route, http_route_types::RouteBody, listener::RequestBody};

use super::*;

const CHAT: &str = "1000000000000001";

async fn post(route: &Route, images: Value) -> (StatusCode, Value) {
    let url = Url::parse("http://localhost/api/v1/chats/queue/entries").unwrap();
    let body = json!({
        "chatId":CHAT,"transcriptViewId":"view-1","clientRequestId":"queue-request",
        "clientMessageId":"queue-input","content":"","images":images
    });
    let request = Request::post(url.as_str())
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(RequestBody::buffered(
            serde_json::to_vec(&body).unwrap().into(),
            CancellationToken::new(),
        ))
        .unwrap();
    let reply = invoke_raw_route(
        route,
        request,
        url,
        HttpRouteContext::new(None, ([127, 0, 0, 1], 0).into()),
    )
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
    let route = queue_entry_create_route(async move |input, raw_content| {
        dispatched.set(dispatched.get() + 1);
        assert!(raw_content.is_none());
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
