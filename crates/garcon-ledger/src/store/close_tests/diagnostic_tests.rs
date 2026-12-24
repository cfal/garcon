use std::{path::Path, process::Command, rc::Rc};

use garcon_base::log::LOG_LEVEL_VARIABLE;

use super::*;
use crate::store::StageViewInput;

const CHILD_ROOT: &str = "GARCON_TEST_LEDGER_DIAGNOSTIC_ROOT";
const ROW: &str = "synthetic-private-transcript-row";
const STAGING_CAUSE: &str = "synthetic-private-staging-error";

#[test]
fn tlv5_test_09_probes_permanent_storage_warnings_on_both_stacks() {
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        native_probe(Path::new(&root));
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let native = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            concat!(
                module_path!(),
                "::tlv5_test_09_probes_permanent_storage_warnings_on_both_stacks"
            )
            .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
            .unwrap(),
            "--nocapture",
        ])
        .env(CHILD_ROOT, root.path().join("native"))
        .env(LOG_LEVEL_VARIABLE, "warn")
        .output()
        .unwrap();
    assert!(
        native.status.success() && String::from_utf8_lossy(&native.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&native.stderr),
    );
    let logs = String::from_utf8_lossy(&native.stderr);
    let warnings: [String; 5] = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/oracles/storage-warning-privacy.ts"
    )))
    .unwrap();
    for warning in warnings {
        assert_eq!(logs.matches(&warning).count(), 1, "{logs}");
    }
    assert!(!logs.contains(ROW), "{logs}");
}

fn native_probe(root: &Path) {
    std::fs::create_dir(root).unwrap();
    crate::store::cleanup::probe_removal_warning(root);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(managed_probes(root)));
}

async fn managed_probes(root: &Path) {
    let store = Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    let trim = tokio::task::spawn_local({
        let store = store.clone();
        async move { store.trim_idle_writers().await }
    });

    let pin = store.pin_chat_for_test("evicted").await.unwrap();
    let view = initialize(&store, "evicted");
    store
        .append("evicted", &view.view_id, &[notice_draft(ROW)])
        .unwrap();
    let statement = hold_statement(&store, "evicted");
    drop(pin);
    let healthy = store.pin_chat_for_test("healthy").await.unwrap();
    initialize(&store, "healthy");
    drop(healthy);
    settle_lifecycle(&store).await;
    drop(statement);

    let pin = store.pin_chat_for_test("checkpointed").await.unwrap();
    let view = initialize(&store, "checkpointed");
    store
        .append("checkpointed", &view.view_id, &[notice_draft(ROW)])
        .unwrap();
    let attempts = deny_passive_checkpoint(&store, "checkpointed");
    drop(pin);
    let key = store.capture_chat_key("checkpointed").unwrap();
    store.close_managed_chat(&key).await.unwrap();
    assert_eq!(attempts.load(Ordering::Relaxed), 1);

    let pin = store.pin_chat_for_test("truncated").await.unwrap();
    let view = initialize(&store, "truncated");
    store
        .append("truncated", &view.view_id, &[notice_draft(ROW)])
        .unwrap();
    let (attempts, _) = observe_checkpoints(&store, "truncated", "TRUNCATE", Authorization::Deny);
    drop(pin);
    let key = store.capture_chat_key("truncated").unwrap();
    store.evict_if_idle(&key).await.unwrap();
    settle_lifecycle(&store).await;
    assert_eq!(attempts.load(Ordering::Relaxed), 1);

    let pin = store.pin_chat_for_test("discard").await.unwrap();
    let current = initialize(&store, "discard");
    drop(pin);
    let key = store.capture_chat_key("discard").unwrap();
    let staged = store
        .stage_view_for_key(
            &key,
            &current.view_id,
            StageViewInput {
                view_id: transcript_view_id("discard-staging").unwrap(),
                content_start_ordinal: 1,
                rows: &[notice_draft(ROW)],
            },
            None,
        )
        .await
        .unwrap();
    let db = Connection::open(root.join("discard/ledger-v4.sqlite")).unwrap();
    db.execute_batch(&format!("CREATE TRIGGER refuse_discard BEFORE DELETE ON transcript_rows BEGIN SELECT RAISE(ABORT, '{STAGING_CAUSE}'); END;")).unwrap();
    drop(staged);
    settle_lifecycle(&store).await;
    let rows = crate::ledger_v4::test_support::view_row_count(&db, "discard-staging");
    assert_eq!(rows, 1);
    db.execute_batch("DROP TRIGGER refuse_discard").unwrap();
    drop(db);

    trim.abort();
    store.close_for_test().await.unwrap();
}

async fn settle_lifecycle(store: &TranscriptLedgerStore) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::task::yield_now().await;
        while !store.lifecycle_tasks().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("ledger lifecycle work did not settle");
}
