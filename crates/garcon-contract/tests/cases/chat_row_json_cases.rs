use garcon_cases::{CaseError, replay, text};
use garcon_contract::chat_row_contracts::parse_add_chat_row_request;
use garcon_js::json::{from_slice, parse_well_formed};
use serde_json::Value;

fn dispatch(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    if function != "parseChatRowJson" {
        return Err(CaseError::unhandled(function));
    }
    let input = text(function, args.first())?
        .ok_or_else(|| CaseError::undeliverable("expected JSON text"))?;
    let body = parse_well_formed(input)
        .map_err(|error| CaseError::new("WellFormedJsonError", error.to_string()))?;
    let request = parse_add_chat_row_request(&body)
        .map_err(|error| CaseError::new("CommandRequestValidationError", error.message))?;
    let serialized = serde_json::to_vec(&request).unwrap();
    from_slice(&serialized).map_err(|error| CaseError::undeliverable(error.to_string()))
}

#[test]
fn replays_raw_chat_row_json() {
    replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/common/chat-row-json"
        ),
        dispatch,
    );
}
