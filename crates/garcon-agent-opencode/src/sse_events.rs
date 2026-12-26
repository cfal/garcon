use std::{collections::VecDeque, error::Error};

use futures::{Stream, StreamExt, stream::LocalBoxStream};
use garcon_contract::chat_message_coercion::as_record;
use garcon_interface::abort_signal::AbortSignal;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{json::is_truthy, number_to_string, to_iso_string};
use serde_json::{Map, Value};

use super::sdk_client::{OpenCodeClient, OpenCodeEnvelopes};
use crate::errors::error;

#[derive(Debug, Clone, PartialEq)]
pub struct SseEvent {
    pub id: Option<String>,
    pub kind: String,
    pub properties: Option<Map<String, Value>>,
}

impl SseEvent {
    pub(crate) fn property(&self, key: &str) -> &Value {
        self.properties
            .as_ref()
            .and_then(|properties| properties.get(key))
            .unwrap_or(&Value::Null)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeAssistantTerminal {
    Finished {
        message_id: String,
    },
    Failed {
        message_id: String,
        error: Option<String>,
    },
    Aborted {
        message_id: String,
    },
}

impl OpenCodeAssistantTerminal {
    pub fn message_id(&self) -> &str {
        match self {
            OpenCodeAssistantTerminal::Finished { message_id }
            | OpenCodeAssistantTerminal::Failed { message_id, .. }
            | OpenCodeAssistantTerminal::Aborted { message_id } => message_id,
        }
    }
}

pub fn unwrap_global_event(envelope: &Value) -> Option<SseEvent> {
    let payload = as_record(envelope)
        .get("payload")
        .and_then(Value::as_object)?;
    let kind = payload.get("type").and_then(Value::as_str)?;
    if kind == "sync" {
        return None;
    }
    Some(SseEvent {
        id: payload.get("id").and_then(Value::as_str).map(str::to_owned),
        kind: kind.to_owned(),
        properties: payload
            .get("properties")
            .and_then(Value::as_object)
            .cloned(),
    })
}

pub async fn stream_global_events(
    client: &dyn OpenCodeClient,
    signal: &AbortSignal,
    on_connected: impl FnMut() + 'static,
) -> ExecutorResult<LocalBoxStream<'static, ExecutorResult<SseEvent>>> {
    let stream = client.global_events(signal).await?;
    let state = (stream, signal.clone(), on_connected, false);
    Ok(futures::stream::try_unfold(
        state,
        |(mut stream, signal, mut on_connected, mut connected)| async move {
            loop {
                let next = tokio::select! {
                    biased;
                    () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
                    next = stream.next() => next,
                };
                let Some(envelope) = next else {
                    return Err(error(
                        "Error",
                        if connected {
                            "OpenCode event stream ended"
                        } else {
                            "OpenCode event stream ended before server.connected"
                        },
                    ));
                };
                let Some(event) = unwrap_global_event(&envelope?) else {
                    continue;
                };
                if event.kind == "server.connected" {
                    connected = true;
                    on_connected();
                    continue;
                }
                if !connected {
                    return Err(error(
                        "Error",
                        format!(
                            "OpenCode event stream emitted {} before server.connected",
                            event.kind
                        ),
                    ));
                }
                return Ok(Some((event, (stream, signal, on_connected, connected))));
            }
        },
    )
    .boxed_local())
}

pub(crate) fn read_sdk_events<T, E>(
    body: impl Stream<Item = Result<T, E>> + 'static,
    signal: AbortSignal,
) -> OpenCodeEnvelopes
where
    T: AsRef<[u8]> + Send + 'static,
    E: Into<Box<dyn Error>>,
{
    read_sdk_events_with_limit(body, signal, MAX_SSE_FRAME_BYTES)
}

const MAX_SSE_FRAME_BYTES: usize = 16 * 1024 * 1024;
const INLINE_FRAME_BYTES: usize = 128 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("OpenCode event stream frame exceeds {limit} bytes")]
pub(super) struct OpenCodeSseFrameTooLarge {
    limit: usize,
}

