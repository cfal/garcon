use super::*;

const VIEW: &str = "41a9eae5-d032-4acd-97d9-411408afc8ae";

#[test]
fn child_terminal_frame_is_correlated_and_projects_no_output() {
    use crate::garcon_agent_result::{
        AgentChildCompleteness, AgentChildOutput, AgentChildTerminalOutcome,
    };
    let result = ScriptChildResult {
        request_view_id: VIEW.into(),
        request_ordinal: 72,
        call_index: 0,
        kind: ScriptChildKind::StartChat,
        turn_id: "41a9eae5-d032-4acd-97d9-411408afc8af".into(),
        reference: Some("synthetic-ref".into()),
        outcome: AgentChildTerminalOutcome::Completed {
            chat_id: "1796000000000001".into(),
            output: AgentChildOutput::Available {
                text: "Private </garcon-child-result>".into(),
                completeness: AgentChildCompleteness::Complete,
            },
        },
    };
    let encoded = result.to_control_input().unwrap();
    assert_eq!(encoded.matches("</garcon-child-result>").count(), 1);
    let (summary, detail) = parse_script_child_result_notice(&encoded).unwrap();
    assert_eq!(summary, "Script child completed.");
    assert!(matches!(
        detail,
        TranscriptNoticeDetail::ScriptOutcome {
            request_ordinal: 72,
            status: ScriptNoticeStatus::Ok,
            ..
        }
    ));
    for (kind, current, old) in [
        (ScriptChildKind::StartChat, "start_chat", "start_agent"),
        (ScriptChildKind::ResumeChat, "resume_chat", "resume_agent"),
    ] {
        let frame = ScriptChildResult {
            kind,
            ..result.clone()
        }
        .to_control_input()
        .unwrap();
        assert!(frame.contains(current));
        assert_eq!(
            parse_script_child_result_notice(&frame.replace(current, old)),
            parse_script_child_result_notice(&frame)
        );
        assert!(parse_script_child_result_notice(&frame.replace(current, "delete_chat")).is_none());
    }
    let duplicated = encoded.replace("\"callIndex\":0", "\"callIndex\":0,\"callIndex\":1");
    assert!(parse_script_child_result_notice(&duplicated).is_none());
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
    assert_eq!(parse_script_result_notice(&text), Some(result.notice()));
    let tags = text.replace("add_row", "set_tags");
    assert_eq!(parse_script_result_notice(&tags), Some(result.notice()));
    for invalid in ["chat_status", "read_chat", "send_message", "unsupported"] {
        assert!(parse_script_result_notice(&text.replace("add_row", invalid)).is_none());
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
    let (summary, detail) = parse_script_result_notice(&text).unwrap();
    assert_eq!(summary, "Script outcome is unknown.");
    assert!(text.contains("start_chat"));
    for old in ["start_agent", "resume_agent"] {
        assert_eq!(
            parse_script_result_notice(&text.replace("start_chat", old)),
            Some(result.notice())
        );
    }
    assert!(matches!(
        detail,
        TranscriptNoticeDetail::ScriptOutcome {
            status: ScriptNoticeStatus::Unknown,
            effect_count: 2,
            ..
        }
    ));
    assert!(
        !serde_json::to_string(&detail)
            .unwrap()
            .contains("private ref")
    );
    let old = text.replace("start_chat", "stop_agent");
    let old = old
        .replace(r#""ref":"private ref","#, "")
        .replace(r#","turnId":"41a9eae5-d032-4acd-97d9-411408afc8af""#, "");
    for status in ["unknown", "rejected"] {
        let frame = old.replace("accepted", status);
        assert_eq!(parse_script_result_notice(&frame), Some(result.notice()));
        assert!(
            parse_script_result_notice(
                &frame.replace(r#""callIndex":0"#, r#""callIndex":0,"removed":false"#)
            )
            .is_none()
        );
    }
    result.effects.swap(0, 1);
    assert!(result.to_control_input().is_none());
}

#[test]
fn return_omission_null_and_false_remain_distinct() {
    assert!(success(ScriptReturn::Silent).to_control_input().is_none());
    for (value, wire) in [
        (ScriptReturn::Null, "\"value\":null"),
        (
            ScriptReturn::Value(ScriptValue::Bool(false)),
            "\"value\":false",
        ),
    ] {
        let result = success(value);
        let text = result.to_control_input().unwrap();
        assert!(text.contains(wire));
        assert_eq!(parse_script_result_notice(&text), Some(result.notice()));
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
    let (summary, detail) = parse_script_result_notice(&text).unwrap();
    assert_eq!(summary, "Script completed.");
    assert!(!serde_json::to_string(&detail).unwrap().contains("private"));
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
        assert!(parse_script_result_notice(&invalid).is_none());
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
    let (summary, detail) = parse_script_result_notice(&text).unwrap();
    assert_eq!(summary, "Script failed.");
    assert!(matches!(
        detail,
        TranscriptNoticeDetail::ScriptOutcome {
            status: ScriptNoticeStatus::Error,
            code: Some(code),
            line: Some(2),
            ..
        } if code == "SYNTAX"
    ));
    assert!(parse_script_result_notice(&text.replace("\"line\":2", "\"line\":null")).is_none());
}

#[test]
fn stop_and_delete_have_distinct_receipts_and_import_old_stop_outcomes() {
    let chat_id = crate::chat_id::ChatId::parse_str("1796000000000001").unwrap();
    for (kind, removed, effect) in [
        (
            "stop_chat",
            false,
            ScriptEffect::StopChat {
                call_index: 0,
                status: ScriptEffectStatus::Accepted,
                chat_id: chat_id.clone(),
            },
        ),
        (
            "delete_chat",
            true,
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
        assert_eq!(parse_script_result_notice(&text), Some(result.notice()));
        let old = text.replace(kind, "stop_agent");
        let receipt = old.replace(
            r#""callIndex""#,
            &format!(r#""removed":{removed},"callIndex""#),
        );
        assert_eq!(parse_script_result_notice(&receipt), Some(result.notice()));
        let body = receipt
            .strip_prefix(OPEN)
            .unwrap()
            .strip_suffix(CLOSE)
            .unwrap();
        assert!(garcon_js::json::from_str::<ScriptResultEnvelope>(body).is_err());
        for invalid in [
            old,
            receipt.replace("stop_agent", kind),
            receipt.replace(&removed.to_string(), "null"),
            receipt.replace("removed", "remove"),
            receipt.replace("accepted", "rejected"),
            text.replace("chatId", "turnId"),
        ] {
            assert!(parse_script_result_notice(&invalid).is_none());
        }
    }
}
