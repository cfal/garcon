use std::{path::Path, time::Duration};

use garcon_interface::producer::AgentEstablishedSession;
use rusqlite::{Connection, config::DbConfig, params};

use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    directories::{LEGACY_LEDGER_FILENAME, LedgerFormat, V4_LEDGER_FILENAME},
    migration::{LedgerMigration, LedgerMigrationOptions},
    sqlite_operations::read_stored_row,
    staging_views::{encode_drafts, read_bounded_stored_page},
};

use super::{
    bulk_views::{initialize, notice, store},
    legacy_fixture::{LEGACY_AT, probe_pin, write_legacy_ledger},
    view_reader::ticket_outcome,
};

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

#[tokio::test]
async fn a_read_only_v1_legacy_ledger_upgrades_the_indexes_before_serving_reads() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let session = LedgerRowDraft {
                at: LEGACY_AT.into(),
                provider_meta: None,
                data: LedgerRowData::Session {
                    detail: AgentEstablishedSession {
                        agent_session_id: "restored-session".into(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                },
            };
            let drafts = [
                notice("Synthetic request"),
                session,
                ticket_outcome(VIEW, 1),
            ];
            let db = write_legacy_ledger(root.path(), CHAT_ID, VIEW, &drafts);
            db.execute_batch(
                "PRAGMA journal_mode = DELETE;
                 DROP INDEX transcript_ticket_outcome_correlation;
                 DROP INDEX transcript_session_rows;
                 PRAGMA user_version = 1;",
            )
            .unwrap();
            db.close().unwrap();
            let directory = root.path().join(CHAT_ID);
            let path = directory.join(LEGACY_LEDGER_FILENAME);
            set_read_only(&path);

            let store = store(root.path());
            let pin = probe_pin(&store, CHAT_ID).await;
            let view = transcript_view_id(VIEW).unwrap();
            assert_eq!(store.page(CHAT_ID, &view, 10, None).unwrap().rows.len(), 3);
            assert!(matches!(
                store.current_session(CHAT_ID).unwrap().unwrap().data,
                LedgerRowData::Session { detail } if detail.agent_session_id == "restored-session"
            ));
            assert_eq!(
                store.ticket_outcome_ordinal(CHAT_ID, &view, 1).unwrap(),
                Some(3)
            );
            drop(pin);
            store.close_for_test().await.unwrap();

            assert!(!std::fs::metadata(&path).unwrap().permissions().readonly());
            assert!(!directory.join(V4_LEDGER_FILENAME).exists());
            let upgraded = Connection::open(&path).unwrap();
            let version: i64 = upgraded
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            assert_eq!(version, 3);
        })
        .await;
}

#[tokio::test]
async fn restored_read_only_legacy_files_migrate_in_wal_and_delete_modes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for wal_mode in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let directory = root.path().join(CHAT_ID);
                let legacy = directory.join(LEGACY_LEDGER_FILENAME);
                let wal = directory.join(format!("{LEGACY_LEDGER_FILENAME}-wal"));
                let shm = directory.join(format!("{LEGACY_LEDGER_FILENAME}-shm"));
                let journal = directory.join(format!("{LEGACY_LEDGER_FILENAME}-journal"));
                let db =
                    write_legacy_ledger(root.path(), CHAT_ID, VIEW, &[notice("Main file row")]);
                db.execute_batch(if wal_mode {
                    "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint = 0;"
                } else {
                    "PRAGMA journal_mode = DELETE;"
                })
                .unwrap();
                let extra = [notice("Row committed after the checkpoint")];
                let encoded = encode_drafts(&extra).unwrap();
                db.execute(
                    "INSERT INTO transcript_rows(view_id, ordinal, kind, at, payload_json)
                     VALUES (?, 2, 'notice', ?, ?)",
                    params![VIEW, LEGACY_AT, encoded[0].encoded.payload_json],
                )
                .unwrap();
                let expected = db
                    .prepare(
                        "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
                         FROM transcript_rows ORDER BY ordinal",
                    )
                    .unwrap()
                    .query_map([], read_stored_row)
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap();
                db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                    .unwrap();
                db.close().unwrap();
                set_read_only(&legacy);
                if wal_mode {
                    assert!(std::fs::metadata(&wal).unwrap().len() > 0);
                    set_read_only(&wal);
                    set_read_only(&shm);
                } else {
                    assert!(!wal.exists());
                    assert!(!shm.exists());
                }

                let store = store(root.path());
                let key = store.register_chat_key(CHAT_ID).unwrap();
                let migration = LedgerMigration::start(
                    &store,
                    Default::default(),
                    LedgerMigrationOptions {
                        startup_delay: Duration::from_secs(3600),
                        ..Default::default()
                    },
                );
                tokio::time::timeout(Duration::from_secs(30), migration.ensure_migrated(CHAT_ID))
                    .await
                    .unwrap()
                    .unwrap();
                for file in [&legacy, &wal, &shm, &journal] {
                    assert!(!file.exists(), "{} survived migration", file.display());
                }
                assert!(directory.join(V4_LEDGER_FILENAME).exists());
                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                assert_eq!(
                    store.ledger_format_for_pin(&key, &pin).unwrap(),
                    LedgerFormat::V4
                );
                let view = transcript_view_id(VIEW).unwrap();
                let actual = store
                    .read(CHAT_ID, |entry| {
                        Ok(read_bounded_stored_page(entry.database(), &view, 0, 2)?.rows)
                    })
                    .unwrap();
                assert_eq!(actual, expected);
                store
                    .append(CHAT_ID, &view, &[notice("A new publish")])
                    .unwrap();
                drop(pin);
                migration.close().await;
                store.close_for_test().await.unwrap();
            }
        })
        .await;
}
