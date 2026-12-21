use std::{
    cell::Cell,
    fs,
    path::Path,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use futures::future::LocalBoxFuture;
use rusqlite::{Connection, params};

use super::*;
use crate::{
    contracts::{AppendInputRequest, LedgerRowData, LedgerRowDraft, LedgerUserInputDetail},
    migration::{
        CustodyGate, CustodyPhase, LedgerMigration, LedgerMigrationOptions,
        builder::{BuiltLedger, LegacyLedgerBuilder, MigrationBuilder},
        control::BuildControl,
        failure::{FailureKind, MigrationFailure},
        files::ChatFiles,
        verifier::{IndependentVerifier, MigrationVerifier},
    },
    store::LegacyUpgradeRefusal,
};

type GateAction = Rc<dyn Fn(&str, CustodyPhase, usize)>;

fn acting_gate(action: GateAction) -> CustodyGate {
    let calls = Rc::new(Cell::new(0_usize));
    Rc::new(move |chat: &str, phase| {
        let call = calls.get();
        calls.set(call + 1);
        action(chat, phase, call);
        Box::pin(async {}) as LocalBoxFuture<'static, ()>
    })
}

fn current_view_seq(db: &Connection) -> i64 {
    db.query_row(
        "SELECT view_seq FROM transcript_views WHERE status = 'current'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(path: &Path, mode: u32) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(mode & 0o200 == 0);
    fs::set_permissions(path, permissions).unwrap();
}

fn appended(store: &Rc<TranscriptLedgerStore>, chat: &str, count: usize) {
    let view = store.current_view(chat).unwrap().unwrap();
    let rows: Vec<_> = (0..count)
        .map(|index| assistant(&format!("written after cutover {index}")))
        .collect();
    store.append(chat, &view.view_id, &rows).unwrap();
}

fn replace_current_view(path: &Path) {
    let db = Connection::open(path).unwrap();
    db.execute_batch(&format!(
        "UPDATE transcript_views SET status = 'staging' WHERE status = 'current';
         INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('replacement-view', 'current', '{AT}', 1);"
    ))
    .unwrap();
    db.close().unwrap();
}

fn write_dual_source(root: &Path) -> PathBuf {
    write_legacy(root, "dual", "dual-view", &transcript("dual-view", 6))
}

#[tokio::test]
async fn a_transient_failure_on_a_published_ledger_never_removes_it_or_its_newer_rows() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_dual_source(root.path());
        let rows = legacy_rows(&path);
        let files = publish_dual_file(&root.path().join("dual"));
        let store = new_store(root.path());
        registered(&store, &["dual"]);
        let key = store.capture_chat_key("dual").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        appended(&store, "dual", 3);
        drop(pin);
        let target = files.v4();
        let gate = acting_gate(Rc::new(move |_, phase, _| {
            if phase == CustodyPhase::Recovery {
                set_mode(&target, 0o000);
            }
        }));
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate),
                ..quick_options()
            },
        );
        until("recovery", || migration.is_idle()).await;
        set_mode(&files.v4(), 0o600);
        assert!(files.v4().is_file());
        assert!(files.legacy().is_file());
        assert!(!migration.is_halted());
        migration.close().await;
        store.close_for_test().await.unwrap();
        let migrated = v4_rows(&files.v4());
        assert_eq!(&migrated[..rows.len()], &rows[..]);
        assert_eq!(migrated.len(), rows.len() + 3);
    })
    .await;
}

async fn append_after_cutover(root: &Path) -> Rc<TranscriptLedgerStore> {
    let store = new_store(root);
    registered(&store, &["dual"]);
    let key = store.capture_chat_key("dual").unwrap();
    let pin = store.ensure_open_pinned(&key).await.unwrap();
    let view = store.current_view("dual").unwrap().unwrap();
    store
        .append(
            "dual",
            &view.view_id,
            &[
                assistant("new provider activity"),
                input(Some("after-cutover"), None),
            ],
        )
        .unwrap();
    drop(pin);
    store
}

#[tokio::test]
async fn recovery_after_post_cutover_writes_retires_only_the_legacy_ledger() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_dual_source(root.path());
        let rows = legacy_rows(&path);
        let files = publish_dual_file(&root.path().join("dual"));
        let store = append_after_cutover(root.path()).await;
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("recovery", || migration.is_idle()).await;
        assert!(!files.legacy().exists());
        migration.close().await;
        store.close_for_test().await.unwrap();
        let migrated = v4_rows(&files.v4());
        assert_eq!(&migrated[..rows.len()], &rows[..]);
        assert_eq!(migrated.len(), rows.len() + 2);
        assert_eq!(
            migrated.last().unwrap().client_message_id.as_deref(),
            Some("after-cutover")
        );
    })
    .await;
}

