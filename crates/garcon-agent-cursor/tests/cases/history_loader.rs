use std::{path::Path, rc::Rc, time::Duration};

use futures::TryStreamExt;
use garcon_agent_cursor::{
    CursorAgentIntegration,
    cursor_transcript_source::CursorTranscriptSource,
    history_loader::{
        CursorMessageBlob, cursor_acp_store_db_path, cursor_store_db_path,
        cursor_stream_json_store_db_path, load_importable_cursor_chat_messages_by_session_id,
        normalize_cursor_blobs,
    },
};
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_base::errors::{ErrorInput, diagnostic_error_code};
use garcon_contract::agent_integration::AgentSettingsEnvelope;
use garcon_interface::{
    native_history::{AgentHistoryImport, AgentHistoryImportRequest, AgentImportedTranscriptRow},
    transcript::{AgentChatReference, AgentNativeSessionRef},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const SESSION: &str = "synthetic-session";

async fn load_error(home: &str, signal: CancellationToken) -> Box<dyn std::error::Error> {
    load_importable_cursor_chat_messages_by_session_id(
        SESSION.into(),
        home.into(),
        Some(home.into()),
        signal,
    )
    .await
    .unwrap_err()
}

#[cfg(unix)]
#[tokio::test]
async fn keeps_real_path_diagnostics_even_if_cancelled() {
    use std::{fs, os::unix::fs::PermissionsExt};

    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let db = cursor_acp_store_db_path(SESSION, Some(home)).unwrap();
        let parent = Path::new(&db).parent().unwrap();
        fs::create_dir_all(parent.parent().unwrap()).unwrap();
        fs::write(parent, []).unwrap();
        let signal = CancellationToken::new();
        signal.cancel();
        let error = load_error(home, signal.clone()).await;
        assert!(error.is::<std::io::Error>());
        assert_eq!(diagnostic_error_code(ErrorInput::Error(&*error)), "ENOTDIR");

        fs::remove_file(parent).unwrap();
        fs::create_dir(parent).unwrap();
        fs::write(&db, []).unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o600)).unwrap();
        // A privileged test runner can still traverse directories without search permission.
        if let Err(blocked) = fs::symlink_metadata(&db) {
            assert_eq!(blocked.kind(), std::io::ErrorKind::PermissionDenied);
            let error = load_error(home, signal).await;
            assert!(error.is::<std::io::Error>());
            assert_eq!(diagnostic_error_code(ErrorInput::Error(&*error)), "EACCES");
        }
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn distinguishes_a_range_error_from_cancelled_history_load() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let db = store(&cursor_acp_store_db_path(SESSION, Some(home)).unwrap());
        blob(
            &db,
            "synthetic",
            &json!({"role":"user","timestamp":8640000000000001_u64,"content":"Synthetic"}),
        );
        drop(db);
        let error = load_error(home, CancellationToken::new()).await;
        assert!(error.is::<garcon_js::InvalidTimeValue>());
        assert_eq!(
            diagnostic_error_code(ErrorInput::Error(&*error)),
            "RangeError"
        );

        let signal = CancellationToken::new();
        signal.cancel();
        let error = load_error(home, signal).await;
        assert_eq!(
            diagnostic_error_code(ErrorInput::Error(&*error)),
            "AbortError"
        );
    })
    .await
    .unwrap();
}

#[test]
fn rejects_unsafe_native_ids_before_looking_at_either_store() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().to_str().unwrap();
    for id in ["../escape", "nested/path", "nested\\path", "a..b"] {
        let detail = format!("Invalid Cursor session id \"{id}\".");
        assert_eq!(
            cursor_acp_store_db_path(id, Some(home))
                .unwrap_err()
                .to_string(),
            detail
        );
        assert_eq!(
            cursor_stream_json_store_db_path(id, home, Some(home))
                .unwrap_err()
                .to_string(),
            detail
        );
    }
    assert_eq!(
        cursor_acp_store_db_path(" \u{a0} ", Some(home))
            .unwrap_err()
            .to_string(),
        "Cursor session id is required."
    );
}

