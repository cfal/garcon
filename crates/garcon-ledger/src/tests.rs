use crate::contracts::{
    LedgerAgentSwitchDetail, LedgerNoticeDetail, LedgerRowData, LedgerRowDraft,
};
use serde_json::{Value, json};

mod codec_attachments;
mod codec_properties;
mod storage;

pub(crate) fn watch_frame(
    view: &str,
    ordinal: u64,
    object: garcon_contract::script::ScriptObject,
) -> String {
    let payload = serde_json::json!({
        "requestViewId": view, "requestOrdinal": ordinal, "status": "ok",
        "effects": [], "chatDataStatus": "unchanged", "value": object
    });
    format!("<garcon-script-result>\n{payload}\n</garcon-script-result>")
}

pub(crate) fn watch_control(view: &str, ordinal: u64, members: &[(&str, Option<&str>)]) -> String {
    use garcon_contract::script::{ScriptObject, ScriptValue};

    let turns = members
        .iter()
        .enumerate()
        .map(|(index, (status, archive_status))| {
            let mut fields = ScriptObject::from([
                (
                    "chat_id".into(),
                    ScriptValue::String("1796000000000001".into()),
                ),
                (
                    "turn_id".into(),
                    ScriptValue::String(format!("synthetic-turn-{index}")),
                ),
                ("status".into(), ScriptValue::String((*status).into())),
                ("best_effort".into(), ScriptValue::Bool(false)),
                (
                    "text".into(),
                    ScriptValue::String("synthetic-private-watch-return".into()),
                ),
            ]);
            if let Some(archive_status) = archive_status {
                fields.insert(
                    "archive_status".into(),
                    ScriptValue::String((*archive_status).into()),
                );
            }
            ScriptValue::Object(fields)
        })
        .collect();
    let object = ScriptObject::from([
        (
            "watch_id".into(),
            ScriptValue::String("33333333-3333-4333-8333-333333333333".into()),
        ),
        ("turns".into(), ScriptValue::Array(turns)),
    ]);
    watch_frame(view, ordinal, object)
}

pub(crate) fn watch_result_detail(view: &str, ordinal: u64) -> Value {
    json!({
        "type": "script-outcome",
        "requestViewId": view,
        "requestOrdinal": ordinal,
        "status": "ok",
        "effectCount": 0,
        "title": "Garcon Script watch",
    })
}

pub(crate) fn script_request(invocation_id: Option<&str>) -> Value {
    match invocation_id {
        Some(id) => json!({
            "type": "script-request",
            "invocationId": id,
            "source": {"code": "return 1"},
            "kind": "ordinary",
        }),
        None => json!({"type": "script-request"}),
    }
}

pub(crate) fn script_result(
    kind: &str,
    invocation_id: Option<&str>,
    request_view_id: &str,
    request_ordinal: Value,
    native_result_input: bool,
) -> Value {
    let mut detail = if kind == "script-outcome" {
        json!({
            "type": "script-outcome",
            "requestViewId": request_view_id,
            "requestOrdinal": request_ordinal,
            "status": "ok",
            "returnKind": "value",
            "effectCount": 0,
        })
    } else {
        json!({
            "type": "script-update",
            "requestViewId": request_view_id,
            "requestOrdinal": request_ordinal,
            "updateId": "child:0",
            "kind": "child",
            "status": "ok",
            "count": 1,
        })
    };
    if let Some(id) = invocation_id {
        detail["invocationId"] = json!(id);
    }
    if native_result_input {
        detail["nativeResultInput"] = json!(true);
    }
    detail
}

pub(crate) fn draft_message(draft: &LedgerRowDraft) -> &str {
    let LedgerRowData::Notice { message, .. } = &draft.data else {
        panic!("expected a notice draft");
    };
    message
}

pub(crate) fn draft_detail(draft: &LedgerRowDraft) -> &Value {
    let LedgerRowData::Notice {
        detail: LedgerNoticeDetail::Other(detail),
        ..
    } = &draft.data
    else {
        panic!("expected a notice draft");
    };
    detail.as_value()
}

pub(crate) fn agent_switch_detail() -> LedgerAgentSwitchDetail {
    LedgerAgentSwitchDetail {
        from_executor_id: None,
        to_executor_id: None,
        from_agent_id: "claude".into(),
        to_agent_id: "codex".into(),
        from_model: None,
        to_model: None,
    }
}
