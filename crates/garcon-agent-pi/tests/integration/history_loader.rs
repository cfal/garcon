use garcon_agent_pi::history_loader::load_pi_chat_messages;
use garcon_contract::chat_types::ChatMessage;
use garcon_interface::native_message_source::{NativeSourced, get_native_message_revision_source};
use serde_json::{Value, json};
use std::path::Path;
use tokio::{fs, process::Command};

fn assistant(content: Value) -> Value {
    json!({"role":"assistant", "content":content, "stopReason":"stop", "timestamp":1767225602000_i64})
}

async fn session(directory: &Path, entries: &[Value]) -> String {
    let path = directory.join("2026-01-01T00-00-00-000Z_synthetic-session.jsonl");
    let mut text = String::new();
    for entry in entries {
        text.push_str(&entry.to_string());
        text.push('\n');
    }
    fs::write(&path, text).await.unwrap();
    path.to_str().unwrap().to_owned()
}

fn text(messages: &[NativeSourced<ChatMessage>]) -> Vec<&str> {
    messages
        .iter()
        .map(|message| match &message.value {
            ChatMessage::User(message) => message.content.as_str(),
            ChatMessage::Assistant(message) => message.content.as_str(),
            _ => panic!("expected a conversational message"),
        })
        .collect()
}

