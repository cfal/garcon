use super::*;

const SOURCE: &str = "synthetic-source";
const TARGET: &str = "synthetic-target";
const AT: &str = "2026-01-01T00:00:00.000Z";
const FORKED_AT: &str = "2026-02-01T00:00:00.000Z";

async fn fork(entries: &[Opaque]) -> ForkTranscriptTransformResult {
    fork_through(entries, None).await
}

async fn fork_through(entries: &[Opaque], end: Option<usize>) -> ForkTranscriptTransformResult {
    let sequence = Cell::new(0_u64);
    transform_entries(
        ForkTranscriptTransformInput {
            is_whole_session: end.is_none(),
            selected_entries: end.map_or(entries, |index| &entries[..=index]).to_vec(),
            source_entries: entries.to_vec(),
            source_agent_session_id: SOURCE.into(),
            target_agent_session_id: TARGET.into(),
        },
        move || {
            let next = sequence.get() + 1;
            sequence.set(next);
            format!("10000000-0000-4000-8000-{next:012}")
        },
        &ManualClock::new(date_parse(FORKED_AT).unwrap()),
    )
    .await
    .unwrap()
}

fn user(uuid: &str, parent: Option<&str>, text: &str, at: &str) -> Value {
    json!({
        "type": "user", "uuid": uuid, "parentUuid": parent, "sessionId": SOURCE, "timestamp": at,
        "message": {"role": "user", "content": text},
    })
}

fn assistant(uuid: &str, parent: &str, text: &str, at: &str) -> Value {
    json!({
        "type": "assistant", "uuid": uuid, "parentUuid": parent, "sessionId": SOURCE, "timestamp": at,
        "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
    })
}

fn tool_result(metadata: Value) -> Value {
    json!({
        "type": "user", "uuid": "source-tool", "parentUuid": null, "sessionId": SOURCE,
        "timestamp": AT, "toolUseResult": metadata,
        "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "synthetic-tool", "content": "Synthetic output."}]},
    })
}

fn render(entries: &[Opaque]) -> Vec<ChatMessage> {
    let sourced = entries.iter().cloned().map(NativeSourced::new).collect();
    convert_claude_entries(&sort_claude_entries(sourced))
        .unwrap()
        .into_iter()
        .map(|row| row.value)
        .collect()
}

#[tokio::test]
async fn strips_source_task_identity_from_s_without_changing_rendered_output() {
    for (metadata, expected) in [
        (
            json!({"taskId": "monitor", "timeoutMs": 300000, "persistent": false}),
            json!({"timeoutMs": 300000, "persistent": false}),
        ),
        (
            json!({"taskId": "persistent-monitor", "timeoutMs": 0, "persistent": true}),
            json!({"timeoutMs": 0, "persistent": true}),
        ),
        (
            json!({"agentId": "source-agent", "status": "async_launched", "isAsync": true, "description": "Synthetic task"}),
            json!({"status": "async_launched", "isAsync": true, "description": "Synthetic task"}),
        ),
        (
            json!({"backgroundTaskId": "explicit", "stdout": "Synthetic background output"}),
            json!({"stdout": "Synthetic background output"}),
        ),
        (
            json!({"backgroundTaskId": "timed-out", "stdout": "Synthetic timeout", "timedOutAfterMs": 120000, "backgroundCwdHint": "/repo"}),
            json!({"stdout": "Synthetic timeout", "timedOutAfterMs": 120000, "backgroundCwdHint": "/repo"}),
        ),
        (
            json!({"backgroundTaskId": "persisted", "outputTaskId": "source-output", "outputFilePath": "/synthetic/output", "outputFileSize": 4096}),
            json!({"outputFilePath": "/synthetic/output", "outputFileSize": 4096}),
        ),
    ] {
        let source = [Opaque::from_value(tool_result(metadata.clone()))];
        let forked = fork(&source).await;
        assert_eq!(
            forked.entries[0]["toolUseResult"],
            *Opaque::from_value(expected.clone()).as_value()
        );
        assert_eq!(
            source[0]["toolUseResult"],
            *Opaque::from_value(metadata).as_value()
        );
        let mut comparable = tool_result(expected);
        comparable["timestamp"] = json!(FORKED_AT);
        let expected = render(&[comparable.into()]);
        assert!(!expected.is_empty());
        assert_eq!(render(&forked.entries), expected);
    }
}

#[tokio::test]
async fn preserves_descriptive_task_ids_that_do_not_activate_a_monitor_on_resume() {
    let metadata = json!({"taskId": "descriptive-task", "status": "completed"});
    let source = [Opaque::from_value(tool_result(metadata.clone()))];
    let forked = fork(&source).await;
    assert_eq!(forked.entries[0]["toolUseResult"], metadata);
    assert_eq!(source[0]["toolUseResult"], metadata);
}

