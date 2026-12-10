use garcon_contract::chat_command_contracts::SteerCommandRequest;
use serde_json::json;

use super::*;

const CHAT: &str = "1783725900000000";

fn refused<T: DeserializeOwned + std::fmt::Debug>(body: &Value) {
    let refused =
        deserialize_request::<T>(body, ErrorCode::VALIDATION_FAILED.as_str()).unwrap_err();
    assert!(!refused.is_unsupported_shape(), "{body}");
    let response = refused.response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
    let reply = response.body().as_ref().unwrap();
    let reply: Value = garcon_js::json::from_slice(reply).unwrap();
    assert_eq!(reply["errorCode"], "VALIDATION_FAILED", "{body}");
}

#[test]
fn run_and_steer_refuse_the_object_form_of_every_enum_before_dispatch() {
    let run = json!({
        "clientRequestId":"request","clientMessageId":"message","chatId":CHAT,
        "transcriptViewId":"view","command":"go","model":"fixture"
    });
    assert!(deserialize_request::<AgentRunCommandRequest>(&run, "VALIDATION_FAILED").is_ok());
    for (field, value) in [
        ("permissionMode", json!({"plan": null})),
        ("thinkingMode", json!({"low": null})),
        ("modelProtocol", json!({"openai-compatible": null})),
        (
            "permissionFallbackPolicy",
            json!({"require-explicit-bypass": null}),
        ),
    ] {
        let mut body = run.clone();
        body[field] = value;
        refused::<AgentRunCommandRequest>(&body);
    }
    let mut steer = json!({
        "clientRequestId":"request","clientMessageId":"message","chatId":CHAT,
        "transcriptViewId":"view","content":"also check","whenTurnUnavailable":"queue"
    });
    assert!(deserialize_request::<SteerCommandRequest>(&steer, "VALIDATION_FAILED").is_ok());
    steer["whenTurnUnavailable"] = json!({"queue": null});
    refused::<SteerCommandRequest>(&steer);
}
