use std::{path::Path, rc::Rc, time::Duration};

use futures::TryStreamExt;
use garcon_agent_cursor::{
    CursorAgentIntegration,
    cursor_transcript_source::CursorTranscriptSource,
    history_loader::{
        cursor_acp_store_db_path, cursor_stream_json_store_db_path,
        load_importable_cursor_chat_messages_by_session_id,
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

async fn bun_diagnostic(home: &str) -> String {
    let oracle = tokio::process::Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/history-wire.ts"
        ))
        .args([home, home, "diagnostic"])
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        oracle.status.success(),
        "{}",
        String::from_utf8_lossy(&oracle.stderr)
    );
    String::from_utf8(oracle.stdout).unwrap().trim_end().into()
}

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
        let original = bun_diagnostic(home).await;
        assert_eq!(original, "ENOTDIR");
        assert_eq!(diagnostic_error_code(ErrorInput::Error(&*error)), original);

        fs::remove_file(parent).unwrap();
        fs::create_dir(parent).unwrap();
        fs::write(&db, []).unwrap();
        fs::set_permissions(parent, fs::Permissions::from_mode(0o600)).unwrap();
        // A privileged test runner can still traverse directories without search permission.
        if let Err(blocked) = fs::symlink_metadata(&db) {
            assert_eq!(blocked.kind(), std::io::ErrorKind::PermissionDenied);
            let error = load_error(home, signal).await;
            assert!(error.is::<std::io::Error>());
            let original = bun_diagnostic(home).await;
            assert_eq!(original, "EACCES");
            assert_eq!(diagnostic_error_code(ErrorInput::Error(&*error)), original);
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
        let original = bun_diagnostic(home).await;
        assert_eq!(original, "RangeError");
        assert_eq!(diagnostic_error_code(ErrorInput::Error(&*error)), original);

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

#[tokio::test]
async fn matches_bun_on_the_same_read_only_acp_and_stream_json_stores() {
    tokio::time::timeout(Duration::from_secs(15), async {
        for scenario in ["acp", "stream", "long"] {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().to_str().unwrap();
            let project = root.path().join("project").to_string_lossy().into_owned();
            let oracle = tokio::process::Command::new("bun").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracles/history-wire.ts"))
                .args([home, &project, scenario]).kill_on_drop(true).output().await.unwrap();
            assert!(oracle.status.success(), "{}", String::from_utf8_lossy(&oracle.stderr));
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
            assert_eq!(actual.len(), if scenario == "long" { 1000 } else { 5 });
            let original = String::from_utf8(oracle.stdout).unwrap();
            let actual = serde_json::to_string(&actual).unwrap();
            let original = original.trim_end();
            if actual != original {
                let first = actual.bytes().zip(original.bytes()).take_while(|(left, right)| left == right).count();
                panic!("{scenario} differs from Bun at byte {first}; lengths {} vs {}", actual.len(), original.len());
            }
        }
    }).await.unwrap();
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

#[tokio::test]
async fn legacy_absence_is_empty_but_native_absence_and_invalid_stores_remain_errors() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().to_str().unwrap();
        let host = conformance_host("cursor", root.path()).unwrap();
        let integration = CursorAgentIntegration::with_transcript_source(
            host,
            Rc::new(CursorTranscriptSource {
                cursor_home: Some(home.into()),
            }),
        );
        let legacy = integration.legacy_history_import.unwrap();
        let native = integration.native_history_import.unwrap();
        let request = request(home, SESSION);
        assert!(rows(&*legacy, request.clone()).await.unwrap().is_empty());
        let missing = rows(&*native, request.clone()).await.unwrap_err();
        assert_eq!(missing.to_string(), "Cursor transcript database not found");
        assert_eq!(
            garcon_base::errors::error_metadata(missing.as_ref()).name,
            "CursorTranscriptNotFoundError"
        );

        let path = cursor_acp_store_db_path(SESSION, Some(home)).unwrap();
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, "not a sqlite database").unwrap();
        assert!(rows(&*legacy, request.clone()).await.is_err());
        assert!(rows(&*native, request.clone()).await.is_err());
        std::fs::remove_file(&path).unwrap();

        let db = store(&path);
        blob(
            &db,
            "invalid-message",
            &json!({"role":"user","content":[{"type":"text"}]}),
        );
        for importer in [&*legacy, &*native] {
            assert_eq!(
                rows(importer, request.clone())
                    .await
                    .unwrap_err()
                    .to_string(),
                "Cursor transcript message has an invalid content part"
            );
        }
        db.execute("DELETE FROM blobs", []).unwrap();
        assert!(rows(&*legacy, request.clone()).await.unwrap().is_empty());
        assert!(rows(&*native, request).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_present_broken_acp_symlink_blocks_the_stream_json_fallback_until_removed() {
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