async fn assert_damaged_facts_fenced(root: &Path, files: &ChatFiles, damage: &str) {
    let legacy = legacy_rows(&files.legacy());
    let rows = v4_rows(&files.v4());
    let target = Connection::open(files.v4()).unwrap();
    assert_eq!(target.execute(damage, []).unwrap(), 1);
    target.close().unwrap();
    let early = new_store(root);
    registered(&early, &["dual"]);
    let key = early.capture_chat_key("dual").unwrap();
    let error: Box<dyn std::error::Error> = early
        .probe_existing_writable_pinned(&key)
        .await
        .err()
        .expect(damage)
        .into();
    assert!(
        matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. })),
        "{error}"
    );
    early.close_for_test().await.unwrap();
    let (store, migration) = restart_and_migrate(root, "dual").await;
    assert!(files.legacy().is_file(), "{damage}");
    assert_eq!(legacy_rows(&files.legacy()), legacy);
    assert_eq!(v4_rows(&files.v4()), rows);
    let key = store.capture_chat_key("dual").unwrap();
    let error: Box<dyn std::error::Error> = store
        .ensure_open_pinned(&key)
        .await
        .err()
        .expect(damage)
        .into();
    assert!(
        matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. })),
        "{error}"
    );
    assert!(!migration.is_halted());
    migration.close().await;
    store.close_for_test().await.unwrap();
}

#[tokio::test]
async fn recovery_retains_the_source_and_fences_inconsistent_migrated_facts() {
    run_local(async {
        for damage in [
            "DELETE FROM transcript_submissions WHERE client_message_id = 'c1'",
            "UPDATE transcript_views SET last_provider_activity_ordinal = NULL,
                 last_provider_activity_at = NULL WHERE status = 'current'",
            "UPDATE transcript_views SET last_provider_activity_at = '2024-02-01T00:00:00.000Z'
                 WHERE status = 'current'",
        ] {
            let root = tempfile::tempdir().unwrap();
            write_dual_source(root.path());
            let files = publish_dual_file(&root.path().join("dual"));
            assert_eq!(v4_rows(&files.v4()), legacy_rows(&files.legacy()));
            assert_damaged_facts_fenced(root.path(), &files, damage).await;
        }
    })
    .await;
}

#[tokio::test]
async fn recovery_fences_missing_submission_facts_for_post_cutover_inputs() {
    run_local(async {
        for replaced in [false, true] {
            let root = tempfile::tempdir().unwrap();
            write_dual_source(root.path());
            let files = publish_dual_file(&root.path().join("dual"));
            if replaced {
                replace_current_view(&files.v4());
            }
            let store = append_after_cutover(root.path()).await;
            store.close_for_test().await.unwrap();
            assert_damaged_facts_fenced(
                root.path(),
                &files,
                "DELETE FROM transcript_submissions WHERE client_message_id = 'after-cutover'",
            )
            .await;
        }
    })
    .await;
}