fn store(path: &str) -> rusqlite::Connection {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute("CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB)", [])
        .unwrap();
    connection
}

fn blob(connection: &rusqlite::Connection, id: &str, value: &Value) {
    connection
        .execute(
            "INSERT INTO blobs (id, data) VALUES (?, ?)",
            rusqlite::params![id, serde_json::to_vec(value).unwrap()],
        )
        .unwrap();
}

#[test]
fn builds_acp_and_stream_json_paths_and_rejects_unsafe_session_ids() {
    use md5::{Digest, Md5};

    let root = tempfile::tempdir().unwrap();
    let home = root.path().to_str().unwrap();
    let project = "/repo/synthetic";
    let hash = format!("{:x}", Md5::digest(project));
    let preferred = format!("{home}/acp-sessions/{SESSION}/store.db");
    assert_eq!(
        cursor_acp_store_db_path(SESSION, Some(home)).unwrap(),
        preferred
    );
    assert_eq!(
        cursor_store_db_path(SESSION, project, Some(home)).unwrap(),
        preferred
    );
    assert_eq!(
        cursor_stream_json_store_db_path(SESSION, project, Some(home)).unwrap(),
        format!("{home}/chats/{hash}/{SESSION}/store.db")
    );
    assert!(
        cursor_stream_json_store_db_path("../session", project, Some(home))
            .unwrap_err()
            .to_string()
            .contains("Invalid Cursor session id")
    );
}

#[test]
fn falls_back_to_stream_json_store_paths_when_no_acp_store_exists() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().to_str().unwrap();
    let path = cursor_stream_json_store_db_path(SESSION, home, Some(home)).unwrap();
    std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
    std::fs::write(&path, "stream db").unwrap();
    assert_eq!(
        cursor_store_db_path(SESSION, home, Some(home)).unwrap(),
        path
    );
}

#[tokio::test]
async fn raises_a_clear_error_when_the_cursor_store_is_missing() {
    let root = tempfile::tempdir().unwrap();
    let error = load_error(root.path().to_str().unwrap(), CancellationToken::new()).await;
    assert_eq!(error.to_string(), "Cursor transcript database not found");
}

fn normalize<const N: usize>(entries: [Value; N]) -> Vec<Value> {
    let blobs: Vec<_> = entries
        .into_iter()
        .enumerate()
        .map(|(index, content)| CursorMessageBlob {
            id: format!("blob-{index}"),
            rowid: index as i64 + 1,
            sequence: Some(index as u64 + 1),
            content,
        })
        .collect();
    normalize_cursor_blobs(&blobs, &CancellationToken::new())
        .unwrap()
        .iter()
        .map(|message| serde_json::to_value(message).unwrap())
        .collect()
}

#[test]
fn normalizes_cursor_blobs_into_canonical_chat_messages() {
    let messages = normalize([
        json!({"role":"user", "timestamp":"2026-05-22T01:00:00.000Z",
            "providerOptions":{"cursor":{"requestId":"synthetic-request"}},
            "content":[{"type":"text","text":"<user_query>Synthetic prompt</user_query>"},{"type":"user_info","text":"hidden"}]}),
        json!({"role":"assistant", "timestamp":"2026-05-22T01:00:01.000Z", "content":[
            {"type":"reasoning","text":"Inspecting files"},
            {"type":"tool-call","toolName":"ApplyPatch","toolCallId":"tool-1","args":"{\"path\":\"file.txt\",\"patch\":\"*** Begin Patch\"}"},
            {"type":"text","text":"Synthetic reply"}]}),
        json!({"role":"tool", "timestamp":"2026-05-22T01:00:02.000Z",
            "providerOptions":{"cursor":{"highLevelToolCallResult":{"toolCallId":"tool-1"}}},
            "content":[{"type":"tool-result","result":"{\"ok\":true}"}]}),
    ]);
    assert_eq!(
        messages
            .iter()
            .map(|m| m["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "user-message",
            "thinking",
            "apply-patch-tool-use",
            "assistant-message",
            "tool-result"
        ]
    );
    assert_eq!(messages[0]["content"], "Synthetic prompt");
    assert_eq!(
        messages[0]["metadata"]["upstreamRequestId"],
        "synthetic-request"
    );
    assert_eq!(messages[2]["patch"], "*** Begin Patch");
    assert_eq!(messages[4]["content"], json!({"ok":true}));
}

fn user_query(parts: Value) {
    let messages =
        normalize([json!({"role":"user","timestamp":"2026-05-22T01:00:00.000Z","content":parts})]);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["type"], "user-message");
    assert_eq!(messages[0]["content"], "Synthetic prompt");
}

