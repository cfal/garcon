use garcon_cases::{CaseError, replay, unknown};
use garcon_contract::terminal::{
    TerminalStreamServerMessage, TerminalStreamServerPayload,
    framing::{expand_terminal_message_for_delivery, serialize_terminal_message},
    parse_terminal_stream_server_message,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn terminal_wire(message: &TerminalStreamServerMessage) -> Result<Value, CaseError> {
    let wire =
        serialize_terminal_message(message).map_err(|e| CaseError::new("Error", e.to_string()))?;
    Ok(json!({
        "digest": format!("{:x}", Sha256::digest(wire.payload.as_bytes())),
        "byteLength": wire.byte_length,
    }))
}

#[test]
fn terminal_framing_cases_match() {
    let stats = replay(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/common/terminal-framing"
        ),
        |function, args| match function {
            "terminalFrameFixture" => {
                let message = unknown(function, args.first())?;
                let mut message = parse_terminal_stream_server_message(&message)
                    .ok_or_else(|| CaseError::unhandled(function))?;
                if let (TerminalStreamServerPayload::TerminalOutput { data, .. }, Some(repeat)) =
                    (&mut message.payload, args.get(1).and_then(Value::as_u64))
                {
                    *data = data.repeat(repeat as usize);
                }
                let mut wire = terminal_wire(&message)?;
                let frames = expand_terminal_message_for_delivery(&message)
                    .map_err(|error| CaseError::new("Error", error.to_string()))?;
                wire["frames"] = json!(
                    frames
                        .iter()
                        .map(terminal_wire)
                        .collect::<Result<Vec<_>, _>>()?
                );
                Ok(wire)
            }
            _ => Err(CaseError::unhandled(function)),
        },
    );
    assert_eq!(stats.total, 2);
    assert_eq!(stats.passed, stats.total);
    assert_eq!(stats.with_wildcards, 0);
}
