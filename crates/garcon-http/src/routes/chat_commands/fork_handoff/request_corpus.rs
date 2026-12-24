use std::error::Error;

use futures::executor::block_on;
use garcon_cases::{CaseError, replay, unknown};
use serde_json::{Value, json};

use super::{
    Command, Input,
    tests::{forwarded_read, http_read, synthetic_bytes},
};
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
            let mut http = http_read(path, value.to_string().into_bytes());
            let read = outcome(block_on(Input::read(command, &mut http)));
            let forwarded = garcon_js::json::Opaque::from_ref(&value);
            let mut synthetic = http_read(path, synthetic_bytes(&forwarded));
            let mut forwarded = forwarded_read(path, forwarded);
            assert_eq!(
                outcome(block_on(Input::read(command, &mut forwarded))),
                outcome(block_on(Input::read(command, &mut synthetic))),
                "{family}: {read}"
            );
            Ok(read)
        },
    );
}

fn outcome(read: Result<Input, Box<dyn Error>>) -> Value {
    let arguments = match read {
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
            return json!({
                "status": response.status().as_u16(),
                "errorCode": body["errorCode"],
                "retryable": body["retryable"],
            });
        }
    };
    json!({ "arguments": arguments.unwrap() })
}
