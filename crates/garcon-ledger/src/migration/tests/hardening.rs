use std::{
    cell::Cell,
    error::Error,
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use garcon_base::panic_containment::test_fault;
use garcon_contract::chat_types::ChatMessage;
use rusqlite::{Connection, OpenFlags};

use super::*;
use crate::{
    blocking_store::OpenFailure,
    blocks::BLOCK_MAX_ROWS,
    errors::{LedgerError, transcript_failure_metadata},
    fault_points,
    migration::{
        CustodyGate, CustodyPhase, LedgerMigration, LedgerMigrationOptions, LedgerMigrationPorts,
        builder::{
            BuildRequest, BuiltLedger, LegacyLedgerBuilder, MigrationBuilder, check_legacy_rows,
        },
        control::BuildControl,
        cutover::{CutoverInput, cut_over},
        failure::{FailureKind, MigrationFailure, TEMPORARY_NOT_CREATED},
        files::{fsync_directory, sha256_file_paced, sha256_file_unpaced, sqlite_sidecars},
        prepare::{FinalName, claim_final_name},
        recovery::{RecoveryOutcome, recover_under_custody},
        verifier::{IndependentVerifier, read_receipt},
        worker::{BuildJob, MigrationWorker, WorkerSteps},
    },
    store::{PinAcquireError, ProbeFailure, WritablePinError},
};

const CHAT: &str = "chat";
const VIEW: &str = "chat-view";

#[tokio::test]
async fn migration_preserves_malformed_embedded_markup_as_transcript_text() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let markup = concat!(
            r#"<garcon-ticket-read-result ticket-id="G-1" request-view-id="00000000-0000-4000-8000-000000000001" "#,
            r#"request-ordinal="4" status="error">{"errorCode":"TICKET_NOT_FOUND","message":"first \uDC00","message":"last \ufffd"}</garcon-ticket-read-result>"#,
        );
        let row_count = BLOCK_MAX_ROWS + 1;
        let legacy = write_legacy(
            root.path(),
            CHAT,
            VIEW,
            &vec![assistant(markup); row_count],
        );
        let db = Connection::open(&legacy).unwrap();
        assert_eq!(
            db.execute("UPDATE transcript_rows SET payload_json = ' ' || payload_json", [])
                .unwrap(),
            row_count
        );
        db.close().unwrap();
        let expected = legacy_rows(&legacy);
        let store = new_store(root.path());
        let key = store.register_chat_key(CHAT).unwrap();
        let messages = || {
            crate::presentation::ledger_rows_to_messages(CHAT, &store.current_rows(CHAT).unwrap())
        };
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        let served_legacy = messages();
        assert_eq!(served_legacy.len(), row_count);
        assert!(served_legacy.iter().all(|message| matches!(
            message,
            ChatMessage::Assistant(assistant) if assistant.content == markup
        )));
        drop(pin);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                ..quick_options()
            },
        );
        tokio::time::timeout(WAIT, migration.ensure_migrated(CHAT))
            .await
            .unwrap()
            .unwrap();
        assert!(!legacy.exists());
        let target = root.path().join(CHAT).join(V4_LEDGER_FILENAME);
        assert_eq!(v4_rows(&target), expected);
        let db = Connection::open(&target).unwrap();
        assert_eq!(
            db.query_row("SELECT end_ordinal FROM transcript_blocks", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
            BLOCK_MAX_ROWS as i64
        );
        db.close().unwrap();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        assert_eq!(messages(), served_legacy);
        drop(pin);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_blob_read_fault_during_published_read_back_retries_and_migrates() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let view = "cutover-blob-read";
        let legacy = write_legacy(
            root.path(),
            CHAT,
            view,
            &vec![assistant("row"); BLOCK_MAX_ROWS],
        );
        let target = root.path().join(CHAT).join(V4_LEDGER_FILENAME);
        let expected = legacy_rows(&legacy);
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let mut fault = test_fault::fail(
            fault_points::BLOCK_BLOB_READ,
            &store.ledger_chat_directory(CHAT).join(V4_LEDGER_FILENAME),
        );
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        tokio::time::timeout(WAIT, migration.ensure_migrated(CHAT))
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(WAIT, fault.entered()).await.unwrap();
        assert_eq!(recorder.built().len(), 2);
        assert!(!legacy.exists());
        assert_eq!(v4_rows(&target), expected);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_blob_read_fault_during_managed_cold_open_does_not_fence_the_ledger() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let view = "cold-open-blob-read";
        let legacy = write_legacy(
            root.path(),
            CHAT,
            view,
            &vec![assistant("row"); BLOCK_MAX_ROWS],
        );
        publish_dual_file(&root.path().join(CHAT));
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let key = store.capture_chat_key(CHAT).unwrap();
        let mut fault = test_fault::fail(
            fault_points::BLOCK_BLOB_READ,
            &store.ledger_chat_directory(CHAT).join(V4_LEDGER_FILENAME),
        );
        let error = store.probe_existing_pinned(&key).await.err().unwrap();
        assert!(matches!(error, PinAcquireError::ProbeFailed(_)), "{error}");
        let error: Box<dyn Error> = error.into();
        let retry = error.downcast_ref::<ProbeFailure>().unwrap();
        let cause = retry
            .source()
            .unwrap()
            .downcast_ref::<rusqlite::Error>()
            .unwrap();
        assert_eq!(
            cause.sqlite_extended_error_code(),
            Some(rusqlite::ffi::SQLITE_IOERR_READ)
        );
        let metadata = transcript_failure_metadata(error.as_ref());
        assert_eq!(metadata.name, "SQLiteError");
        assert_eq!(metadata.code, Some("SQLITE_IOERR_READ"));
        let captured = OpenFailure::capture(error).to_error();
        let metadata = transcript_failure_metadata(captured.as_ref());
        assert_eq!(metadata.name, "SQLiteError");
        assert_eq!(metadata.code, Some("SQLITE_IOERR_READ"));
        tokio::time::timeout(WAIT, fault.entered()).await.unwrap();

        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::V4
        );
        assert_eq!(store.current_rows(CHAT).unwrap().len(), BLOCK_MAX_ROWS);
        assert!(legacy.is_file());
        drop(pin);
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_bad_block_extent_or_interior_tail_hole_at_publication_preserves_legacy() {
    run_local(async {
        for (row_count, sql, head_after_edit) in [
            (
                BLOCK_MAX_ROWS,
                "UPDATE transcript_blocks SET end_ordinal = ?",
                BLOCK_MAX_ROWS - 1,
            ),
            (
                BLOCK_MAX_ROWS + 3,
                "DELETE FROM transcript_rows WHERE id & 4294967295 = ?",
                BLOCK_MAX_ROWS + 3,
            ),
        ] {
            assert_changed_publication_rejected(
                &vec![assistant("row"); row_count],
                sql,
                move |db| {
                    let head = || {
                        ViewRows::open(db, VIEW)
                            .unwrap()
                            .unwrap()
                            .last_ordinal()
                            .unwrap()
                    };
                    assert_eq!(head(), row_count as u64);
                    assert_eq!(db.execute(sql, [row_count as i64 - 1]).unwrap(), 1);
                    assert_eq!(head(), head_after_edit as u64);
                },
            )
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn changed_published_payload_or_submission_fact_is_rejected_with_intact_layout() {
    run_local(async {
        let mut drafts = vec![assistant("row"); BLOCK_MAX_ROWS + 1];
        drafts[0] = input(Some("published-input"), None);
        for (sql, payload_changed) in [
            (
                "UPDATE transcript_rows SET payload_json = replace(payload_json, 'row', 'bad')
                 WHERE instr(payload_json, 'row') > 0",
                true,
            ),
            (
                "DELETE FROM transcript_submissions WHERE client_message_id = 'published-input'",
                false,
            ),
        ] {
            assert_changed_publication_rejected(&drafts, sql, move |db| {
                let extent = || {
                    ViewRows::open(db, VIEW)
                        .unwrap()
                        .unwrap()
                        .validated_last_ordinal()
                        .unwrap()
                };
                let tail = || {
                    db.query_row("SELECT payload_json FROM transcript_rows", [], |row| {
                        row.get::<_, String>(0)
                    })
                    .unwrap()
                };
                let receipt = read_receipt(db).unwrap().unwrap();
                let before = tail();
                assert_eq!(extent(), (BLOCK_MAX_ROWS + 1) as u64);
                assert_eq!(db.execute(sql, []).unwrap(), 1);
                assert_eq!(extent(), (BLOCK_MAX_ROWS + 1) as u64);
                let after = tail();
                assert_eq!(after.len(), before.len());
                assert_eq!(after != before, payload_changed);
                assert_eq!(read_receipt(db).unwrap(), Some(receipt));
            })
            .await;
        }
    })
    .await;
}

async fn assert_changed_publication_rejected(
    drafts: &[LedgerRowDraft],
    case: &str,
    change: impl Fn(&Connection) + Send + Sync + 'static,
) {
    let root = tempfile::tempdir().unwrap();
    let legacy = write_legacy(root.path(), CHAT, VIEW, drafts);
    let before = fs::read(&legacy).unwrap();
    let store = new_store(root.path());
    registered(&store, &[CHAT]);
    let planted = Arc::new(AtomicBool::new(false));
    let recorder = Arc::new(Recorder::default());
    let sync = {
        let planted = planted.clone();
        move |directory: &Path| {
            if !planted.swap(true, Ordering::AcqRel) {
                let db = Connection::open(directory.join(V4_LEDGER_FILENAME)).unwrap();
                change(&db);
                let frames = crate::connection_setup::truncate_checkpoint_frames(&db).unwrap();
                assert_eq!(frames, (0, 0, 0));
                db.close().unwrap();
            }
            fsync_directory(directory)
        }
    };
    let migration = LedgerMigration::start(
        &store,
        Default::default(),
        LedgerMigrationOptions {
            startup_delay: Duration::from_secs(3600),
            sync_directory: Arc::new(sync),
            builder: recorder.clone(),
            ..quick_options()
        },
    );
    for _ in 0..2 {
        let error = migration.ensure_migrated(CHAT).await.unwrap_err();
        let domain = garcon_base::domain_error::as_domain_error(error.as_ref()).unwrap();
        assert_eq!((domain.status, domain.retryable), (422, false), "{case}");
        assert_eq!(
            domain.code,
            garcon_contract::error_codes::ErrorCode::TRANSCRIPT_UNAVAILABLE
        );
    }
    assert!(planted.load(Ordering::Acquire), "{case}");
    assert_eq!(recorder.built().len(), 1, "{case}");
    assert_eq!(fs::read(legacy).unwrap(), before, "{case}");
    assert_only_ledger_and_sidecars(&root.path().join(CHAT), LEGACY_LEDGER_FILENAME);
    assert!(!migration.is_halted());
    migration.close().await;
    store.close_for_test().await.unwrap();
}

fn legacy_chat(root: &Path) -> (PathBuf, PathBuf, Vec<u8>) {
    let path = write_legacy(root, CHAT, VIEW, &transcript(VIEW, 3));
    let bytes = fs::read(&path).unwrap();
    (root.join(CHAT), path, bytes)
}

fn rows_with_overflow() -> Vec<crate::contracts::LedgerRowDraft> {
    let mut seed = 1_u64;
    (0..BLOCK_MAX_ROWS)
        .map(|_| {
            let content: String = (0..768)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    char::from(b"0123456789abcdefghijklmnopqrstuv"[(seed >> 59) as usize])
                })
                .collect();
            assistant(&content)
        })
        .collect()
}

fn break_overflow_chain(path: &Path) -> (u64, [u8; 4]) {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let offset: i64 = db
        .query_row(
            "SELECT pgoffset FROM dbstat
             WHERE name = 'transcript_blocks' AND pagetype = 'overflow'
               AND path LIKE '%+000000'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    db.close().unwrap();
    let offset = u64::try_from(offset).unwrap();
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    let mut next_page = [0; 4];
    file.read_exact(&mut next_page).unwrap();
    assert_ne!(
        next_page, [0; 4],
        "fixture needs more than one overflow page"
    );
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(&[0; 4]).unwrap();
    file.sync_all().unwrap();
    (offset, next_page)
}

fn assert_sqlite_corruption(error: &(dyn Error + 'static)) {
    let code = std::iter::successors(Some(error), |&cause| cause.source()).find_map(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code)
    });
    assert_eq!(
        code,
        Some(rusqlite::ErrorCode::DatabaseCorrupt),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_broken_block_overflow_chain_is_cached_as_a_structural_open_failure() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(root.path(), CHAT, VIEW, &rows_with_overflow());
        let files = publish_dual_file(&root.path().join(CHAT));
        let path = files.v4();
        let (offset, next_page) = break_overflow_chain(&path);
        let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert_sqlite_corruption(
            crate::ledger_v4::validated_next_ordinal(&db, VIEW)
                .unwrap_err()
                .as_ref(),
        );
        db.close().unwrap();

        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let key = store.capture_chat_key(CHAT).unwrap();
        let error = store.probe_existing_pinned(&key).await.err().unwrap();
        assert!(matches!(error, PinAcquireError::Fenced { .. }), "{error}");
        let error: Box<dyn Error> = error.into();
        assert!(matches!(
            error.downcast_ref::<LedgerError>(),
            Some(LedgerError::Fenced { .. })
        ));
        assert_sqlite_corruption(error.as_ref());

        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(&next_page).unwrap();
        file.sync_all().unwrap();
        drop(file);
        assert_eq!(v4_rows(&path).len(), BLOCK_MAX_ROWS);
        let error = store.probe_existing_pinned(&key).await.err().unwrap();
        assert!(matches!(error, PinAcquireError::Fenced { .. }), "{error}");
        let error: Box<dyn Error> = error.into();
        assert!(matches!(
            error.downcast_ref::<LedgerError>(),
            Some(LedgerError::Fenced { .. })
        ));
        assert_sqlite_corruption(error.as_ref());
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_broken_block_overflow_chain_during_read_back_is_a_destination_conflict() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let legacy = write_legacy(root.path(), CHAT, VIEW, &rows_with_overflow());
        let before = fs::read(&legacy).unwrap();
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let changed = Arc::new(AtomicBool::new(false));
        let recorder = Arc::new(Recorder::default());
        let sync = {
            let changed = changed.clone();
            move |directory: &Path| {
                if !changed.swap(true, Ordering::AcqRel) {
                    break_overflow_chain(&directory.join(V4_LEDGER_FILENAME));
                }
                fsync_directory(directory)
            }
        };
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                sync_directory: Arc::new(sync),
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        for _ in 0..2 {
            let error = migration.ensure_migrated(CHAT).await.unwrap_err();
            let domain = garcon_base::domain_error::as_domain_error(error.as_ref()).unwrap();
            assert_eq!((domain.status, domain.retryable), (422, false));
        }
        assert!(changed.load(Ordering::Acquire));
        assert_eq!(recorder.built().len(), 1);
        assert_eq!(fs::read(legacy).unwrap(), before);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[test]
fn recovery_keeps_both_ledgers_when_the_published_block_overflow_chain_is_broken() {
    let root = tempfile::tempdir().unwrap();
    let legacy = write_legacy(root.path(), CHAT, VIEW, &rows_with_overflow());
    let files = publish_dual_file(&root.path().join(CHAT));
    let before = fs::read(&legacy).unwrap();
    break_overflow_chain(&files.v4());
    let outcome = recover_under_custody(&files, &BuildControl::new(100), &fsync_directory).unwrap();
    assert!(matches!(outcome, RecoveryOutcome::Kept(_)), "{outcome:?}");
    assert!(files.v4().is_file());
    assert_eq!(fs::read(legacy).unwrap(), before);
}

fn foreign_wal() -> Vec<u8> {
    let scratch = tempfile::tempdir().unwrap();
    write_legacy(
        scratch.path(),
        "other",
        "other-view",
        &transcript("other-view", 2),
    );
    let (_, temporary) = build_temporary(&scratch.path().join("other"));
    let db = Connection::open(&temporary).unwrap();
    db.execute_batch(
        "PRAGMA wal_autocheckpoint = 0;
         UPDATE transcript_views SET status = 'staging' WHERE status = 'current';",
    )
    .unwrap();
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    db.close().unwrap();
    let mut wal = temporary.into_os_string();
    wal.push("-wal");
    let bytes = fs::read(wal).unwrap();
    assert!(!bytes.is_empty());
    bytes
}

async fn migrate_with(root: &Path, options: LedgerMigrationOptions) -> Rc<LedgerMigration> {
    let store = new_store(root);
    registered(&store, &[CHAT]);
    let migration = LedgerMigration::start(&store, Default::default(), options);
    until("migration", || migration.is_idle()).await;
    migration.close().await;
    store.close_for_test().await.unwrap();
    migration
}

fn assert_counts_add_up(migration: &LedgerMigration) {
    let progress = migration.progress();
    assert_eq!(
        progress.total,
        progress.migrated + progress.skipped + progress.failed,
        "{progress:?}"
    );
}

#[tokio::test]
async fn a_directory_at_the_v4_name_blocks_writes_but_preserves_legacy_reads() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, legacy, before) = legacy_chat(root.path());
        let target = directory.join(V4_LEDGER_FILENAME);
        fs::create_dir(&target).unwrap();
        let marker = target.join("synthetic");
        fs::write(&marker, b"untouched").unwrap();
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("migration to report the occupied final name", || {
            migration.is_idle()
        })
        .await;
        assert_eq!(migration.progress().failed, 1);
        assert!(!migration.is_exhausted(CHAT));
        let key = store.capture_chat_key(CHAT).unwrap();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::Legacy
        );
        assert!(!store.current_rows(CHAT).unwrap().is_empty());
        drop(pin);

        let Err(WritablePinError::LegacyUpgrade(error)) =
            store.probe_existing_writable_pinned(&key).await
        else {
            panic!("a read-only legacy ledger must refuse a writable probe as unupgraded");
        };
        let domain = garcon_base::domain_error::as_domain_error(error.as_ref()).unwrap();
        assert_eq!((domain.status, domain.retryable), (422, false));
        assert_eq!(fs::read(&legacy).unwrap(), before);
        assert_eq!(fs::read(&marker).unwrap(), b"untouched");
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn unexplained_sidecars_at_the_final_name_keep_the_legacy_ledger_and_report_the_chat() {
    run_local(async {
        for suffix in ["-wal", "-shm", "-journal"] {
            let root = tempfile::tempdir().unwrap();
            let (directory, path, legacy) = legacy_chat(root.path());
            let stray = directory.join(format!("{V4_LEDGER_FILENAME}{suffix}"));
            let bytes = if suffix == "-wal" {
                foreign_wal()
            } else {
                b"synthetic sidecar".to_vec()
            };
            fs::write(&stray, &bytes).unwrap();
            let migration = migrate_with(root.path(), quick_options()).await;
            assert_eq!(migration.progress().migrated, 0, "{suffix}");
            assert_eq!(migration.progress().failed, 1, "{suffix}");
            assert_eq!(fs::read(&path).unwrap(), legacy, "{suffix}");
            assert_eq!(fs::read(&stray).unwrap(), bytes, "{suffix}");
            assert!(!directory.join(V4_LEDGER_FILENAME).exists(), "{suffix}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_publication_that_does_not_open_as_the_verified_ledger_keeps_the_legacy_ledger() {
    run_local(async {
        for (suffix, foreign) in [
            ("-wal", foreign_wal()),
            ("-wal", vec![1]),
            ("-journal", vec![1]),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (directory, path, legacy) = legacy_chat(root.path());
            let planted = Arc::new(AtomicBool::new(false));
            let stray = directory.join(format!("{V4_LEDGER_FILENAME}{suffix}"));
            let sync = {
                let (planted, stray, foreign) = (planted.clone(), stray.clone(), foreign.clone());
                move |directory: &Path| {
                    if !planted.swap(true, Ordering::AcqRel) {
                        fs::write(&stray, &foreign).unwrap();
                    }
                    fsync_directory(directory)
                }
            };
            let migration = migrate_with(
                root.path(),
                LedgerMigrationOptions {
                    sync_directory: Arc::new(sync),
                    ..quick_options()
                },
            )
            .await;
            assert!(planted.load(Ordering::Acquire));
            assert_eq!(migration.progress().migrated, 0);
            assert_eq!(migration.progress().failed, 1);
            assert_eq!(fs::read(&path).unwrap(), legacy);
            assert!(directory.join(V4_LEDGER_FILENAME).is_file());
            assert_eq!(fs::read(&stray).unwrap(), foreign);
        }
    })
    .await;
}

#[tokio::test]
async fn rows_before_ordinal_one_cannot_be_discarded_by_migration_or_recovery() {
    run_local(async {
        for dual_file in [false, true] {
            for ordinal in [-2_i64, 0] {
                let root = tempfile::tempdir().unwrap();
                let path = write_legacy(
                    root.path(),
                    CHAT,
                    VIEW,
                    &[assistant("one"), assistant("two")],
                );
                let directory = root.path().join(CHAT);
                if dual_file {
                    publish_dual_file(&directory);
                }
                let db = Connection::open(&path).unwrap();
                insert_rows(&db, VIEW, 0, &[assistant("before one")]);
                db.execute(
                    "UPDATE transcript_rows SET ordinal = ? WHERE ordinal = 0",
                    [ordinal],
                )
                .unwrap();
                db.close().unwrap();
                let legacy = fs::read(&path).unwrap();
                let migration = migrate_with(root.path(), quick_options()).await;
                assert_eq!(fs::read(&path).unwrap(), legacy);
                assert_eq!(directory.join(V4_LEDGER_FILENAME).exists(), dual_file);
                assert_eq!(migration.progress().migrated, 0);
                assert_counts_add_up(&migration);
            }
        }
    })
    .await;
}

#[test]
fn legacy_row_ownership_and_extent_are_checked_with_key_seeks() {
    use crate::connection_setup::{create_legacy_schema, load_views, validated_current_view};
    let mut db = Connection::open_in_memory().unwrap();
    create_legacy_schema(&db).unwrap();
    db.execute_batch(
        "INSERT INTO transcript_views VALUES ('current', 'current', 'at', 1), ('staging', 'staging', 'at', 1);
         WITH RECURSIVE ordinals(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM ordinals WHERE n < 4096)
         INSERT INTO transcript_rows SELECT view_id, n, 'synthetic', 'at', NULL, '{}' FROM transcript_views CROSS JOIN ordinals;",
    ).unwrap();
    let views = load_views(&db).unwrap();
    let current = validated_current_view(&views).unwrap();
    let budget = std::sync::atomic::AtomicUsize::new(10);
    db.progress_handler(
        100,
        Some(move || budget.fetch_sub(1, Ordering::Relaxed) == 0),
    )
    .unwrap();
    let control = BuildControl::new(100);
    assert_eq!(
        check_legacy_rows(&db, &views, current.as_ref(), &control).unwrap(),
        4096
    );
}

#[tokio::test]
async fn a_legacy_current_view_with_an_impossible_content_boundary_is_kept() {
    run_local(async {
        for (count, start) in [(0, 0), (0, 2), (1, -1), (1, 0), (1, 9)] {
            let root = tempfile::tempdir().unwrap();
            let rows = vec![assistant("legacy row"); count];
            let path = write_legacy(root.path(), CHAT, VIEW, &rows);
            let db = Connection::open(&path).unwrap();
            db.execute(
                "UPDATE transcript_views SET content_start_ordinal = ?",
                [start],
            )
            .unwrap();
            db.close().unwrap();
            let before = fs::read(&path).unwrap();
            let store = new_store(root.path());
            registered(&store, &[CHAT]);
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    startup_delay: Duration::from_secs(3600),
                    ..quick_options()
                },
            );
            let error = migration.ensure_migrated(CHAT).await.unwrap_err();
            let domain = garcon_base::domain_error::as_domain_error(error.as_ref()).unwrap();
            assert_eq!((domain.status, domain.retryable), (422, false));
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(
                ledger_files(&root.path().join(CHAT)),
                [LEGACY_LEDGER_FILENAME]
            );
            assert_eq!(migration.progress().failed, 1);
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[test]
fn placeholder_cleanup_syncs_sidecar_removal_before_unlinking_the_main_name() {
    for deny_first_barrier in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let files = ChatFiles::new(root.path());
        let target = files.v4();
        fs::write(&target, []).unwrap();
        let sidecars = sqlite_sidecars(&target);
        for sidecar in &sidecars {
            fs::write(sidecar, []).unwrap();
        }
        let steps = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sync = {
            let target = target.clone();
            let steps = steps.clone();
            move |_: &Path| {
                let step = steps.fetch_add(1, Ordering::AcqRel);
                assert!(!sidecars.iter().any(|path| path.exists()));
                assert_eq!(target.exists(), step == 0);
                if deny_first_barrier {
                    return Err(std::io::Error::other("synthetic directory sync failure"));
                }
                Ok(())
            }
        };
        let claimed = claim_final_name(&files, &sync);
        if deny_first_barrier {
            assert!(claimed.is_err());
            assert!(target.is_file());
            assert_eq!(steps.load(Ordering::Acquire), 1);
            assert_eq!(
                claim_final_name(&files, &fsync_directory).unwrap(),
                FinalName::Free
            );
        } else {
            assert_eq!(claimed.unwrap(), FinalName::Free);
            assert_eq!(steps.load(Ordering::Acquire), 2);
        }
        assert!(!target.exists());
    }
}

#[tokio::test]
async fn recovery_requires_a_possible_content_boundary_and_accepts_forward_progress() {
    run_local(async {
        for (start, retired) in [(0, false), (1, false), (2, true), (4, true), (5, false)] {
            let root = tempfile::tempdir().unwrap();
            let path = write_legacy(
                root.path(),
                CHAT,
                VIEW,
                &[session("frozen"), assistant("two"), assistant("three")],
            );
            let db = Connection::open(&path).unwrap();
            db.execute("UPDATE transcript_views SET content_start_ordinal = 2", [])
                .unwrap();
            db.close().unwrap();
            let files = publish_dual_file(&root.path().join(CHAT));
            let db = Connection::open(files.v4()).unwrap();
            db.execute(
                "UPDATE transcript_views SET content_start_ordinal = ?",
                [start],
            )
            .unwrap();
            db.close().unwrap();
            let early = new_store(root.path());
            registered(&early, &[CHAT]);
            let key = early.capture_chat_key(CHAT).unwrap();
            match early.probe_existing_pinned(&key).await {
                Ok(Some(pin)) if retired => {
                    assert_eq!(
                        early
                            .current_view(CHAT)
                            .unwrap()
                            .unwrap()
                            .content_start_ordinal,
                        start as u64
                    );
                    drop(pin);
                }
                Err(PinAcquireError::Fenced { .. }) if !retired => {}
                _ => panic!("unexpected probe result for content start {start}"),
            }
            early.close_for_test().await.unwrap();
            let (store, migration) = restart_and_migrate(root.path(), CHAT).await;
            assert_eq!(!path.exists(), retired, "content start {start}");
            assert_eq!(v4_rows(&files.v4()).len(), 3);
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn withdrawal_removes_disposable_sidecars_durably_before_the_main_name() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, _, _) = legacy_chat(root.path());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sync = {
            let calls = calls.clone();
            move |directory: &Path| {
                let target = directory.join(V4_LEDGER_FILENAME);
                let sidecars = sqlite_sidecars(&target);
                match calls.fetch_add(1, Ordering::AcqRel) {
                    0 => {
                        for sidecar in sidecars {
                            fs::write(sidecar, []).unwrap();
                        }
                        return Err(std::io::Error::other("synthetic publication sync failure"));
                    }
                    1 => {
                        assert!(target.is_file());
                        assert!(!sidecars.iter().any(|path| path.exists()));
                    }
                    2 => assert!(!target.exists()),
                    _ => {}
                }
                fsync_directory(directory)
            }
        };
        let migration = migrate_with(
            root.path(),
            LedgerMigrationOptions {
                sync_directory: Arc::new(sync),
                ..quick_options()
            },
        )
        .await;
        assert!(calls.load(Ordering::Acquire) >= 4);
        assert!(directory.join(V4_LEDGER_FILENAME).is_file());
        assert_eq!(migration.progress().migrated, 1);
    })
    .await;
}

struct FullOnFirstBuild(AtomicBool);

impl MigrationBuilder for FullOnFirstBuild {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        if self.0.load(Ordering::Acquire) {
            return LegacyLedgerBuilder.build(request, control);
        }
        let mut source = LegacyLedgerReader::open(&request.files.legacy())
            .unwrap()
            .unwrap();
        let mut target =
            crate::ledger_v4::LedgerV4BulkWriter::create(&request.temporary, request.synchronous)
                .unwrap();
        target.begin_view(source.view()).unwrap();
        let rows = source.next_page().unwrap().unwrap();
        let (first, remaining) = rows.split_at(1);
        target.append(first).unwrap();
        assert_eq!(target.last_ordinal(), 1);
        let db = target.connection();
        let pages: i64 = db
            .pragma_query_value(None, "page_count", |row| row.get(0))
            .unwrap();
        assert_eq!(
            db.pragma_update_and_check(None, "max_page_count", pages, |row| row.get::<_, i64>(0))
                .unwrap(),
            pages
        );
        let error = target.append(remaining).unwrap_err();
        let failure = MigrationFailure::from_target(error.as_ref());
        assert_eq!(failure.kind, FailureKind::LowDisk);
        assert_eq!(failure.code, "SQLITE_FULL");
        self.0.store(true, Ordering::Release);
        Err(failure)
    }
}

#[tokio::test]
async fn low_disk_before_and_during_a_build_allows_explicit_retry() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, path, legacy) = legacy_chat(root.path());
        let original = legacy_rows(&path);
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let free = Arc::new(AtomicBool::new(false));
        let builder = Arc::new(FullOnFirstBuild(AtomicBool::new(false)));
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                low_disk_pause: Duration::from_secs(3600),
                builder: builder.clone(),
                free_space: {
                    let free = free.clone();
                    Arc::new(move |_| {
                        Ok(if free.load(Ordering::Acquire) {
                            u64::MAX
                        } else {
                            0
                        })
                    })
                },
                ..quick_options()
            },
        );
        let key = store.capture_chat_key(CHAT).unwrap();
        for reached_writer in [false, true] {
            free.store(reached_writer, Ordering::Release);
            let Err(WritablePinError::LegacyUpgrade(error)) = store.ensure_open_pinned(&key).await
            else {
                panic!("a ledger still migrating must refuse a writer as unupgraded");
            };
            let domain = garcon_base::domain_error::as_domain_error(error.as_ref()).unwrap();
            assert_eq!(domain.status, 503);
            assert!(domain.retryable);
            assert_eq!(
                domain.code,
                garcon_contract::error_codes::ErrorCode::TRANSCRIPT_UNAVAILABLE
            );
            assert!(matches!(
                error.source().and_then(|cause| cause.downcast_ref()),
                Some(LedgerError::LegacyLedgerReadOnly { .. })
            ));
            assert_eq!(fs::read(&path).unwrap(), legacy);
            assert_eq!(builder.0.load(Ordering::Acquire), reached_writer);
            assert_only_ledger_and_sidecars(&directory, LEGACY_LEDGER_FILENAME);
            assert_eq!(legacy_rows(&path), original);
        }
        migration.ensure_migrated(CHAT).await.unwrap();
        assert_only_ledger_and_sidecars(&directory, V4_LEDGER_FILENAME);
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::V4
        );
        drop(pin);
        assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), original);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[test]
