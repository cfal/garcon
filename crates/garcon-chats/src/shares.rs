pub mod page;
mod transcript;

use garcon_base::{
    errors::DiagnosticError,
    stored_json::{MalformedStoredJsonError, parse_stored_json},
    task_worker::TaskFailure,
};
use garcon_ledger::{
    codec::{StoredLedgerRow, decode_stored_ledger_row},
    presentation::ledger_row_to_message,
};
use garcon_stores::shares::{
    RenderShareRows, RenderedShareSnapshot, ShareSnapshotFormat, ShareSnapshotHeader,
    decode_legacy_share_snapshot, decode_share_snapshot, encode_share_snapshot,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::diagnostics::task_failure;

pub use transcript::render_shared_chat_text;

pub fn withhold_execution_context(mut message: Value) -> Value {
    let Some(object) = message.as_object_mut() else {
        return message;
    };
    match object.get("type").and_then(Value::as_str) {
        Some("command-output") => {
            object.insert("context".into(), Value::Null);
        }
        Some("command-result") => {
            if let Some(cwd) = object
                .get_mut("result")
                .and_then(Value::as_object_mut)
                .and_then(|result| result.get_mut("cwd"))
                && cwd["kind"] == "reported"
            {
                *cwd = serde_json::json!({"kind":"withheld"});
            }
        }
        Some("garcon-script-tool-use") => {
            object.insert(
                "source".into(),
                serde_json::json!({"unavailable":"redacted"}),
            );
        }
        Some("tool-result") => {
            if let Some(content) = object.get_mut("content").and_then(Value::as_object_mut)
                && content.get("type").and_then(Value::as_str) == Some("garcon-script-result")
            {
                content.remove("executorId");
            }
        }
        Some("permission-request") => {
            if let Some(tool) = object
                .get_mut("requestedTool")
                .and_then(Value::as_object_mut)
                && tool.get("type").and_then(Value::as_str) == Some("garcon-script-tool-use")
            {
                tool.insert(
                    "source".into(),
                    serde_json::json!({"unavailable":"redacted"}),
                );
            }
        }
        Some("user-message") => {
            let plain_sender = object
                .get("metadata")
                .and_then(|metadata| metadata.get("interAgentMessage"))
                .and_then(|message| message.get("format"))
                .and_then(Value::as_str)
                == Some("plain");
            if plain_sender {
                let empty_metadata = object
                    .get_mut("metadata")
                    .and_then(Value::as_object_mut)
                    .map(|metadata| {
                        metadata.remove("interAgentMessage");
                        metadata.is_empty()
                    });
                if empty_metadata == Some(true) {
                    object.remove("metadata");
                }
            }
        }
        _ => (),
    }
    message
}

pub fn render_share_rows(rows: Vec<StoredLedgerRow>) -> RenderShareRows {
    Box::new(move |header, content_start, stop| {
        render_stored_share(header, content_start, rows, stop)
    })
}

pub(super) fn render_stored_share(
    mut header: ShareSnapshotHeader,
    content_start: u64,
    rows: Vec<StoredLedgerRow>,
    stop: &CancellationToken,
) -> Result<RenderedShareSnapshot, TaskFailure> {
    let mut messages = Vec::with_capacity(rows.len());
    let mut frozen = 0;
    for raw in rows {
        check_cancelled(stop)?;
        let row = decode_stored_ledger_row(&raw).map_err(|error| TaskFailure {
            message: error.to_string(),
            code: error.diagnostic_metadata().code.map(str::to_owned),
        })?;
        if let Some(message) = ledger_row_to_message(&header.entry.chat_id, &row) {
            messages
                .push(garcon_js::json::to_value(&message).map_err(|error| task_failure(&error))?);
            frozen += u64::from(row.ordinal < content_start);
        }
    }
    header.message_count = messages.len() as u64;
    header.frozen_message_count = (frozen > 0 && frozen < header.message_count).then_some(frozen);
    render(header, messages, stop, true)
}

pub(super) fn upgrade_share(
    token: &str,
    format: ShareSnapshotFormat,
    bytes: &[u8],
    stop: &CancellationToken,
) -> Result<Option<RenderedShareSnapshot>, TaskFailure> {
    let text = String::from_utf8_lossy(bytes);
    let (header, messages) = match format {
        ShareSnapshotFormat::Document => {
            let data: garcon_js::json::Opaque =
                garcon_js::json::from_str_in_transcript_envelope(&text).map_err(|_| {
                    task_failure(&MalformedStoredJsonError {
                        subject: "Share snapshot".into(),
                    })
                })?;
            let Some(snapshot) = decode_legacy_share_snapshot(token, &data) else {
                return Ok(None);
            };
            let mut entry = garcon_stores::shares::normalize_share_index_entry(token, &data)
                .expect("decoded snapshot has metadata");
            entry.share_token = snapshot.share_token;
            let header = ShareSnapshotHeader {
                entry,
                origin: snapshot.origin,
                message_count: snapshot.messages.len() as u64,
                frozen_message_count: None,
            };
            (
                header,
                snapshot.messages.into_iter().map(Into::into).collect(),
            )
        }
        ShareSnapshotFormat::Lines => {
            let Some(snapshot) = decode_share_snapshot(token, &text) else {
                return Ok(None);
            };
            let mut messages = Vec::with_capacity(snapshot.messages.len());
            for line in snapshot.messages {
                check_cancelled(stop)?;
                messages.push(
                    parse_stored_json(&line, "Share message")
                        .map_err(|error| task_failure(&error))?
                        .into_value(),
                );
            }
            (snapshot.header, messages)
        }
    };
    render(header, messages, stop, false).map(Some)
}

fn render(
    header: ShareSnapshotHeader,
    mut messages: Vec<Value>,
    stop: &CancellationToken,
    published: bool,
) -> Result<RenderedShareSnapshot, TaskFailure> {
    for message in &mut messages {
        check_cancelled(stop)?;
        *message = withhold_execution_context(std::mem::take(message));
    }
    let snapshot = if published {
        garcon_stores::shares::encode_published_share_snapshot(&header, &messages)
    } else {
        encode_share_snapshot(&header, &messages)
    }
    .map_err(|error| task_failure(&error))?;
    let mut text = transcript::metadata(
        &header.entry.title,
        &header.entry.agent_id,
        &header.entry.model,
        &header.entry.shared_at,
    );
    for message in &messages {
        check_cancelled(stop)?;
        transcript::append_entry(&mut text, message)
            .map_err(|error| task_failure(error.as_ref()))?;
    }
    Ok(RenderedShareSnapshot {
        header,
        snapshot,
        text: text.into_bytes(),
    })
}

fn check_cancelled(stop: &CancellationToken) -> Result<(), TaskFailure> {
    if stop.is_cancelled() {
        return Err(TaskFailure::new(
            garcon_base::keyed_lock::LockAborted.to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn withholding_redacts_presented_script_evidence() {
        let tool = withhold_execution_context(json!({
            "type": "garcon-script-tool-use",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "toolId": "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae",
            "source": {"code": "return private_value"},
            "kind": "ordinary"
        }));
        assert_eq!(tool["source"], json!({"unavailable":"redacted"}));
        let result = withhold_execution_context(json!({
            "type": "tool-result",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "toolId": "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae",
            "content": {
                "type": "garcon-script-result",
                "requestViewId": "41a9eae5-d032-4acd-97d9-411408afc8ae",
                "requestOrdinal": 2,
                "status": "error",
                "returnKind": "silent",
                "effectCount": 0,
                "code": "SYNTAX",
                "denialCause": "executor-limit",
                "executorId": "remote-1"
            },
            "isError": true
        }));
        assert!(result["content"].get("executorId").is_none());
        assert_eq!(result["content"]["code"], "SYNTAX");
        let permission = withhold_execution_context(json!({
            "type": "permission-request",
            "timestamp": "2026-11-28T09:00:00.000Z",
            "permissionOccurrenceId": "occurrence",
            "requestedTool": {
                "type": "garcon-script-tool-use",
                "timestamp": "2026-11-28T09:00:00.000Z",
                "toolId": "garcon-script:41a9eae5-d032-4acd-97d9-411408afc8ae",
                "source": {"code": "return private_value"},
                "kind": "ordinary"
            }
        }));
        assert_eq!(
            permission["requestedTool"]["source"],
            json!({"unavailable":"redacted"})
        );
        let ordinary = withhold_execution_context(json!({
            "type": "transcript-notice",
            "timestamp": "t",
            "content": "kept"
        }));
        assert_eq!(ordinary["content"], "kept");
    }
}
