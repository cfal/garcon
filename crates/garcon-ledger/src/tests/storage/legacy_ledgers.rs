use std::{path::Path, rc::Rc};

use futures::future::LocalBoxFuture;
use rusqlite::Connection;
use serde_json::json;

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    directories::LEGACY_LEDGER_FILENAME,
    errors::LedgerError,
    store::{
        LedgerKey, LegacyLedgerUpgrade, LegacyUpgradeRefusal, TranscriptLedgerStore,
        TranscriptLedgerStoreOptions, WritablePinError,
    },
};

use super::legacy_fixture::{LEGACY_AT, probe_pin, write_legacy_ledger};

const CHAT: &str = "legacy-chat";
const VIEW: &str = "legacy-view";

fn store(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    )
}

fn notice(index: usize) -> LedgerRowDraft {
    LedgerRowDraft {
        at: LEGACY_AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: format!("synthetic legacy row {index}"),
            detail: LedgerNoticeDetail::Other(json!({"type": "synthetic"}).into()),
        },
    }
}

type Dump = (i64, Vec<String>, Vec<Vec<String>>);

fn dump(path: &Path) -> Dump {
    let db = Connection::open(path).unwrap();
    let version = db
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let schema = db
        .prepare("SELECT name FROM sqlite_master ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap();
    let rows = db
        .prepare(
            "SELECT view_id, status, created_at, content_start_ordinal FROM transcript_views
             ORDER BY view_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok(vec![
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?.to_string(),
            ])
        })
        .unwrap()
        .chain(
            db.prepare(
                "SELECT view_id, ordinal, kind, payload_json FROM transcript_rows
                 ORDER BY view_id, ordinal",
            )
            .unwrap()
            .query_map([], |row| {
                Ok(vec![
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.to_string(),
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ])
            })
            .unwrap()
            .collect::<Vec<_>>(),
        )
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    db.close().unwrap();
    (version, schema, rows)
}

async fn read_and_close(root: &Path) {
    let store = store(root);
    let pin = probe_pin(&store, CHAT).await;
    let view = store.current_view(CHAT).unwrap().unwrap();
    assert_eq!(view.view_id, transcript_view_id(VIEW).unwrap());
    assert_eq!(
        store
            .page(CHAT, &view.view_id, 10, None)
            .unwrap()
            .rows
            .len(),
        3
    );
    assert_eq!(store.current_session(CHAT).unwrap(), None);
    let refused = store.append(CHAT, &view.view_id, &[notice(9)]).unwrap_err();
    assert!(matches!(
        refused.downcast_ref::<LedgerError>(),
        Some(LedgerError::LegacyLedgerReadOnly { .. })
    ));
    drop(pin);
    store.close_for_test().await.unwrap();
}

#[tokio::test]
async fn a_legacy_ledger_only_ever_receives_the_index_upgrade_to_v3() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let db = write_legacy_ledger(root.path(), CHAT, VIEW, &[notice(0), notice(1), notice(2)]);
            db.execute_batch(
                "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                   VALUES ('abandoned', 'staging', '2026-11-28T09:00:00.000Z', 1);
                 INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
                   VALUES ('abandoned', 1, 'notice', '2026-11-28T09:00:00.000Z', NULL, '{}');
                 DROP INDEX transcript_ticket_outcome_correlation;
                 DROP INDEX transcript_session_rows;
                 PRAGMA user_version = 1;",
            )
            .unwrap();
            db.close().unwrap();
            let path = root.path().join(CHAT).join(LEGACY_LEDGER_FILENAME);
            let (version, schema, rows) = dump(&path);
            assert_eq!(version, 1);

            read_and_close(root.path()).await;
            let (upgraded_version, upgraded_schema, upgraded_rows) = dump(&path);
            assert_eq!(upgraded_version, 3);
            assert_eq!(upgraded_rows, rows);
            let mut expected_schema = schema;
            expected_schema.extend([
                "transcript_session_rows".to_owned(),
                "transcript_ticket_outcome_correlation".to_owned(),
            ]);
            expected_schema.sort();
            assert_eq!(upgraded_schema, expected_schema);

            let upgraded = std::fs::read(&path).unwrap();
            read_and_close(root.path()).await;
            assert_eq!(std::fs::read(&path).unwrap(), upgraded);
            assert!(!root.path().join(CHAT).join("ledger-v4.sqlite").exists());
        })
        .await;
}

fn journal_header(bytes: &[u8]) -> (u8, u8) {
    (bytes[18], bytes[19])
}