fn cutover_cancellation_keeps_the_verified_target_unpublished() {
    let root = tempfile::tempdir().unwrap();
    let (directory, path, legacy) = legacy_chat(root.path());
    let request = build_request(&directory);
    let control = BuildControl::new(100);
    let built = LegacyLedgerBuilder.build(&request, &control).unwrap();
    let sha = sha256_file_unpaced(&request.temporary, &control).unwrap();
    control.cancel();
    let err = cut_over(CutoverInput {
        files: &request.files,
        sync_directory: &fsync_directory,
        temporary: &request.temporary,
        temporary_sha256: &sha,
        source: &request.source,
        receipt: &built.receipt.record(),
        control: &control,
    })
    .unwrap_err();
    assert_eq!(err.kind, FailureKind::Cancelled);
    assert_eq!(fs::read(path).unwrap(), legacy);
    assert!(!request.temporary.exists());
    assert!(!request.files.v4().exists());
}

#[cfg(windows)]
#[test]
fn directory_barrier_accepts_the_real_windows_directory_flush() {
    let root = tempfile::tempdir().unwrap();
    crate::migration::files::directory_barrier(&fsync_directory, root.path()).unwrap();
}

#[tokio::test]
async fn releasing_a_queued_migration_accounts_for_the_deleted_chat() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        legacy_chat(root.path());
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                chat_busy: Rc::new(|_| true),
                ..Default::default()
            },
            quick_options(),
        );
        migration.prioritize_chat(CHAT);
        assert_eq!(migration.progress().total, 1);
        migration.release_chat(CHAT).await;
        assert_counts_add_up(&migration);
        assert_eq!(migration.progress().skipped, 1);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_legacy_ledger_with_rows_but_no_owning_view_is_kept_as_corrupt() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, path, _) = legacy_chat(root.path());
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM transcript_views;")
            .unwrap();
        db.close().unwrap();
        let legacy = fs::read(&path).unwrap();
        let migration = migrate_with(root.path(), quick_options()).await;
        assert_eq!(migration.progress().migrated, 0);
        assert_eq!(migration.progress().failed, 1);
        assert_eq!(fs::read(&path).unwrap(), legacy);
        assert_eq!(ledger_files(&directory), [LEGACY_LEDGER_FILENAME]);
    })
    .await;
}