pub(super) fn read_sdk_events_with_limit<T, E>(
    body: impl Stream<Item = Result<T, E>> + 'static,
    signal: AbortSignal,
    max_frame_bytes: usize,
) -> OpenCodeEnvelopes
where
    T: AsRef<[u8]> + Send + 'static,
    E: Into<Box<dyn Error>>,
{
    let state = (Box::pin(body), signal, SdkEventFrames::default());
    futures::stream::try_unfold(state, move |(mut body, signal, mut frames)| async move {
        loop {
            if let Some(event) = frames.ready.pop_front() {
                return Ok(Some((event?, (body, signal, frames))));
            }
            let next = tokio::select! {
                biased;
                () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
                next = body.next() => next,
            };
            let Some(chunk) = next else {
                return Ok(None);
            };
            let chunk = chunk.map_err(Into::into)?;
            if frames.strings.discarding
                || frames.frame_bytes.saturating_add(chunk.as_ref().len()) > INLINE_FRAME_BYTES
            {
                frames = tokio::task::spawn_blocking(move || {
                    frames.consume(chunk.as_ref(), max_frame_bytes);
                    frames
                })
                .await?;
            } else {
                frames.consume(chunk.as_ref(), max_frame_bytes);
            }
        }
    })
    .boxed_local()
}

#[derive(Default)]
struct FrameStrings {
    start: Option<usize>,
    escaped: bool,
    discarding: bool,
    prefix_len: usize,
    unicode_remaining: u8,
}

impl FrameStrings {
    fn retain(&mut self, buffer: &mut Vec<u8>, byte: u8) -> bool {
        if self.unicode_remaining > 0 {
            if !byte.is_ascii_hexdigit() {
                self.unicode_remaining = 0;
                self.discarding = false;
                return true;
            }
            self.unicode_remaining -= 1;
            if self.unicode_remaining == 0 {
                buffer.truncate(buffer.len() - br"\u000".len());
                return false;
            }
        } else if self.escaped {
            self.escaped = false;
            if self.discarding {
                match byte {
                    b'u' => self.unicode_remaining = 4,
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                        buffer.pop();
                        return false;
                    }
                    _ => self.discarding = false,
                }
            }
        } else if byte == b'"' {
            self.discarding = false;
            self.prefix_len = 0;
            if self.start.take().is_none() {
                self.start = Some(buffer.len() + 1);
            }
        } else if let Some(start) = self.start {
            if byte == b'\\' {
                self.escaped = true;
            } else if self.discarding {
                return byte < b' ';
            } else {
                let value = &buffer[start..];
                if byte == b','
                    && self.prefix_len == 0
                    && value.starts_with(b"data:")
                    && value.ends_with(b";base64")
                {
                    self.prefix_len = value.len() + 1;
                } else if value.len() + 1 == self.prefix_len + INLINE_FRAME_BYTES
                    && is_base64(byte)
                    && value[self.prefix_len..].iter().copied().all(is_base64)
                {
                    buffer.truncate(start);
                    self.prefix_len = 0;
                    self.discarding = true;
                    return false;
                }
            }
        }
        true
    }
}

fn is_base64(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=')
}

#[derive(Default)]
struct SdkEventFrames {
    buffer: Vec<u8>,
    strings: FrameStrings,
    frame_bytes: usize,
    line_ending_bytes: usize,
    finished_first_frame: bool,
    ready: VecDeque<Result<Value, OpenCodeSseFrameTooLarge>>,
}

impl SdkEventFrames {
    fn consume(&mut self, bytes: &[u8], limit: usize) {
        if let Err(error) = self.push(bytes, limit) {
            self.ready.push_back(Err(error));
        }
    }

    fn push(
        &mut self,
        mut bytes: &[u8],
        max_frame_bytes: usize,
    ) -> Result<(), OpenCodeSseFrameTooLarge> {
        while !bytes.is_empty() {
            let len = bytes
                .iter()
                .position(|byte| matches!(byte, b'\r' | b'\n'))
                .unwrap_or(bytes.len());
            if len != 0 {
                if self.line_ending_bytes != 0 {
                    self.frame_bytes += std::mem::take(&mut self.line_ending_bytes);
                    self.buffer.push(b'\n');
                }
                for &byte in &bytes[..len] {
                    let before = self.buffer.len();
                    let retain = self.strings.retain(&mut self.buffer, byte);
                    self.frame_bytes -= before - self.buffer.len();
                    if !retain {
                        continue;
                    }
                    if self.frame_bytes >= max_frame_bytes {
                        return Err(OpenCodeSseFrameTooLarge {
                            limit: max_frame_bytes,
                        });
                    }
                    if self.buffer.len() == self.buffer.capacity() {
                        let cap = self
                            .buffer
                            .capacity()
                            .saturating_mul(2)
                            .max(64)
                            .min(max_frame_bytes);
                        self.buffer.reserve_exact(cap - self.buffer.len());
                    }
                    self.buffer.push(byte);
                    self.frame_bytes += 1;
                }
                bytes = &bytes[len..];
            }
            let Some(&byte) = bytes.first() else {
                break;
            };
            let ending_bytes = if byte == b'\r' && bytes.get(1) == Some(&b'\n') {
                2
            } else {
                1
            };
            bytes = &bytes[ending_bytes..];
            if self.line_ending_bytes == 0 {
                self.line_ending_bytes = ending_bytes;
                continue;
            }
            let frame = if std::mem::replace(&mut self.finished_first_frame, true) {
                self.buffer.as_slice()
            } else {
                self.buffer
                    .strip_prefix(b"\xef\xbb\xbf")
                    .unwrap_or(&self.buffer)
            };
            self.strings = FrameStrings::default();
            if let Some(event) = sdk_frame_data(frame) {
                self.ready.push_back(Ok(event));
            }
            if self.buffer.capacity() > INLINE_FRAME_BYTES {
                self.buffer = Vec::new();
            } else {
                self.buffer.clear();
            }
            self.frame_bytes = 0;
            self.line_ending_bytes = 0;
        }
        Ok(())
    }
}