#[tokio::test]
async fn recovery_fences_incomplete_provider_watermarks_without_provider_rows() {
    run_local(async {
        for damage in [
            "UPDATE transcript_views SET last_provider_activity_ordinal = 1000",
            "UPDATE transcript_views SET last_provider_activity_at = '2024-02-01T00:00:00.000Z'",
            "UPDATE transcript_views SET last_provider_activity_ordinal = 0,
                 last_provider_activity_at = '2024-02-01T00:00:00.000Z'",
        ] {
            let root = tempfile::tempdir().unwrap();
            write_legacy(root.path(), "dual", "dual-view", &[input(Some("c1"), None)]);
            let files = publish_dual_file(&root.path().join("dual"));
            assert_damaged_facts_fenced(root.path(), &files, damage).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_missing_receipted_view_fences_admission_before_staging_cleanup() {
    run_local(async {
        for dual in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let legacy = write_dual_source(root.path());
            let files = publish_dual_file(&root.path().join("dual"));
            let store = new_store(root.path());
            registered(&store, &["dual"]);
            let key = store.capture_chat_key("dual").unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            appended(&store, "dual", 1);
            drop(pin);
            store.close_for_test().await.unwrap();
            let expected = v4_rows(&files.v4());
            if !dual {
                files::remove_database(&legacy).unwrap();
            }
            let db = Connection::open(files.v4()).unwrap();
            db.execute(
                "UPDATE transcript_views SET status = 'staging' WHERE status = 'current'",
                [],
            )
            .unwrap();
            db.close().unwrap();
            let store = new_store(root.path());
            registered(&store, &["dual"]);
            let key = store.capture_chat_key("dual").unwrap();
            let error = store.probe_existing_pinned(&key).await.err().unwrap();
            assert!(
                matches!(error, crate::store::PinAcquireError::Fenced { .. }),
                "{error}"
            );
            assert!(store.ensure_open_pinned(&key).await.is_err());
            let migration = LedgerMigration::start(&store, Default::default(), quick_options());
            until("recovery", || migration.is_idle()).await;
            migration.close().await;
            store.close_for_test().await.unwrap();
            assert_eq!(legacy.exists(), dual);
            let db = crate::connection_setup::open_read_only(&files.v4()).unwrap();
            assert_eq!(
                crate::ledger_v4::test_support::stored_rows(&db, "dual-view"),
                expected
            );
        }
    })
    .await;
}

#[tokio::test]
async fn recovery_after_the_view_was_replaced_retires_the_legacy_ledger() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_dual_source(root.path());
        let files = publish_dual_file(&root.path().join("dual"));
        replace_current_view(&files.v4());
        let (store, migration) = restart_and_migrate(root.path(), "dual").await;
        assert!(!files.legacy().exists());
        assert!(files.v4().is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn recovery_keeps_both_files_without_proof_of_redundancy() {
    run_local(async {
        for case in [
            "no receipt",
            "no current view",
            "changed legacy payload",
            "missing interior row",
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = write_dual_source(root.path());
            let files = publish_dual_file(&root.path().join("dual"));
            match case {
                "no receipt" => {
                    let db = Connection::open(files.v4()).unwrap();
                    db.execute("DELETE FROM ledger_migration_receipt", [])
                        .unwrap();
                    db.close().unwrap();
                }
                "no current view" => {
                    let db = Connection::open(files.v4()).unwrap();
                    db.execute(
                        "UPDATE transcript_views SET status = 'staging' WHERE status = 'current'",
                        [],
                    )
                    .unwrap();
                    db.close().unwrap();
                }
                "changed legacy payload" => {
                    let db = Connection::open(&path).unwrap();
                    let changed = db
                        .execute(
                            "UPDATE transcript_rows SET payload_json =
                               replace(payload_json, '\"reply\"', '\"REPLY\"')
                             WHERE ordinal = 4",
                            [],
                        )
                        .unwrap();
                    assert_eq!(changed, 1);
                    db.close().unwrap();
                }
                _ => {
                    let db = Connection::open(files.v4()).unwrap();
                    let tail: Vec<i64> = db
                        .prepare("SELECT id FROM transcript_rows ORDER BY id")
                        .unwrap()
                        .query_map([], |row| row.get(0))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let removed = if tail.len() >= 2 {
                        db.execute(
                            "DELETE FROM transcript_rows WHERE id = ?",
                            params![tail[tail.len() - 2]],
                        )
                    } else {
                        db.execute(
                            "DELETE FROM transcript_blocks WHERE id = (SELECT min(id) FROM transcript_blocks)",
                            [],
                        )
                    }
                    .unwrap();
                    assert_eq!(removed, 1, "{case}");
                    db.close().unwrap();
                }
            }
            let v4_bytes = fs::read(files.v4()).unwrap();
            let legacy_bytes = fs::read(&path).unwrap();
            let (store, migration) = restart_and_migrate(root.path(), "dual").await;
            assert!(files.legacy().is_file(), "{case}");
            assert_eq!(fs::read(&path).unwrap(), legacy_bytes, "{case}");
            assert_eq!(fs::read(files.v4()).unwrap(), v4_bytes, "{case}");
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn recovery_never_removes_the_last_ledger_when_the_published_one_disappears() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_dual_source(root.path());
        let rows = legacy_rows(&path);
        let files = publish_dual_file(&root.path().join("dual"));
        let aside = root.path().join("withdrawn-v4.sqlite");
        let (target, legacy, moved) = (files.v4(), files.legacy(), aside.clone());
        let gate = acting_gate(Rc::new(move |_, phase, _| match phase {
            CustodyPhase::RecoveryAdmission if target.exists() => {
                fs::rename(&target, &moved).unwrap();
            }
            CustodyPhase::Cutover => assert!(legacy.is_file()),
            _ => {}
        }));
        let store = new_store(root.path());
        registered(&store, &["dual"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate),
                ..quick_options()
            },
        );
        until("recovery and migration", || migration.is_idle()).await;
        assert_eq!(v4_rows(&files.v4()), rows);
        assert!(!files.legacy().exists());
        assert!(aside.is_file());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn cutover_refuses_a_temporary_ledger_that_changed_after_verification() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "chat",
            "chat-view",
            &transcript("chat-view", 6),
        );
        let rows = legacy_rows(&path);
        let directory = root.path().join("chat");
        let gate = acting_gate(Rc::new({
            let directory = directory.clone();
            move |_, phase, call| {
                if phase == CustodyPhase::Cutover && call == 0 {
                    let files = ChatFiles::new(&directory);
                    for temporary in files.generated_temporary_files().unwrap() {
                        fs::OpenOptions::new()
                            .write(true)
                            .open(&temporary)
                            .unwrap()
                            .set_len(100)
                            .unwrap();
                    }
                }
            }
        }));
        let recorder = Arc::new(Recorder::default());
        let store = new_store(root.path());
        registered(&store, &["chat"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                before_custody: Some(gate),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert_eq!(recorder.built().len(), 2);
        assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows);
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn cutover_detects_a_same_size_same_mtime_commit_to_the_legacy_ledger() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "chat",
            "chat-view",
            &transcript("chat-view", 6),
        );
        let directory = root.path().join("chat");
        let gate = acting_gate(Rc::new({
            let path = path.clone();
            move |_, phase, call| {
                if phase == CustodyPhase::Cutover && call == 0 {
                    let before = fs::metadata(&path).unwrap();
                    let db = Connection::open(&path).unwrap();
                    let changed = db
                        .execute(
                            "UPDATE transcript_rows SET payload_json =
                               replace(payload_json, '\"reply\"', '\"REPLY\"')
                             WHERE ordinal = 4",
                            [],
                        )
                        .unwrap();
                    assert_eq!(changed, 1);
                    db.close().unwrap();
                    let after = fs::metadata(&path).unwrap();
                    assert_eq!(after.len(), before.len());
                    fs::File::options()
                        .write(true)
                        .open(&path)
                        .unwrap()
                        .set_modified(before.modified().unwrap())
                        .unwrap();
                    assert_eq!(
                        fs::metadata(&path).unwrap().modified().unwrap(),
                        before.modified().unwrap()
                    );
                }
            }
        }));
        let store = new_store(root.path());
        registered(&store, &["chat"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        let migrated = v4_rows(&directory.join(V4_LEDGER_FILENAME));
        assert!(migrated[3].payload_json.contains("\"REPLY\""));
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_ledger_installed_during_the_build_is_never_replaced() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "chat",
            "chat-view",
            &transcript("chat-view", 6),
        );
        let other = tempfile::tempdir().unwrap();
        write_legacy(
            other.path(),
            "other",
            "other-view",
            &transcript("other-view", 2),
        );
        let installed = publish_dual_file(&other.path().join("other")).v4();
        let installed_bytes = fs::read(&installed).unwrap();
        let directory = root.path().join("chat");
        let gate = acting_gate(Rc::new({
            let (directory, installed) = (directory.clone(), installed.clone());
            move |_, phase, _| {
                if phase == CustodyPhase::Cutover {
                    fs::copy(&installed, directory.join(V4_LEDGER_FILENAME)).unwrap();
                }
            }
        }));
        let store = new_store(root.path());
        registered(&store, &["chat"]);
        let legacy_bytes = fs::read(&path).unwrap();
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert_eq!(
            fs::read(directory.join(V4_LEDGER_FILENAME)).unwrap(),
            installed_bytes
        );
        assert!(path.is_file());
        assert!(
            ChatFiles::new(&directory)
                .generated_temporary_files()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            ledger_files(&directory),
            [V4_LEDGER_FILENAME, LEGACY_LEDGER_FILENAME]
        );
        let _ = legacy_bytes;
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_failed_directory_sync_withdraws_the_publication_and_retries() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "chat",
            "chat-view",
            &transcript("chat-view", 6),
        );
        let rows = legacy_rows(&path);
        let directory = root.path().join("chat");
        let failed = Arc::new(AtomicBool::new(false));
        let sync = {
            let failed = failed.clone();
            move |directory: &Path| {
                if !failed.swap(true, Ordering::AcqRel) {
                    return Err(std::io::Error::other("synthetic directory sync failure"));
                }
                super::super::files::fsync_directory(directory)
            }
        };
        let gate = acting_gate(Rc::new({
            let directory = directory.clone();
            move |_, phase, call| {
                if phase == CustodyPhase::Cutover && call == 1 {
                    assert!(!directory.join(V4_LEDGER_FILENAME).exists());
                    assert!(directory.join(LEGACY_LEDGER_FILENAME).is_file());
                }
            }
        }));
        let recorder = Arc::new(Recorder::default());
        let store = new_store(root.path());
        registered(&store, &["chat"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                before_custody: Some(gate),
                sync_directory: Arc::new(sync),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert!(failed.load(Ordering::Acquire));
        assert_eq!(recorder.built().len(), 2);
        assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows);
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_row_committed_to_an_empty_legacy_ledger_before_cutover_is_migrated() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("empty");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join(LEGACY_LEDGER_FILENAME);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
        crate::connection_setup::create_legacy_schema(&db).unwrap();
        db.close().unwrap();
        let gate = acting_gate(Rc::new({
            let path = path.clone();
            move |_, phase, call| {
                if phase == CustodyPhase::Cutover && call == 0 {
                    let db = Connection::open(&path).unwrap();
                    db.execute(
                        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
                         VALUES ('late-view', 'current', ?, 1)",
                        params![AT],
                    )
                    .unwrap();
                    insert_rows(&db, "late-view", 1, &[assistant("late row")]);
                    db.close().unwrap();
                }
            }
        }));
        let store = new_store(root.path());
        registered(&store, &["empty"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        let migrated = v4_rows(&directory.join(V4_LEDGER_FILENAME));
        assert_eq!(migrated.len(), 1);
        assert_eq!(migrated[0].view_id, "late-view");
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct UnopenableOnce {
    first: AtomicBool,
}

impl MigrationBuilder for UnopenableOnce {
    fn build(
        &self,
        request: &crate::migration::BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        if !self.first.swap(true, Ordering::AcqRel) {
            let mut aside = request.temporary.clone().into_os_string();
            aside.push(".aside");
            fs::rename(&request.temporary, &aside).unwrap();
            fs::create_dir(&request.temporary).unwrap();
        }
        Ok(built)
    }
}

#[tokio::test]
async fn a_transient_verification_error_never_halts_migration() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "first",
            "first-view",
            &transcript("first-view", 30),
        );
        write_legacy(
            root.path(),
            "second",
            "second-view",
            &transcript("second-view", 2),
        );
        let store = new_store(root.path());
        registered(&store, &["first", "second"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: Arc::new(UnopenableOnce {
                    first: AtomicBool::new(false),
                }),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert!(!migration.is_halted());
        assert_eq!(migration.progress().migrated, 2);
        for chat in ["first", "second"] {
            assert!(root.path().join(chat).join(V4_LEDGER_FILENAME).is_file());
            assert!(!root.path().join(chat).join(LEGACY_LEDGER_FILENAME).exists());
        }
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct TouchingWhile {
    enabled: Arc<AtomicBool>,
}

impl MigrationBuilder for TouchingWhile {
    fn build(
        &self,
        request: &crate::migration::BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        if self.enabled.load(Ordering::Acquire) {
            let db = Connection::open(request.files.legacy()).unwrap();
            db.execute_batch("CREATE TABLE IF NOT EXISTS synthetic_touch(id INTEGER); INSERT INTO synthetic_touch VALUES (1)")
                .unwrap();
            db.close().unwrap();
        }
        Ok(built)
    }
}

#[tokio::test]
async fn exhausted_background_retries_never_block_an_explicit_write() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "moving",
            "moving-view",
            &transcript("moving-view", 3),
        );
        let enabled = Arc::new(AtomicBool::new(true));
        let store = new_store(root.path());
        registered(&store, &["moving"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: Arc::new(TouchingWhile {
                    enabled: enabled.clone(),
                }),
                ..quick_options()
            },
        );
        until("exhausted retries", || migration.is_idle()).await;
        assert!(migration.is_exhausted("moving"));
        assert!(!migration.is_halted());
        enabled.store(false, Ordering::Release);
        let key = store.capture_chat_key("moving").unwrap();
        let pin = tokio::time::timeout(WAIT, store.ensure_open_pinned(&key))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::V4
        );
        drop(pin);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct ExtraMarker;

impl MigrationBuilder for ExtraMarker {
    fn build(
        &self,
        request: &crate::migration::BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        let db = Connection::open(&request.temporary).unwrap();
        let seq = current_view_seq(&db);
        db.execute(
            "INSERT INTO transcript_activity_markers(view_seq, ordinal, outcome) VALUES (?, 1, 'finished')",
            params![seq],
        )
        .unwrap();
        db.close().unwrap();
        Ok(built)
    }
}

#[tokio::test]
async fn an_extra_lookup_entry_in_the_target_is_a_parity_mismatch() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "chat",
            "chat-view",
            &transcript("chat-view", 3),
        );
        let bytes = fs::read(&path).unwrap();
        let store = new_store(root.path());
        registered(&store, &["chat"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: Arc::new(ExtraMarker),
                ..quick_options()
            },
        );
        until("the halt", || {
            migration.is_halted() && !migration.is_worker_running()
        })
        .await;
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(
            ledger_files(&root.path().join("chat")),
            [LEGACY_LEDGER_FILENAME]
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[test]
fn parity_failures_name_ordinals_but_never_row_content() {
    let root = tempfile::tempdir().unwrap();
    let secret = "SYNTHETIC-PRIVATE-CONTENT";
    let mut rows = transcript("chat-view", 2);
    rows.push(input(Some("submission-id"), None));
    rows.push(assistant(secret));
    write_legacy(root.path(), "chat", "chat-view", &rows);
    let request = build_request(&root.path().join("chat"));
    let control = BuildControl::new(100);
    let built = LegacyLedgerBuilder.build(&request, &control).unwrap();
    let db = Connection::open(&request.temporary).unwrap();
    let changed = db
        .execute(
            "UPDATE transcript_submissions SET client_message_id = ?
             WHERE client_message_id = 'submission-id'",
            params![secret],
        )
        .unwrap();
    assert_eq!(changed, 1);
    db.close().unwrap();
    let failure = IndependentVerifier
        .verify(&request, &built, &control)
        .unwrap_err();
    assert_eq!(failure.kind, FailureKind::ParityMismatch);
    assert!(!failure.message.contains(secret), "{}", failure.message);
    assert!(
        !failure
            .message
            .to_lowercase()
            .contains(&secret.to_lowercase()),
        "{}",
        failure.message
    );
}

#[tokio::test]
async fn inline_attachments_and_a_late_content_start_migrate_byte_for_byte() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let image = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
        let mut message = garcon_contract::chat_types::UserMessage {
            timestamp: AT.into(),
            content: "synthetic image input".into(),
            images: None,
            metadata: None,
            presentation: None,
        };
        message.images = Some(vec![garcon_contract::chat_message_coercion::ChatImage {
            data: image.into(),
            name: "synthetic.png".into(),
            mime_type: Some("image/png".into()),
        }]);
        let attachments = vec![garcon_contract::agent_execution::AgentAttachment {
            kind: garcon_contract::agent_execution::AgentAttachmentKind::Image,
            data: image.into(),
            name: Some("synthetic.png".into()),
            mime_type: "image/png".into(),
        }];
        let detail = crate::input_submission::input_detail(
            message,
            attachments.clone(),
            Some("attached".into()),
            false,
        );
        let draft = LedgerRowDraft {
            at: AT.into(),
            provider_meta: None,
            data: LedgerRowData::UserInput {
                detail: detail.clone(),
            },
        };
        let mut drafts = transcript("late-view", 2);
        drafts.push(draft);
        let path = write_legacy(root.path(), "late", "late-view", &drafts);
        let db = Connection::open(&path).unwrap();
        let ordinal = drafts.len() as i64;
        let payload: String = db
            .query_row(
                "SELECT payload_json FROM transcript_rows WHERE ordinal = ?",
                params![ordinal],
                |row| row.get(0),
            )
            .unwrap();
        let mut value: serde_json::Value = garcon_js::json::from_str(&payload).unwrap();
        value["value"]["attachments"] = serde_json::to_value(&attachments).unwrap();
        let inline = serde_json::to_string(&value).unwrap();
        assert!(inline.matches(image).count() == 2);
        db.execute(
            "UPDATE transcript_rows SET payload_json = ? WHERE ordinal = ?",
            params![inline, ordinal],
        )
        .unwrap();
        db.execute_batch(&format!(
            "UPDATE transcript_views SET content_start_ordinal = 3 WHERE status = 'current';
             INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES ('orphaned-staging', 'staging', '{AT}', 1);"
        ))
        .unwrap();
        insert_rows(&db, "orphaned-staging", 1, &[assistant("abandoned staging row")]);
        db.close().unwrap();
        let rows = legacy_rows(&path);
        let (store, migration) = restart_and_migrate(root.path(), "late").await;
        let directory = root.path().join("late");
        assert_only_ledger_and_sidecars(&directory, V4_LEDGER_FILENAME);
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        let migrated = v4_rows(&directory.join(V4_LEDGER_FILENAME));
        assert_eq!(migrated, rows);
        assert_eq!(migrated.last().unwrap().payload_json, inline);
        let db = Connection::open(directory.join(V4_LEDGER_FILENAME)).unwrap();
        let views: Vec<(String, String, i64)> = db
            .prepare("SELECT view_id, status, content_start_ordinal FROM transcript_views")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(views, [("late-view".into(), "current".into(), 3)]);
        drop(db);

        let mut compact = detail.clone();
        compact.client_message_id = Some("new-attachment".into());
        let mut changed = detail.clone();
        let changed_image = "data:image/png;base64,Yg==";
        changed.message.images.as_mut().unwrap()[0].data = changed_image.into();
        changed.attachments[0].data = changed_image.into();
        let key = store.capture_chat_key("late").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        let view = store.current_view("late").unwrap().unwrap();
        let submit = |detail: &LedgerUserInputDetail| {
            store.append_input_and_compose(
                "late",
                AppendInputRequest {
                    view_id: &view.view_id,
                    at: AT,
                    detail,
                    excluded_ordinals: None,
                    preamble_boundary: None,
                    preambles: &[],
                },
            )
        };
        let inserted = submit(&compact).unwrap();
        assert!(inserted.inserted);
        assert_eq!(inserted.input.ordinal, rows.len() as u64 + 1);
        drop(pin);
        store.close_managed_chat(&key).await.unwrap();

        let pin = store.ensure_open_pinned(&key).await.unwrap();
        for (input, expected_ordinal) in [(&detail, rows.len()), (&compact, rows.len() + 1)] {
            let retry = submit(input).unwrap();
            assert!(!retry.inserted);
            assert!(retry.committed_rows.is_empty());
            assert!(retry.prompt.is_empty());
            assert_eq!(retry.input.ordinal, expected_ordinal as u64);
            assert_eq!(
                retry.input.data,
                LedgerRowData::UserInput {
                    detail: input.clone(),
                }
            );
        }
        assert!(matches!(
            submit(&changed).unwrap_err().downcast_ref::<LedgerError>(),
            Some(LedgerError::SubmissionConflict { client_message_id }) if client_message_id == "attached"
        ));
        drop(pin);
        migration.close().await;
        store.close_for_test().await.unwrap();

        let stored = v4_rows(&directory.join(V4_LEDGER_FILENAME));
        assert_eq!(stored.len(), rows.len() + 1);
        assert_eq!(stored[..rows.len()], rows);
        let compact_row = stored.last().unwrap();
        assert_eq!(compact_row.client_message_id.as_deref(), Some("new-attachment"));
        assert_eq!(compact_row.payload_json.matches(image).count(), 1);
        let payload: Value = garcon_js::json::from_str(&compact_row.payload_json).unwrap();
        assert!(payload["value"].get("attachments").is_none());
    })
    .await;
}

struct FailingVerifier {
    append_at: Option<u64>,
    failure: MigrationFailure,
    attempts: AtomicU64,
}

impl MigrationVerifier for FailingVerifier {
    fn verify(
        &self,
        request: &crate::migration::BuildRequest,
        built: &BuiltLedger,
        control: &BuildControl,
    ) -> Result<(), MigrationFailure> {
        if self.attempts.fetch_add(1, Ordering::AcqRel) == 0 {
            if let Some(next) = self.append_at {
                let db = Connection::open(request.files.legacy()).unwrap();
                insert_rows(
                    &db,
                    "moving-view",
                    next,
                    &[assistant("appended while verifying")],
                );
                db.close().unwrap();
            }
            return Err(self.failure.clone());
        }
        IndependentVerifier.verify(request, built, control)
    }
}

#[tokio::test]
async fn verification_rechecks_the_source_before_halting_or_skipping() {
    run_local(async {
        let corrupt = MigrationFailure::from_source(&LedgerError::Schema("invalid source".into()));
        for (failure, moving) in [
            (MigrationFailure::parity("synthetic divergence"), true),
            (corrupt.clone(), true),
            (corrupt, false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = write_legacy(
                root.path(),
                "moving",
                "moving-view",
                &transcript("moving-view", 2),
            );
            let before = legacy_rows(&path).len();
            let store = new_store(root.path());
            registered(&store, &["moving"]);
            let verifier = Arc::new(FailingVerifier {
                append_at: moving.then_some(before as u64 + 1),
                failure,
                attempts: AtomicU64::new(0),
            });
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    verifier: verifier.clone(),
                    ..quick_options()
                },
            );
            until("migration", || migration.is_idle()).await;
            assert!(!migration.is_halted());
            let directory = root.path().join("moving");
            if moving {
                assert_eq!(verifier.attempts.load(Ordering::Acquire), 2);
                assert_eq!(migration.progress().migrated, 1);
                assert!(!path.exists());
                let rows = v4_rows(&directory.join(V4_LEDGER_FILENAME));
                assert_eq!(rows.len(), before + 1);
                assert!(
                    rows.last()
                        .unwrap()
                        .payload_json
                        .contains("appended while verifying")
                );
                let key = store.capture_chat_key("moving").unwrap();
                let _pin = store.ensure_open_pinned(&key).await.unwrap();
                appended(&store, "moving", 1);
            } else {
                assert_eq!(
                    migration.ensure_migrated("moving").await,
                    Err(LegacyUpgradeRefusal::Permanent {
                        chat_id: "moving".into()
                    })
                );
                assert_eq!(verifier.attempts.load(Ordering::Acquire), 1);
                assert_eq!(migration.progress().failed, 1);
                assert_eq!(legacy_rows(&path).len(), before);
                assert!(!directory.join(V4_LEDGER_FILENAME).exists());
            }
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn an_unsupported_directory_sync_completes_the_publication_and_is_reported() {
    #[cfg(unix)]
    const UNSUPPORTED: i32 = libc::EINVAL;
    #[cfg(windows)]
    const UNSUPPORTED: i32 = 1;
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "chat",
            "chat-view",
            &transcript("chat-view", 3),
        );
        let rows = legacy_rows(&path);
        let directory = root.path().join("chat");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let sync = {
            let calls = calls.clone();
            move |_: &Path| {
                calls.fetch_add(1, Ordering::AcqRel);
                Err(std::io::Error::from_raw_os_error(UNSUPPORTED))
            }
        };
        let recorder = Arc::new(Recorder::default());
        let store = new_store(root.path());
        registered(&store, &["chat"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                sync_directory: Arc::new(sync),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert!(!migration.is_halted());
        assert_eq!(recorder.built().len(), 1);
        assert!(calls.load(Ordering::Acquire) >= 2);
        assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows);
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        assert!(super::super::files::UNSUPPORTED_DIRECTORY_SYNC_REPORTED.load(Ordering::Acquire));
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

fn sealed_blocks(path: &Path) -> i64 {
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let blocks = db
        .query_row("SELECT count(*) FROM transcript_blocks", [], |row| {
            row.get(0)
        })
        .unwrap();
    db.close().unwrap();
    blocks
}

#[tokio::test]
async fn recovery_proves_the_prefix_after_maintenance_sealed_post_cutover_rows() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_dual_source(root.path());
        let rows = legacy_rows(&path);
        let files = publish_dual_file(&root.path().join("dual"));
        let store = new_store(root.path());
        registered(&store, &["dual"]);
        let key = store.capture_chat_key("dual").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        appended(&store, "dual", 200);
        drop(pin);
        let sealed_before = sealed_blocks(&files.v4());
        let mut steps = 0;
        while store.maintain_if_idle(&key).await.unwrap() {
            steps += 1;
            assert!(steps < 1_000, "maintenance did not converge");
        }
        store.close_for_test().await.unwrap();
        assert!(sealed_blocks(&files.v4()) > sealed_before);

        let (store, migration) = restart_and_migrate(root.path(), "dual").await;
        assert!(!files.legacy().exists());
        migration.close().await;
        store.close_for_test().await.unwrap();
        let migrated = v4_rows(&files.v4());
        assert_eq!(&migrated[..rows.len()], &rows[..]);
        assert_eq!(migrated.len(), rows.len() + 200);
    })
    .await;
}

#[tokio::test]
async fn recovery_retires_the_source_only_if_managed_cold_open_accepts_the_replacement() {
    run_local(async {
        for (replaced, corrupt) in [(false, false), (false, true), (true, true), (true, false)] {
            let root = tempfile::tempdir().unwrap();
            let rows = vec![assistant("legacy row"); crate::blocks::BLOCK_MAX_ROWS];
            let legacy = write_legacy(root.path(), "dual", "dual-view", &rows);
            let files = publish_dual_file(&root.path().join("dual"));
            if replaced {
                replace_current_view(&files.v4());
            }
            let store = new_store(root.path());
            registered(&store, &["dual"]);
            let key = store.capture_chat_key("dual").unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            let blocks_to_append = if replaced { 2 } else { 1 };
            appended(
                &store,
                "dual",
                blocks_to_append * crate::blocks::BLOCK_MAX_ROWS,
            );
            drop(pin);
            let mut steps = 0;
            while store.maintain_if_idle(&key).await.unwrap() {
                steps += 1;
                assert!(steps < 1_000, "maintenance did not converge");
            }
            store.close_for_test().await.unwrap();
            assert_eq!(sealed_blocks(&files.v4()), 2);
            if corrupt {
                let db = Connection::open(files.v4()).unwrap();
                assert_eq!(
                    db.execute(
                        "UPDATE transcript_blocks SET end_ordinal = end_ordinal - 1
                     WHERE end_ordinal = ?",
                        [i64::try_from(2 * crate::blocks::BLOCK_MAX_ROWS).unwrap()],
                    )
                    .unwrap(),
                    1
                );
                let quick_check: String = db
                    .query_row("PRAGMA quick_check", [], |row| row.get(0))
                    .unwrap();
                assert_eq!(quick_check, "ok");
                db.close().unwrap();
            }

            let (store, migration) = restart_and_migrate(root.path(), "dual").await;
            let key = store.capture_chat_key("dual").unwrap();
            let opened = store.probe_existing_pinned(&key).await;
            assert_eq!(
                opened.is_err(),
                corrupt,
                "replaced: {replaced}, corrupt: {corrupt}"
            );
            assert_eq!(legacy.exists(), opened.is_err());
            if let Ok(pin) = opened {
                let pin = pin.unwrap();
                assert_eq!(
                    store.ledger_format_for_pin(&key, &pin).unwrap(),
                    LedgerFormat::V4
                );
                assert_eq!(
                    store.current_rows("dual").unwrap().len(),
                    2 * crate::blocks::BLOCK_MAX_ROWS
                );
            }
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}
