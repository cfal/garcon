use std::{path::Path, rc::Rc, time::Duration};

use garcon_interface::producer::AgentEstablishedSession;
use rusqlite::{Connection, config::DbConfig, params};

use crate::{
    contracts::{LedgerRowData, LedgerRowDraft, transcript_view_id},
    directories::{
        LEGACY_LEDGER_FILENAME, LedgerFormat, SQLITE_SIDECAR_SUFFIXES, V4_LEDGER_FILENAME,
    },
    migration::{LedgerMigration, LedgerMigrationOptions},
    staging_views::{encode_drafts, read_bounded_stored_page},
    store::{LedgerPin, TranscriptLedgerStore},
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
async fn a_read_only_v4_ledger_cleans_abandoned_staging_and_accepts_a_publish() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let store = store(root.path());
            let pin = initialize(&store, CHAT_ID, VIEW, &[notice("Synthetic restored row")]).await;
            drop(pin);
            store.close_chat_for_test(CHAT_ID).await.unwrap();
            let directory = root.path().join(CHAT_ID);
            let database = directory.join(V4_LEDGER_FILENAME);
            let db = Connection::open(&database).unwrap();
            db.execute_batch(
                "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                 VALUES ('abandoned-staging', 'staging', '2026-12-01T00:00:00.000Z', 1)",
            )
            .unwrap();
            db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                .unwrap();
            db.close().unwrap();
            let wal = directory.join(format!("{V4_LEDGER_FILENAME}-wal"));
            let shm = directory.join(format!("{V4_LEDGER_FILENAME}-shm"));
            let files = [&database, &wal, &shm];
            for file in files {
                set_read_only(file);
            }

            let pin = store.pin_chat_for_test(CHAT_ID).await.unwrap();
            for file in files {
                assert!(!std::fs::metadata(file).unwrap().permissions().readonly());
            }
            let view = store.current_view(CHAT_ID).unwrap().unwrap().view_id;
            store
                .append(CHAT_ID, &view, &[notice("Synthetic row after the restore")])
                .unwrap();
            assert_eq!(store.current_rows(CHAT_ID).unwrap().len(), 2);
            drop(pin);
            store.close_chat_for_test(CHAT_ID).await.unwrap();

            let repaired = Connection::open(&database).unwrap();
            let version: i64 = repaired
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
            assert_eq!(version, 4);
            let abandoned: i64 = repaired
                .query_row(
                    "SELECT count(*) FROM transcript_views WHERE status = 'staging'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(abandoned, 0);
        })
        .await;
}

#[tokio::test]
async fn opening_a_read_only_legacy_ledger_leaves_its_attribute_and_bytes_unchanged() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let db = write_legacy_ledger(root.path(), CHAT_ID, VIEW, &[notice("Legacy row")]);
            db.execute_batch("PRAGMA journal_mode = DELETE").unwrap();
            db.close().unwrap();
            let path = root.path().join(CHAT_ID).join(LEGACY_LEDGER_FILENAME);
            set_read_only(&path);
            let before = std::fs::read(&path).unwrap();

            let store = store(root.path());
            let pin = probe_pin(&store, CHAT_ID).await;
            assert_eq!(store.current_rows(CHAT_ID).unwrap().len(), 1);
            drop(pin);
            store.close_chat_for_test(CHAT_ID).await.unwrap();

            assert!(std::fs::metadata(&path).unwrap().permissions().readonly());
            assert_eq!(std::fs::read(&path).unwrap(), before);
            garcon_base::private_file::repair_read_only(&path).unwrap();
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
                "PRAGMA wal_checkpoint(TRUNCATE);
                 PRAGMA wal_autocheckpoint = 0;
                 DROP INDEX transcript_ticket_outcome_correlation;
                 DROP INDEX transcript_session_rows;
                 PRAGMA user_version = 1;",
            )
            .unwrap();
            db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                .unwrap();
            db.close().unwrap();
            let directory = root.path().join(CHAT_ID);
            let path = directory.join(LEGACY_LEDGER_FILENAME);
            restore_legacy_read_only(&directory, true);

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
            assert!(!std::fs::metadata(&path).unwrap().permissions().readonly());
            assert!(!directory.join(V4_LEDGER_FILENAME).exists());
            let version: i64 = store
                .read(CHAT_ID, |entry| {
                    Ok(entry
                        .db
                        .pragma_query_value(None, "user_version", |row| row.get(0))?)
                })
                .unwrap();
            assert_eq!(version, 3);
            let wal = directory.join(format!("{LEGACY_LEDGER_FILENAME}-wal"));
            assert!(std::fs::metadata(wal).unwrap().len() > 0);

            migrate_and_check_publish(&store, &directory, pin, 3).await;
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
                db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                    .unwrap();
                db.close().unwrap();
                restore_legacy_read_only(&directory, wal_mode);

                let store = store(root.path());
                let pin = probe_pin(&store, CHAT_ID).await;
                let view = transcript_view_id(VIEW).unwrap();
                let page = store.page(CHAT_ID, &view, 10, None).unwrap();
                assert_eq!(page.rows.len(), 2, "WAL mode: {wal_mode}");
                assert_eq!(page.rows[1].data, extra[0].data);
                assert!(std::fs::metadata(&legacy).unwrap().permissions().readonly());

                migrate_and_check_publish(&store, &directory, pin, 2).await;
            }
        })
        .await;
}

