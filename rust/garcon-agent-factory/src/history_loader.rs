//! Ports `server-agents/factory/src/agents/factory/history-loader.ts`.

use std::io;

use futures::TryStreamExt;
use garcon_agents_common::shared::{
    file_mention_context::strip_resolved_file_mention_context,
    history_loader_utils::{JsonlLineReadOptions, read_jsonl_line_entries},
    normalize_util::normalize_tool_result_content,
};
use garcon_base::{errors::abort_error, event_loop::EventLoopSteps};
use garcon_contract::chat_types::{ChatMessage, ThinkingMessage, ToolResultMessage, UserMessage};
use garcon_interface::{
    host::AgentLogger,
    native_message_source::{
        NativeMessageSource, NativeMessageSourceInput, NativeSourced, attach_native_message_source,
    },
    resources::ExecutorResult,
};
use garcon_js::{
    Clock, InvalidTimeValue, OptionalNullable, SystemClock,
    date_parse::date_parse,
    json::{self, Opaque, is_truthy},
    path::native,
    to_iso_string, trim,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::{
    factory_paths::{get_factory_session_discovery_index_path, get_factory_sessions_root},
    factory_text::{convert_factory_assistant_text, is_factory_system_reminder_text},
    tool_use_converter::convert_factory_tool_use,
};

pub struct FactoryStoredEventWithSource {
    pub event: Value,
    pub source: Option<NativeMessageSource>,
}

pub(crate) fn to_timestamp(value: &Value) -> Result<Option<String>, InvalidTimeValue> {
    if let Some(value) = json::as_number(value).filter(|value| value.is_finite()) {
        return to_iso_string(value as i64).map(Some);
    }
    let parsed = value
        .as_str()
        .filter(|value| !trim(value).is_empty())
        .and_then(date_parse);
    parsed.map(to_iso_string).transpose()
}

pub(crate) fn check_signal(signal: Option<&CancellationToken>) -> ExecutorResult<()> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        return Err(abort_error());
    }
    Ok(())
}