#[tokio::test]
async fn recovery_keeps_a_legacy_ledger_whose_rows_have_no_owning_view() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(CHAT);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join(LEGACY_LEDGER_FILENAME);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
        crate::connection_setup::create_legacy_schema(&db).unwrap();
        db.close().unwrap();
        let files = publish_dual_file(&directory);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        insert_rows(&db, "ghost-view", 1, &transcript("ghost-view", 2));
        db.close().unwrap();
        let legacy = fs::read(&path).unwrap();
        let (store, migration) = restart_and_migrate(root.path(), CHAT).await;
        assert_eq!(fs::read(&path).unwrap(), legacy);
        assert!(files.v4().is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

fn replace_with_copy(target: &Path) {
    let copy = target.with_extension("copy");
    fs::copy(target, &copy).unwrap();
    fs::rename(&copy, target).unwrap();
}

fn append_legacy_row(path: &Path, ordinal: u64) {
    let db = Connection::open(path).unwrap();
    insert_rows(
        &db,
        VIEW,
        ordinal,
        &[assistant("committed during the barrier")],
    );
    db.close().unwrap();
}

#[tokio::test]
async fn cutover_rechecks_both_files_after_the_barrier_before_retiring_the_legacy_ledger() {
    run_local(async {
        for case in ["legacy changed", "published replaced"] {
            let root = tempfile::tempdir().unwrap();
            let (directory, path, legacy) = legacy_chat(root.path());
            let next = legacy_rows(&path).len() as u64 + 1;
            let acted = Arc::new(AtomicBool::new(false));
            let sync = {
                let (acted, path, target) = (
                    acted.clone(),
                    path.clone(),
                    directory.join(V4_LEDGER_FILENAME),
                );
                move |directory: &Path| {
                    if !acted.swap(true, Ordering::AcqRel) {
                        if case == "legacy changed" {
                            append_legacy_row(&path, next);
                        } else {
                            replace_with_copy(&target);
                        }
                    }
                    fsync_directory(directory)
                }
            };
            let migration = migrate_with(
                root.path(),
                LedgerMigrationOptions {
                    sync_directory: Arc::new(sync),
                    ..quick_options()
                },
            )
            .await;
            if case == "legacy changed" {
                assert_eq!(migration.progress().migrated, 1, "{case}");
                assert!(!path.exists(), "{case}");
                assert_eq!(
                    v4_rows(&directory.join(V4_LEDGER_FILENAME)).len() as u64,
                    next,
                    "{case}"
                );
            } else {
                assert_eq!(migration.progress().migrated, 0, "{case}");
                assert_eq!(migration.progress().failed, 1, "{case}");
                assert_eq!(fs::read(&path).unwrap(), legacy, "{case}");
                assert!(directory.join(V4_LEDGER_FILENAME).is_file(), "{case}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn recovery_rechecks_both_files_after_the_barrier_before_retiring_the_legacy_ledger() {
    run_local(async {
        for case in ["legacy changed", "published replaced", "published fact lost"] {
            let root = tempfile::tempdir().unwrap();
            let (directory, path, _) = legacy_chat(root.path());
            let next = legacy_rows(&path).len() as u64 + 1;
            let files = publish_dual_file(&directory);
            let acted = Arc::new(AtomicBool::new(false));
            let sync = {
                let (acted, path, target) = (acted.clone(), path.clone(), files.v4());
                move |directory: &Path| {
                    if !acted.swap(true, Ordering::AcqRel) {
                        if case == "legacy changed" {
                            append_legacy_row(&path, next);
                        } else if case == "published fact lost" {
                            let db = Connection::open(&target).unwrap();
                            assert_eq!(
                                db.execute(
                                    "DELETE FROM transcript_submissions WHERE client_message_id = 'c1'",
                                    [],
                                )
                                .unwrap(),
                                1
                            );
                            db.close().unwrap();
                        } else {
                            replace_with_copy(&target);
                        }
                    }
                    fsync_directory(directory)
                }
            };
            let migration = migrate_with(
                root.path(),
                LedgerMigrationOptions {
                    sync_directory: Arc::new(sync),
                    ..quick_options()
                },
            )
            .await;
            assert!(acted.load(Ordering::Acquire), "{case}");
            assert!(path.is_file(), "{case}");
            assert!(files.v4().is_file(), "{case}");
            if case == "legacy changed" {
                assert_eq!(legacy_rows(&path).len() as u64, next, "{case}");
            }
            assert_eq!(migration.progress().freed_bytes, 0, "{case}");
        }
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_denied_or_failed_directory_sync_is_never_taken_as_durable() {
    run_local(async {
        for errno in [libc::EPERM, libc::EACCES, libc::EIO] {
            let root = tempfile::tempdir().unwrap();
            let (directory, path, legacy) = legacy_chat(root.path());
            let sync = move |_: &Path| Err(std::io::Error::from_raw_os_error(errno));
            let migration = migrate_with(
                root.path(),
                LedgerMigrationOptions {
                    sync_directory: Arc::new(sync),
                    ..quick_options()
                },
            )
            .await;
            assert!(!migration.is_halted(), "{errno}");
            assert_eq!(migration.progress().migrated, 0, "{errno}");
            assert_eq!(fs::read(&path).unwrap(), legacy, "{errno}");
            assert!(!directory.join(V4_LEDGER_FILENAME).exists(), "{errno}");
        }
    })
    .await;
}

struct HoldingLegacy {
    started: Arc<AtomicBool>,
    released: Arc<AtomicBool>,
}

impl MigrationBuilder for HoldingLegacy {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let handle =
            Connection::open_with_flags(request.files.legacy(), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        handle
            .query_row("SELECT count(*) FROM transcript_rows", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        self.started.store(true, Ordering::Release);
        while !control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(300));
        handle.close().unwrap();
        self.released.store(true, Ordering::Release);
        Err(MigrationFailure::cancelled())
    }
}

#[tokio::test]
async fn close_resolves_a_release_only_after_the_builder_has_let_go_of_the_chat() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        legacy_chat(root.path());
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let builder = HoldingLegacy {
            started: Arc::default(),
            released: Arc::default(),
        };
        let (started, released) = (builder.started.clone(), builder.released.clone());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: Arc::new(builder),
                ..quick_options()
            },
        );
        until("the builder to hold the legacy ledger", || {
            started.load(Ordering::Acquire)
        })
        .await;
        let observed = Rc::new(Cell::new(None));
        let release = tokio::task::spawn_local({
            let (migration, released, observed) =
                (migration.clone(), released.clone(), observed.clone());
            async move {
                migration.release_chat(CHAT).await;
                observed.set(Some(released.load(Ordering::Acquire)));
            }
        });
        tokio::task::yield_now().await;
        migration.close().await;
        tokio::time::timeout(WAIT, release).await.unwrap().unwrap();
        assert_eq!(observed.get(), Some(true));
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn close_unwinds_a_reservation_still_waiting_behind_a_reader() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, path, legacy) = legacy_chat(root.path());
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let key = store.capture_chat_key(CHAT).unwrap();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                ..quick_options()
            },
        );
        let on_demand = tokio::task::spawn_local({
            let migration = migration.clone();
            async move { migration.ensure_migrated(CHAT).await }
        });
        until("the reserved checkout", || {
            !store.has_migration_checkout_slot(&key)
        })
        .await;
        let began = Instant::now();
        tokio::time::timeout(Duration::from_secs(5), migration.close())
            .await
            .expect("close waited for the reader pin");
        assert!(began.elapsed() < Duration::from_secs(2));
        tokio::time::timeout(WAIT, on_demand)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(store.has_migration_checkout_slot(&key));
        drop(pin);
        assert_eq!(fs::read(&path).unwrap(), legacy);
        assert!(!directory.join(V4_LEDGER_FILENAME).exists());
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct HoledTarget;

impl MigrationBuilder for HoledTarget {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        let db = Connection::open(&request.temporary).unwrap();
        let removed = db
            .execute(
                "DELETE FROM transcript_rows WHERE id = (
                   SELECT id FROM transcript_rows ORDER BY id LIMIT 1 OFFSET 1
                 )",
                [],
            )
            .unwrap();
        assert_eq!(removed, 1);
        db.close().unwrap();
        Ok(built)
    }
}

#[tokio::test]
async fn a_target_missing_an_interior_ordinal_is_a_parity_mismatch() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            CHAT,
            VIEW,
            &[assistant("one"), assistant("two"), assistant("three")],
        );
        let legacy = fs::read(&path).unwrap();
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: Arc::new(HoledTarget),
                ..quick_options()
            },
        );
        until("the halt", || {
            migration.is_halted() && !migration.is_worker_running()
        })
        .await;
        assert_eq!(fs::read(&path).unwrap(), legacy);
        assert_eq!(
            ledger_files(&root.path().join(CHAT)),
            [LEGACY_LEDGER_FILENAME]
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct CorruptAfterMoving {
    first: AtomicBool,
}

impl MigrationBuilder for CorruptAfterMoving {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        if self.first.swap(false, Ordering::AcqRel) {
            let db = Connection::open(request.files.legacy()).unwrap();
            db.execute_batch("CREATE TABLE IF NOT EXISTS synthetic_touch(id INTEGER)")
                .unwrap();
            db.close().unwrap();
            return Err(MigrationFailure::from_source(&LedgerError::Schema(
                "synthetic empty page".into(),
            )));
        }
        LegacyLedgerBuilder.build(request, control)
    }
}