#[tokio::test]
async fn remaps_kept_messages_unless_the_fork_cuts_at_or_before_their_anchor() {
    let metadata = |anchor: &str, kept: &str| {
        json!({
            "trigger": "manual",
            "preservedMessages": {"anchorUuid": anchor, "uuids": [kept], "allUuids": [kept, "absent"]},
            "preservedSegment": {"anchorUuid": anchor, "headUuid": kept, "tailUuid": kept},
        })
    };
    let source = [
        user("kept", None, "Synthetic request", AT),
        json!({
            "type": "system", "subtype": "compact_boundary", "uuid": "boundary",
            "parentUuid": null, "sessionId": SOURCE, "timestamp": AT,
            "compactMetadata": metadata("summary", "kept"),
        }),
        user("summary", Some("boundary"), "Synthetic summary", AT),
        assistant("after", "summary", "Synthetic reply", AT),
    ]
    .map(Opaque::from_value);
    for end in [1, 2] {
        let forked = fork_through(&source, Some(end)).await;
        assert_eq!(
            forked.entries[1]["compactMetadata"],
            metadata("summary", "kept")
        );
    }
    for forked in [
        fork(&source[..=2]).await,
        fork_through(&source, Some(3)).await,
    ] {
        let entries = forked.entries;
        assert_eq!(
            entries[1]["compactMetadata"],
            metadata(
                entries[2]["uuid"].as_str().unwrap(),
                entries[0]["uuid"].as_str().unwrap()
            )
        );
    }
    assert_eq!(source[1]["compactMetadata"], metadata("summary", "kept"));
}

#[tokio::test]
async fn copies_microcompaction_re_appends_faithfully_instead_of_refusing_the_duplicate_uuids() {
    let first = user("src-user", None, "Synthetic request", AT);
    let reply = assistant(
        "src-answer",
        "src-user",
        "Synthetic response",
        "2026-01-01T00:00:01.000Z",
    );
    let mut repeated = first.clone();
    repeated["parentUuid"] = json!("src-answer");
    let mut summary = user(
        "src-summary",
        Some("src-answer"),
        "Synthetic summary",
        "2026-01-01T00:00:02.000Z",
    );
    summary["isCompactSummary"] = json!(true);
    let source = [
        first, reply.clone(), repeated, reply,
        json!({
            "type": "system", "subtype": "compact_boundary", "uuid": "src-boundary",
            "parentUuid": "src-answer", "sessionId": SOURCE, "timestamp": "2026-01-01T00:00:02.001Z",
            "compactMetadata": {"trigger": "auto", "pre_tokens": 200000},
        }),
        summary,
        assistant("src-after", "src-summary", "Synthetic continuation", "2026-01-01T00:00:03.000Z"),
    ].map(Opaque::from_value);
    let forked = fork(&source).await;
    assert_eq!(forked.entries.len(), 7);
    let mut counts = std::collections::HashMap::new();
    for entry in &forked.entries {
        assert_eq!(entry["sessionId"], TARGET);
        let uuid = entry["uuid"].as_str().unwrap();
        assert!(!uuid.starts_with("src-"));
        *counts.entry(uuid).or_insert(0) += 1;
    }
    let mut counts: Vec<_> = counts.into_values().collect();
    counts.sort_unstable();
    assert_eq!(counts, [1, 1, 1, 2, 2]);
    assert_eq!(forked.entries[2]["uuid"], forked.entries[0]["uuid"]);
    assert_eq!(forked.entries[2]["parentUuid"], forked.entries[1]["uuid"]);
    assert_eq!(forked.entries[5]["parentUuid"], forked.entries[1]["uuid"]);
    assert!(
        forked
            .expected_semantic_digest
            .unwrap()
            .starts_with("ordered-v1:")
    );
}

