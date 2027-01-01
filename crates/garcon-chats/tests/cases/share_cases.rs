use std::path::Path;

use garcon_cases::{CaseError, replay, round_tripped};
use garcon_chats::shares::{page::SharePage, render_shared_chat_text, withhold_execution_context};
use garcon_stores::shares::{
    ShareIndexEntry, ShareSnapshotHeader, decode_legacy_share_snapshot, decode_share_snapshot,
    decode_share_snapshot_header, encode_share_snapshot, is_valid_share_token,
    normalize_share_index_entry,
};
use serde_json::{Value, json};

fn header(value: &Value) -> ShareSnapshotHeader {
    let s = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
    let n = |value: &Value| garcon_js::json::as_number(value).unwrap_or_default() as u64;
    ShareSnapshotHeader {
        entry: ShareIndexEntry {
            share_token: s("shareToken"),
            chat_id: s("chatId"),
            title: s("title"),
            agent_id: s("agentId"),
            model: s("model"),
            project_path: s("projectPath"),
            shared_at: s("sharedAt"),
        },
        origin: value["origin"].as_object().map(|origin| {
            garcon_contract::share_types::SharedChatOrigin {
                transcript_view_id: origin["transcriptViewId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                last_ordinal: n(&origin["lastOrdinal"]),
            }
        }),
        message_count: n(&value["messageCount"]),
        frozen_message_count: value.get("frozenMessageCount").map(n),
    }
}

fn dispatch(name: &str, arguments: &[Value]) -> Result<Value, CaseError> {
    let args = arguments
        .iter()
        .map(|a| {
            round_tripped(name, Some(a)).map(|a| a.map(|a| a.into_owned()).unwrap_or(Value::Null))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let value = |index| args.get(index).unwrap_or(&Value::Null);
    let str = |index| value(index).as_str().unwrap_or("");
    Ok(match name {
        "isValidShareToken" => json!(is_valid_share_token(str(0))),
        "normalizeShareIndexEntry" => json!(normalize_share_index_entry(str(0), value(1))),
        "decodeLegacyShareSnapshot" => json!(decode_legacy_share_snapshot(str(0), value(1))),
        "decodeShareSnapshotHeader" => json!(decode_share_snapshot_header(str(0), str(1))),
        "decodeShareSnapshot" => decode_share_snapshot(str(0), str(1))
            .map(|snapshot| json!({"header": snapshot.header, "messages": snapshot.messages}))
            .unwrap_or(Value::Null),
        "encodeShareSnapshot" => {
            let head = header(value(0));
            let rows = value(1)
                .as_array()
                .ok_or_else(|| CaseError::undeliverable("snapshot rows are not an array"))?;
            let output = encode_share_snapshot(&head, rows)
                .map_err(|e| CaseError::new("Error", e.to_string()))?;
            json!(String::from_utf8(output).unwrap())
        }
        "withholdExecutionContext" => withhold_execution_context(value(0).clone()),
        "renderSharedChatText" => {
            let declared = header(value(0));
            let entry = declared.entry;
            let snapshot = garcon_contract::share_types::SharedChatSnapshot {
                share_token: entry.share_token,
                chat_id: entry.chat_id,
                title: entry.title,
                agent_id: entry.agent_id,
                model: entry.model,
                project_path: entry.project_path,
                shared_at: entry.shared_at,
                origin: declared.origin,
                frozen_message_count: declared.frozen_message_count,
                messages: value(0)["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned()
                    .map(Into::into)
                    .collect(),
            };
            json!(
                render_shared_chat_text(&snapshot)
                    .map_err(|e| CaseError::new("Error", e.to_string()))?
            )
        }
        "renderStandaloneSharedHtml" | "injectSharedChatContext" => {
            let inject = name == "injectSharedChatContext";
            let i = usize::from(inject);
            let header = header(value(i));
            let title = value(i + 3);
            let page = SharePage {
                snapshot: &header,
                token: str(i + 1),
                canonical_url: str(i + 2),
                app_title: title["title"].as_str().unwrap_or_default(),
                app_title_version: garcon_js::json::as_number(&title["version"]).unwrap_or_default()
                    as u64,
                base_path: str(i + 4),
            };
            json!(if inject {
                page.inject(str(0))
            } else {
                page.standalone()
            })
        }
        _ => return Err(CaseError::unhandled(name)),
    })
}

#[test]
fn share_transforms_match_the_recorded_bun_bytes() {
    let cases = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    for name in [
        "share-snapshot-format",
        "share-page",
        "share-transcript",
        "share-public-messages",
    ] {
        replay(cases.join(name), dispatch);
    }
}

fn script_snapshot(messages: Vec<Value>) -> garcon_contract::share_types::SharedChatSnapshot {
    garcon_contract::share_types::SharedChatSnapshot {
        share_token: "synthetic".into(),
        chat_id: "chat".into(),
        title: "Scripts".into(),
        agent_id: "codex".into(),
        model: "fixture".into(),
        project_path: "/synthetic".into(),
        shared_at: "now".into(),
        origin: None,
        frozen_message_count: None,
        messages: messages.into_iter().map(Into::into).collect(),
    }
}

#[test]
fn shared_text_puts_the_sent_names_under_one_heading() {
    let snapshot = script_snapshot(vec![json!({
        "type":"transcript-notice", "timestamp":"now", "content":"Preambles applied",
        "detail":{"type":"preamble-application","preambles":[
            {"id":"3502b645-222b-49d2-ac39-1c91f9fb1174","title":"Review"},
            {"id":"80becfa6-c9c7-4b31-9190-fd23c0bedf9c","title":"Security"}
        ]}
    })]);
    let text = render_shared_chat_text(&snapshot).unwrap();
    assert!(
        text.trim_end()
            .ends_with("[Sent to the agent] now\nReview; Security"),
        "{text}"
    );
}

#[test]
fn shared_plain_text_summarizes_script_evidence_without_wire_payloads() {
    let view_id = "41a9eae5-d032-4acd-97d9-411408afc8ae";
    let tool_id = format!("garcon-script:{view_id}");
    let messages = vec![
        json!({
            "type": "garcon-script-tool-use",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "toolId": tool_id,
            "source": {"code": "SECRET_SCRIPT_SOURCE_SENTINEL"},
            "kind": "ordinary"
        }),
        json!({
            "type": "tool-result",
            "timestamp": "2026-11-28T09:00:01.000Z",
            "toolId": tool_id,
            "content": {
                "type": "garcon-script-result",
                "requestViewId": view_id,
                "requestOrdinal": 1,
                "status": "ok",
                "returnKind": "value",
                "effectCount": 1
            },
            "isError": false
        }),
        json!({
            "type": "tool-result",
            "timestamp": "2026-11-28T09:00:02.000Z",
            "toolId": tool_id,
            "content": {
                "type": "garcon-script-result",
                "requestViewId": view_id,
                "requestOrdinal": 2,
                "status": "error",
                "returnKind": "silent",
                "effectCount": 3,
                "code": "SYNTAX",
                "line": 9,
                "denialCause": "rule",
                "executorId": "EXECUTOR_SENTINEL"
            },
            "isError": true
        }),
        json!({
            "type": "tool-result",
            "timestamp": "2026-11-28T09:00:03.000Z",
            "toolId": tool_id,
            "content": {
                "type": "garcon-script-result",
                "requestViewId": view_id,
                "requestOrdinal": 3,
                "status": "unknown",
                "returnKind": "silent",
                "effectCount": 0
            },
            "isError": false
        }),
        json!({
            "type": "garcon-script-update",
            "timestamp": "2026-11-28T09:00:04.000Z",
            "toolId": tool_id,
            "updateId": "watch:0",
            "kind": "watch",
            "status": "ok",
            "count": 4,
            "requestViewId": view_id,
            "requestOrdinal": 1
        }),
        json!({
            "type": "garcon-script-update",
            "timestamp": "2026-11-28T09:00:05.000Z",
            "toolId": tool_id,
            "updateId": "child:1",
            "kind": "child",
            "status": "error",
            "count": 2,
            "code": "RUNTIME",
            "requestViewId": view_id,
            "requestOrdinal": 2
        }),
        json!({
            "type": "permission-request",
            "timestamp": "2026-11-28T09:00:06.000Z",
            "permissionOccurrenceId": "occurrence",
            "requestedTool": {
                "type": "garcon-script-tool-use",
                "timestamp": "2026-11-28T09:00:06.000Z",
                "toolId": tool_id,
                "source": {"code": "SECRET_PERMISSION_SOURCE_SENTINEL"},
                "kind": "ordinary"
            },
            "reason": "Run the script"
        }),
        json!({
            "type": "garcon-script-tool-use",
            "timestamp": "2026-11-28T09:00:07.000Z",
            "toolId": tool_id,
            "source": {"code": "MALFORMED_SOURCE_SENTINEL"}
        }),
        json!({
            "type": "tool-result",
            "timestamp": "2026-11-28T09:00:08.000Z",
            "toolId": tool_id,
            "content": {
                "type": "garcon-script-result",
                "payload": "PAYLOAD_SENTINEL"
            },
            "isError": true
        }),
        json!({
            "type": "tool-result",
            "timestamp": "2026-11-28T09:00:09.000Z",
            "toolId": "tool",
            "content": {"text": "plain"},
            "isError": false
        }),
    ];
    let expected = [
        "[Garcon Script] 2026-11-28T09:00:00.000Z\nGarcon Script request.\nSource withheld.",
        "[Tool Result] 2026-11-28T09:00:01.000Z\nGarcon Script result\nValue returned\nRecorded effects 1",
        "[Tool Result Error] 2026-11-28T09:00:02.000Z\nGarcon Script result\nScript failed\nCode SYNTAX\nLine 9\nAn executor Script rule denied this operation.\nRecorded effects 3",
        "[Tool Result] 2026-11-28T09:00:03.000Z\nGarcon Script result\nScript outcome unknown\nRecorded effects 0",
        "[Script Update] 2026-11-28T09:00:04.000Z\nWatch update\nCompleted\nCount 4",
        "[Script Update] 2026-11-28T09:00:05.000Z\nChild update\nScript failed\nCode RUNTIME\nCount 2",
        "[Permission Request] 2026-11-28T09:00:06.000Z\nRequested access for garcon script.\nGarcon Script request.\nSource withheld.\nAgent's reason: Run the script",
        "[Garcon Script] 2026-11-28T09:00:07.000Z\nGarcon Script request.\nSource withheld.",
        "[Tool Result Error] 2026-11-28T09:00:08.000Z\nGarcon Script result",
        "[Tool Result] 2026-11-28T09:00:09.000Z\n{\n  \"text\": \"plain\"\n}",
    ];
    let forbidden = [
        "SECRET_SCRIPT_SOURCE_SENTINEL",
        "SECRET_PERMISSION_SOURCE_SENTINEL",
        "MALFORMED_SOURCE_SENTINEL",
        "PAYLOAD_SENTINEL",
        "EXECUTOR_SENTINEL",
        view_id,
        "requestViewId",
        "requestOrdinal",
        "effectCount",
        "returnKind",
        "denialCause",
        "executorId",
        "toolId",
        "updateId",
        "garcon-script-result",
        "garcon-script-tool-use",
        "garcon-script-update",
        "\"source\"",
        "\"code\"",
        "\"count\"",
        "\"type\"",
    ];
    let withheld: Vec<Value> = messages
        .iter()
        .cloned()
        .map(withhold_execution_context)
        .collect();
    for input in [messages, withheld] {
        let rendered = render_shared_chat_text(&script_snapshot(input)).unwrap();
        for &text in &expected {
            assert!(rendered.contains(text), "missing {text:?} in {rendered}");
        }
        for &text in &forbidden {
            assert!(!rendered.contains(text), "found {text:?} in {rendered}");
        }
    }
}