#[tokio::test]
async fn a_source_that_moved_is_retried_instead_of_skipped_as_corrupt() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (_, path, _) = legacy_chat(root.path());
        let migration = migrate_with(
            root.path(),
            LedgerMigrationOptions {
                builder: Arc::new(CorruptAfterMoving {
                    first: AtomicBool::new(true),
                }),
                ..quick_options()
            },
        )
        .await;
        assert_eq!(migration.progress().migrated, 1);
        assert_eq!(migration.progress().failed, 0);
        assert!(!path.exists());
    })
    .await;
}

#[tokio::test]
async fn migration_never_removes_a_temporary_name_it_did_not_generate() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, path, _) = legacy_chat(root.path());
        let manual = directory.join("ledger-v4.sqlite.tmp.manual-backup");
        fs::write(&manual, b"synthetic backup").unwrap();
        let stale = directory.join(format!(
            "ledger-v4.sqlite.tmp.{}",
            uuid::Uuid::new_v4().hyphenated()
        ));
        fs::write(&stale, b"synthetic stale temporary").unwrap();
        let migration = migrate_with(root.path(), quick_options()).await;
        assert_eq!(migration.progress().migrated, 1);
        assert!(!path.exists());
        assert_eq!(fs::read(&manual).unwrap(), b"synthetic backup");
        assert!(!stale.exists());
    })
    .await;
}

