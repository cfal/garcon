//! Ports `agents/cursor/history-loader.ts`.

use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt, fs,
    path::Path,
    rc::Rc,
};

use garcon_agents_common::{
    acp::event_converter::as_object,
    shared::transcript_timestamp::deterministic_transcript_timestamp,
};
use garcon_base::errors::{
    DiagnosticError, ErrorMetadata, SharedDiagnosticError, abort_error_with_message,
};
use garcon_contract::{
    chat_message_coercion::ChatMessageMetadata,
    chat_types::{AssistantMessage, ChatMessage, ThinkingMessage, ToolResultMessage, UserMessage},
    file_mention_context::strip_resolved_file_mention_context,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{
    clock::to_iso_string, date_parse::date_parse, json::is_truthy, path::native, trim, trim_start,
};
use md5::{Digest, Md5};
use rusqlite::{Connection, OpenFlags, OptionalExtension, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    json_values::first_value, tool_result_converter::normalize_cursor_tool_result_content,
    tool_use_converter::convert_cursor_tool_use,
};

const BLOB_PAGE_ROWS: i64 = 500;
const USER_QUERY_OPEN_TAG: &str = "<user_query>";
const USER_QUERY_CLOSE_TAG: &str = "</user_query>";

type HistoryError = Box<dyn Error + Send + Sync>;
type HistoryResult<T> = Result<T, HistoryError>;

struct CursorDbBlob {
    rowid: i64,
    id: String,
    data: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CursorMessageBlob {
    pub id: String,
    pub rowid: i64,
    pub sequence: Option<u64>,
    pub content: Value,
}

#[derive(Debug)]
pub struct CursorTranscriptNotFoundError {
    pub source_path: String,
}

impl fmt::Display for CursorTranscriptNotFoundError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Cursor transcript database not found")
    }
}

impl Error for CursorTranscriptNotFoundError {}

impl DiagnosticError for CursorTranscriptNotFoundError {
    fn diagnostic_metadata(&self) -> ErrorMetadata<'_> {
        ErrorMetadata {
            name: "CursorTranscriptNotFoundError",
            code: None,
        }
    }
}

