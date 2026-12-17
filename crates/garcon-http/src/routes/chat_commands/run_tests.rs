use std::cell::RefCell;

use garcon_contract::chat_command_contracts::PermissionFallbackPolicy;
use garcon_js::json::Opaque;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::route_request::ForwardedCall;

use super::*;

const CHAT: &str = "1783725900000000";

fn run_body(policy: Option<Value>) -> Value {
    let mut body = json!({
        "clientRequestId": "run-request",
        "clientMessageId": "run-message",
        "chatId": CHAT,
        "transcriptViewId": "view-1",
        "command": "continue",
    });
    if let Some(policy) = policy {
        body["permissionFallbackPolicy"] = policy;
    }
    body
}

#[tokio::test]
async fn forwarded_cli_run_preserves_omitted_and_explicit_permission_fallback_policy() {
    let recorded = Rc::new(RefCell::new(Vec::new()));
    let routes = chat_run_routes({
        let recorded = recorded.clone();
        move |path, input, context| {
            let recorded = recorded.clone();
            async move {
                assert_eq!(path, "/api/v1/chats/run");
                recorded
                    .borrow_mut()
                    .push((context.is_forwarded_cli(), input.permission_fallback_policy));
                Ok(json_response(StatusCode::ACCEPTED, &json!({ "ok": true }))?)
            }
        }
    });
    let route = &routes["/api/v1/chats/run"][&Method::POST];
    for policy in [
        None,
        Some(Value::Null),
        Some(json!("require-explicit-bypass")),
    ] {
        let reply = route
            .handle_forwarded(
                ForwardedCall {
                    path: "/api/v1/chats/run".into(),
                    query: Vec::new(),
                    body: Opaque::from_value(run_body(policy)),
                    signal: CancellationToken::new(),
                },
                HttpRouteContext::delegated("synthetic-executor".into(), || Ok(())),
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::ACCEPTED);
    }
    assert_eq!(
        recorded.borrow().as_slice(),
        [
            (true, None),
            (true, None),
            (true, Some(PermissionFallbackPolicy::RequireExplicitBypass)),
        ]
    );
}
