use garcon_cases::{CaseError, replay, unknown};
use garcon_cli::commands::chat_permission::{
    PermissionControl, permission_decision_client_request_id,
};
use garcon_contract::chat_id::parse_chat_id;
use serde_json::json;

#[test]
fn permission_identity_matches_the_original() {
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/chat-permission"),
        |function, args| {
            if function != "permissionDecisionClientRequestId" {
                return Err(CaseError::unhandled(function));
            }
            let args = unknown(function, args.first())?;
            let text = |key: &str| args[key].as_str().unwrap().to_owned();
            let control = PermissionControl {
                chat_id: parse_chat_id(&args["chatId"])
                    .map_err(|error| CaseError::undeliverable(error.to_string()))?,
                permission_occurrence_id: text("permissionOccurrenceId"),
                run_id: text("runId"),
                server_instance_id: text("serverInstanceId"),
            };
            Ok(json!(
                permission_decision_client_request_id(&control).unwrap()
            ))
        },
    );
}
