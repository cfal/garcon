use std::path::Path;

use rusqlite::Connection;

use super::bulk_views::{initialize, notice, store};

const CHAT_ID: &str = "1795856400000001";
const VIEW: &str = "read-only-view";

fn set_read_only(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).unwrap();
}

#[tokio::test]
async fn a_read_only_ledger_that_needs_a_migration_opens_and_accepts_a_publish() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let pin = initialize(&store, CHAT_ID, VIEW, &[notice("Synthetic restored row")]).await;
            drop(pin);
            store.close_chat_for_test(CHAT_ID).await.unwrap();
            let database = root.path().join(CHAT_ID).join("ledger.sqlite");
            let db = Connection::open(&database).unwrap();
            db.execute_batch(
                "DROP INDEX transcript_ticket_outcome_correlation; DROP INDEX transcript_session_rows; PRAGMA user_version = 1",
            )
            .unwrap();
            db.close().unwrap();
            set_read_only(&database);

            let pin = store.pin_chat_for_test(CHAT_ID).await.unwrap();
            let view = store.current_view(CHAT_ID).unwrap().unwrap().view_id;
            store
                .append(CHAT_ID, &view, &[notice("Synthetic row after the restore")])
                .unwrap();
            assert_eq!(store.current_rows(CHAT_ID).unwrap().len(), 2);
            drop(pin);
            store.close_chat_for_test(CHAT_ID).await.unwrap();

            assert!(!std::fs::metadata(&database).unwrap().permissions().readonly());
            let migrated = Connection::open(&database).unwrap();
            let version: i64 = migrated
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            assert_eq!(version, 3);
        })
        .await;
}
