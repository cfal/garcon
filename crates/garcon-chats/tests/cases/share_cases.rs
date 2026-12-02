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
