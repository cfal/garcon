use garcon_contract::chat_types::parse_chat_message;
use garcon_contract::transcript_entry_categories::{
    TranscriptEntryCategory::{Conversation, Optional},
    TranscriptEntryOptionalCategory::*,
    canonical_transcript_entry_optional_categories, transcript_entry_category_for_message,
};
use serde_json::json;

#[test]
fn classifies_the_conversation_spine_and_every_optional_category() {
    for (mut raw, expected) in [
        (
            json!({"type": "user-message", "content": "question"}),
            Conversation,
        ),
        (
            json!({"type": "assistant-message", "content": "answer"}),
            Conversation,
        ),
        (
            json!({"type": "assistant-progress", "content": "progress note"}),
            Conversation,
        ),
        (
            json!({"type": "compaction", "trigger": "auto", "summary": "summary"}),
            Conversation,
        ),
        (
            json!({"type": "transcript-notice", "content": "quarantined", "detail": {
                "type": "carryover-migration-quarantine", "artifactId": "artifact-1",
                "errorCode": "INVALID_ARTIFACT",
            }}),
            Conversation,
        ),
        (
            json!({"type": "transcript-notice", "content": "not imported", "detail": {
                "type": "history-not-imported",
            }}),
            Conversation,
        ),
        (
            json!({"type": "bash-tool-use", "toolId": "tool-1", "command": "bun test"}),
            Optional(ToolCalls),
        ),
        (
            json!({"type": "tool-result", "toolId": "tool-1", "content": {"output": "ok"}, "isError": false}),
            Optional(ToolResults),
        ),
        (
            json!({"type": "thinking", "content": "reasoning"}),
            Optional(Reasoning),
        ),
        (
            json!({"type": "permission-resolved", "permissionOccurrenceId": "permission-1", "allowed": true}),
            Optional(Permissions),
        ),
        (
            json!({"type": "error", "content": "failed"}),
            Optional(Diagnostics),
        ),
        (
            json!({"type": "cli-row", "content": "note", "presentation": {"style": "notice"}, "format": "plain"}),
            Optional(Diagnostics),
        ),
        (
            json!({"type": "transcript-notice", "content": "preambles", "detail": {
                "type": "preamble-selection-changed", "preambles": [],
            }}),
            Optional(Diagnostics),
        ),
        (
            json!({"type": "agent-switch", "fromAgentId": "claude", "toAgentId": "codex"}),
            Optional(Handoffs),
        ),
    ] {
        raw["timestamp"] = json!("2026-09-07T00:00:00.000Z");
        let message = parse_chat_message(&raw).unwrap().unwrap();
        assert_eq!(
            transcript_entry_category_for_message(&message),
            expected,
            "{raw}"
        );
    }
}

#[test]
fn canonicalizes_optional_categories_in_contract_order() {
    assert_eq!(
        canonical_transcript_entry_optional_categories([
            Handoffs,
            ToolResults,
            ToolCalls,
            ToolResults
        ]),
        [ToolCalls, ToolResults, Handoffs]
    );
}