fn sdk_frame_data(chunk: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(chunk);
    let lines: Vec<&str> = text
        .split('\n')
        .filter_map(|line| line.strip_prefix("data:").map(garcon_js::trim_start))
        .collect();
    if lines.is_empty() {
        return (text == ": heartbeat")
            .then(|| serde_json::json!({"type":"server.heartbeat","data":{}}));
    }
    let data = lines.join("\n");
    let mut wire = garcon_js::json::parse(&data).unwrap_or_else(|_| Value::String(data));
    if wire["type"] == "session.inbox.enqueued"
        && let Some(files) = wire
            .pointer_mut("/data/item/payload/files")
            .and_then(Value::as_array_mut)
    {
        for file in files.iter_mut().filter_map(Value::as_object_mut) {
            file.remove("data");
        }
    }
    Some(wire)
}

pub fn open_code_assistant_terminal(event: &SseEvent) -> Option<OpenCodeAssistantTerminal> {
    if event.kind != "message.updated" {
        return None;
    }
    assistant_terminal_from_info(event.property("info"))
}

pub(super) fn assistant_terminal_from_info(info: &Value) -> Option<OpenCodeAssistantTerminal> {
    let info = info.as_object()?;
    let message_id = info
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?
        .to_owned();
    if info.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let time = info.get("time").and_then(Value::as_object)?;
    if !time.get("completed").is_some_and(Value::is_number) {
        return None;
    }

    if let Some(failure) = info.get("error").and_then(Value::as_object) {
        if failure.get("name").and_then(Value::as_str) == Some("MessageAbortedError") {
            return Some(OpenCodeAssistantTerminal::Aborted { message_id });
        }
        return Some(OpenCodeAssistantTerminal::Failed {
            message_id,
            error: Some(open_code_error_message(failure)),
        });
    }

    let finish = info.get("finish").and_then(Value::as_str);
    if finish == Some("error") {
        return Some(OpenCodeAssistantTerminal::Failed {
            message_id,
            error: Some("OpenCode session failed".to_owned()),
        });
    }
    if finish
        .is_none_or(|finish| finish.is_empty() || finish == "tool-calls" || finish == "unknown")
    {
        return None;
    }
    Some(OpenCodeAssistantTerminal::Finished { message_id })
}

pub fn is_open_code_compaction_assistant(info: &Value) -> bool {
    info.as_object().is_some_and(is_compaction_assistant)
}

pub(crate) fn is_compaction_assistant(info: &Map<String, Value>) -> bool {
    info.get("role").and_then(Value::as_str) == Some("assistant")
        && (info.get("summary").and_then(Value::as_bool) == Some(true)
            || info.get("mode").and_then(Value::as_str) == Some("compaction")
            || info.get("agent").and_then(Value::as_str) == Some("compaction"))
}

pub fn is_open_code_compaction_control_part(event: &SseEvent) -> bool {
    compaction_part(event, false)
}

pub fn is_open_code_manual_compaction_control_part(event: &SseEvent) -> bool {
    compaction_part(event, true)
}

fn compaction_part(event: &SseEvent, manual: bool) -> bool {
    if event.kind != "message.part.updated" {
        return false;
    }
    let part = event.property("part");
    part["type"].as_str() == Some("compaction") && (part["auto"].as_bool() == Some(true)) != manual
}