#[tokio::test]
async fn reading_a_rollback_journal_v3_ledger_leaves_its_file_unchanged() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let db =
                write_legacy_ledger(root.path(), CHAT, VIEW, &[notice(0), notice(1), notice(2)]);
            db.execute_batch("PRAGMA journal_mode = DELETE").unwrap();
            db.close().unwrap();
            let path = root.path().join(CHAT).join(LEGACY_LEDGER_FILENAME);
            let before = std::fs::read(&path).unwrap();
            assert_eq!(journal_header(&before), (1, 1));

            read_and_close(root.path()).await;
            assert_eq!(std::fs::read(&path).unwrap(), before);
            assert!(!root.path().join(CHAT).join("ledger.sqlite-wal").exists());
        })
        .await;
}

#[derive(Clone, Copy, Debug)]
enum SharedMemory {
    Kept,
    Absent,
    Stale,
}

async fn read_uncheckpointed_wal_ledger(shared_memory: SharedMemory) {
    let root = tempfile::tempdir().unwrap();
    let db = write_legacy_ledger(root.path(), CHAT, VIEW, &[notice(0), notice(1)]);
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    let shm = root.path().join(CHAT).join("ledger.sqlite-shm");
    let stale = std::fs::read(&shm).unwrap();
    append_third_row_and_close_without_checkpoint(db);
    match shared_memory {
        SharedMemory::Kept => {}
        SharedMemory::Absent => std::fs::remove_file(&shm).unwrap(),
        SharedMemory::Stale => std::fs::write(&shm, &stale).unwrap(),
    }
    let path = root.path().join(CHAT).join(LEGACY_LEDGER_FILENAME);
    let wal = root.path().join(CHAT).join("ledger.sqlite-wal");
    assert!(
        std::fs::metadata(&wal).unwrap().len() > 0,
        "{shared_memory:?}"
    );
    let before = std::fs::read(&path).unwrap();
    let frames = std::fs::read(&wal).unwrap();

    read_and_close(root.path()).await;
    assert_eq!(std::fs::read(&path).unwrap(), before, "{shared_memory:?}");
    assert_eq!(std::fs::read(&wal).unwrap(), frames, "{shared_memory:?}");
}

#[tokio::test]
async fn a_wal_v3_ledger_is_read_with_its_uncheckpointed_frames_and_left_unchanged() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for shared_memory in [
                SharedMemory::Kept,
                SharedMemory::Absent,
                SharedMemory::Stale,
            ] {
                read_uncheckpointed_wal_ledger(shared_memory).await;
            }
        })
        .await;
}

fn legacy_ledger_in_journal_mode(root: &Path, wal: bool) {
    let db = write_legacy_ledger(root, CHAT, VIEW, &[notice(0), notice(1)]);
    if !wal {
        db.execute_batch("PRAGMA journal_mode = DELETE").unwrap();
    }
    db.execute_batch("PRAGMA wal_autocheckpoint = 0").unwrap();
    append_third_row_and_close_without_checkpoint(db);
}

fn append_third_row_and_close_without_checkpoint(db: Connection) {
    let extra = [notice(2)];
    let encoded = crate::staging_views::encode_drafts(&extra).unwrap();
    db.execute(
        "INSERT INTO transcript_rows(
           view_id, ordinal, kind, at, client_message_id, payload_json
         ) VALUES (?, 3, ?, ?, NULL, ?)",
        rusqlite::params![
            VIEW,
            encoded[0].draft.data.kind(),
            encoded[0].draft.at,
            encoded[0].encoded.payload_json
        ],
    )
    .unwrap();
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    db.close().unwrap();
}

#[tokio::test]
async fn a_handoff_refuses_a_legacy_ledger_before_checkpointing_it() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for wal in [false, true] {
                let root = tempfile::tempdir().unwrap();
                legacy_ledger_in_journal_mode(root.path(), wal);
                let path = root.path().join(CHAT).join(LEGACY_LEDGER_FILENAME);
                let before = std::fs::read(&path).unwrap();
                let store = store(root.path());
                let key = store.register_chat_key(CHAT).unwrap();
                let Err(WritablePinError::LegacyUpgrade(refused)) =
                    store.probe_existing_writable_pinned(&key).await
                else {
                    panic!("a legacy ledger without an upgrade must refuse a writable probe");
                };
                assert_eq!(
                    refused,
                    LegacyUpgradeRefusal::Permanent {
                        chat_id: CHAT.into()
                    },
                    "wal {wal}"
                );
                let pin = probe_pin(&store, CHAT).await;
                let watermark = store.high_watermark(CHAT).unwrap();
                drop(pin);
                let refused = store
                    .checkpoint_managed_for_handoff(&key, watermark)
                    .await
                    .unwrap_err();
                assert!(
                    matches!(
                        refused.downcast_ref::<LedgerError>(),
                        Some(LedgerError::LegacyLedgerReadOnly { chat_id }) if chat_id == CHAT
                    ),
                    "wal {wal}: {refused}"
                );
                let pin = probe_pin(&store, CHAT).await;
                let view = store.current_view(CHAT).unwrap().unwrap();
                assert_eq!(
                    store
                        .page(CHAT, &view.view_id, 10, None)
                        .unwrap()
                        .rows
                        .len(),
                    3,
                    "wal {wal}"
                );
                drop(pin);
                store.close_for_test().await.unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), before, "wal {wal}");
            }
        })
        .await;
}