#[test]
fn unwraps_user_queries_when_cursor_prefixes_them_with_timestamp_metadata() {
    user_query(json!([
        {"type":"text","text":"<system_reminder>Ask mode is active.</system_reminder>"},
        {"type":"text","text":"<timestamp>Friday, May 22, 2026, 9:31 AM (UTC)</timestamp>\n<user_query>\nSynthetic prompt\n</user_query>"}
    ]));
}

#[test]
fn keeps_the_user_query_when_cursor_combines_metadata_and_query_tags_in_one_part() {
    user_query(json!([{"type":"text","text":concat!(
        "<system_reminder>Ask mode is active.</system_reminder>\n", "<timestamp>Friday, May 22, 2026, 9:31 AM (UTC)</timestamp>\n",
        "<user_query>\nSynthetic prompt\n</user_query>"
    )}]));
}

#[test]
fn normalizes_cursor_glob_and_read_tool_results_from_high_level_metadata() {
    let glob = json!({"files":["./files/a.ini","./files/b.ini"],"totalFiles":2});
    let read = json!({"content":"setting=value\n","totalLines":1,"fileSize":14,"path":"/repo/files/a.ini",
        "readRange":{"startLine":1,"endLine":1}});
    let tool = |id: &str, name: &str, payload: Value| {
        json!({"role":"tool",
            "providerOptions":{"cursor":{"highLevelToolCallResult":{"output":{"success":payload}}}},
            "content":[{"type":"tool-result","toolCallId":id,"toolName":name,"result":"fallback"}]
        })
    };
    let messages = normalize([
        json!({"role":"assistant","content":[
            {"type":"tool-call","toolName":"Glob","toolCallId":"glob","args":{"glob_pattern":"files/*.ini"}},
            {"type":"tool-call","toolName":"Read","toolCallId":"read","args":{"path":"/repo/files/a.ini"}}
        ]}),
        tool("glob", "Glob", glob),
        tool("read", "Read", read.clone()),
    ]);
    assert_eq!(
        messages
            .iter()
            .map(|m| m["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "glob-tool-use",
            "read-tool-use",
            "tool-result",
            "tool-result"
        ]
    );
    assert_eq!(messages[0]["pattern"], "files/*.ini");
    assert_eq!(messages[1]["filePath"], "/repo/files/a.ini");
    assert_eq!(
        messages[2]["content"],
        json!({"filenames":["./files/a.ini","./files/b.ini"],"numFiles":2})
    );
    assert_eq!(messages[3]["content"], read);
}

#[tokio::test]
async fn loads_cursor_store_db_blobs() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().to_str().unwrap();
    let db = store(&cursor_acp_store_db_path(SESSION, Some(home)).unwrap());
    blob(
        &db,
        "user_blob",
        &json!({"role":"user","timestamp":"2026-05-22T02:00:00.000Z","content":"<user_query>Synthetic prompt</user_query>"}),
    );
    blob(
        &db,
        "assistant_blob",
        &json!({"role":"assistant","timestamp":"2026-05-22T02:00:01.000Z","content":"Synthetic reply"}),
    );
    drop(db);
    let messages = load_importable_cursor_chat_messages_by_session_id(
        SESSION.into(),
        home.into(),
        Some(home.into()),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let messages: Vec<_> = messages
        .iter()
        .map(|m| serde_json::to_value(m).unwrap())
        .collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["type"], "user-message");
    assert_eq!(messages[0]["content"], "Synthetic prompt");
    assert_eq!(messages[1]["type"], "assistant-message");
}