#[tokio::test]
async fn the_worker_never_cleans_up_a_temporary_it_did_not_create() {
    let root = tempfile::tempdir().unwrap();
    let (directory, _, _) = legacy_chat(root.path());
    let request = build_request(&directory);
    fs::write(&request.temporary, b"synthetic occupant").unwrap();
    for path in sqlite_sidecars(&request.temporary) {
        fs::write(path, b"occupied").unwrap();
    }
    for (cancel, available) in [(false, u64::MAX), (true, u64::MAX), (false, 0)] {
        let control = Arc::new(BuildControl::new(100));
        if cancel {
            control.cancel();
        }
        let worker = MigrationWorker::spawn(WorkerSteps {
            builder: Arc::new(LegacyLedgerBuilder),
            verifier: Arc::new(IndependentVerifier),
            free_space: Arc::new(move |_: &Path| Ok(available)),
        })
        .unwrap();
        let (reply, outcome) = tokio::sync::oneshot::channel();
        assert!(worker.submit(BuildJob {
            request: request.clone(),
            control,
            reply,
        }));
        let failure = outcome.await.unwrap().unwrap_err();
        if cancel {
            assert_eq!(failure.kind, FailureKind::Cancelled);
        } else if available == 0 {
            assert_eq!(failure.kind, FailureKind::LowDisk);
        } else {
            assert_eq!(failure.code, TEMPORARY_NOT_CREATED);
        }
        assert_eq!(fs::read(&request.temporary).unwrap(), b"synthetic occupant");
        for path in sqlite_sidecars(&request.temporary) {
            assert_eq!(fs::read(path).unwrap(), b"occupied");
        }
        worker.join().await;
    }
}