pub fn is_open_code_compaction_continuation_part(event: &SseEvent) -> bool {
    if event.kind != "message.part.updated" {
        return false;
    }
    let part = event.property("part");
    part["type"].as_str() == Some("text")
        && part["synthetic"].as_bool() == Some(true)
        && part["metadata"]["compaction_continue"].as_bool() == Some(true)
}

pub fn extract_session_id(event: &SseEvent) -> Option<Value> {
    let last = event.kind.starts_with("session.").then(|| {
        event
            .property("info")
            .as_object()
            .and_then(|info| info.get("id"))
    });
    [
        event.property("sessionID"),
        &event.property("part")["sessionID"],
        &event.property("info")["sessionID"],
    ]
    .into_iter()
    .find(|value| is_truthy(value))
    .or_else(|| last.flatten())
    .cloned()
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenCodeSessionRetryStatus {
    pub attempt: f64,
    pub message: String,
    pub next_attempt_at: Option<String>,
}

pub fn open_code_session_retry_status(
    event: &SseEvent,
) -> Result<Option<OpenCodeSessionRetryStatus>, Box<dyn Error>> {
    if event.kind != "session.status" {
        return Ok(None);
    }
    let Some(status) = event.property("status").as_object() else {
        return Ok(None);
    };
    if status.get("type").and_then(Value::as_str) != Some("retry") {
        return Ok(None);
    }
    let Some(message) = status
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !garcon_js::trim(message).is_empty())
    else {
        return Ok(None);
    };
    let attempt = status.get("attempt").and_then(number).unwrap_or(0.0);
    let next_attempt_at = match status.get("next").and_then(number) {
        Some(next) if next.abs() > 8_640_000_000_000_000.0 => {
            return Err(crate::errors::error("RangeError", "Invalid Date"));
        }
        Some(next) => Some(
            to_iso_string(next as i64)
                .map_err(|_| crate::errors::error("RangeError", "Invalid Date"))?,
        ),
        None => None,
    };
    Ok(Some(OpenCodeSessionRetryStatus {
        attempt,
        message: garcon_js::trim(message).to_owned(),
        next_attempt_at,
    }))
}

fn number(value: &Value) -> Option<f64> {
    garcon_js::json::as_number(value).filter(|value| value.is_finite())
}

