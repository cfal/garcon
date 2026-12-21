use serde_json::json;

use super::{EventKey, Value, parse_server_ws_message};

fn round_trip(input: Value, key: EventKey) {
    let parsed = parse_server_ws_message(&input).unwrap().unwrap();
    assert_eq!(parsed.event_key(), key);
    assert_eq!(json!(parsed), input);
}

fn rejects(input: Value) {
    assert!(
        parse_server_ws_message(&input).unwrap().is_none(),
        "{input}"
    );
}

#[test]
fn round_trips_every_chat_activity_status_and_rejects_absent_or_unknown_values() {
    let mut event = json!({"type": "chat-activity-updated", "chatId": "chat-1"});
    rejects(event.clone());
    for status in [
        Value::Null,
        json!("working"),
        json!("complete"),
        json!("error"),
        json!("pending-user-action"),
    ] {
        event["activityStatus"] = status;
        round_trip(event.clone(), EventKey::ChatActivityUpdated);
    }
    let mut active = event.clone();
    active["activeOrderAt"] = json!("2026-07-10T09:00:00.000Z");
    round_trip(active.clone(), EventKey::ChatActivityUpdated);
    active["activeOrderAt"] = json!(42);
    rejects(active);
    for status in [json!("idle"), json!(true), json!(1)] {
        event["activityStatus"] = status;
        rejects(event.clone());
    }
    event["activityStatus"] = Value::Null;
    event["chatId"] = json!("");
    rejects(event);
}

#[test]
fn round_trips_execution_settings_invalidations() {
    round_trip(
        json!({"type": "chat-list-refresh-requested", "reason": "execution-settings-updated", "chatId": "1783725900000200"}),
        EventKey::ChatListRefreshRequested,
    );
}

#[test]
fn round_trips_parent_invalidations_only_with_a_chat_target() {
    let mut event = json!({"type": "chat-list-refresh-requested", "reason": "parent-updated", "chatId": "1783725900000200"});
    round_trip(event.clone(), EventKey::ChatListRefreshRequested);
    event["chatId"] = Value::Null;
    rejects(event);
}

#[test]
fn round_trips_workspace_metadata_repair_without_accepting_missing_targets_for_chat_mutations() {
    let event = json!({"type": "chat-list-refresh-requested", "reason": "metadata-repaired", "chatId": null});
    round_trip(event.clone(), EventKey::ChatListRefreshRequested);
    let mut candidate = event.clone();
    candidate["chatId"] = json!("chat-1");
    rejects(candidate.clone());
    candidate.as_object_mut().unwrap().remove("chatId");
    rejects(candidate);
    let mut candidate = event;
    candidate["reason"] = json!("execution-settings-updated");
    rejects(candidate);
}

#[test]
fn round_trips_each_phase_and_rejects_malformed_progress() {
    let mut event = json!({"type": "chat-reload-progress", "clientRequestId": "req-1", "chatId": "1783725900000200", "rows": 42});
    for phase in ["preparing", "reading", "saving"] {
        event["phase"] = json!(phase);
        round_trip(event.clone(), EventKey::ChatReloadProgress);
    }
    let valid = json!({"type": "chat-reload-progress", "clientRequestId": "req-1", "chatId": "chat-1", "phase": "reading", "rows": 0});
    for (key, value) in [
        ("phase", json!("cutting-over")),
        ("rows", json!(-1)),
        ("rows", json!(1.5)),
        ("clientRequestId", json!("")),
    ] {
        let mut candidate = valid.clone();
        candidate[key] = value;
        rejects(candidate);
    }
}

#[test]
fn round_trips_workflows_invalidated_with_only_a_safe_revision() {
    let event = json!({"type": "workflows-invalidated", "revision": 7});
    round_trip(event.clone(), EventKey::WorkflowsInvalidated);
    for revision in [
        json!(-1),
        json!(1.5),
        json!("7"),
        json!(9_007_199_254_740_992_u64),
        Value::Null,
    ] {
        let mut candidate = event.clone();
        candidate["revision"] = revision;
        rejects(candidate);
    }
    let mut missing = event.clone();
    missing.as_object_mut().unwrap().remove("revision");
    rejects(missing);
    let mut extra = event;
    extra["body"] = json!("private");
    rejects(extra);
}

#[test]
fn round_trips_only_canonical_revisions_and_closed_reasons() {
    let event = json!({"type": "chat-boards-invalidated", "revision": 3, "reason": "updated"});
    round_trip(event.clone(), EventKey::ChatBoardsInvalidated);
    for (key, value) in [
        ("revision", json!(-1)),
        ("reason", json!("changed")),
        ("catalog", json!({})),
    ] {
        let mut candidate = event.clone();
        candidate[key] = value;
        rejects(candidate);
    }
}