struct PausedAfterBuild {
    live: Arc<AtomicBool>,
    built: Arc<AtomicBool>,
}

impl MigrationBuilder for PausedAfterBuild {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        self.live.store(true, Ordering::Release);
        std::thread::sleep(Duration::from_millis(700));
        self.built.store(true, Ordering::Release);
        Ok(built)
    }
}

#[tokio::test]
async fn a_live_turn_pauses_the_production_verifier_and_hash() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, _, _) = legacy_chat(root.path());
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let live = Arc::new(AtomicBool::new(false));
        let built = Arc::new(AtomicBool::new(false));
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                has_live_turns: {
                    let live = live.clone();
                    Rc::new(move || live.load(Ordering::Acquire))
                },
                ..Default::default()
            },
            LedgerMigrationOptions {
                builder: Arc::new(PausedAfterBuild {
                    live: live.clone(),
                    built: built.clone(),
                }),
                ..quick_options()
            },
        );
        until("the build", || built.load(Ordering::Acquire)).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert!(!directory.join(V4_LEDGER_FILENAME).exists());
        assert!(migration.is_worker_running());
        live.store(false, Ordering::Release);
        until("migration", || migration.is_idle()).await;
        assert!(directory.join(V4_LEDGER_FILENAME).is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[test]
fn the_worker_hash_pauses_and_stops_between_chunks() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("synthetic.bin");
    fs::write(&file, vec![7_u8; 3 * 1024 * 1024]).unwrap();
    let cancelled = BuildControl::new(100);
    cancelled.cancel();
    assert_eq!(
        sha256_file_paced(&file, &cancelled).unwrap_err().kind,
        FailureKind::Cancelled
    );
    let paused = Arc::new(BuildControl::new(100));
    paused.set_paused(true);
    let resume = std::thread::spawn({
        let paused = paused.clone();
        move || {
            std::thread::sleep(Duration::from_millis(300));
            paused.set_paused(false);
        }
    });
    let began = Instant::now();
    sha256_file_paced(&file, &paused).unwrap();
    assert!(began.elapsed() >= Duration::from_millis(250));
    resume.join().unwrap();
}

