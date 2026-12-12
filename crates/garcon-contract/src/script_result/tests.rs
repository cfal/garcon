use super::*;

const VIEW: &str = "41a9eae5-d032-4acd-97d9-411408afc8ae";

fn success(value: ScriptReturn) -> ScriptResultEnvelope {
    ScriptResultEnvelope::success(VIEW.into(), 72, value, ScriptPersistStatus::Unchanged)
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
            code: "LUA_SYNTAX".into(),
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
        } if code == "LUA_SYNTAX"
    ));
    assert!(parse_script_result_notice(&text.replace("\"line\":2", "\"line\":null")).is_none());
}