pub(crate) fn is_cursor_transcript_not_found(error: &(dyn Error + 'static)) -> bool {
    error.is::<CursorTranscriptNotFoundError>()
        || error
            .downcast_ref::<SharedDiagnosticError>()
            .and_then(Error::source)
            .is_some_and(|source| source.is::<CursorTranscriptNotFoundError>())
}

fn cursor_home() -> HistoryResult<String> {
    let home = std::env::home_dir().ok_or("Could not resolve the executor's home directory")?;
    Ok(native::join(&[&home.to_string_lossy(), ".cursor"]))
}

fn sanitize_session_id(id: &str) -> HistoryResult<&str> {
    let normalized = trim(id);
    if normalized.is_empty() {
        return Err("Cursor session id is required.".into());
    }
    if normalized.contains("..")
        || normalized.contains(['/', '\\'])
        || normalized != native::basename(normalized)
    {
        return Err(format!("Invalid Cursor session id \"{id}\".").into());
    }
    Ok(normalized)
}

fn current_directory() -> HistoryResult<String> {
    Ok(std::env::current_dir()?.to_string_lossy().into_owned())
}

fn session_directory(base: &str, id: &str, safe_id: &str, cwd: &str) -> HistoryResult<String> {
    let base = native::resolve(cwd, &[base]);
    let target = native::resolve(cwd, &[&native::join(&[&base, safe_id])]);
    let relative = native::relative(cwd, &base, &target);
    if relative.starts_with("..") || native::is_absolute(&relative) {
        return Err(format!("Invalid Cursor transcript session path for \"{id}\".").into());
    }
    Ok(target)
}

fn with_home<T>(
    cursor_home: Option<&str>,
    body: impl FnOnce(&str) -> HistoryResult<T>,
) -> HistoryResult<T> {
    match cursor_home {
        Some(home) => body(home),
        None => body(&self::cursor_home()?),
    }
}

pub fn cursor_acp_session_dir_path(id: &str, cursor_home: Option<&str>) -> HistoryResult<String> {
    let safe_id = sanitize_session_id(id)?;
    with_home(cursor_home, |home| {
        session_directory(
            &native::join(&[home, "acp-sessions"]),
            id,
            safe_id,
            &current_directory()?,
        )
    })
}

pub fn cursor_stream_json_session_dir_path(
    id: &str,
    project_path: &str,
    cursor_home: Option<&str>,
) -> HistoryResult<String> {
    let safe_id = sanitize_session_id(id)?;
    let cwd = current_directory()?;
    let project = native::resolve(&cwd, &[project_path]);
    let hash = format!("{:x}", Md5::digest(project));
    with_home(cursor_home, |home| {
        session_directory(&native::join(&[home, "chats", &hash]), id, safe_id, &cwd)
    })
}

pub fn cursor_acp_store_db_path(id: &str, cursor_home: Option<&str>) -> HistoryResult<String> {
    Ok(native::join(&[
        &cursor_acp_session_dir_path(id, cursor_home)?,
        "store.db",
    ]))
}

pub fn cursor_stream_json_store_db_path(
    id: &str,
    project_path: &str,
    cursor_home: Option<&str>,
) -> HistoryResult<String> {
    Ok(native::join(&[
        &cursor_stream_json_session_dir_path(id, project_path, cursor_home)?,
        "store.db",
    ]))
}

pub fn cursor_store_db_path(
    id: &str,
    project_path: &str,
    cursor_home: Option<&str>,
) -> ExecutorResult<String> {
    resolve_cursor_store_db_path(id, project_path, cursor_home)
        .map_err(|error| error as Box<dyn Error>)
}

pub(crate) async fn cursor_store_db_path_async(
    id: &str,
    project_path: &str,
    cursor_home: Option<&str>,
) -> ExecutorResult<String> {
    let acp = cursor_acp_store_db_path(id, cursor_home).map_err(|error| error as Box<dyn Error>)?;
    if source_exists(tokio::fs::symlink_metadata(&acp).await)? {
        return Ok(acp);
    }
    let stream = cursor_stream_json_store_db_path(id, project_path, cursor_home)
        .map_err(|error| error as Box<dyn Error>)?;
    Ok(
        if source_exists(tokio::fs::symlink_metadata(&stream).await)? {
            stream
        } else {
            acp
        },
    )
}

fn resolve_cursor_store_db_path(
    id: &str,
    project_path: &str,
    cursor_home: Option<&str>,
) -> HistoryResult<String> {
    let acp = cursor_acp_store_db_path(id, cursor_home)?;
    if source_exists(fs::symlink_metadata(&acp))? {
        return Ok(acp);
    }
    let stream = cursor_stream_json_store_db_path(id, project_path, cursor_home)?;
    if source_exists(fs::symlink_metadata(&stream))? {
        return Ok(stream);
    }
    Ok(acp)
}

fn source_exists(metadata: std::io::Result<fs::Metadata>) -> std::io::Result<bool> {
    match metadata {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn check_cancelled(signal: &CancellationToken) -> HistoryResult<()> {
    if signal.is_cancelled() {
        return Err(abort_error_with_message("Transcript search load cancelled").into());
    }
    Ok(())
}

fn format_sqlite_error(error: rusqlite::Error) -> HistoryError {
    match error {
        rusqlite::Error::SqlInputError { msg, .. } => msg.into(),
        error => error.into(),
    }
}

fn read_sqlite_blobs(
    path: &Path,
    max_blob_bytes: Option<i64>,
    signal: &CancellationToken,
) -> HistoryResult<Vec<CursorDbBlob>> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(format_sqlite_error)?;
    if let Some(maximum) = max_blob_bytes {
        let oversized = db
            .query_row(
                "SELECT 1 FROM blobs WHERE length(data) > ? LIMIT 1",
                [maximum],
                |_| Ok(()),
            )
            .optional()
            .map_err(format_sqlite_error)?;
        if oversized.is_some() {
            return Err(format!("Cursor transcript record exceeds {maximum} bytes").into());
        }
    }
    let tx = db.transaction().map_err(format_sqlite_error)?;
    let mut all = Vec::new();
    {
        let mut statement = tx
            .prepare("SELECT rowid, id, data FROM blobs WHERE rowid > ? ORDER BY rowid LIMIT ?")
            .map_err(format_sqlite_error)?;
        let mut after = -9_007_199_254_740_991_i64;
        loop {
            check_cancelled(signal)?;
            let mut rows = statement
                .query([after, BLOB_PAGE_ROWS])
                .map_err(format_sqlite_error)?;
            let mut page = 0;
            while let Some(row) = rows.next().map_err(format_sqlite_error)? {
                let rowid = row.get(0)?;
                let id = row.get(1)?;
                let data = match row.get_ref(2)? {
                    ValueRef::Blob(bytes) | ValueRef::Text(bytes) => Some(bytes.to_vec()),
                    _ => None,
                };
                all.push(CursorDbBlob { rowid, id, data });
                page += 1;
                after = rowid;
            }
            if page < BLOB_PAGE_ROWS {
                break;
            }
        }
    }
    tx.commit().map_err(format_sqlite_error)?;
    Ok(all)
}

fn buffer_from_hex(value: &str) -> Vec<u8> {
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|pair| {
            let hi = char::from(pair[0]).to_digit(16)?;
            let lo = char::from(pair[1]).to_digit(16)?;
            Some((hi * 16 + lo) as u8)
        })
        .collect()
}

fn order_blobs(
    blobs: &[CursorDbBlob],
    signal: &CancellationToken,
) -> HistoryResult<Vec<CursorMessageBlob>> {
    let by_id: HashMap<_, _> = blobs.iter().map(|blob| (blob.id.as_str(), blob)).collect();
    let mut parents = HashMap::new();
    let mut messages = Vec::new();
    for blob in blobs {
        check_cancelled(signal)?;
        let Some(data) = blob.data.as_deref() else {
            continue;
        };
        if data.first() == Some(&b'{') {
            if let Ok(content) = garcon_js::json::parse(&String::from_utf8_lossy(data)) {
                messages.push((blob, content));
            }
            continue;
        }
        let mut cursor = 0;
        let mut refs = Vec::new();
        while cursor + 34 <= data.len() {
            if data[cursor..].starts_with(&[0x0a, 0x20]) {
                let key = data[cursor + 2..cursor + 34]
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                if let Some((id, _)) = by_id.get_key_value(key.as_str()) {
                    refs.push(*id);
                }
                cursor += 34;
            } else {
                cursor += 1;
            }
        }
        if !refs.is_empty() {
            parents.insert(blob.id.as_str(), refs);
        }
    }

    let mut visited = HashSet::new();
    let mut sorted = Vec::new();
    let mut stack = Vec::new();
    let ids = blobs.iter().map(|blob| blob.id.as_str());
    for root in ids
        .clone()
        .filter(|id| !parents.contains_key(id))
        .chain(ids)
    {
        check_cancelled(signal)?;
        stack.push((root, false));
        while let Some((node, complete)) = stack.pop() {
            if complete {
                if let Some(blob) = by_id.get(node) {
                    sorted.push(*blob);
                }
            } else if visited.insert(node) {
                stack.push((node, true));
                if let Some(refs) = parents.get(node) {
                    stack.extend(refs.iter().rev().map(|id| (*id, false)));
                }
            }
        }
    }

    let message_ids: Vec<_> = messages
        .iter()
        .map(|(blob, _)| (blob.id.as_str(), buffer_from_hex(&blob.id)))
        .collect();
    let mut order = HashMap::new();
    for blob in sorted {
        check_cancelled(signal)?;
        let Some(data) = blob.data.as_deref() else {
            continue;
        };
        if data.first() == Some(&b'{') {
            continue;
        }
        for (id, bytes) in &message_ids {
            if !order.contains_key(id)
                && (bytes.is_empty() || data.windows(bytes.len()).any(|window| window == bytes))
            {
                order.insert(*id, order.len());
            }
        }
    }

    messages.sort_by_key(|(blob, _)| {
        (
            order.get(blob.id.as_str()).copied().unwrap_or(usize::MAX),
            blob.rowid,
        )
    });
    Ok(messages
        .into_iter()
        .filter(|(_, message)| role(message).and_then(Value::as_str) != Some("system"))
        .enumerate()
        .map(|(index, (blob, content))| CursorMessageBlob {
            id: blob.id.clone(),
            rowid: blob.rowid,
            sequence: Some(index as u64 + 1),
            content,
        })
        .collect())
}

fn coalesce<'a>(left: Option<&'a Value>, right: Option<&'a Value>) -> Option<&'a Value> {
    left.filter(|value| !value.is_null()).or(right)
}

fn role(message: &Value) -> Option<&Value> {
    coalesce(
        message.get("role"),
        message.get("message").and_then(|nested| nested.get("role")),
    )
}

fn parts(message: &Value) -> Option<&Value> {
    coalesce(
        message.get("content"),
        message
            .get("message")
            .and_then(|nested| nested.get("content")),
    )
}

fn internal_text(value: &str) -> bool {
    let value = trim(value);
    !value.contains(USER_QUERY_OPEN_TAG)
        && (value.starts_with("<user_info>") || value.starts_with("<system_reminder>"))
}

fn unwrap_user_query_text(value: &str, user: bool) -> &str {
    if user && let Some((_, after)) = trim_start(value).split_once(USER_QUERY_OPEN_TAG) {
        return trim(
            after
                .rsplit_once(USER_QUERY_CLOSE_TAG)
                .map_or(after, |(inner, _)| inner),
        );
    }
    value
}

fn text_from_part(part: &Value, user: bool) -> &str {
    if matches!(
        part.get("type").and_then(Value::as_str),
        Some("user_info" | "system_reminder")
    ) {
        return "";
    }
    let text = part
        .as_str()
        .or_else(|| part.get("text").and_then(Value::as_str))
        .unwrap_or_default();
    if internal_text(text) {
        ""
    } else {
        unwrap_user_query_text(text, user)
    }
}

fn request_id<'a>(raw: &'a Map<String, Value>, nested: &'a Map<String, Value>) -> Option<&'a str> {
    let aliases = ["requestId", "request_id"];
    let value = |object: &'a Map<String, Value>| {
        object
            .get("providerOptions")
            .and_then(|options| options.get("cursor"))
            .map(as_object)
    };
    [value(raw), value(nested), Some(raw), Some(nested)]
        .into_iter()
        .flatten()
        .map(|obj| first_value(obj, &aliases))
        .find(|value| !value.is_null())
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn timestamp(message: &Value, sequence: u64) -> HistoryResult<String> {
    let nested = as_object(message.get("message").unwrap_or(&Value::Null));
    let value = first_value(
        as_object(message),
        &["timestamp", "createdAt", "created_at"],
    );
    let value = if value.is_null() {
        first_value(nested, &["timestamp", "createdAt"])
    } else {
        value
    };
    if let Some(ms) = value.as_f64().filter(|ms| ms.is_finite()) {
        if ms.abs() > 8_640_000_000_000_000.0 {
            return Err(garcon_js::clock::InvalidTimeValue.into());
        }
        return Ok(to_iso_string(ms as i64)?);
    }
    if let Some(ms) = value.as_str().and_then(date_parse) {
        return Ok(to_iso_string(ms)?);
    }
    Ok(deterministic_transcript_timestamp(
        Some(sequence as f64),
        None,
    )?)
}

fn normalize_input(name: &str, input: &Value) -> Value {
    let parsed = input
        .as_str()
        .map(trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| garcon_js::json::parse(text).ok());
    let input = parsed.as_ref().unwrap_or(input);
    let Some(raw) = input.as_object() else {
        return input.clone();
    };
    let mut normalized = raw.clone();
    let path = first_value(raw, &["file_path", "filePath", "path", "file", "filename"]);
    if path.as_str().is_some_and(|path| !trim(path).is_empty()) {
        normalized.insert("file_path".into(), path.clone());
    }
    match name {
        "Write" => {
            let value = first_value(
                raw,
                &[
                    "content",
                    "text",
                    "value",
                    "contents",
                    "fileContent",
                    "new_string",
                    "newString",
                ],
            );
            if value.is_string() {
                normalized.insert("content".into(), value.clone());
            }
        }
        "Edit" => {
            for (key, keys) in [
                ("old_string", &["old_string", "oldString", "old"][..]),
                (
                    "new_string",
                    &["new_string", "newString", "new", "content"][..],
                ),
            ] {
                let value = first_value(raw, keys);
                if value.is_string() || value.is_null() {
                    normalized.insert(
                        key.into(),
                        if value.is_null() {
                            json!("")
                        } else {
                            value.clone()
                        },
                    );
                }
            }
        }
        "ApplyPatch" => {
            let value = first_value(raw, &["patch", "diff", "content"]);
            if value.is_string() && !normalized.get("patch").is_some_and(is_truthy) {
                normalized.insert("patch".into(), value.clone());
            }
        }
        _ => (),
    }
    normalized.into()
}

fn extract_result(raw: &Map<String, Value>) -> Value {
    for key in ["result", "output"] {
        if let Some(text) = raw
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !trim(text).is_empty())
        {
            return json!(text);
        }
    }
    if let Some(parts) = raw.get("experimental_content").and_then(Value::as_array) {
        let text = parts
            .iter()
            .filter_map(|part| part.as_str().or_else(|| part["text"].as_str()))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if !trim(&text).is_empty() {
            return json!(text);
        }
    }
    let value = first_value(raw, &["result", "output", "content"]);
    if value.is_null() {
        json!("")
    } else {
        value.clone()
    }
}

