use futures::executor::block_on;
use garcon_cases::{CaseError, replay, unknown};
use serde_json::{Value, json};

use super::{Command, Input, Request, RequestBody};
use crate::json_route::InvalidRequestBody;

#[test]
fn fork_and_handoff_requests_preserve_the_http_reader_contract() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/fork-handoff-requests"
        ),
        |family, args| {
            let (command, path) = match family {
                "fork" | "consent" => (Command::Fork, "/api/v1/chats/fork"),
                "fork-run" => (Command::ForkRun, "/api/v1/chats/fork-run"),
                "native-session-status" => (Command::Status, "/api/v1/chats/native-session-status"),
                "fresh-session" => (Command::Fresh, "/api/v1/chats/fresh-session"),
                "agent-handoff" => (Command::Handoff, "/api/v1/chats/agent-handoff"),
                "handoff-run" => (Command::Continue, "/api/v1/chats/handoff-run"),
                _ => return Err(CaseError::unhandled(family)),
            };
            let value = unknown(family, args.first())?;
            let mut body = RequestBody::new(
                http_body_util::Full::new(value.to_string().into_bytes().into()),
                Default::default(),
            );
            let request = Request::post(path)
                .header(http::header::CONTENT_TYPE, "application/json")
                .body(&mut body)
                .unwrap();
            let arguments = match block_on(Input::read(command, request)) {
                Ok(Input::Fork(arguments)) => serde_json::to_value(arguments),
                Ok(Input::ForkRun(arguments)) => serde_json::to_value(arguments),
                Ok(Input::Status(arguments)) => serde_json::to_value(arguments),
                Ok(Input::Fresh(arguments)) => serde_json::to_value(arguments),
                Ok(Input::Handoff(arguments)) => serde_json::to_value(arguments),
                Ok(Input::Continue(arguments)) => serde_json::to_value(arguments),
                Err(refused) => {
                    let response = refused
                        .downcast_ref::<InvalidRequestBody>()
                        .unwrap_or_else(|| panic!("unexpected reader failure: {refused}"))
                        .response();
                    let body: Value =
                        garcon_js::json::from_slice(response.body().as_ref().unwrap()).unwrap();
                    return Ok(json!({
                        "status": response.status().as_u16(),
                        "errorCode": body["errorCode"],
                        "retryable": body["retryable"],
                    }));
                }
            };
            Ok(json!({ "arguments": arguments.unwrap() }))
        },
    );
}
