use std::{path::Path, process::Command};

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
    let original = Command::new("bun")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/oracles/storage-warning-privacy.ts"
        ))
        .arg(root.path().join("original"))
        .env(LOG_LEVEL_VARIABLE, "warn")
        .output()
        .unwrap();

    for (stack, output) in [("native", native), ("Bun", original)] {
        let logs = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stack}: {logs}");
        for warning in [
            "Deleted transcript ledger removal failed",
            "Ledger connection eviction failed; chat is fenced",
            "Passive checkpoint failed on ledger close",
            "Transcript staging view cleanup failed",
        ] {
            assert_eq!(logs.matches(warning).count(), 1, "{stack}: {logs}");
        }
        if stack == "Bun" {
            assert!(
                logs.contains(
                    "[routes:chats] sessions: error reading messages for diagnostic-chat:"
                )
            );
        }
        assert!(!logs.contains(ROW), "{stack}: {logs}");
        eprintln!("{stack}: storage warning probes\n{logs}");
    }
}

fn native_probe(root: &Path) {
    std::fs::create_dir(root).unwrap();
    crate::store::cleanup::probe_removal_warning(root);

    for (chat, hold_close) in [("evicted", true), ("checkpointed", false)] {
        let store = TranscriptLedgerStore::new(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let view = initialize(&store, chat);
        store
            .append(chat, &view.view_id, &[notice_draft(ROW)])
            .unwrap();
        if hold_close {
            let statement = hold_statement(&store, chat);
            initialize(&store, "healthy");
            let error = store.current_view(chat).unwrap_err();
            assert_eq!(
                safe_fence_diagnostic(error.as_ref()).cause_code,
                "SQLITE_BUSY"
            );
            drop(statement);
        } else {
            let attempts = deny_passive_checkpoint(&store, chat);
            store.close_chat(chat).unwrap();
            assert_eq!(attempts.load(Ordering::Relaxed), 1);
        }
        store.close().unwrap();
    }

    let store = TranscriptLedgerStore::new(root.to_str().unwrap(), Default::default()).unwrap();
    initialize(&store, "discard");
    let staging = transcript_view_id("discard-staging").unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            store.stage_view("discard", StageViewInput {
                view_id: staging.clone(), content_start_ordinal: 1, rows: &[notice_draft(ROW)],
            }).await.unwrap();
            let db = Connection::open(root.join("discard/ledger.sqlite")).unwrap();
            db.execute_batch(&format!("CREATE TRIGGER refuse_discard BEFORE DELETE ON transcript_rows BEGIN SELECT RAISE(ABORT, '{STAGING_CAUSE}'); END;")).unwrap();
            store.discard_staging_view("discard", &staging).await;
            let rows: i64 = db.query_row("SELECT count(*) FROM transcript_rows WHERE view_id = 'discard-staging'", [], |row| row.get(0)).unwrap();
            assert_eq!(rows, 1);
        });
    store.close().unwrap();
}