fn normalize_content(blob: &CursorMessageBlob, timestamp: &str) -> Vec<ChatMessage> {
    let content = &blob.content;
    let Some(role) = role(content)
        .and_then(Value::as_str)
        .filter(|role| !matches!(*role, "" | "system"))
    else {
        return vec![];
    };
    let mut messages = Vec::new();
    if role == "tool" {
        let high = &content["providerOptions"]["cursor"]["highLevelToolCallResult"];
        for entry in content
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entry| entry["type"] == "tool-result")
        {
            let id = [
                &entry["toolCallId"],
                &entry["tool_call_id"],
                &high["toolCallId"],
                &high["tool_call_id"],
                &content["id"],
            ]
            .into_iter()
            .filter_map(Value::as_str)
            .map(trim)
            .find(|id| !id.is_empty())
            .unwrap_or_default();
            let name = [
                &entry["toolName"],
                &entry["tool_name"],
                &high["toolName"],
                &high["tool_name"],
            ]
            .into_iter()
            .find(|value| !value.is_null())
            .unwrap_or(&Value::Null);
            let normalized = normalize_cursor_tool_result_content(
                name,
                Some(&extract_result(as_object(entry)).into()),
                Some(high),
            );
            let error = is_truthy(&entry["isError"]) || is_truthy(&entry["is_error"]);
            messages.push(ChatMessage::ToolResult(ToolResultMessage::new(
                timestamp.into(),
                id.into(),
                normalized,
                error,
                None,
            )));
        }
        return messages;
    }
    let user = role == "user";
    let metadata = if user {
        request_id(as_object(content), as_object(&content["message"])).map(|id| {
            let mut metadata = ChatMessageMetadata::default();
            metadata.upstream_request_id = Some(id.into());
            metadata
        })
    } else {
        None
    };

    let message_from_text = |text: &str| {
        if user {
            ChatMessage::User(UserMessage {
                timestamp: timestamp.into(),
                content: strip_resolved_file_mention_context(text).into(),
                images: None,
                metadata: metadata.clone(),
                presentation: None,
            })
        } else {
            ChatMessage::Assistant(AssistantMessage {
                timestamp: timestamp.into(),
                content: text.into(),
                questions: None,
            })
        }
    };
    match parts(content) {
        Some(Value::Array(parts)) => {
            for (index, part) in parts.iter().enumerate() {
                let raw = as_object(part);
                match raw.get("type").and_then(Value::as_str) {
                    Some("reasoning" | "thinking") => {
                        if let Some(text) = first_value(raw, &["text", "thinking"])
                            .as_str()
                            .filter(|text| !text.is_empty())
                        {
                            messages.push(ChatMessage::Thinking(ThinkingMessage {
                                timestamp: timestamp.into(),
                                content: text.into(),
                            }));
                        }
                    }
                    Some("tool-call" | "tool_use") => {
                        let name = first_value(raw, &["toolName", "name"])
                            .as_str()
                            .unwrap_or("Unknown");
                        let args = normalize_input(name, first_value(raw, &["args", "input"]));
                        let mut payload = raw.clone();
                        let id = first_value(raw, &["toolCallId", "tool_call_id", "id"]);
                        payload.insert("args".into(), args);
                        payload.insert(
                            "id".into(),
                            if id.is_null() {
                                json!(format!("{}_{index}", blob.id))
                            } else {
                                id.clone()
                            },
                        );
                        messages.push(ChatMessage::ToolUse(convert_cursor_tool_use(
                            timestamp,
                            &payload.into(),
                        )));
                    }
                    _ => {
                        let text = text_from_part(part, user);
                        if !trim(text).is_empty() {
                            messages.push(message_from_text(text));
                        }
                    }
                }
            }
        }
        Some(Value::String(text)) if !trim(text).is_empty() && !internal_text(text) => {
            let text = unwrap_user_query_text(text, user);
            if !trim(text).is_empty() {
                messages.push(message_from_text(text));
            }
        }
        _ => (),
    }
    messages
}