#[tokio::test]
async fn keeps_binary_conversation_graph_ordering_stable() {
    for scenario in ["acp", "stream"] {
        compare_wire_store(scenario).await;
    }
}

#[tokio::test]
async fn read_every_message_in_graph_order_without_holding_the_event_loop_for_the_whole_store() {
    compare_wire_store("long").await;
}

async fn compare_wire_store(scenario: &str) {
    tokio::time::timeout(Duration::from_secs(15), async {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().to_str().unwrap();
            let project = root.path().join("project").to_string_lossy().into_owned();
            let path = if scenario == "stream" {
                cursor_stream_json_store_db_path(SESSION, &project, Some(home))
            } else {
                cursor_acp_store_db_path(SESSION, Some(home))
            }.unwrap();
            let db = store(&path);
            if scenario == "long" {
                seed_long_graph(db);
            } else {
                seed_wire_graph(&db);
            }
            let rows = load_importable_cursor_chat_messages_by_session_id(SESSION.into(), project, Some(home.into()), CancellationToken::new());
            let actual = if scenario == "long" {
                let mut ticks = tokio::time::interval(Duration::from_millis(1));
                let mut last_tick = tokio::time::Instant::now();
                let mut longest = Duration::ZERO;
                tokio::pin!(rows);
                let rows = loop {
                    tokio::select! {
                        _ = ticks.tick() => { longest = longest.max(last_tick.elapsed()); last_tick = tokio::time::Instant::now(); }
                        rows = &mut rows => break rows.unwrap(),
                    }
                };
                assert!(longest.max(last_tick.elapsed()) < Duration::from_millis(50));
                rows
            } else { rows.await.unwrap() };
            if scenario == "long" {
                assert_eq!(actual.len(), 1000);
                for (index, message) in actual.iter().enumerate() {
                    let kind = if index % 2 == 0 { "user-message" } else { "assistant-message" };
                    let timestamp = if index == 999 {
                        "2000-01-01T00:00:01.000Z".to_owned()
                    } else {
                        format!("2000-01-01T00:00:00.{:03}Z", index + 1)
                    };
                    assert_eq!(serde_json::to_string(message).unwrap(), json!({
                        "timestamp": timestamp,
                        "content": format!("Synthetic message {index} {}", "generic words ".repeat(10)),
                        "type": kind
                    }).to_string(), "row {index}");
                }
            } else {
                assert_eq!(
                    serde_json::to_string(&actual).unwrap(),
                    include_str!("../fixtures/history-wire.json").trim_end(),
                );
            }
    }).await.unwrap();
}

fn graph_node(db: &rusqlite::Connection, id: &[u8; 32], bytes: &[u8]) {
    let id = id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    db.execute(
        "INSERT INTO blobs (id, data) VALUES (?, ?)",
        rusqlite::params![id, bytes],
    )
    .unwrap();
}

fn seed_wire_graph(db: &rusqlite::Connection) {
    let (first, second, root, child) = ([0xaa; 32], [0xbb; 32], [0xcc; 32], [0xdd; 32]);
    blob(
        db,
        &"bb".repeat(32),
        &json!({"role": "assistant", "timestamp": 123, "content": [
            {"type": "reasoning", "text": "Synthetic reasoning."},
            {"type": "tool-call", "toolName": "Read", "toolCallId": "read-synthetic", "args": {"path": "example.txt", "offset": "0b11"}},
            {"type": "text", "text": "Result."}
        ]}),
    );
    blob(
        db,
        &"aa".repeat(32),
        &json!({"role": "user", "createdAt": "2026-05-22T12:00:00.000Z",
            "providerOptions": {"cursor": {"requestId": "request-1"}}, "content": [
            {"type": "user_info", "text": "Hidden."},
            {"type": "text", "text": "<system_reminder>Metadata</system_reminder><user_query>First prompt</user_query>"}
        ]}),
    );
    graph_node(db, &root, &[&[1][..], &first].concat());
    graph_node(db, &child, &[&[1, 0x0a, 0x20][..], &root, &second].concat());
    blob(
        db,
        &"ee".repeat(32),
        &json!({"role": "tool", "content": [
            {"type": "tool-result", "toolCallId": "read-synthetic", "toolName": "Read",
             "result": {"success": {"path": "example.txt", "content": "Value.", "totalLines": 1}}}
        ]}),
    );
    blob(
        db,
        &"ff".repeat(32),
        &json!({"role": "system", "content": "Ignored."}),
    );
}