async fn read_factory_session_discovery_index(
    home: Option<&str>,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Value> {
    check_signal(signal)?;
    let path = get_factory_session_discovery_index_path(home)?;
    let raw = match fs::read(path).await {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(json!({})),
        Err(error) => return Err(error.into()),
    };
    check_signal(signal)?;
    let parsed = json::parse(&String::from_utf8_lossy(&raw))
        .map_err(|_| "Factory session discovery index is not valid JSON")?;
    if !parsed.is_object() {
        return Err("Factory session discovery index is invalid".into());
    }
    if parsed
        .get("entries")
        .is_some_and(|entries| !entries.is_object())
    {
        return Err("Factory session discovery index entries are invalid".into());
    }
    Ok(parsed)
}

// Scans the same files as Bun's glob: hidden entries and symlinks are not walked.
async fn find_file_with_suffix(
    root: &str,
    suffix: &str,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Option<String>> {
    check_signal(signal)?;
    if root.is_empty() || suffix.is_empty() {
        return Ok(None);
    }
    let mut dirs = vec![native::resolve(
        &std::env::current_dir()?.to_string_lossy(),
        &[root],
    )];
    let mut candidate = None;
    while let Some(dir) = dirs.pop() {
        let mut entries = match fs::read_dir(dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        while let Some(entry) = entries.next_entry().await? {
            check_signal(signal)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let kind = entry.file_type().await?;
            if kind.is_dir() {
                dirs.push(entry.path().to_string_lossy().into_owned());
            } else if kind.is_file() && name.ends_with(suffix) {
                if candidate.is_some() {
                    return Err("Factory transcript discovery found duplicate session files".into());
                }
                candidate = Some(entry.path().to_string_lossy().into_owned());
            }
        }
    }
    Ok(candidate)
}

pub async fn get_factory_session_discovery_entry(
    session_id: &str,
    home: Option<&str>,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Option<Value>> {
    check_signal(signal)?;
    if session_id.is_empty() {
        return Ok(None);
    }
    let index = read_factory_session_discovery_index(home, signal).await;
    check_signal(signal)?;
    Ok(index.ok().and_then(|index| {
        index["entries"]
            .get(session_id)
            .filter(|entry| !entry.is_null())
            .cloned()
    }))
}

async fn get_factory_session_discovery_entry_strict(
    session_id: &str,
    home: Option<&str>,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Option<Value>> {
    check_signal(signal)?;
    if session_id.is_empty() {
        return Ok(None);
    }
    let index = read_factory_session_discovery_index(home, signal).await?;
    check_signal(signal)?;
    let Some(entry) = index["entries"].get(session_id) else {
        return Ok(None);
    };
    if !entry.is_object() {
        return Err("Factory session discovery entry is invalid".into());
    }
    if entry
        .get("sessionPath")
        .is_some_and(|path| path.as_str().is_none_or(str::is_empty))
    {
        return Err("Factory session discovery path is invalid".into());
    }
    Ok(Some(entry.clone()))
}

pub async fn find_factory_session_file_by_session_id(
    session_id: &str,
    home: Option<&str>,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Option<String>> {
    discover_session_file(session_id, home, signal, false).await
}

pub async fn find_factory_session_file_by_session_id_strict(
    session_id: &str,
    home: Option<&str>,
    signal: Option<&CancellationToken>,
) -> ExecutorResult<Option<String>> {
    discover_session_file(session_id, home, signal, true).await
}

async fn discover_session_file(
    session_id: &str,
    home: Option<&str>,
    signal: Option<&CancellationToken>,
    strict: bool,
) -> ExecutorResult<Option<String>> {
    check_signal(signal)?;
    if session_id.is_empty() {
        return Ok(None);
    }
    let entry = if strict {
        get_factory_session_discovery_entry_strict(session_id, home, signal).await?
    } else {
        get_factory_session_discovery_entry(session_id, home, signal).await?
    };
    if let Some(path) = entry
        .as_ref()
        .and_then(|entry| entry["sessionPath"].as_str())
        .filter(|path| !path.is_empty())
    {
        let accessible = fs::metadata(path).await;
        check_signal(signal)?;
        match accessible {
            Ok(_) => return Ok(Some(path.to_owned())),
            Err(error) if strict && error.kind() != io::ErrorKind::NotFound => {
                return Err(error.into());
            }
            Err(_) => {}
        }
    }
    let result = find_file_with_suffix(
        &get_factory_sessions_root(home)?,
        &format!("{session_id}.jsonl"),
        signal,
    )
    .await;
    if strict {
        return result;
    }
    check_signal(signal)?;
    Ok(result.unwrap_or(None))
}

async fn read_factory_session_events(
    session_path: &str,
    logger: Option<&dyn AgentLogger>,
    strict: bool,
    steps: &mut EventLoopSteps,
) -> ExecutorResult<Vec<FactoryStoredEventWithSource>> {
    let mut events = Vec::new();
    let mut reader = read_jsonl_line_entries(session_path, JsonlLineReadOptions::default());
    while let Some(line) = reader.try_next().await? {
        steps.next().await;
        let event = match json::parse(&line.line) {
            Ok(event) if event["type"].is_string() => event,
            Ok(_) if strict => return Err("Factory transcript record is invalid".into()),
            Ok(_) => continue,
            Err(_) if strict => {
                return Err(format!(
                    "Factory transcript record {} is not valid JSON",
                    line.line_number.unwrap_or_default(),
                )
                .into());
            }
            Err(_) => {
                if let Some(logger) = logger {
                    logger.warn(
                        "Factory transcript contains invalid JSON.",
                        Some(&IndexMap::from_iter([
                            ("sessionPath".to_owned(), json!(session_path).into()),
                            ("lineNumber".to_owned(), json!(line.line_number).into()),
                        ])),
                    );
                }
                continue;
            }
        };
        if strict {
            assert_importable_event(&event)?;
        }
        let entry_id = (event["type"] == "session_start")
            .then(|| event["id"].as_str())
            .flatten()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        events.push(FactoryStoredEventWithSource {
            event,
            source: Some(NativeMessageSource {
                entry_id,
                line_number: line
                    .line_number
                    .map(|ordinal| garcon_js::Number(ordinal as f64)),
                byte_offset: Some(line.byte_offset),
                within_source_ordinal: None,
            }),
        });
    }
    Ok(events)
}

fn assert_importable_event(event: &Value) -> ExecutorResult<()> {
    if event["type"] != "message" {
        return Ok(());
    }
    let message = &event["message"];
    let Some(content) = message["content"]
        .as_array()
        .filter(|_| message["role"].is_string())
    else {
        return Err("Factory transcript message is invalid".into());
    };
    for part in content {
        let valid = match part["type"].as_str() {
            None | Some("") => false,
            Some("text") => part["text"].is_string(),
            Some("thinking") => part["thinking"].is_string(),
            Some(_) => true,
        };
        if !valid {
            return Err("Factory transcript message part is invalid".into());
        }
    }
    Ok(())
}

pub fn load_factory_chat_messages_from_events(
    events: impl IntoIterator<Item = FactoryStoredEventWithSource>,
    clock: &dyn Clock,
) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    let mut messages = Vec::new();
    for event in events {
        append_factory_event_messages(&mut messages, &event, clock)?;
    }
    Ok(messages)
}

fn append_factory_event_messages(
    messages: &mut Vec<NativeSourced<ChatMessage>>,
    input: &FactoryStoredEventWithSource,
    clock: &dyn Clock,
) -> ExecutorResult<()> {
    let event = &input.event;
    let message = &event["message"];
    if event["type"] != "message"
        || !is_truthy(message)
        || event["visibility"] == "llm_only"
        || message["visibility"] == "llm_only"
    {
        return Ok(());
    }
    let timestamp = match to_timestamp(&event["timestamp"])? {
        Some(timestamp) => timestamp,
        None => to_iso_string(clock.now_ms())?,
    };
    let content = message["content"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut ordinal = 0;
    let mut push = |value: ChatMessage| {
        let mut message = NativeSourced::new(value);
        let source = input.source.as_ref();
        attach_native_message_source(
            &mut message,
            Some(NativeMessageSourceInput {
                entry_id: source.and_then(|source| source.entry_id.as_deref()),
                line_number: source.and_then(|source| source.line_number.map(|number| number.0)),
                byte_offset: source
                    .and_then(|source| source.byte_offset.map(|offset| offset as f64)),
                within_source_ordinal: Some(ordinal as f64),
            }),
        );
        messages.push(message);
        ordinal += 1;
    };
    match message["role"].as_str() {
        Some("user") => {
            for part in content.iter().filter(|part| part["type"] == "tool_result") {
                let tool_id = part["tool_use_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .or_else(|| part["toolUseID"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                let value = part
                    .get("value")
                    .filter(|value| !value.is_null())
                    .unwrap_or(&part["content"]);
                push(ChatMessage::ToolResult(ToolResultMessage::new(
                    timestamp.clone(),
                    tool_id,
                    normalize_tool_result_content(Some(&Opaque::from_value(value.clone()))),
                    is_truthy(&part["is_error"]),
                    None,
                )));
            }
            let text = content
                .iter()
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
                .map(trim)
                .filter(|text| !text.is_empty() && !is_factory_system_reminder_text(text))
                .collect::<Vec<_>>()
                .join("\n");
            if !text.is_empty() {
                push(ChatMessage::User(UserMessage {
                    timestamp,
                    content: strip_resolved_file_mention_context(&text).to_owned(),
                    images: None,
                    metadata: None,
                    presentation: None,
                }));
            }
        }
        Some("assistant") => {
            for part in content {
                match part["type"].as_str() {
                    Some("thinking") => {
                        if let Some(content) = part["thinking"].as_str() {
                            push(ChatMessage::Thinking(ThinkingMessage {
                                timestamp: timestamp.clone(),
                                content: content.to_owned(),
                            }));
                        }
                    }
                    Some("text") => {
                        if let Some(content) = part["text"].as_str() {
                            for message in convert_factory_assistant_text(&timestamp, content) {
                                push(message);
                            }
                        }
                    }
                    Some("tool_use") => push(ChatMessage::ToolUse(convert_factory_tool_use(
                        &timestamp, part,
                    ))),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn factory_stored_event_activity_timestamp(
    value: &Value,
) -> ExecutorResult<OptionalNullable<String>> {
    if !matches!(value["type"].as_str(), Some("session_start" | "message")) {
        return Ok(OptionalNullable::ABSENT);
    }
    let messages = load_factory_chat_messages_from_events(
        [FactoryStoredEventWithSource {
            event: value.clone(),
            source: None,
        }],
        &SystemClock,
    )?;
    if messages.is_empty() {
        return Ok(OptionalNullable::ABSENT);
    }
    Ok(to_timestamp(&value["timestamp"])?.into())
}

pub async fn load_factory_chat_messages(
    session_path: &str,
    logger: Option<&dyn AgentLogger>,
    strict: bool,
) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    let mut steps = EventLoopSteps::new("factory-history-load");
    load_factory_chat_messages_in(session_path, logger, strict, &mut steps).await
}

async fn load_factory_chat_messages_in(
    session_path: &str,
    logger: Option<&dyn AgentLogger>,
    strict: bool,
    steps: &mut EventLoopSteps,
) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    let loaded = async {
        let events = read_factory_session_events(session_path, logger, strict, steps).await?;
        let mut messages = Vec::new();
        steps.try_for_each(events, |input| append_factory_event_messages(&mut messages, &input, &SystemClock)).await?;
        if strict {
            messages.retain(|message| !matches!(&message.value, ChatMessage::Thinking(thinking) if thinking.content.is_empty()));
        }
        Ok::<_, Box<dyn std::error::Error>>(messages)
    }.await;
    match loaded {
        Err(error) if !strict => {
            if let Some(logger) = logger {
                logger.warn(
                    "Factory transcript loading failed.",
                    Some(&IndexMap::from_iter([
                        ("sessionPath".to_owned(), json!(session_path).into()),
                        ("error".to_owned(), json!(error.to_string()).into()),
                    ])),
                );
            }
            Ok(Vec::new())
        }
        loaded => loaded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        task::{Poll, Waker},
    };
    use tokio::task::LocalSet;

    const TURNS: usize = 20_000;

    fn synthetic_session() -> String {
        let mut lines =
            vec![json!({ "type": "session_start", "id": "synthetic-session" }).to_string()];
        for turn in 0..TURNS {
            lines.push(json!({
                "type": "message",
                "id": format!("user-{turn}"),
                "timestamp": "2026-07-04T00:00:00.000Z",
                "message": {
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": format!("Synthetic request {turn} {}", "generic words ".repeat(10)),
                    }],
                },
            }).to_string());
            lines.push(
                json!({
                    "type": "message",
                    "id": format!("assistant-{turn}"),
                    "timestamp": "2026-07-04T00:00:01.000Z",
                    "message": {
                        "role": "assistant",
                        "content": [
                            { "type": "text", "text": format!("Synthetic answer {turn}") },
                            {
                                "type": "tool_use",
                                "id": format!("tool-{turn}"),
                                "name": "Read",
                                "input": { "file_path": format!("/tmp/synthetic-{turn}.ts") },
                            },
                        ],
                    },
                })
                .to_string(),
            );
        }
        format!("{}\n", lines.join("\n"))
    }

    #[tokio::test]
    async fn load_every_message_without_holding_the_event_loop_for_the_whole_session() {
        LocalSet::new()
            .run_until(async {
                let directory = tempfile::tempdir().unwrap();
                let session_path = directory.path().join("session.jsonl");
                std::fs::write(&session_path, synthetic_session()).unwrap();

                // Charges one millisecond of step budget per clock read, so a step counts
                // its work instead of timing scheduler or allocator pauses.
                let clock = Rc::new(Cell::new(0.0));
                let parked = Rc::new(RefCell::new(None::<Waker>));
                let now = {
                    let clock = clock.clone();
                    let parked = parked.clone();
                    move || {
                        let now = clock.get();
                        clock.set(now + 1.0);
                        if let Some(waker) = parked.borrow_mut().take() {
                            waker.wake();
                        }
                        now
                    }
                };
                // Observes the charged work once per event-loop turn: it parks, the next
                // clock read wakes it, and it runs when the loader lets the event loop turn.
                let turn = Rc::new(Cell::new(0.0));
                let longest_gap = Rc::new(Cell::new(0.0_f64));
                let probe = tokio::task::spawn_local(std::future::poll_fn({
                    let clock = clock.clone();
                    let parked = parked.clone();
                    let turn = turn.clone();
                    let longest_gap = longest_gap.clone();
                    let mut last_turn = clock.get();
                    move |context| -> Poll<()> {
                        let now = clock.get();
                        longest_gap.set(longest_gap.get().max(now - last_turn));
                        last_turn = now;
                        turn.set(now);
                        *parked.borrow_mut() = Some(context.waker().clone());
                        Poll::Pending
                    }
                }));

                let messages = load_factory_chat_messages_in(
                    session_path.to_str().unwrap(),
                    None,
                    true,
                    &mut EventLoopSteps::with_clock("factory-history-load", now),
                )
                .await
                .unwrap();
                probe.abort();
                // A final synchronous stretch ends before the probe runs again.
                let longest_gap = longest_gap.get().max(clock.get() - turn.get());
                let message = |index: usize| {
                    serde_json::to_value(&messages[index].value).unwrap()["content"].clone()
                };
                let message_type = |index: usize| {
                    serde_json::to_value(&messages[index].value).unwrap()["type"].clone()
                };

                assert_eq!(messages.len(), TURNS * 3);
                assert_eq!(message_type(0), "user-message");
                let last_answer = messages.len() - 2;
                assert_eq!(message_type(last_answer), "assistant-message");
                assert_eq!(
                    message(last_answer),
                    json!(format!("Synthetic answer {}", TURNS - 1))
                );
                assert!(
                    longest_gap < 50.0,
                    "one step charged {longest_gap} between turns"
                );
            })
            .await;
    }
}