pub fn normalize_cursor_blobs(
    blobs: &[CursorMessageBlob],
    signal: &CancellationToken,
) -> HistoryResult<Vec<ChatMessage>> {
    let mut messages = Vec::new();
    for (index, blob) in blobs.iter().enumerate() {
        check_cancelled(signal)?;
        let timestamp = timestamp(&blob.content, blob.sequence.unwrap_or(index as u64 + 1))?;
        messages.extend(normalize_content(blob, &timestamp));
    }
    Ok(messages)
}

fn assert_importable(blob: &CursorMessageBlob) -> HistoryResult<()> {
    let Some(role) = role(&blob.content) else {
        return Ok(());
    };
    let role = role
        .as_str()
        .ok_or("Cursor transcript message has an invalid role")?;
    if role == "system" {
        return Ok(());
    }
    match parts(&blob.content) {
        Some(Value::String(_)) => Ok(()),
        Some(Value::Array(parts)) => {
            for part in parts {
                if part.is_string() {
                    continue;
                }
                let kind = part
                    .get("type")
                    .and_then(Value::as_str)
                    .filter(|kind| !kind.is_empty())
                    .ok_or("Cursor transcript message has an invalid content part")?;
                if kind == "text" && !part.get("text").is_some_and(Value::is_string) {
                    return Err("Cursor transcript message has an invalid content part".into());
                }
            }
            Ok(())
        }
        _ => Err("Cursor transcript message has invalid content".into()),
    }
}