pub fn open_code_retry_notice_text(retry: &OpenCodeSessionRetryStatus) -> String {
    let attempt = if retry.attempt > 0.0 {
        format!(" (attempt {})", number_to_string(retry.attempt))
    } else {
        String::new()
    };
    let message = retry.message.strip_suffix('.').unwrap_or(&retry.message);
    let next = match retry
        .next_attempt_at
        .as_deref()
        .filter(|next| !next.is_empty())
    {
        Some(next) => format!(" Next attempt at {next}."),
        None => String::new(),
    };
    format!("Model provider retrying{attempt}: {message}.{next}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeRetryNotice {
    pub key: String,
    pub title: String,
    pub content: String,
}

pub fn open_code_retry_notice(
    event: &SseEvent,
) -> Result<Option<OpenCodeRetryNotice>, Box<dyn Error>> {
    let Some(retry) = open_code_session_retry_status(event)? else {
        return Ok(None);
    };
    Ok(Some(OpenCodeRetryNotice {
        key: format!(
            "{}:{}:{}",
            number_to_string(retry.attempt),
            retry.next_attempt_at.as_deref().unwrap_or(""),
            retry.message
        ),
        title: "Provider retry".to_owned(),
        content: open_code_retry_notice_text(&retry),
    }))
}

pub fn extract_text_parts(parts: &Value) -> String {
    let Some(parts) = parts.as_array() else {
        return String::new();
    };
    let texts = parts
        .iter()
        .filter(|part| part["type"].as_str() == Some("text") && part["text"].is_string())
        .map(|part| garcon_js::trim(part["text"].as_str().unwrap_or_default()))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>();
    garcon_js::trim(&texts.join("\n")).to_owned()
}

fn open_code_error_message(error: &Map<String, Value>) -> String {
    let data = error.get("data").and_then(Value::as_object);
    let data_message = data
        .and_then(|data| data.get("message"))
        .and_then(|message| message.as_str().map(garcon_js::trim))
        .filter(|message| !message.is_empty());
    if let Some(message) = data_message {
        return message.to_owned();
    }
    let name = error
        .get("name")
        .and_then(Value::as_str)
        .map(garcon_js::trim)
        .filter(|name| !name.is_empty());
    name.map_or_else(|| "OpenCode session failed".to_owned(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_strings_in_tool_results_preserve_neighboring_events() -> ExecutorResult<()> {
        let mut frames = SdkEventFrames::default();
        frames.push(b"data: {\"id\":\"before\"}\n\ndata: {\"type\":\"session.tool.success\",\"data\":{\"uri\":\"data:application/pdf;bas", MAX_SSE_FRAME_BYTES)?;
        frames.push(b"e64,", MAX_SSE_FRAME_BYTES)?;
        let block = vec![b'A'; 65537];
        let mut remaining = (20 * 1024 * 1024_usize).div_ceil(3) * 4;
        while remaining > 0 {
            let size = remaining.min(block.len());
            frames.push(&block[..size], MAX_SSE_FRAME_BYTES)?;
            remaining -= size;
        }
        frames.push(
            b"\"},\"id\":\"tool\"}\n\ndata: {\"id\":\"after\"}\n\n",
            MAX_SSE_FRAME_BYTES,
        )?;
        assert_eq!(
            frames.ready.pop_front().ok_or("missing first")??["id"],
            "before"
        );
        let tool = frames.ready.pop_front().ok_or("missing tool")??;
        assert_eq!(tool["id"], "tool");
        assert_eq!(tool["data"]["uri"], "");
        assert_eq!(
            frames.ready.pop_front().ok_or("missing last")??["id"],
            "after"
        );
        Ok(())
    }

    #[test]
    fn large_strings_in_plugin_metadata_keep_the_event() -> ExecutorResult<()> {
        let mut frames = SdkEventFrames::default();
        let data = format!("{} tail \"quoted\"", "A".repeat(INLINE_FRAME_BYTES + 1));
        let wire = serde_json::json!({"type":"session.tool.success","data":{"metadata":{"data":data},"sessionID":"other"}});
        frames.push(format!("data: {wire}\n\n").as_bytes(), MAX_SSE_FRAME_BYTES)?;
        let event = frames.ready.pop_front().ok_or("missing metadata")??;
        assert_eq!(event["data"]["metadata"]["data"], "");
        assert_eq!(event["data"]["sessionID"], "other");
        Ok(())
    }

    #[test]
    fn large_strings_with_spaces_are_preserved() -> ExecutorResult<()> {
        let mut frames = SdkEventFrames::default();
        let text = "long text ".repeat(INLINE_FRAME_BYTES / 5);
        let wire = serde_json::json!({"type":"session.tool.success","data":{"text":text}});
        frames.push(format!("data: {wire}\n\n").as_bytes(), MAX_SSE_FRAME_BYTES)?;
        assert_eq!(frames.ready.pop_front().ok_or("missing text")??, wire);
        Ok(())
    }

    #[test]
    fn escaped_quotes_and_broken_strings_across_attachment_chunks() -> ExecutorResult<()> {
        for (escape, valid) in [(br#"""#.as_slice(), true), (b"q".as_slice(), false)] {
            let mut frames = SdkEventFrames::default();
            let prefix = br#"data: {"type":"session.inbox.enqueued","data":{"item":{"payload":{"files":[{"data":""#;
            for chunk in [
                prefix.as_slice(),
                &vec![b'A'; INLINE_FRAME_BYTES + 32],
                br#"\u0041\"#,
                escape,
                br#"","name":"a\"#,
                escape,
                br#"b"}]}},"inboxID":"input"}}"#,
                b"\n\n",
            ] {
                frames.push(chunk, MAX_SSE_FRAME_BYTES)?;
            }
            let wire = frames.ready.pop_front().ok_or("missing frame")??;
            if valid {
                assert_eq!(wire["data"]["item"]["payload"]["files"][0]["name"], "a\"b");
                assert_eq!(wire["data"]["inboxID"], "input");
            } else {
                assert!(!wire.is_object());
            }
        }
        Ok(())
    }

    #[test]
    fn caps_the_wire_frame_before_buffering_the_overflowing_chunk() {
        let frame = b": comment\r\ndata: accepted";
        let limit = frame.len();
        let mut frames = SdkEventFrames::default();
        frames.push(frame, limit).unwrap();
        frames.push(b"\r\n\r\n", limit).unwrap();
        assert_eq!(frames.ready.pop_front().unwrap().unwrap(), "accepted");
        frames.push(frame, limit).unwrap();
        let buffered = frames.buffer.len();
        assert_eq!(frames.push(b"x", limit).unwrap_err().limit, limit);
        assert_eq!(frames.buffer.len(), buffered);
        assert!(frames.buffer.capacity() <= limit);
        assert!(frames.ready.is_empty());
    }
}
