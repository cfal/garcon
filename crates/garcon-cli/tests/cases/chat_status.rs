use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::{
    args::connection_options::CliConnectionOptions, commands::chat_status::format_chat_status,
};
use garcon_contract::chat_snapshot::parse_chat_snapshot_response;
use serde_json::json;

#[test]
fn chat_status_text_matches_the_original() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/chat-status"),
        |function, args| {
            if function != "formatChatStatus" {
                return Err(CaseError::unhandled(function));
            }
            let raw = unknown(function, args.first())?;
            let snapshot = parse_chat_snapshot_response(&raw)
                .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            let connection = unknown(function, args.get(1))?;
            let connection: Option<CliConnectionOptions> =
                serde_json::from_value(connection.into_owned())
                    .map_err(|error| CaseError::undeliverable(error.to_string()))?;
            Ok(json!(
                format_chat_status(&snapshot, connection.as_ref()).unwrap()
            ))
        },
    );
}