fn seed_long_graph(mut db: rusqlite::Connection) {
    let transaction = db.transaction().unwrap();
    let mut parent: Option<[u8; 32]> = None;
    for turn in 0..1000u16 {
        let mut message_id = [0xaa; 32];
        message_id[..2].copy_from_slice(&(999 - turn).to_be_bytes());
        let role = if turn % 2 == 0 { "user" } else { "assistant" };
        let message = json!({
            "role": role,
            "content": format!("Synthetic message {turn} {}", "generic words ".repeat(10)),
        });
        graph_node(&transaction, &message_id, message.to_string().as_bytes());
        let mut id = [0xbb; 32];
        id[..2].copy_from_slice(&(999 - turn).to_be_bytes());
        let mut node = vec![1];
        if let Some(parent) = parent {
            node.extend([0x0a, 0x20]);
            node.extend(parent);
        }
        node.extend([0x12, 0x20]);
        node.extend(message_id);
        graph_node(&transaction, &id, &node);
        parent = Some(id);
    }
    transaction.commit().unwrap();
}

fn request(home: &str, id: &str) -> AgentHistoryImportRequest {
    AgentHistoryImportRequest {
        chat: AgentChatReference {
            chat_id: "cursor-legacy-chat".into(),
            agent_id: "cursor".into(),
            agent_session_id: Some(id.into()),
            native_session: Some(AgentNativeSessionRef {
                owner_id: "cursor".into(),
                schema_version: 1,
                value: json!({"path":format!("!cursor-acp:{id}"),"agentSessionId":id}).into(),
            }),
            project_path: format!("{home}/work"),
            model: String::new(),
            native_seed_receipt: None,
            carry_over_revision: String::new(),
            settings: AgentSettingsEnvelope {
                owner_id: "cursor".into(),
                schema_version: 1,
                values: json!({}).into(),
            },
        },
        signal: CancellationToken::new(),
    }
}

async fn rows(
    importer: &dyn AgentHistoryImport,
    request: AgentHistoryImportRequest,
) -> Result<Vec<AgentImportedTranscriptRow>, Box<dyn std::error::Error>> {
    let batches: Vec<Vec<_>> = importer.load(request, None).try_collect().await?;
    Ok(batches.into_iter().flatten().collect())
}

fn history_importers(
    home: &str,
    root: &Path,
) -> (Rc<dyn AgentHistoryImport>, Rc<dyn AgentHistoryImport>) {
    let integration = CursorAgentIntegration::with_transcript_source(
        conformance_host("cursor", root).unwrap(),
        Rc::new(CursorTranscriptSource {
            cursor_home: Some(home.into()),
        }),
    );
    (
        integration.legacy_history_import.unwrap(),
        integration.native_history_import.unwrap(),
    )
}