#[tokio::test]
async fn walking_a_queue_of_busy_chats_yields_between_batches() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let store = new_store(root.path());
        let checks = Rc::new(Cell::new(0_usize));
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                chat_busy: {
                    let checks = checks.clone();
                    Rc::new(move |_: &str| {
                        checks.set(checks.get() + 1);
                        true
                    })
                },
                ..Default::default()
            },
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                ..quick_options()
            },
        );
        for index in 0..1000 {
            let chat = format!("busy-{index:04}");
            store.register_chat_key(&chat).unwrap();
            migration.prioritize_chat(&chat);
        }
        let observer = tokio::task::spawn_local({
            let checks = checks.clone();
            async move {
                let mut largest = 0;
                let observed = Instant::now();
                while observed.elapsed() < Duration::from_millis(300) {
                    let before = checks.get();
                    tokio::task::yield_now().await;
                    largest = largest.max(checks.get() - before);
                }
                largest
            }
        });
        let largest = observer.await.unwrap();
        assert!(checks.get() >= 1000, "checks {}", checks.get());
        assert!(largest < 1000, "largest {largest}");
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn progress_counts_add_up_when_items_change_kind() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let (directory, path, _) = legacy_chat(root.path());
        fs::write(
            directory.join(V4_LEDGER_FILENAME),
            b"synthetic unpublished bytes",
        )
        .unwrap();
        let gate: CustodyGate = Rc::new({
            let target = directory.join(V4_LEDGER_FILENAME);
            move |_: &str, phase| {
                if phase == CustodyPhase::RecoveryAdmission && target.is_file() {
                    fs::write(&target, b"").unwrap();
                }
                Box::pin(async {}) as futures::future::LocalBoxFuture<'static, ()>
            }
        });
        let migration = migrate_with(
            root.path(),
            LedgerMigrationOptions {
                before_custody: Some(gate),
                ..quick_options()
            },
        )
        .await;
        assert_eq!(migration.progress().migrated, 1);
        assert!(!path.exists());
        assert_counts_add_up(&migration);

        let root = tempfile::tempdir().unwrap();
        let (directory, path, _) = legacy_chat(root.path());
        publish_dual_file(&directory);
        let store = new_store(root.path());
        registered(&store, &[CHAT]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                ..quick_options()
            },
        );
        migration.prioritize_chat(CHAT);
        until("recovery", || !path.exists()).await;
        until("the counts to settle", || {
            let progress = migration.progress();
            progress.total == progress.migrated + progress.skipped + progress.failed
        })
        .await;
        assert_eq!(migration.progress().migrated, 0);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}