fn read_session(
    id: &str,
    project: &str,
    home: Option<&str>,
    signal: &CancellationToken,
) -> HistoryResult<Vec<ChatMessage>> {
    if id.is_empty() {
        return Ok(vec![]);
    }
    let path = resolve_cursor_store_db_path(id, project, home)?;
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CursorTranscriptNotFoundError { source_path: path }.into());
        }
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.is_symlink() {
        return Err("Cursor transcript source is not a regular file".into());
    }
    let raw = read_sqlite_blobs(Path::new(&path), None, signal)?;
    let blobs = order_blobs(&raw, signal)?;
    for blob in &blobs {
        check_cancelled(signal)?;
        assert_importable(blob)?;
    }
    normalize_cursor_blobs(&blobs, signal)
}

pub async fn load_importable_cursor_chat_messages_by_session_id(
    id: String,
    project: String,
    home: Option<String>,
    signal: CancellationToken,
) -> ExecutorResult<Vec<ChatMessage>> {
    // SQLite and every graph pass stay off the runtime's local event loop.
    tokio::task::spawn_blocking(move || read_session(&id, &project, home.as_deref(), &signal))
        .await?
        .map_err(
            |error| match error.downcast::<CursorTranscriptNotFoundError>() {
                Ok(missing) => {
                    let missing: Rc<CursorTranscriptNotFoundError> = Rc::from(missing);
                    SharedDiagnosticError::new(
                        Rc::clone(&missing) as Rc<dyn Error>,
                        missing.diagnostic_metadata(),
                    )
                    .into()
                }
                Err(error) => error as Box<dyn Error>,
            },
        )
}
