use std::rc::Rc;

use garcon_interface::host::AgentLogger;
use garcon_js::json::Opaque;
use garcon_test_doubles::{LogLevel, RecordingLogger, conformance_host};
use indexmap::IndexMap;
use serde_json::json;
use tokio::task::LocalSet;

fn fields() -> IndexMap<String, Opaque> {
    IndexMap::from([("chatId".to_owned(), Opaque::from_value(json!("chat")))])
}

#[test]
fn the_recording_logger_keeps_every_entry_in_order() {
    let logger = RecordingLogger::default();
    logger.debug("starting", None);
    logger.info("started", Some(&fields()));
    logger.warn("slow", Some(&fields()));
    logger.error("failed", None);
    assert_eq!(
        logger.calls(),
        [
            (LogLevel::Debug, "starting".to_owned(), json!(null)),
            (
                LogLevel::Info,
                "started".to_owned(),
                json!({"chatId": "chat"})
            ),
            (LogLevel::Warn, "slow".to_owned(), json!({"chatId": "chat"})),
            (LogLevel::Error, "failed".to_owned(), json!(null)),
        ]
    );
    assert_eq!(
        logger.warnings(),
        [("slow".to_owned(), json!({"chatId": "chat"}))]
    );
    assert!(logger.has(|message, fields| message == "started" && fields["chatId"] == "chat"));
    assert!(!logger.has(|message, _| message == "missing"));
    assert_eq!(
        logger.diagnostics(),
        r#"[["Debug","starting",null],["Info","started",{"chatId":"chat"}],["Warn","slow",{"chatId":"chat"}],["Error","failed",null]]"#
    );
}

#[tokio::test]
async fn the_recording_logger_wakes_a_waiter_when_a_matching_entry_arrives() {
    LocalSet::new()
        .run_until(async {
            let logger = Rc::new(RecordingLogger::default());
            let writer = logger.clone();
            tokio::task::spawn_local(async move {
                writer.info("unrelated", None);
                tokio::task::yield_now().await;
                writer.warn("expected", None);
            });
            logger.wait_for(|message, _| message == "expected").await;
            assert_eq!(logger.calls().len(), 2);
        })
        .await;
}

#[tokio::test]
async fn the_conformance_host_keeps_storage_under_its_root_and_reads_no_environment() {
    let root = tempfile::tempdir().unwrap();
    let host = conformance_host("fixture", root.path()).unwrap();
    assert_eq!(host.agent_id, "fixture");
    assert_eq!(host.scope.executor_id, "local");
    assert_eq!(host.scope.instance_id, "synthetic-instance");
    assert_eq!(host.scope.integration_id, "fixture");
    assert_eq!(host.storage.root_directory(), root.path().to_str().unwrap());
    let directory = host.storage.directory("cache").await.unwrap();
    assert_eq!(directory, root.path().join("cache").to_str().unwrap());
    assert!(root.path().join("cache").is_dir());
    assert!(
        host.storage
            .claim_legacy_workspace_directory("legacy")
            .await
            .is_err()
    );
    assert_eq!(host.environment.get("PATH").unwrap(), None);
    host.logger.warn("ignored", None);
}

#[test]
fn the_recording_logger_records_server_log_calls_and_reads_them_by_level() {
    let logger = RecordingLogger::default();
    garcon_base::log::Logger::warn(&logger, "first warning");
    garcon_base::log::Logger::error(&logger, "failure");
    garcon_base::log::Logger::warn(&logger, "second warning");
    garcon_base::log::Logger::info(&logger, "note");
    assert_eq!(
        logger.calls()[0],
        (LogLevel::Warn, "first warning".to_owned(), json!(null))
    );
    assert_eq!(
        logger.messages(LogLevel::Warn),
        ["first warning", "second warning"]
    );
    assert_eq!(logger.take_messages(LogLevel::Warn).len(), 2);
    assert!(logger.messages(LogLevel::Warn).is_empty());
    assert_eq!(logger.messages(LogLevel::Error), ["failure"]);
    logger.clear(LogLevel::Error);
    assert!(logger.messages(LogLevel::Error).is_empty());
    assert_eq!(logger.messages(LogLevel::Info), ["note"]);
}