fn restore_legacy_read_only(directory: &Path, wal_mode: bool) {
    set_read_only(&directory.join(LEGACY_LEDGER_FILENAME));
    let wal = directory.join(format!("{LEGACY_LEDGER_FILENAME}-wal"));
    let shm = directory.join(format!("{LEGACY_LEDGER_FILENAME}-shm"));
    if wal_mode {
        assert!(std::fs::metadata(&wal).unwrap().len() > 0);
        set_read_only(&wal);
        set_read_only(&shm);
    } else {
        assert!(!wal.exists());
        assert!(!shm.exists());
    }
}

async fn migrate_and_check_publish(
    store: &Rc<TranscriptLedgerStore>,
    directory: &Path,
    legacy_pin: LedgerPin,
    head: u64,
) {
    let key = store.capture_chat_key(CHAT_ID).unwrap();
    let view = transcript_view_id(VIEW).unwrap();
    let snapshot = || {
        store.read(CHAT_ID, |entry| {
            Ok(read_bounded_stored_page(entry.database(), &view, 0, u64::MAX)?.rows)
        })
    };
    assert_eq!(store.high_watermark(CHAT_ID).unwrap().ordinal, head);
    let expected = snapshot().unwrap();
    assert_eq!(expected.len() as u64, head);
    let migration = LedgerMigration::start(
        store,
        Default::default(),
        LedgerMigrationOptions {
            startup_delay: Duration::from_secs(3600),
            ..Default::default()
        },
    );
    let mut writable = Box::pin(store.probe_existing_writable_pinned(&key));
    assert!(futures::poll!(writable.as_mut()).is_pending());
    drop(legacy_pin);
    let pin = tokio::time::timeout(Duration::from_secs(30), writable)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    for suffix in std::iter::once("").chain(SQLITE_SIDECAR_SUFFIXES) {
        let file = directory.join(format!("{LEGACY_LEDGER_FILENAME}{suffix}"));
        assert!(!file.exists(), "{} survived migration", file.display());
    }
    assert!(directory.join(V4_LEDGER_FILENAME).exists());
    assert_eq!(
        store.ledger_format_for_pin(&key, &pin).unwrap(),
        LedgerFormat::V4
    );
    assert_eq!(snapshot().unwrap(), expected);

    let appended = [notice("A new publish")];
    store.append(CHAT_ID, &view, &appended).unwrap();
    let rows = store.current_rows(CHAT_ID).unwrap();
    assert_eq!(rows.len() as u64, head + 1);
    assert_eq!(rows.last().unwrap().data, appended[0].data);
    drop(pin);
    migration.close().await;
    store.close_for_test().await.unwrap();
}
