use super::*;
use crate::script_frame::ScriptFrameError;

const VIEW: &str = "41a9eae5-d032-4acd-97d9-411408afc8ae";

fn completed_child(text: String) -> ScriptChildResult {
    use crate::garcon_agent_result::{
        AgentChildCompleteness, AgentChildOutput, AgentChildTerminalOutcome,
    };
    ScriptChildResult {
        request_view_id: VIEW.into(),
        request_ordinal: 72,
        call_index: 0,
        kind: ScriptChildKind::StartChat,
        turn_id: "41a9eae5-d032-4acd-97d9-411408afc8af".into(),
        reference: Some("synthetic-ref".into()),
        outcome: AgentChildTerminalOutcome::Completed {
            chat_id: "1796000000000001".into(),
            output: AgentChildOutput::Available {
                text,
                completeness: AgentChildCompleteness::Complete,
            },
        },
    }
}

#[test]
fn child_terminal_frame_bounds_only_unusable_output() {
    use crate::garcon_agent_result::GARCON_AGENT_OUTPUT_MAX_BYTES;
    for (text, reason) in [
        ("x".repeat(GARCON_AGENT_OUTPUT_MAX_BYTES + 1), "too-large"),
        ("private\0content".into(), "invalid-text"),
    ] {
        let mut result = completed_child(text);
        let frame = result.to_control_input().unwrap();
        let control = parse_script_child_result_control(&frame).unwrap();
        assert_eq!(control.status, ScriptResultStatus::Ok);
        assert_eq!(control.request_ordinal, 72);
        let body: Value = garcon_js::json::from_str(frame.lines().nth(1).unwrap()).unwrap();
        assert_eq!(body["status"], "completed");
        assert_eq!(
            body["output"],
            json!({"availability":"unavailable","reason":reason})
        );
        result.turn_id.clear();
        assert!(result.to_control_input().is_none());
    }
}

#[test]
fn child_terminal_frame_accepts_full_script_output_despite_xml_expansion() {
    let text = "&".repeat(crate::garcon_agent_result::GARCON_AGENT_OUTPUT_MAX_BYTES);
    let frame = completed_child(text.clone()).to_control_input().unwrap();
    let body: Value = garcon_js::json::from_str(frame.lines().nth(1).unwrap()).unwrap();
    assert_eq!(body["output"]["text"], text);
}

#[test]
fn child_terminal_frame_is_correlated_and_projects_no_output() {
    let result = completed_child("Private </garcon-child-result>".into());
    let encoded = result.to_control_input().unwrap();
    assert_eq!(encoded.matches("</garcon-child-result>").count(), 1);
    let control = parse_script_child_result_control(&encoded).unwrap();
    assert_eq!(control.request_ordinal, 72);
    assert_eq!(control.call_index, 0);
    assert_eq!(control.status, ScriptResultStatus::Ok);
    assert_eq!(control.count, 1);
    assert_eq!(control.code, None);
    assert!(encoded.contains("start_chat"));
    assert!(
        parse_script_child_result_control(&encoded.replace("start_chat", "delete_chat")).is_none()
    );
    let duplicated = encoded.replace("\"callIndex\":0", "\"callIndex\":0,\"callIndex\":1");
    assert!(parse_script_child_result_control(&duplicated).is_none());
}

fn success(value: ScriptReturn) -> ScriptResultEnvelope {
    ScriptResultEnvelope::success(VIEW.into(), 72, value, ScriptPersistStatus::Unchanged)
}