#[test]
fn parses_only_the_closed_invalidation_reasons() {
    let mut event = json!({"type": "preambles-invalidated", "reason": "reordered"});
    round_trip(event.clone(), EventKey::PreamblesInvalidated);
    event["reason"] = json!("applied");
    rejects(event);
}

#[test]
fn invalidates_script_permissions_only_by_canonical_chat_id() {
    let mut event =
        json!({"type": "chat-script-permissions-invalidated", "chatId": "1783725900000200"});
    round_trip(event.clone(), EventKey::ChatScriptPermissionsInvalidated);
    for invalid in [json!("chat-1"), json!(null), json!(1783725900000200_u64)] {
        event["chatId"] = invalid;
        rejects(event.clone());
    }
}

#[test]
fn parses_the_body_free_per_chat_selection_invalidation_strictly() {
    let event =
        json!({"type": "chat-preambles-invalidated", "chatId": "1783725900000200", "revision": 3});
    round_trip(event.clone(), EventKey::ChatPreamblesInvalidated);
    let mut candidate = event;
    candidate["revision"] = json!(-1);
    rejects(candidate.clone());
    candidate["revision"] = json!(0);
    for chat_id in ["", "chat-1"] {
        candidate["chatId"] = json!(chat_id);
        rejects(candidate.clone());
    }
}

#[test]
fn parses_a_complete_notice_payload() {
    round_trip(
        json!({"type": "chat-operational-notice", "chatId": "chat-1", "noticeType": "warning", "content": "Carryover context was compacted.", "timestamp": "2026-06-01T00:00:00.000Z", "detail": {"type": "carryover-compaction-started"}}),
        EventKey::ChatOperationalNotice,
    );
}

#[test]
fn parses_an_informational_notice() {
    let parsed = parse_server_ws_message(&json!({"type": "chat-operational-notice", "chatId": "chat-1", "noticeType": "info", "content": "Compacting earlier chat history."})).unwrap().unwrap();
    let wire = json!(parsed);
    assert_eq!(wire["chatId"], "chat-1");
    assert_eq!(wire["noticeType"], "info");
    assert_eq!(wire["content"], "Compacting earlier chat history.");
}

#[test]
fn rejects_an_unknown_notice_type() {
    rejects(
        json!({"type": "chat-operational-notice", "chatId": "chat-1", "noticeType": "progress", "content": "nope"}),
    );
}

#[test]
fn parses_the_type_detail() {
    for detail in [
        json!({"type": "native-transcript-drift"}),
        json!({"type": "project-unavailable", "projectPath": "/workspace/missing", "reason": "not-found"}),
    ] {
        let event = json!({"type": "chat-operational-notice", "chatId": "chat-1", "noticeType": "warning", "content": "fallback", "detail": detail});
        let parsed = parse_server_ws_message(&event).unwrap().unwrap();
        assert_eq!(json!(parsed)["detail"], detail);
    }
}

#[test]
fn rejects_malformed_notice_detail() {
    for detail in [
        json!({"type": "unknown"}),
        json!({"type": "native-transcript-drift", "extra": true}),
        json!({"type": "project-unavailable", "projectPath": "", "reason": "not-found"}),
        json!({"type": "project-unavailable", "projectPath": "/workspace/missing", "reason": "unknown"}),
    ] {
        rejects(
            json!({"type": "chat-operational-notice", "chatId": "chat-1", "noticeType": "info", "content": "fallback", "detail": detail}),
        );
    }
}

#[test]
fn rejects_an_empty_notice_content() {
    rejects(
        json!({"type": "chat-operational-notice", "chatId": "chat-1", "noticeType": "error", "content": "   "}),
    );
}

fn transcript_search_status() -> Value {
    json!({"type": "transcript-search-status", "status": {
        "version": 1, "phase": "rebuilding",
        "chats": {"total": 12, "indexed": 3, "pending": 7, "failed": 1, "unindexed": 1},
        "queuedJobs": 2, "resync": {"completedChats": 4, "totalChats": 10}, "backlogRows": 42,
        "activeChat": {"position": 8, "total": 20}, "lastErrorCode": null,
        "updatedAt": "2026-08-19T00:00:00.000Z"
    }})
}

#[test]
fn tlv5_search_09_ws_01_round_trips_a_complete_status_payload() {
    round_trip(transcript_search_status(), EventKey::TranscriptSearchStatus);
}

#[test]
fn tlv5_search_09_ws_02_rejects_malformed_status_payloads_without_throwing() {
    for (pointer, value) in [
        ("/status/phase", json!("unknown")),
        ("/status/chats/pending", json!(-1)),
        ("/status/activeChat", json!({"position": 3, "total": 2})),
    ] {
        let mut event = transcript_search_status();
        *event.pointer_mut(pointer).unwrap() = value;
        rejects(event);
    }
    for field in ["activeChat", "resync"] {
        let mut event = transcript_search_status();
        event["status"].as_object_mut().unwrap().remove(field);
        rejects(event);
    }
}
