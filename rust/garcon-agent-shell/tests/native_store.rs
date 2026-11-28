use std::rc::Rc;

use futures::TryStreamExt;
use garcon_agent_shell::native_store::ShellNativeStore;
use garcon_agents_common::direct::conformance_host::conformance_host;
use garcon_contract::{
    chat_message_coercion::{ChatContentMode, ChatMessageMetadata},
    chat_types::{ChatMessage, UserMessage},
    command_output::CommandOutcomeKind,
    input_format::InputFormat,
};
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use garcon_js::ManualClock;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const SESSION_ID: &str = "00000000-0000-4000-8000-000000000001";
const CHAT_ID: &str = "synthetic-owner";

#[tokio::test]
async fn reads_header_columns_by_name_and_reports_invalid_header_types() {
    let root = tempfile::tempdir().unwrap();
    let host = conformance_host("shell", root.path()).unwrap();
    let store = ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
    let path = store.path(SESSION_ID).await.unwrap();
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE session (chat_id TEXT, id TEXT, version); CREATE TABLE records (seq INTEGER); INSERT INTO records VALUES (1)")
            .unwrap();
        db.execute(
            "INSERT INTO session VALUES (?, ?, '1')",
            [CHAT_ID, SESSION_ID],
        )
        .unwrap();
    }
    let error = store
        .load(SESSION_ID, CHAT_ID)
        .await
        .err()
        .expect("text version must fail");
    let error = error.downcast_ref::<AgentIntegrationError>().unwrap();
    assert_eq!(
        error.code,
        AgentIntegrationErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert_eq!(
        error.to_string(),
        "The selected shell history is missing or invalid."
    );

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE session SET version = 1", []).unwrap();
    drop(db);
    assert!(store.load(SESSION_ID, CHAT_ID).await.is_ok());

    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("DROP TABLE session", []).unwrap();
    drop(db);
    let error = store
        .load(SESSION_ID, CHAT_ID)
        .await
        .err()
        .expect("missing table must fail");
    assert!(error.is::<rusqlite::Error>());
    assert!(error.to_string().contains("no such table: session"));
}

#[cfg(unix)]
#[tokio::test]
async fn sweeps_abandoned_command_workspaces_at_startup_without_removing_sessions_or_symlink_targets()
 {
    use std::{os::unix::fs::symlink, path::Path};
    use tokio::fs;

    let root = tempfile::tempdir().unwrap();
    let host = conformance_host("shell", root.path()).unwrap();
    let store = ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
    drop(store.create(SESSION_ID, CHAT_ID).await.unwrap());
    let directory = Path::new(store.directory().await.unwrap());
    let abandoned = directory.join("command-stale");
    fs::create_dir(&abandoned).await.unwrap();
    fs::write(abandoned.join("source"), "Synthetic private command")
        .await
        .unwrap();
    let retained = root.path().join("retained");
    fs::write(&retained, "Synthetic unrelated data")
        .await
        .unwrap();
    symlink(root.path(), directory.join("command-linked")).unwrap();

    store.initialize().await.unwrap();

    let mut entries = fs::read_dir(directory).await.unwrap();
    assert_eq!(
        entries.next_entry().await.unwrap().unwrap().file_name(),
        format!("{SESSION_ID}.sqlite").as_str()
    );
    assert!(entries.next_entry().await.unwrap().is_none());
    assert_eq!(
        fs::read_to_string(retained).await.unwrap(),
        "Synthetic unrelated data"
    );
}

#[tokio::test]
async fn reconciles_without_replaying_and_original_reads_the_same_database() {
    let directory = tempfile::tempdir().unwrap();
    let host = conformance_host("shell", directory.path()).unwrap();
    let store = ShellNativeStore::new(host.agent_id, host.storage, Rc::new(ManualClock::new(0)));
    let log = store.create(SESSION_ID, CHAT_ID).await.unwrap();
    let mut metadata = ChatMessageMetadata::default();
    metadata.content_mode = Some(ChatContentMode::Literal);
    metadata.content_format = Some(InputFormat::Plain);
    let input = ChatMessage::User(UserMessage {
        timestamp: "1970-01-01T00:00:00.000Z".to_owned(),
        content: "printf not-replayed".to_owned(),
        metadata: Some(metadata),
        images: None,
        presentation: None,
    });
    log.append("synthetic-command", &input, None).unwrap();
    drop(log);

    assert!(store.load(SESSION_ID, "other-chat").await.is_err());
    let log = store.load(SESSION_ID, CHAT_ID).await.unwrap();
    log.reconcile().unwrap();
    log.reconcile().unwrap();
    let outcomes: Vec<_> = log
        .messages(CancellationToken::new())
        .try_concat()
        .await
        .unwrap();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(outcomes[0].message, input);
    assert!(
        matches!(&outcomes[1].message, ChatMessage::CommandResult(result)
        if result.result.outcome == CommandOutcomeKind::Unknown)
    );

    let file = store.path(SESSION_ID).await.unwrap();
    let original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/native-store.ts"
        ))
        .arg(&file)
        .output()
        .await
        .unwrap();
    assert!(
        original.status.success(),
        "{}",
        String::from_utf8_lossy(&original.stderr)
    );
    assert_eq!(serde_json::to_vec(&outcomes).unwrap(), original.stdout);

    for suffix in ["-journal", "-wal", "-shm"] {
        tokio::fs::write(format!("{file}{suffix}"), "stale sidecar")
            .await
            .unwrap();
    }
    store.remove(SESSION_ID).await.unwrap();
    for suffix in ["", "-journal", "-wal", "-shm"] {
        assert!(
            !tokio::fs::try_exists(format!("{file}{suffix}"))
                .await
                .unwrap()
        );
    }
}