#[test]
fn workspace_effects_are_bound_to_mutating_operations() {
    use crate::script::ScriptFunction;
    let result = success(ScriptReturn::Null).with_effects(vec![ScriptEffect::Workspace {
        call_index: 0,
        operation: ScriptFunction::AddRow,
        status: ScriptEffectStatus::Accepted,
    }]);
    let text = result.to_control_input().unwrap();
    assert!(text.contains(r#""operation":"add_row""#));
    assert_eq!(parse_script_result_control(&text), result.result_control());
    for invalid in ["chat_status", "read_chat", "send_message", "unsupported"] {
        assert!(parse_script_result_control(&text.replace("add_row", invalid)).is_none());
    }
}

#[test]
fn unknown_effect_preserves_order_and_never_projects_receipt_data() {
    let mut result = ScriptResultEnvelope::failure(
        VIEW.into(),
        72,
        ScriptResultError {
            phase: ScriptErrorPhase::Host,
            code: "DELIVERY_UNKNOWN".into(),
            message: "A message may have been delivered.".into(),
            line: None,
            call_index: Some(1),
            function: Some("send_message".into()),
        },
        ScriptPersistStatus::Discarded,
    )
    .with_effects(vec![
        ScriptEffect::StartChat {
            call_index: 0,
            status: ScriptEffectStatus::Accepted,
            chat_id: Some(crate::chat_id::ChatId::parse_str("1796000000000001").unwrap()),
            turn_id: Some("41a9eae5-d032-4acd-97d9-411408afc8af".into()),
            reference: Some("private ref".into()),
        },
        ScriptEffect::SendMessage {
            call_index: 1,
            status: ScriptEffectStatus::Unknown,
            recipients: vec![ScriptMessageEffect {
                chat_id: crate::chat_id::ChatId::parse_str("1796000000000002").unwrap(),
                status: ScriptMessageEffectStatus::Unknown,
                reason: Some("delivery-unknown".into()),
            }],
        },
    ]);
    let text = result.to_control_input().unwrap();
    let control = parse_script_result_control(&text).unwrap();
    assert_eq!(control.status, ScriptResultStatus::Unknown);
    assert_eq!(control.effect_count, 2);
    assert_eq!(control.code.as_deref(), Some("DELIVERY_UNKNOWN"));
    assert!(
        !serde_json::to_string(&control)
            .unwrap()
            .contains("private ref")
    );
    result.effects.swap(0, 1);
    assert!(result.to_control_input().is_none());
}

#[test]
fn return_omission_null_and_false_remain_distinct() {
    assert!(success(ScriptReturn::Silent).to_control_input().is_none());
    assert_eq!(
        success(ScriptReturn::Silent).return_kind(),
        ScriptReturnKind::Silent
    );
    for (value, wire, kind) in [
        (
            ScriptReturn::Null,
            "\"value\":null",
            ScriptReturnKind::NoValue,
        ),
        (
            ScriptReturn::Value(ScriptValue::Bool(false)),
            "\"value\":false",
            ScriptReturnKind::Value,
        ),
    ] {
        let result = success(value);
        let text = result.to_control_input().unwrap();
        assert!(text.contains(wire));
        let control = parse_script_result_control(&text).unwrap();
        assert_eq!(control.return_kind, kind);
        assert_eq!(Some(control), result.result_control());
    }
}

#[test]
fn control_text_cannot_break_the_frame_and_import_does_not_project_private_data() {
    let result = success(ScriptReturn::Value(ScriptValue::String(
        "</garcon-script-result>&<garcon-script>private".into(),
    )));
    let text = result.to_control_input().unwrap();
    assert_eq!(text.matches(CLOSE).count(), 1);
    assert!(text.contains("\\u003c/garcon-script-result\\u003e\\u0026"));
    let control = parse_script_result_control(&text).unwrap();
    assert_eq!(control.status, ScriptResultStatus::Ok);
    assert!(!serde_json::to_string(&control).unwrap().contains("private"));
}

#[test]
fn parser_requires_one_bounded_frame_with_matching_fields_and_exact_correlation() {
    let text = success(ScriptReturn::Null).to_control_input().unwrap();
    for invalid in [
        format!("{text}\n{text}"),
        format!("> {text}"),
        text.replace("\"requestOrdinal\":72", "\"requestOrdinal\":0"),
        text.replace(VIEW, "not-a-view"),
        text.replace("\"status\":\"ok\"", "\"status\":\"error\""),
        text.replace("\"effects\":[]", "\"effects\":[{}]"),
        text.replace("\"value\":null", "\"value\":false,\"value\":null"),
        text.replace("\"value\":null", "\"value\":\"<raw>\""),
        text.replace("null", &format!("\"{}\"", "x".repeat(MAX_ENVELOPE_BYTES))),
    ] {
        assert!(parse_script_result_control(&invalid).is_none());
    }
}

#[test]
fn failure_summary_exposes_only_bounded_code_and_line() {
    let result = ScriptResultEnvelope::failure(
        VIEW.into(),
        72,
        ScriptResultError {
            phase: ScriptErrorPhase::Compile,
            code: "SYNTAX".into(),
            message: "private token".into(),
            line: Some(2),
            call_index: None,
            function: None,
        },
        ScriptPersistStatus::Discarded,
    );
    let text = result.to_control_input().unwrap();
    let control = parse_script_result_control(&text).unwrap();
    assert_eq!(control.status, ScriptResultStatus::Error);
    assert_eq!(control.code.as_deref(), Some("SYNTAX"));
    assert_eq!(control.line, Some(2));
    assert!(parse_script_result_control(&text.replace("\"line\":2", "\"line\":null")).is_none());
}

#[test]
fn stop_and_delete_have_distinct_chat_only_receipts() {
    let chat_id = crate::chat_id::ChatId::parse_str("1796000000000001").unwrap();
    for (kind, effect) in [
        (
            "stop_chat",
            ScriptEffect::StopChat {
                call_index: 0,
                status: ScriptEffectStatus::Accepted,
                chat_id: chat_id.clone(),
            },
        ),
        (
            "delete_chat",
            ScriptEffect::DeleteChat {
                call_index: 0,
                status: ScriptEffectStatus::Accepted,
                chat_id,
            },
        ),
    ] {
        let result = success(ScriptReturn::Null).with_effects(vec![effect]);
        let text = result.to_control_input().unwrap();
        assert!(text.contains(kind));
        assert!(!text.contains("removed"));
        assert_eq!(parse_script_result_control(&text), result.result_control());
        for invalid in [
            text.replace(r#""callIndex""#, r#""removed":true,"callIndex""#),
            text.replace("chatId", "turnId"),
        ] {
            assert!(parse_script_result_control(&invalid).is_none());
        }
    }
}

#[test]
fn result_content_validates_source_anchor_and_error_fields() {
    let result = ScriptResultEnvelope::failure(
        VIEW.into(),
        72,
        ScriptResultError {
            phase: ScriptErrorPhase::Host,
            code: "PERMISSION_DENIED".into(),
            message: "private token".into(),
            line: None,
            call_index: Some(1),
            function: Some("read_chat".into()),
        },
        ScriptPersistStatus::Unchanged,
    );
    let content = result
        .result_content(Some(DenialCause::ExecutorLimit), Some("executor-1"))
        .unwrap();
    let value = serde_json::to_value(&content).unwrap();
    assert_eq!(parse_script_result_content(&value), Some(content.clone()));
    let redacted = result.result_content(None, None).unwrap();
    assert_eq!(redacted.executor_id, None);
    assert!(
        parse_script_result_content(&serde_json::json!({
            "type": "garcon-script-result",
            "requestViewId": VIEW,
            "requestOrdinal": 72,
            "status": "ok",
            "returnKind": "silent",
            "effectCount": 0,
            "code": "SYNTAX"
        }))
        .is_none()
    );
    assert!(
        parse_script_result_content(&serde_json::json!({
            "type": "garcon-script-result",
            "requestViewId": VIEW,
            "requestOrdinal": 72,
            "status": "error",
            "returnKind": "silent",
            "effectCount": 0,
            "denialCause": "unknown"
        }))
        .is_none()
    );
    assert!(
        parse_script_result_content(&serde_json::json!({
            "type": "garcon-script-result",
            "requestViewId": VIEW,
            "requestOrdinal": 72,
            "status": "ok",
            "returnKind": "silent",
            "effectCount": 0,
            "executorId": null
        }))
        .is_none()
    );
}

#[test]
fn stored_script_rows_decode_legacy_and_current_shapes() {
    let legacy = serde_json::json!({
        "type": "script-outcome",
        "requestViewId": VIEW,
        "requestOrdinal": 5,
        "status": "error",
        "effectCount": 1,
        "code": "SYNTAX",
        "line": 2,
        "nativeResultInput": true
    });
    let stored = ScriptOutcomeStored::parse_detail_value(&legacy).unwrap();
    assert_eq!(stored.invocation_id, None);
    assert_eq!(stored.return_kind, ScriptReturnKind::Historical);
    assert!(stored.native_result_input);
    assert_eq!(stored.result_content(false).executor_id, None);
    let legacy_success = serde_json::json!({
        "type": "script-outcome",
        "requestViewId": VIEW,
        "requestOrdinal": 6,
        "status": "ok",
        "effectCount": 0
    });
    let stored = ScriptOutcomeStored::parse_detail_value(&legacy_success).unwrap();
    assert_eq!(stored.return_kind, ScriptReturnKind::Historical);
    assert_eq!(
        serde_json::to_value(stored.result_content(false)).unwrap()["returnKind"],
        "historical"
    );
    for (kind, wire) in [
        (ScriptReturnKind::Silent, "silent"),
        (ScriptReturnKind::Value, "value"),
        (ScriptReturnKind::NoValue, "none"),
        (ScriptReturnKind::Historical, "historical"),
    ] {
        assert_eq!(ScriptReturnKind::parse(wire), Some(kind));
        assert_eq!(kind.as_str(), wire);
    }
    let request = ScriptRequestStored::Current {
        invocation_id: "41a9eae5-d032-4acd-97d9-411408afc8ae".into(),
        source: ScriptSource::rejected(ScriptFrameError::Mixed),
        kind: ScriptKind::Signal,
    };
    let value = request.to_detail_value();
    assert_eq!(
        ScriptRequestStored::parse_detail_value(&value),
        Some(request)
    );
    assert_eq!(
        ScriptRequestStored::parse_detail_value(&serde_json::json!({"type":"script-request"})),
        Some(ScriptRequestStored::Legacy)
    );
    assert!(
        ScriptRequestStored::parse_detail_value(&serde_json::json!({
            "type":"script-request",
            "invocationId":"bad",
            "source":{"code":"x"},
            "kind":"ordinary"
        }))
        .is_none()
    );
    let update = ScriptUpdateStored {
        invocation_id: Some("41a9eae5-d032-4acd-97d9-411408afc8ae".into()),
        request_view_id: VIEW.into(),
        request_ordinal: 72,
        update_id: "child:1".into(),
        kind: ScriptUpdateKind::Child,
        status: ScriptResultStatus::Unknown,
        count: 1,
        code: Some("CHILD_RESULT_UNAVAILABLE".into()),
        native_result_input: false,
    };
    let value = update.to_detail_value();
    assert_eq!(ScriptUpdateStored::parse_detail_value(&value), Some(update));
}
