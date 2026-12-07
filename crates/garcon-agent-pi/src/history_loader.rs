//! Ports `server-agents/pi/src/agents/pi/history-loader.ts` (TypeScript reference).

use futures::TryStreamExt;
use garcon_agents_common::shared::history_loader_utils::{
    JsonlLineReadOptions, read_jsonl_line_entries,
};
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::{
    native_message_source::{
        NativeMessageSourceInput, NativeSourced, attach_native_message_source,
    },
    resources::ExecutorResult,
};
use garcon_js::{SystemClock, json::from_str};
use serde_json::Value;

use crate::{
    message_converter::{ConvertPiMessageOptions, convert_pi_message},
    session_projection::{is_pi_session_entry, project_pi_history},
};

pub async fn load_pi_chat_messages(
    session_path: &str,
) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    let mut steps = EventLoopSteps::new("pi-history-load");
    load_pi_chat_messages_in(session_path, &mut steps).await
}

async fn load_pi_chat_messages_in(
    session_path: &str,
    steps: &mut EventLoopSteps,
) -> ExecutorResult<Vec<NativeSourced<ChatMessage>>> {
    let mut entries = Vec::new();
    let mut lines = read_jsonl_line_entries(session_path, JsonlLineReadOptions::default());
    while let Some(line) = lines.try_next().await? {
        let entry =
            parse_strict_pi_session_entry(&line.line, line.line_number.unwrap_or_default())?;
        if entry["type"] != "session" {
            entries.push(entry);
        }
        steps.next().await;
    }

    let projection = project_pi_history(&entries, steps).await?;
    let mut messages = Vec::new();
    // Context edits retain their target's source identity, not the editing entry's identity.
    steps
        .try_for_each(projection, |projected| {
            let id = projected.source_entry["id"]
                .as_str()
                .filter(|id| !id.is_empty());
            let mut ordinal = 0;
            for raw in projected.messages {
                for message in
                    convert_pi_message(&raw, ConvertPiMessageOptions::default(), &SystemClock)?
                {
                    let mut message = NativeSourced::new(message);
                    if let Some(entry_id) = id {
                        attach_native_message_source(
                            &mut message,
                            Some(NativeMessageSourceInput {
                                entry_id: Some(entry_id),
                                within_source_ordinal: Some(ordinal as f64),
                                ..Default::default()
                            }),
                        );
                    }
                    messages.push(message);
                    ordinal += 1;
                }
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await?;
    Ok(messages)
}

fn parse_strict_pi_session_entry(line: &str, line_number: u64) -> ExecutorResult<Value> {
    match from_str(line) {
        Ok(value) if is_pi_session_entry(&value) => Ok(value),
        _ => Err(format!("Pi transcript record {line_number} is invalid").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_js::date_parse::date_parse;
    use serde_json::json;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        task::{Poll, Waker},
    };
    use tokio::task::LocalSet;

    const TURNS: usize = 20_000;

    fn synthetic_session(compacted: bool) -> String {
        let base = date_parse("2026-01-01T00:00:00.000Z").unwrap();
        let mut entries = vec![json!({
            "type": "session", "version": 3, "id": "session-long",
            "timestamp": "2026-01-01T00:00:00.000Z", "cwd": "/tmp/project",
        })];
        let mut parent_id = Value::Null;
        for turn in 0..TURNS {
            let at_ms = base + (turn * 1000) as i64;
            let at = format!(
                "2026-01-01T{:02}:{:02}:{:02}.000Z",
                turn / 3600,
                turn % 3600 / 60,
                turn % 60
            );
            entries.push(json!({
                "type": "message", "id": format!("user-{turn}"), "parentId": parent_id,
                "timestamp": at,
                "message": {
                    "role": "user", "content": format!("Synthetic request {turn}"),
                    "timestamp": at_ms,
                },
            }));
            entries.push(json!({
                "type": "message", "id": format!("assistant-{turn}"),
                "parentId": format!("user-{turn}"), "timestamp": at,
                "message": {
                    "role": "assistant",
                    "content": [{ "type": "text", "text": format!("Synthetic answer {turn}") }],
                    "provider": "anthropic", "model": "claude-test", "api": "anthropic-messages",
                    "usage": {
                        "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0,
                        "totalTokens": 2,
                        "cost": {
                            "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0,
                        },
                    },
                    "stopReason": "stop", "timestamp": at_ms,
                },
            }));
            parent_id = json!(format!("assistant-{turn}"));
        }
        if compacted {
            entries.push(json!({
                "type": "compaction", "id": "compaction", "parentId": parent_id,
                "timestamp": "2026-01-02T00:00:00.000Z", "summary": "Synthetic summary",
                "firstKeptEntryId": format!("user-{}", TURNS / 2), "tokensBefore": 100_000,
            }));
            entries.push(json!({
                "type": "context_edit", "id": "edit", "parentId": "compaction",
                "timestamp": "2026-01-02T00:00:01.000Z",
                "targetId": format!("assistant-{}", TURNS - 1),
                "replacement": { "content": "Synthetic edited answer" },
            }));
        }
        entries.iter().map(|entry| format!("{entry}\n")).collect()
    }

    #[tokio::test]
    async fn bounds_active_path_work_between_event_loop_turns() {
        for compacted in [false, true] {
            LocalSet::new()
                .run_until(long_history_yields_between_turns(compacted))
                .await;
        }
    }

    async fn long_history_yields_between_turns(compacted: bool) {
        let directory = tempfile::tempdir().unwrap();
        let session_path = directory.path().join("session.jsonl");
        std::fs::write(&session_path, synthetic_session(compacted)).unwrap();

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
        let longest_step = Rc::new(Cell::new(0.0_f64));
        let probe = tokio::task::spawn_local(std::future::poll_fn({
            let clock = clock.clone();
            let parked = parked.clone();
            let turn = turn.clone();
            let longest_step = longest_step.clone();
            let mut last_turn = clock.get();
            move |context| -> Poll<()> {
                let now = clock.get();
                longest_step.set(longest_step.get().max(now - last_turn));
                last_turn = now;
                turn.set(now);
                *parked.borrow_mut() = Some(context.waker().clone());
                Poll::Pending
            }
        }));

        let loaded = load_pi_chat_messages_in(
            session_path.to_str().unwrap(),
            &mut EventLoopSteps::with_clock("pi-history-load", now),
        )
        .await
        .unwrap();
        probe.abort();
        let content =
            |index: usize| serde_json::to_value(&loaded[index].value).unwrap()["content"].clone();
        let longest_step = longest_step.get().max(clock.get() - turn.get());

        assert_eq!(
            loaded.len(),
            if compacted { TURNS } else { TURNS * 2 },
            "compacted={compacted}"
        );
        let first = if compacted { TURNS / 2 } else { 0 };
        assert_eq!(content(0), json!(format!("Synthetic request {first}")));
        assert_eq!(
            content(loaded.len() - 1),
            json!(if compacted {
                "Synthetic edited answer".to_owned()
            } else {
                format!("Synthetic answer {}", TURNS - 1)
            })
        );
        assert!(clock.get() > (TURNS * 2) as f64, "compacted={compacted}");
        assert!(
            longest_step < 50.0,
            "compacted={compacted}: one step charged {longest_step} between turns"
        );
    }
}
