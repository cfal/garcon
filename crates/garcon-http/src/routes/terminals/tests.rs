use garcon_contract::terminal::{
    TERMINAL_TITLE_MAX_LENGTH, parse_terminal_create_request, parse_terminal_rename_request,
    parse_terminal_terminate_request,
};
use serde::Serialize;
use serde_json::json;

use super::*;

const REMOTE: &str = "22222222-2222-4222-8222-222222222222";

fn recorded<T: DeserializeOwned, R: Serialize>(
    body: Value,
    request: impl FnOnce(T) -> R,
    worker: impl FnOnce(&Value) -> Option<R>,
    expected: &Value,
    case: &Value,
) {
    assert_eq!(
        serde_json::to_value(worker(&body)).unwrap(),
        *expected,
        "{case}"
    );
    match terminal_body::<T>(body) {
        Ok(actual) => assert_eq!(
            serde_json::to_value(request(actual)).unwrap(),
            *expected,
            "{case}"
        ),
        Err(error) => {
            assert!(expected.is_null(), "{case}: {error}");
            let response = terminal_body_error(error).unwrap();
            let body: Value =
                garcon_js::json::from_slice(response.body().as_deref().unwrap()).unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{case}");
            assert_eq!(body["errorCode"], "terminal-validation", "{case}");
        }
    }
}

#[test]
fn typed_terminal_http_exhaustively_matches_recorded_worker_requests() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../garcon-contract/tests/cases/common/terminal/cases.jsonl");
    let mut totals = [[0, 0]; 3];
    for line in std::fs::read_to_string(corpus).unwrap().lines() {
        let mut row: Value = garcon_js::json::from_str(line).unwrap();
        let index = match row["fn"].as_str() {
            Some("parseTerminalCreateRequest") => 0,
            Some("parseTerminalRenameRequest") => 1,
            Some("parseTerminalTerminateRequest") => 2,
            _ => continue,
        };
        expand_repeats([&mut row]).unwrap();
        let body = unknown(row["fn"].as_str().unwrap(), row["args"].get(0))
            .unwrap()
            .into_owned();
        let expected = &row["result"];
        let id = &row["id"];
        match index {
            0 => recorded(
                body,
                |request: TerminalCreateHttpRequest| request.0,
                parse_terminal_create_request,
                expected,
                id,
            ),
            1 => recorded(
                body,
                |request: TerminalRenameHttpRequest| request.0,
                parse_terminal_rename_request,
                expected,
                id,
            ),
            _ => recorded(
                body,
                |request: TerminalTerminateHttpRequest| request.0,
                parse_terminal_terminate_request,
                expected,
                id,
            ),
        }
        totals[index][usize::from(expected.is_null())] += 1;
    }
    assert_eq!(totals, [[60, 29], [34, 39], [24, 49]]);
}

fn forms(body: Value, keys: &[&str], max: usize) -> Vec<Value> {
    let palette = [
        None,
        Some(Value::Null),
        Some(json!(false)),
        Some(json!(123)),
        Some(json!([])),
        Some(json!({})),
        Some(json!("")),
        Some(json!("  ")),
        Some(json!(" local ")),
        Some(json!("local")),
        Some(json!(REMOTE)),
        Some(json!("x\t")),
        Some(json!("\u{00e9}".repeat(max / 2))),
        Some(json!("\u{00e9}".repeat(max / 2 + 1))),
        Some(json!("x".repeat(max))),
        Some(json!("x".repeat(max + 1))),
    ];
    let mut bodies = vec![body.clone(), Value::Null, json!(0), json!([])];
    for key in keys {
        for value in &palette {
            let mut changed = body.clone();
            match value {
                Some(value) => changed[*key] = value.clone(),
                None => {
                    changed.as_object_mut().unwrap().shift_remove(*key);
                }
            }
            bodies.push(changed);
        }
    }
    bodies
}

#[test]
fn typed_terminal_creation_matches_worker_acceptance_and_payload() {
    let body = json!({
        "requestId": " request-1 ",
        "executorId": REMOTE,
        "expectedTerminalRuntimeId": " runtime-1 ",
        "requestedInitialWorkingDirectory": null,
        "extra": true,
    });
    for body in forms(
        body,
        &[
            "requestId",
            "executorId",
            "expectedTerminalRuntimeId",
            "requestedInitialWorkingDirectory",
        ],
        256,
    ) {
        let actual = accepted(terminal_body::<TerminalCreateHttpRequest>(body.clone()));
        assert_eq!(
            actual.map(|request| request.0),
            parse_terminal_create_request(&body),
            "{body}"
        );
    }
}

#[test]
fn typed_terminal_termination_matches_worker_acceptance_and_payload() {
    let body = json!({ "terminalId": " terminal-1 ", "requestId": " request-2 ", "extra": true });
    for body in forms(body, &["terminalId", "requestId"], 256) {
        let actual = accepted(terminal_body::<TerminalTerminateHttpRequest>(body.clone()));
        assert_eq!(
            actual.map(|request| request.0),
            parse_terminal_terminate_request(&body),
            "{body}"
        );
    }
}

#[test]
fn typed_terminal_rename_matches_worker_acceptance_and_payload() {
    let body = json!({ "terminalId": "terminal-1", "title": " Terminal title ", "extra": true });
    let mut inputs = forms(body, &["terminalId", "title"], TERMINAL_TITLE_MAX_LENGTH);
    for length in [
        TERMINAL_TITLE_MAX_LENGTH / 2,
        TERMINAL_TITLE_MAX_LENGTH / 2 + 1,
    ] {
        inputs.push(json!({ "terminalId": "terminal-1", "title": "\u{1f600}".repeat(length) }));
    }
    for body in inputs {
        let actual = accepted(terminal_body::<TerminalRenameHttpRequest>(body.clone()));
        assert_eq!(
            actual.map(|request| request.0),
            parse_terminal_rename_request(&body),
            "{body}"
        );
    }
}

fn accepted<T>(request: Result<T, InvalidRequestBody>) -> Option<T> {
    request.map_or_else(
        |error| {
            assert!(!error.is_unsupported_shape(), "{error}");
            None
        },
        Some,
    )
}
use garcon_cases::{markers::expand_repeats, unknown};