#[tokio::test]
async fn normalizes_persisted_pi_session_messages_into_canonical_chat_messages() {
    let directory = tempfile::tempdir().unwrap();
    let path = session(
        directory.path(),
        &[
            json!({"type":"session","version":3,"id":"synthetic-session","cwd":"/workspace"}),
            json!({"type":"message","id":"user","parentId":null,"message":{
                "role":"user","content":"hello pi","timestamp":1767225601000_i64
            }}),
            json!({"type":"message","id":"assistant","parentId":"user","message": assistant(json!([
                {"type":"thinking","thinking":"looking"},
                {"type":"toolCall","id":"tool","name":"bash","arguments":{"command":"pwd"}},
                {"type":"text","text":"done"}
            ]))}),
            json!({"type":"message","id":"result","parentId":"assistant","message":{
                "role":"toolResult","toolCallId":"tool","toolName":"bash",
                "content":{"stdout":"/workspace"},"isError":false,"timestamp":1767225603000_i64
            }}),
        ],
    )
    .await;
    let rows = load_pi_chat_messages(&path).await.unwrap();
    let messages: Vec<_> = rows
        .iter()
        .map(|row| serde_json::to_value(&row.value).unwrap())
        .collect();
    assert_eq!(
        messages
            .iter()
            .map(|message| message["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "user-message",
            "thinking",
            "bash-tool-use",
            "assistant-message",
            "tool-result"
        ]
    );
    assert_eq!(messages[0]["content"], "hello pi");
    assert_eq!(messages[2]["command"], "pwd");
    assert_eq!(messages[4]["content"], json!({"stdout":"/workspace"}));
    let sources: Vec<_> = rows
        .iter()
        .map(|row| serde_json::to_value(get_native_message_revision_source(row)).unwrap())
        .collect();
    assert_eq!(
        sources,
        [
            ("user", 0),
            ("assistant", 0),
            ("assistant", 1),
            ("assistant", 2),
            ("result", 0)
        ]
        .map(|(entry, ordinal)| json!({"entryId":entry,"withinSourceOrdinal":ordinal}))
    );
}

#[tokio::test]
async fn loads_the_active_pi_branch_rather_than_flattening_sibling_branches() {
    let directory = tempfile::tempdir().unwrap();
    let path = session(directory.path(), &[
        json!({"type":"message","id":"user","parentId":null,"message":{
            "role":"user","content":"question","timestamp":1767225601000_i64
        }}),
        json!({"type":"message","id":"old","parentId":"user","message":assistant(json!([{"type":"text","text":"old branch"}]))}),
        json!({"type":"message","id":"new","parentId":"user","message":assistant(json!([{"type":"text","text":"new branch"}]))}),
    ]).await;
    assert_eq!(
        text(&load_pi_chat_messages(&path).await.unwrap()),
        ["question", "new branch"]
    );
}

#[tokio::test]
async fn rejects_an_active_path_walk_when_malformed_parent_links_form_a_cycle() {
    let directory = tempfile::tempdir().unwrap();
    let path = session(directory.path(), &[
        json!({"type":"message","id":"a","parentId":"b","message":{
            "role":"user","content":"cycle a","timestamp":1767225601000_i64
        }}),
        json!({"type":"message","id":"b","parentId":"a","message":assistant(json!([{"type":"text","text":"cycle b"}]))}),
    ]).await;
    let error = load_pi_chat_messages(&path).await.unwrap_err();
    assert!(error.to_string().contains("parent graph contains a cycle"));
}

#[tokio::test]
async fn matches_the_active_leaf_when_malformed_entries_omit_parent_ids() {
    let directory = tempfile::tempdir().unwrap();
    let path = session(directory.path(), &[
        json!({"type":"message","id":"detached","message":{
            "role":"user","content":"detached content","timestamp":1767225601000_i64
        }}),
        json!({"type":"message","id":"leaf","message":assistant(json!([{"type":"text","text":"active content"}]))}),
    ]).await;
    assert_eq!(
        text(&load_pi_chat_messages(&path).await.unwrap()),
        ["active content"]
    );
}

#[tokio::test]
async fn loads_only_the_latest_compaction_range_and_ignores_system_checkpoints() {
    let directory = tempfile::tempdir().unwrap();
    let path = session(directory.path(), &[
        json!({"type":"message","id":"old","parentId":null,"message":{
            "role":"user","content":"old","timestamp":1767225601000_i64
        }}),
        json!({"type":"compaction","id":"first","parentId":"old","firstKeptEntryId":"old","summary":"first summary","tokensBefore":100}),
        json!({"type":"message","id":"kept","parentId":"first","message":assistant(json!([{"type":"text","text":"kept"}]))}),
        json!({"type":"compaction","id":"second","parentId":"kept","firstKeptEntryId":"first","summary":"second summary","tokensBefore":200,
            "systemMessage":{"role":"system","content":"internal instructions","timestamp":1767225603000_i64}
        }),
    ]).await;
    let messages = load_pi_chat_messages(&path).await.unwrap();
    assert_eq!(text(&messages), ["kept"]);
    assert_eq!(
        serde_json::to_value(get_native_message_revision_source(&messages[0])).unwrap(),
        json!({"entryId":"kept","withinSourceOrdinal":0})
    );
}

#[tokio::test]
async fn loads_persisted_pi_history_from_a_real_native_path() {
    let directory = tempfile::tempdir().unwrap();
    let path = session(directory.path(), &[
        json!({"type":"session","version":3,"id":"synthetic-session","cwd":"/workspace"}),
        json!({"type":"message","id":"user","parentId":null,"message":{
            "role":"user","content":"restore real path","timestamp":1767225601000_i64
        }}),
        json!({"type":"message","id":"answer","parentId":"user","message":assistant(json!([{"type":"text","text":"restored answer"}]))}),
    ]).await;
    let native = fs::canonicalize(path).await.unwrap();
    assert_eq!(
        text(
            &load_pi_chat_messages(native.to_str().unwrap())
                .await
                .unwrap()
        ),
        ["restore real path", "restored answer"]
    );
}

#[tokio::test]
async fn applies_active_context_edits_without_losing_original_source_identities() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("context-edits.jsonl");
    let text = include_str!("../fixtures/context-edits.jsonl");
    fs::write(&path, text).await.unwrap();
    let bad = directory.path().join("invalid.jsonl");
    fs::write(&bad, format!("{text}{{\"type\": false}}\n"))
        .await
        .unwrap();

    let oracle = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/history-loader.ts"
        ))
        .arg(&path)
        .arg(&bad)
        .output()
        .await
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    let rows = load_pi_chat_messages(path.to_str().unwrap()).await.unwrap();
    let invalid = load_pi_chat_messages(bad.to_str().unwrap())
        .await
        .unwrap_err();
    assert_eq!(invalid.to_string(), "Pi transcript record 8 is invalid");
    let actual = json!([
        { "rows": rows.into_iter().map(|row| json!({
            "message": row.value, "source": get_native_message_revision_source(&row),
        })).collect::<Vec<_>>() },
        { "error": invalid.to_string() },
    ]);
    assert_eq!(serde_json::to_vec(&actual).unwrap(), oracle.stdout);
}