struct LeaveLegacy;

impl LegacyLedgerUpgrade for LeaveLegacy {
    fn upgrade<'a>(
        &'a self,
        _store: &'a Rc<TranscriptLedgerStore>,
        _key: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<(), LegacyUpgradeRefusal>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn an_upgrade_that_leaves_a_legacy_ledger_refuses_the_writable_probe() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            write_legacy_ledger(root.path(), CHAT, VIEW, &[notice(0)])
                .close()
                .unwrap();
            let path = root.path().join(CHAT).join(LEGACY_LEDGER_FILENAME);
            let store = store(root.path());
            store.install_legacy_upgrade(Rc::new(LeaveLegacy));
            let key = store.register_chat_key(CHAT).unwrap();
            let Err(WritablePinError::LegacyUpgrade(refused)) =
                store.probe_existing_writable_pinned(&key).await
            else {
                panic!("a ledger its upgrade left legacy must refuse a writable probe");
            };
            assert_eq!(
                refused,
                LegacyUpgradeRefusal::Permanent {
                    chat_id: CHAT.into()
                }
            );
            assert!(path.is_file());
            store.close_for_test().await.unwrap();
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_dangling_link_or_socket_at_the_v4_path_does_not_hide_a_legacy_ledger() {
    use std::{
        fs,
        os::unix::{
            fs::{MetadataExt, symlink},
            net::UnixListener,
        },
    };

    use crate::{
        connection_setup::LedgerSynchronous, directories::V4_LEDGER_FILENAME,
        ledger_v4::LedgerV4BulkWriter,
    };

    let identity = |path: &Path| {
        let metadata = fs::symlink_metadata(path).unwrap();
        (
            metadata.dev(),
            metadata.ino(),
            metadata.mode(),
            metadata.len(),
        )
    };
    tokio::task::LocalSet::new()
        .run_until(async {
            for socket in [false, true] {
                let root = tempfile::tempdir().unwrap();
                legacy_ledger_in_journal_mode(root.path(), false);
                let directory = root.path().join(CHAT);
                let legacy = directory.join(LEGACY_LEDGER_FILENAME);
                let v4 = directory.join(V4_LEDGER_FILENAME);
                let absent = root.path().join("absent");
                let _listener = if socket {
                    Some(UnixListener::bind(&v4).unwrap())
                } else {
                    symlink(&absent, &v4).unwrap();
                    None
                };
                let entries = [&legacy, &v4];
                let before = entries.map(|path| identity(path));
                let bytes = fs::read(&legacy).unwrap();
                let directory_mode = fs::metadata(&directory).unwrap().mode();

                read_and_close(root.path()).await;
                assert!(LedgerV4BulkWriter::create(&v4, LedgerSynchronous::Full).is_err());

                assert_eq!(entries.map(|path| identity(path)), before);
                assert_eq!(fs::read(&legacy).unwrap(), bytes);
                assert_eq!(fs::metadata(&directory).unwrap().mode(), directory_mode);
                assert!(!absent.exists());
                if !socket {
                    assert_eq!(fs::read_link(&v4).unwrap(), absent);
                }
            }
        })
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn reading_a_legacy_ledger_never_changes_its_permissions() {
    use std::os::unix::fs::PermissionsExt;
    tokio::task::LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            legacy_ledger_in_journal_mode(root.path(), true);
            let directory = root.path().join(CHAT);
            let path = directory.join(LEGACY_LEDGER_FILENAME);
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            let set = |path: &Path, mode: u32| {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
            };
            set(&path, 0o400);
            set(&directory, 0o500);
            read_and_close(root.path()).await;
            let observed = (mode(&directory), mode(&path));
            set(&directory, 0o700);
            set(&path, 0o600);
            assert_eq!(observed, (0o500, 0o400));
        })
        .await;
}