#[tokio::test]
async fn remaps_a_retained_parent_that_appears_later_in_physical_file_order() {
    let source = [
        user("root", None, "Synthetic request", AT),
        json!({
            "type": "attachment", "uuid": "success", "parentUuid": "error",
            "sessionId": SOURCE, "timestamp": "2026-01-01T00:00:00.324Z",
            "attachment": {"type": "hook_success"},
        }),
        json!({
            "type": "attachment", "uuid": "error", "parentUuid": "root",
            "sessionId": SOURCE, "timestamp": "2026-01-01T00:00:00.262Z",
            "attachment": {"type": "hook_non_blocking_error"},
        }),
        assistant(
            "leaf",
            "success",
            "Synthetic response",
            "2026-01-01T00:00:01.000Z",
        ),
    ]
    .map(Opaque::from_value);
    let forked = fork(&source).await;
    let targets: Vec<_> = forked
        .entries
        .iter()
        .map(|entry| entry["uuid"].as_str().unwrap())
        .collect();
    assert_eq!(forked.entries[1]["forkedFrom"]["messageUuid"], "success");
    assert_eq!(forked.entries[2]["forkedFrom"]["messageUuid"], "error");
    assert_eq!(forked.entries[1]["parentUuid"], forked.entries[2]["uuid"]);
    for entry in &forked.entries {
        assert_eq!(entry["sessionId"], TARGET);
        assert!(source.iter().all(|source| source["uuid"] != entry["uuid"]));
        assert!(
            entry["parentUuid"].is_null()
                || targets.contains(&entry["parentUuid"].as_str().unwrap())
        );
    }
    assert!(
        forked
            .expected_semantic_digest
            .unwrap()
            .starts_with("ordered-v1:")
    );
}

#[tokio::test]
async fn a_fork_cut_at_a_progress_row_reloads_with_a_new_identity_and_the_same_type() {
    use crate::history_loader::load_claude_chat_messages;
    use garcon_interface::native_message_source::get_native_message_revision_source;

    let note = json!({"type": "thinking", "thinking": "Synthetic progress note", "signature": "synthetic-signature"});
    let answer = json!({"type": "text", "text": "Synthetic answer"});
    let source = Opaque::from_value(json!({
        "type": "assistant", "uuid": "source-progress", "parentUuid": "source-user", "sessionId": SOURCE,
        "timestamp": AT, "thinkingDisplay": "updates", "requestId": "req_synthetic",
        "message": {"id": "msg_synthetic", "role": "assistant", "model": "claude-opus-5-6", "content": [note, answer]},
    }));
    let ForkEntryRewrite::Replace(cut) = project_fork_entry(&source, Some(1.0)).unwrap() else {
        panic!("expected the fork to cut the entry at its progress update");
    };
    let prompt = Opaque::from_value(user("source-user", None, "Synthetic prompt", AT));
    let forked = fork_through(&[prompt, cut], Some(1)).await;
    assert_eq!(forked.entries.len(), 2);
    let copied = &forked.entries[1];
    let new_uuid = copied["uuid"].as_str().unwrap();
    assert_ne!(new_uuid, "source-progress");
    assert_eq!(copied["requestId"], "req_synthetic");
    assert_eq!(copied["thinkingDisplay"], "updates");

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("forked.jsonl");
    let jsonl: String = forked
        .entries
        .iter()
        .map(|entry| format!("{}\n", json::stringify(entry.as_value())))
        .collect();
    std::fs::write(&path, jsonl).unwrap();
    let rows = load_claude_chat_messages(path.to_str(), None, true)
        .await
        .unwrap();
    assert!(matches!(
        &rows[..],
        [prompt, note]
            if matches!(&prompt.value, ChatMessage::User(user) if user.content == "Synthetic prompt")
                && matches!(&note.value, ChatMessage::AssistantProgress(note) if note.content == "Synthetic progress note")
    ));
    let identity = get_native_message_revision_source(&rows[1]).unwrap();
    assert_eq!(identity.entry_id.as_deref(), Some(new_uuid));
    assert_eq!(identity.within_source_ordinal, Some(0));
}

#[tokio::test]
async fn ignores_remapped_native_user_uuids_without_ignoring_other_message_semantics() {
    use garcon_contract::chat_types::parse_chat_message;
    let message = |content, upstream, client| {
        parse_chat_message(&json!({
            "type": "user-message", "timestamp": AT, "content": content,
            "metadata": {"upstreamRequestId": upstream, "clientRequestId": client},
        }))
        .unwrap()
        .unwrap()
    };
    let source = claude_fork_semantic_digest(&[message("Synthetic prompt", "source", "client-1")])
        .await
        .unwrap();
    let remapped =
        claude_fork_semantic_digest(&[message("Synthetic prompt", "target", "client-1")])
            .await
            .unwrap();
    let changed_content =
        claude_fork_semantic_digest(&[message("Different prompt", "target", "client-1")])
            .await
            .unwrap();
    let changed_client =
        claude_fork_semantic_digest(&[message("Synthetic prompt", "target", "client-2")])
            .await
            .unwrap();
    assert_eq!(remapped, source);
    assert_ne!(changed_content, source);
    assert_ne!(changed_client, source);
}