#[tokio::test]
async fn retries_the_same_store_after_an_unreadable_legacy_source() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let (legacy, _) = history_importers(home, root.path());
        let request = request(home, SESSION);
        assert!(rows(&*legacy, request.clone()).await.unwrap().is_empty());
        let path = cursor_acp_store_db_path(SESSION, Some(home)).unwrap();
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, "not a sqlite database").unwrap();
        assert!(rows(&*legacy, request.clone()).await.is_err());
        std::fs::remove_file(&path).unwrap();
        drop(store(&path));
        assert!(rows(&*legacy, request).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn retries_the_same_store_after_an_invalid_user_record() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let (legacy, _) = history_importers(home, root.path());
        let request = request(home, SESSION);
        assert!(rows(&*legacy, request.clone()).await.unwrap().is_empty());
        let db = store(&cursor_acp_store_db_path(SESSION, Some(home)).unwrap());
        blob(
            &db,
            "invalid-message",
            &json!({"role":"user","content":[{"type":"text"}]}),
        );
        assert_eq!(
            rows(&*legacy, request.clone())
                .await
                .unwrap_err()
                .to_string(),
            "Cursor transcript message has an invalid content part"
        );
        db.execute("DELETE FROM blobs", []).unwrap();
        assert!(rows(&*legacy, request).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn distinguishes_valid_empty_native_history_from_selected_store_failures() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let (_, native) = history_importers(home, root.path());
        let request = request(home, SESSION);
        let missing = rows(&*native, request.clone()).await.unwrap_err();
        assert_eq!(missing.to_string(), "Cursor transcript database not found");
        assert_eq!(
            garcon_base::errors::error_metadata(missing.as_ref()).name,
            "CursorTranscriptNotFoundError"
        );

        let path = cursor_acp_store_db_path(SESSION, Some(home)).unwrap();
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, "not a sqlite database").unwrap();
        assert!(rows(&*native, request.clone()).await.is_err());
        std::fs::remove_file(&path).unwrap();

        let db = store(&path);
        assert!(rows(&*native, request.clone()).await.unwrap().is_empty());
        blob(
            &db,
            "invalid-message",
            &json!({"role":"user","content":[{"type":"text"}]}),
        );
        assert_eq!(
            rows(&*native, request.clone())
                .await
                .unwrap_err()
                .to_string(),
            "Cursor transcript message has an invalid content part"
        );
        db.execute("DELETE FROM blobs", []).unwrap();
        assert!(rows(&*native, request).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_an_invalid_preferred_store_before_using_the_fallback_and_retries_after_repair() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let request = request(home, SESSION);
        let host = conformance_host("cursor", root.path()).unwrap();
        let integration = CursorAgentIntegration::with_transcript_source(
            host,
            Rc::new(CursorTranscriptSource {
                cursor_home: Some(home.into()),
            }),
        );
        let legacy = integration.legacy_history_import.unwrap();
        let fallback =
            cursor_stream_json_store_db_path(SESSION, &request.chat.project_path, Some(home))
                .unwrap();
        store(&fallback);
        let acp = cursor_acp_store_db_path(SESSION, Some(home)).unwrap();
        std::fs::create_dir_all(Path::new(&acp).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(root.path().join("missing-store"), &acp).unwrap();
        assert_eq!(
            rows(&*legacy, request.clone())
                .await
                .unwrap_err()
                .to_string(),
            "Cursor transcript source is not a regular file"
        );
        std::fs::remove_file(&acp).unwrap();
        assert!(rows(&*legacy, request).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// A store holding one user prompt and one reply, as Cursor leaves one.
#[cfg(unix)]
fn filled_store(path: &str, prompt: &str, reply: &str) -> rusqlite::Connection {
    let db = store(path);
    blob(
        &db,
        "user_blob",
        &json!({"role":"user","timestamp":"2026-05-22T02:00:00.000Z","content":format!("<user_query>{prompt}</user_query>")}),
    );
    blob(
        &db,
        "assistant_blob",
        &json!({"role":"assistant","timestamp":"2026-05-22T02:00:01.000Z","content":reply}),
    );
    db
}

/// The `type` and `content` of what an importer returns for a request.
#[cfg(unix)]
async fn texts(
    importer: &dyn AgentHistoryImport,
    request: AgentHistoryImportRequest,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let imported = rows(importer, request).await?;
    Ok(imported
        .iter()
        .map(|row| {
            json!({
                "type": serde_json::to_value(&row.message).unwrap()["type"],
                "content": serde_json::to_value(&row.message).unwrap()["content"],
            })
        })
        .collect())
}

#[cfg(unix)]
#[tokio::test]
async fn distinguishes_absence_two_candidates_and_a_mismatched_preferred_store_over_real_files() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let (legacy, native) = history_importers(home, root.path());
        let request = request(home, SESSION);
        let preferred = cursor_acp_store_db_path(SESSION, Some(home)).unwrap();
        let fallback =
            cursor_stream_json_store_db_path(SESSION, &request.chat.project_path, Some(home))
                .unwrap();

        // True absence: no candidate exists for the session. The legacy facet
        // imports it as empty and the native facet reports it by name.
        assert!(texts(&*legacy, request.clone()).await.unwrap().is_empty());
        let missing = rows(&*native, request.clone()).await.unwrap_err();
        assert_eq!(missing.to_string(), "Cursor transcript database not found");
        assert_eq!(
            garcon_base::errors::error_metadata(missing.as_ref()).name,
            "CursorTranscriptNotFoundError"
        );

        // Two plausible candidates: the preferred store answers, and nothing
        // of the other one is merged in.
        let prompt = |prompt: &str| {
            [
                json!({ "type": "user-message", "content": prompt }),
                json!({ "type": "assistant-message", "content": format!("{prompt} reply") }),
            ]
        };
        drop(filled_store(
            &preferred,
            "Preferred prompt",
            "Preferred prompt reply",
        ));
        drop(filled_store(
            &fallback,
            "Fallback prompt",
            "Fallback prompt reply",
        ));
        let imported = texts(&*legacy, request.clone()).await.unwrap();
        assert_eq!(imported, prompt("Preferred prompt"));
        let imported = texts(&*native, request.clone()).await.unwrap();
        assert_eq!(imported, prompt("Preferred prompt"));

        // A preferred candidate that is present but is not the session's store
        // fails both facets alike; the valid fallback is never used.
        let refuses_alike = || async {
            let legacy = rows(&*legacy, request.clone())
                .await
                .unwrap_err()
                .to_string();
            let native = rows(&*native, request.clone())
                .await
                .unwrap_err()
                .to_string();
            assert_eq!(legacy, native);
            assert_ne!(legacy, "Cursor transcript database not found");
            legacy
        };
        std::fs::remove_file(&preferred).unwrap();
        std::fs::create_dir(&preferred).unwrap();
        assert_eq!(
            refuses_alike().await,
            "Cursor transcript source is not a regular file"
        );
        std::fs::remove_dir(&preferred).unwrap();
        std::fs::write(&preferred, "not a sqlite database").unwrap();
        refuses_alike().await;
        std::fs::remove_file(&preferred).unwrap();
        rusqlite::Connection::open(&preferred)
            .unwrap()
            .execute("CREATE TABLE other (id TEXT PRIMARY KEY)", [])
            .unwrap();
        refuses_alike().await;
        std::fs::remove_file(&preferred).unwrap();
        let db = store(&preferred);
        blob(
            &db,
            "invalid-message",
            &json!({"role":"user","content":[{"type":"text"}]}),
        );
        drop(db);
        assert_eq!(
            refuses_alike().await,
            "Cursor transcript message has an invalid content part"
        );

        // The same request retries once the preferred candidate is repaired in place.
        std::fs::remove_file(&preferred).unwrap();
        drop(filled_store(
            &preferred,
            "Repaired prompt",
            "Repaired prompt reply",
        ));
        let imported = texts(&*legacy, request.clone()).await.unwrap();
        assert_eq!(imported, prompt("Repaired prompt"));

        // Without a preferred candidate the other one is the source.
        std::fs::remove_file(&preferred).unwrap();
        let imported = texts(&*legacy, request.clone()).await.unwrap();
        assert_eq!(imported, prompt("Fallback prompt"));
        let imported = texts(&*native, request.clone()).await.unwrap();
        assert_eq!(imported, prompt("Fallback prompt"));
    })
    .await
    .unwrap();
}
