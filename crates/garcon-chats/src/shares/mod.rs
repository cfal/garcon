//! Share snapshot and transcript transforms, run by the transcript rendering worker.

pub mod page;
mod transcript;

use std::path::Path;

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
            messages.push(garcon_js::json::to_value(&message).map_err(failure)?);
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
    path: &Path,
    stop: &CancellationToken,
) -> Result<Option<RenderedShareSnapshot>, TaskFailure> {
    let bytes = std::fs::read(path).map_err(failure)?;
    let text = String::from_utf8_lossy(&bytes);
    let (header, messages) = match format {
        ShareSnapshotFormat::Document => {
            let data: garcon_js::json::Opaque =
                garcon_js::json::from_str_in_transcript_envelope(&text).map_err(|_| {
                    failure(MalformedStoredJsonError {
                        subject: "Share snapshot".into(),
                    })
                })?;
            let Some(snapshot) = decode_legacy_share_snapshot(token, &data) else {
                return Ok(None);
            };
            // INFALLIBLE: decoding succeeded using the same index normalizer.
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
                        .map_err(failure)?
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
    .map_err(failure)?;
    let mut text = transcript::metadata(
        &header.entry.title,
        &header.entry.agent_id,
        &header.entry.model,
        &header.entry.shared_at,
    );
    for message in &messages {
        check_cancelled(stop)?;
        transcript::append_entry(&mut text, message)
            .map_err(|error| TaskFailure::from_error(error.as_ref()))?;
    }
    Ok(RenderedShareSnapshot {
        header,
        snapshot,
        text: text.into_bytes(),
    })
}

fn failure(error: impl std::error::Error + 'static) -> TaskFailure {
    TaskFailure::from_error(&error)
}

fn check_cancelled(stop: &CancellationToken) -> Result<(), TaskFailure> {
    if stop.is_cancelled() {
        return Err(TaskFailure::new(
            garcon_base::keyed_lock::LockAborted.to_string(),
        ));
    }
    Ok(())
}
