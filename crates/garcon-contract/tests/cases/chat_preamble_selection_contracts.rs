use garcon_cases::{CaseError, replay_with_expected_wildcards, unknown};
use garcon_contract::chat_preamble_selection_contracts::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::bun::bun_fixtures;

#[test]
fn chat_preamble_selection_cases_match() {
    let stats = replay_with_expected_wildcards(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/common/chat-preamble-selection-contracts"
        ),
        118,
        |function, args| {
            let value = unknown(function, args.first())?;
            match function {
                "parsePreambleSelectionPreviewRequest" => {
                    PreambleSelectionPreviewRequest::decode(&value)
                        .map(|result| json!(result))
                        .map_err(|error| {
                            CaseError::new("CommandRequestValidationError", error.message)
                        })
                }
                "parseUpdateChatPreambleSelectionRequest" => {
                    UpdateChatPreambleSelectionRequest::decode(&value)
                        .map(|result| json!(result))
                        .map_err(|error| {
                            CaseError::new("CommandRequestValidationError", error.message)
                        })
                }
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
    assert_eq!(stats.passed, 134);
}

#[test]
fn preview_preserves_the_original_field_order() {
    #[derive(Deserialize)]
    struct Fixture {
        input: Value,
        expected: String,
    }

    let output = bun_fixtures("chat-preamble-selection-fixtures.ts");
    assert_eq!(output.lines().count(), 2);
    for line in output.lines() {
        let fixture: Fixture = garcon_js::json::from_str(line).unwrap();
        let result = PreambleSelectionPreviewRequest::decode(&fixture.input).unwrap();
        assert_eq!(serde_json::to_string(&result).unwrap(), fixture.expected);
    }
}

#[test]
fn advertises_the_request_body_limit_used_by_the_routes() {
    assert_eq!(CHAT_PREAMBLE_SELECTION_BODY_MAX_BYTES, 32 * 1024);
}
