use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use garcon_contract::{
    chat_types::{UserMessage, parse_chat_message},
    preambles::PendingPreambleBoundary,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::{
    builder::{BuildRequest, BuiltLedger, LegacyLedgerBuilder, MigrationBuilder},
    control::BuildControl,
    failure::{FailureKind, MigrationFailure},
    files::{ChatFiles, create_exclusive},
    prepare::{PreparedSource, prepare_source},
    verifier::{IndependentVerifier, MigrationVerifier},
    *,
};
use crate::{
    codec::StoredLedgerRow,
    connection_setup::create_legacy_schema,
    contracts::{LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome},
    directories::{LEGACY_LEDGER_FILENAME, LedgerFormat, V4_LEDGER_FILENAME},
    errors::LedgerError,
    input_submission::input_detail,
    ledger_v4::{
        ViewRows,
        test_support::{AT, ended, insert_legacy_rows as insert_rows, notice, session, ticket},
    },
    legacy_reader::LegacyLedgerReader,
    store::{TranscriptLedgerStore, TranscriptLedgerStoreOptions, WritablePinError},
};

pub(super) const WAIT: Duration = Duration::from_secs(20);

#[test]
fn migration_digests_keep_lowercase_hex_with_leading_zeroes() {
    let row = StoredLedgerRow {
        view_id: "digest-view".into(),
        ordinal: garcon_js::Number(1.0),
        kind: "notice".into(),
        at: AT.into(),
        client_message_id: None,
        payload_json: r#"{"providerMeta":null,"value":{"message":"synthetic 29","detail":{}}}"#
            .into(),
    };
    let mut digest = super::digest::RowDigest::new();
    digest.add(&row, None).unwrap();
    assert_eq!(
        digest.finish(),
        "007d07641e6a0703b88df9cf2436d9e82bc26fa24cd02d79d80f1b41e8c73127"
    );

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic");
    std::fs::write(&path, b"synthetic 84").unwrap();
    assert_eq!(
        super::files::sha256_file_unpaced(&path, &BuildControl::new(100)).unwrap(),
        "0026775cc4145ea9fd5d052b37f5cc3cd2bd6c5877a7163a6eeed79c65e67ca0"
    );
}

#[derive(Default)]
pub(crate) struct CutoverGate {
    reached: Rc<tokio::sync::Notify>,
    pub release: Rc<tokio::sync::Notify>,
}

impl CutoverGate {
    pub(crate) fn hook(&self) -> CustodyGate {
        let (reached, release) = (self.reached.clone(), self.release.clone());
        Rc::new(move |_, phase| {
            let (reached, release) = (reached.clone(), release.clone());
            Box::pin(async move {
                if phase == CustodyPhase::Cutover {
                    reached.notify_one();
                    release.notified().await;
                }
            })
        })
    }

    pub(crate) async fn wait_reached(&self) {
        tokio::time::timeout(WAIT, self.reached.notified())
            .await
            .expect("the migration never reached its cutover");
    }
}

pub(super) fn provider(message: Value) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: Some(json!({"synthetic": 1e21, "fraction": 1e-7}).into()),
        data: LedgerRowData::ProviderRow {
            message: parse_chat_message(&message).unwrap().unwrap(),
        },
    }
}

pub(super) fn assistant(content: &str) -> LedgerRowDraft {
    provider(json!({"type": "assistant-message", "timestamp": AT, "content": content}))
}

pub(super) fn input(
    client_message_id: Option<&str>,
    boundary: Option<PendingPreambleBoundary>,
) -> LedgerRowDraft {
    let mut detail = input_detail(
        UserMessage {
            timestamp: AT.into(),
            content: "synthetic \u{1f642} input \u{754c}".into(),
            images: None,
            metadata: None,
            presentation: None,
        },
        Vec::new(),
        client_message_id.map(str::to_owned),
        false,
    );
    detail.preamble_boundary = boundary;
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput { detail },
    }
}

pub(super) fn transcript(view: &str, tail: usize) -> Vec<LedgerRowDraft> {
    let mut rows = vec![
        notice(json!({"type": "chat-id-request"})),
        session("first"),
        input(
            Some("c1"),
            Some(PendingPreambleBoundary::NewChat {
                ownership_epoch: "e1".into(),
            }),
        ),
        assistant("reply"),
        ended(RunOutcome::Finished, RunOrigin::Provider),
        ticket(view, json!(3)),
        ticket("other-view", json!(3)),
        input(
            Some("c2"),
            Some(PendingPreambleBoundary::SelectionChange {
                ownership_epoch: "e1".into(),
                selection_revision: 4,
            }),
        ),
        provider(json!({"type": "user-message", "timestamp": AT, "content": "native"})),
        ended(RunOutcome::Interrupted, RunOrigin::Core),
        session("second"),
        notice(json!({"type": "agent-start-outcome", "nativeResultInput": true})),
        input(None, None),
        ended(RunOutcome::Failed, RunOrigin::Provider),
        input(
            Some("c3"),
            Some(PendingPreambleBoundary::Fork {
                ownership_epoch: "e2".into(),
            }),
        ),
    ];
    for index in 0..tail {
        rows.push(assistant(&"\u{754c}x".repeat(index * 97 % 1500)));
    }
    rows.push(assistant(&"y".repeat(600 * 1024)));
    rows.push(ended(RunOutcome::Finished, RunOrigin::Core));
    rows
}

pub(super) fn write_legacy(
    root: &Path,
    chat: &str,
    view: &str,
    rows: &[LedgerRowDraft],
) -> PathBuf {
    let directory = root.join(chat);
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(LEGACY_LEDGER_FILENAME);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    create_legacy_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES (?, 'current', ?, 1)",
        params![view, AT],
    )
    .unwrap();
    insert_rows(&db, view, 1, rows);
    db.close().unwrap();
    path
}

pub(super) fn legacy_rows(path: &Path) -> Vec<StoredLedgerRow> {
    let mut reader = LegacyLedgerReader::open(path).unwrap().unwrap();
    let mut rows = Vec::new();
    while let Some(page) = reader.next_page().unwrap() {
        rows.extend(page);
    }
    reader.close().unwrap();
    rows
}

pub(crate) fn v4_rows(path: &Path) -> Vec<StoredLedgerRow> {
    let db = crate::connection_setup::open_read_only(path).unwrap();
    let view: String = db
        .query_row(
            "SELECT view_id FROM transcript_views WHERE status = 'current'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut rows = Vec::new();
    ViewRows::open(&db, &view)
        .unwrap()
        .unwrap()
        .ascending(0, u64::MAX, &mut |row| {
            rows.push(row);
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .unwrap();
    drop(db);
    rows
}

pub(super) fn ledger_files(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            !name.ends_with("-shm")
                && (!name.ends_with("-wal") || entry.metadata().unwrap().len() > 0)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_only_ledger_and_sidecars(directory: &Path, ledger: &str) {
    let allowed = [
        ledger.to_owned(),
        format!("{ledger}-wal"),
        format!("{ledger}-shm"),
    ];
    assert!(directory.join(ledger).is_file());
    for entry in std::fs::read_dir(directory).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(allowed.contains(&name), "unexpected ledger entry: {name}");
    }
}

pub(super) fn new_store(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions::default(),
        )
        .unwrap(),
    )
}

pub(super) fn quick_options() -> LedgerMigrationOptions {
    LedgerMigrationOptions {
        startup_delay: Duration::ZERO,
        duty_cycle_percent: 100,
        live_turn_backoff: Duration::from_millis(5),
        busy_backoff: Duration::from_millis(5),
        low_disk_pause: Duration::from_millis(20),
        now: Rc::new(|| AT.into()),
        ..Default::default()
    }
}

pub(super) async fn until(what: &str, condition: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

pub(super) async fn run_local<F: Future<Output = ()>>(future: F) {
    tokio::task::LocalSet::new().run_until(future).await;
}

#[derive(Default)]
pub(super) struct Recorder {
    built: Mutex<Vec<String>>,
}

impl MigrationBuilder for Recorder {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        self.built.lock().unwrap().push(request.chat_id.clone());
        LegacyLedgerBuilder.build(request, control)
    }
}

impl Recorder {
    pub(super) fn built(&self) -> Vec<String> {
        self.built.lock().unwrap().clone()
    }
}

pub(super) fn registered(store: &Rc<TranscriptLedgerStore>, chats: &[&str]) {
    for chat in chats {
        store.register_chat_key(chat).unwrap();
    }
}

#[tokio::test]
async fn no_legacy_ledgers_never_start_the_worker() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let store = new_store(root.path());
        let pin = store.pin_chat_for_test("modern").await.unwrap();
        drop(pin);
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("the scan", || migration.is_idle()).await;
        assert_eq!(migration.worker_starts(), 0);
        assert_eq!(migration.progress().total, 0);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn migrates_every_legacy_ledger_largest_first_and_stops_the_worker() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let mut expected = Vec::new();
        for (chat, tail) in [("small", 2), ("large", 400), ("medium", 60)] {
            let path = write_legacy(
                root.path(),
                chat,
                &format!("{chat}-view"),
                &transcript(&format!("{chat}-view"), tail),
            );
            expected.push((chat, legacy_rows(&path)));
        }
        let store = new_store(root.path());
        registered(&store, &["small", "large", "medium"]);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert_eq!(recorder.built(), ["large", "medium", "small"]);
        let progress = migration.progress();
        assert_eq!(
            (progress.total, progress.migrated, progress.failed),
            (3, 3, 0)
        );
        assert!(progress.freed_bytes > 0);
        assert_eq!(migration.worker_starts(), 1);
        assert!(!migration.is_worker_running());
        for (chat, rows) in expected {
            let directory = root.path().join(chat);
            assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME], "{chat}");
            assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows, "{chat}");
            let key = store.capture_chat_key(chat).unwrap();
            let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            assert_eq!(
                store.ledger_format_for_pin(&key, &pin).unwrap(),
                LedgerFormat::V4
            );
        }
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn uncheckpointed_wal_frames_are_recovered_before_migration() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let source = write_legacy(
            staging.path(),
            "walled",
            "walled-view",
            &transcript("walled-view", 5),
        );
        let base = legacy_rows(&source).len() as u64;
        let writer = Connection::open(&source).unwrap();
        writer
            .execute_batch("PRAGMA wal_autocheckpoint = 0")
            .unwrap();
        insert_rows(
            &writer,
            "walled-view",
            base + 1,
            &[assistant("only in the WAL"), input(Some("wal-input"), None)],
        );
        let directory = root.path().join("walled");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::copy(&source, directory.join(LEGACY_LEDGER_FILENAME)).unwrap();
        let wal = files::sidecar(&source, "-wal");
        assert!(std::fs::metadata(&wal).unwrap().len() > 0);
        std::fs::copy(
            &wal,
            files::sidecar(&directory.join(LEGACY_LEDGER_FILENAME), "-wal"),
        )
        .unwrap();
        drop(writer);

        let store = new_store(root.path());
        registered(&store, &["walled"]);
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("migration", || migration.is_idle()).await;
        assert_eq!(migration.progress().migrated, 1);
        assert_only_ledger_and_sidecars(&directory, V4_LEDGER_FILENAME);
        let rows = v4_rows(&directory.join(V4_LEDGER_FILENAME));
        assert_eq!(rows.len() as u64, base + 2);
        assert_eq!(rows, legacy_rows(&source));
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn prepare_upgrades_both_legacy_schemas_with_commits_in_the_wal() {
    run_local(async {
        for version in [1, 2] {
            let root = tempfile::tempdir().unwrap();
            let path = write_legacy(
                root.path(),
                "older",
                "older-view",
                &transcript("older-view", 3),
            );
            let db = Connection::open(&path).unwrap();
            db.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .unwrap();
            db.execute_batch("DROP INDEX transcript_session_rows")
                .unwrap();
            if version == 1 {
                db.execute_batch("DROP INDEX transcript_ticket_outcome_correlation")
                    .unwrap();
            }
            db.pragma_update(None, "user_version", version).unwrap();
            let preceding = legacy_rows(&path).len() as u64;
            insert_rows(
                &db,
                "older-view",
                preceding + 1,
                &[session("wal-only"), ticket("older-view", json!(7))],
            );
            db.close().unwrap();
            let rows = legacy_rows(&path);
            assert!(std::fs::metadata(files::wal(&path)).unwrap().len() > 0);
            let store = new_store(root.path());
            registered(&store, &["older"]);
            let migration = LedgerMigration::start(&store, Default::default(), quick_options());
            until("migration", || migration.is_idle()).await;
            assert_eq!(migration.progress().migrated, 1);
            assert_only_ledger_and_sidecars(&root.path().join("older"), V4_LEDGER_FILENAME);
            assert_eq!(
                v4_rows(&root.path().join("older").join(V4_LEDGER_FILENAME)),
                rows
            );
            let pin = store.pin_chat_for_test("older").await.unwrap();
            let view = store.current_view("older").unwrap().unwrap();
            assert_eq!(
                store.current_session("older").unwrap().unwrap().ordinal,
                preceding + 1
            );
            assert_eq!(
                store
                    .ticket_outcome_ordinal("older", &view.view_id, 7)
                    .unwrap(),
                Some(preceding + 2)
            );
            drop(pin);
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn a_held_legacy_reader_prevents_migration_until_all_wal_frames_can_be_checkpointed() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(root.path(), "held", "view", &[assistant("first")]);
        let files = ChatFiles::new(root.path().join("held"));
        let reader = crate::connection_setup::open_read_only(&path).unwrap();
        let pin = reader.unchecked_transaction().unwrap();
        assert_eq!(
            pin.query_row("SELECT COUNT(*) FROM transcript_rows", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        let writer = Connection::open(&path).unwrap();
        writer
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            )
            .unwrap();
        insert_rows(&writer, "view", 2, &[assistant("committed after reader")]);
        let wal = files::wal(&path);
        let committed_wal = std::fs::read(&wal).unwrap();
        assert!(!committed_wal.is_empty());
        let expected = legacy_rows(&path);
        assert_eq!(expected.len(), 2);
        let failure =
            prepare_source(&files, &BuildControl::new(100), &files::fsync_directory).unwrap_err();
        assert_eq!(failure.kind, FailureKind::Transient);
        assert_eq!(
            failure.message,
            "Transcript ledger checkpoint did not complete"
        );
        assert_only_ledger_and_sidecars(&files.directory, LEGACY_LEDGER_FILENAME);
        assert_eq!(std::fs::read(&wal).unwrap(), committed_wal);
        assert_eq!(legacy_rows(&path), expected);
        pin.commit().unwrap();
        drop(reader);
        writer.close().unwrap();
        assert_eq!(std::fs::read(&wal).unwrap(), committed_wal);
        let (store, migration) = restart_and_migrate(root.path(), "held").await;
        assert_eq!(migration.progress().migrated, 1);
        assert_only_ledger_and_sidecars(&files.directory, V4_LEDGER_FILENAME);
        assert_eq!(v4_rows(&files.v4()), expected);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_hot_legacy_journal_recovers_before_the_first_read_and_on_demand_write() {
    run_local(async {
        let source = tempfile::tempdir().unwrap();
        let path = write_legacy(source.path(), "source", "view", &[assistant("committed")]);
        let expected = legacy_rows(&path);
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = DELETE;
             DROP INDEX transcript_session_rows;
             PRAGMA user_version = 2;
             BEGIN IMMEDIATE;
             DELETE FROM transcript_rows;",
            )
            .unwrap();
        writer.cache_flush().unwrap();
        let root = tempfile::tempdir().unwrap();
        let files = ChatFiles::new(root.path().join("hot"));
        std::fs::create_dir(&files.directory).unwrap();
        for suffix in ["", "-journal"] {
            std::fs::copy(
                files::sidecar(&path, suffix),
                files::sidecar(&files.legacy(), suffix),
            )
            .unwrap();
        }
        writer.execute_batch("ROLLBACK").unwrap();
        let probe = crate::connection_setup::open_read_only(&files.legacy()).unwrap();
        let error = probe
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap_err();
        assert_eq!(
            error.sqlite_error().unwrap().extended_code,
            rusqlite::ffi::SQLITE_READONLY_ROLLBACK
        );
        probe.close().unwrap();
        let store = new_store(root.path());
        registered(&store, &["hot"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                ..quick_options()
            },
        );
        let key = store.capture_chat_key("hot").unwrap();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        let view = store.current_view("hot").unwrap().unwrap();
        assert_eq!(
            store
                .page("hot", &view.view_id, 10, None)
                .unwrap()
                .rows
                .len(),
            1
        );
        assert!(!files.v4().exists());
        drop(pin);
        let pin = store
            .probe_existing_writable_pinned(&key)
            .await
            .unwrap()
            .unwrap();
        store
            .append("hot", &view.view_id, &[assistant("next")])
            .unwrap();
        drop(pin);
        migration.close().await;
        store.close_for_test().await.unwrap();
        assert_only_ledger_and_sidecars(&files.directory, V4_LEDGER_FILENAME);
        let rows = v4_rows(&files.v4());
        assert_eq!(&rows[..1], &expected);
        assert_eq!(rows.len(), 2);
        assert!(rows[1].payload_json.contains("next"));
    })
    .await;
}

#[tokio::test]
async fn a_rollback_journal_legacy_ledger_migrates_without_switching_it_to_wal() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "journal",
            "journal-view",
            &transcript("journal-view", 4),
        );
        let db = Connection::open(&path).unwrap();
        let mode: String = db
            .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        db.close().unwrap();
        let header = std::fs::read(&path).unwrap();
        assert_eq!((header[18], header[19]), (1, 1));
        let rows = legacy_rows(&path);
        assert_eq!(std::fs::read(&path).unwrap()[18..20], [1, 1]);
        let store = new_store(root.path());
        registered(&store, &["journal"]);
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("migration", || migration.is_idle()).await;
        assert_eq!(migration.progress().migrated, 1);
        let directory = root.path().join("journal");
        assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
        assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

pub(super) fn build_request(directory: &Path) -> BuildRequest {
    let files = ChatFiles::new(directory);
    let control = BuildControl::new(100);
    let PreparedSource::Ready { generation, .. } =
        prepare_source(&files, &control, &super::files::fsync_directory).unwrap()
    else {
        panic!("the legacy ledger was not ready to migrate");
    };
    let temporary = files.new_temporary();
    create_exclusive(&temporary).unwrap();
    BuildRequest {
        chat_id: "crash".into(),
        temporary,
        files,
        source: generation,
        migrated_at: AT.into(),
        synchronous: Default::default(),
    }
}

pub(super) fn build_temporary(directory: &Path) -> (ChatFiles, PathBuf) {
    let request = build_request(directory);
    let control = BuildControl::new(100);
    let built = LegacyLedgerBuilder.build(&request, &control).unwrap();
    IndependentVerifier
        .verify(&request, &built, &control)
        .unwrap();
    (request.files, request.temporary)
}

pub(super) fn publish_dual_file(directory: &Path) -> ChatFiles {
    let (files, temporary) = build_temporary(directory);
    std::fs::hard_link(&temporary, files.v4()).unwrap();
    std::fs::remove_file(&temporary).unwrap();
    files
}

pub(super) async fn restart_and_migrate(
    root: &Path,
    chat: &str,
) -> (Rc<TranscriptLedgerStore>, Rc<LedgerMigration>) {
    let store = new_store(root);
    registered(&store, &[chat]);
    let migration = LedgerMigration::start(&store, Default::default(), quick_options());
    until("recovery", || migration.is_idle()).await;
    (store, migration)
}

#[tokio::test]
async fn a_crash_before_rename_sweeps_the_temporary_and_keeps_the_legacy_ledger_readable() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "crash",
            "crash-view",
            &transcript("crash-view", 20),
        );
        let rows = legacy_rows(&path);
        let (_files, temporary) = build_temporary(&root.path().join("crash"));
        assert!(temporary.is_file());
        let store = new_store(root.path());
        registered(&store, &["crash"]);
        let key = store.capture_chat_key("crash").unwrap();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::Legacy
        );
        assert_eq!(store.current_rows("crash").unwrap().len(), rows.len());
        drop(pin);
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("migration", || migration.is_idle()).await;
        assert!(!temporary.exists());
        assert_eq!(
            ledger_files(&root.path().join("crash")),
            [V4_LEDGER_FILENAME]
        );
        assert_eq!(
            v4_rows(&root.path().join("crash").join(V4_LEDGER_FILENAME)),
            rows
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_crash_after_link_recovers_and_removes_the_legacy_and_temporary_names() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "crash",
            "crash-view",
            &transcript("crash-view", 20),
        );
        let rows = legacy_rows(&path);
        let (files, temporary) = build_temporary(&root.path().join("crash"));
        std::fs::hard_link(&temporary, files.v4()).unwrap();
        let store = new_store(root.path());
        registered(&store, &["crash"]);
        let key = store.capture_chat_key("crash").unwrap();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::V4
        );
        drop(pin);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        until("recovery", || migration.is_idle()).await;
        assert!(recorder.built().is_empty());
        assert!(!temporary.exists());
        assert_eq!(ledger_files(&files.directory), [V4_LEDGER_FILENAME]);
        assert_eq!(v4_rows(&files.v4()), rows);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_dual_file_state_with_a_mismatched_receipt_keeps_both_ledgers() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "crash",
            "crash-view",
            &transcript("crash-view", 4),
        );
        let (files, temporary) = build_temporary(&root.path().join("crash"));
        std::fs::rename(&temporary, files.v4()).unwrap();
        let db = Connection::open(&path).unwrap();
        insert_rows(
            &db,
            "crash-view",
            legacy_rows(&path).len() as u64 + 1,
            &[assistant("later")],
        );
        db.close().unwrap();
        let (store, migration) = restart_and_migrate(root.path(), "crash").await;
        assert_eq!(
            ledger_files(&files.directory),
            [V4_LEDGER_FILENAME, LEGACY_LEDGER_FILENAME]
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[cfg(windows)]
#[tokio::test]
async fn read_only_windows_dual_file_recovery_retires_the_legacy_file_and_sidecars() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "crash",
            "crash-view",
            &transcript("crash-view", 4),
        );
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode = DELETE").unwrap();
        db.close().unwrap();
        let expected = legacy_rows(&path);
        let files = publish_dual_file(&root.path().join("crash"));
        let sidecars = files::sqlite_sidecars(&path);
        for sidecar in &sidecars {
            std::fs::write(sidecar, []).unwrap();
        }
        for file in std::iter::once(&path).chain(&sidecars) {
            let mut permissions = std::fs::metadata(file).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(file, permissions).unwrap();
        }

        let store = new_store(root.path());
        registered(&store, &["crash"]);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        until("recovery", || migration.is_idle()).await;
        assert!(recorder.built().is_empty());
        for file in std::iter::once(&path).chain(&sidecars) {
            assert!(!file.exists(), "{} survived recovery", file.display());
        }
        assert_eq!(v4_rows(&files.v4()), expected);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_zero_byte_placeholder_is_replaced_and_a_broken_published_ledger_is_kept() {
    run_local(async {
        for (placeholder, kept) in [
            (&b""[..], false),
            (b"not a sqlite database at all, just synthetic bytes", true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let path = write_legacy(
                root.path(),
                "crash",
                "crash-view",
                &transcript("crash-view", 4),
            );
            let rows = legacy_rows(&path);
            let legacy_bytes = std::fs::read(&path).unwrap();
            let directory = root.path().join("crash");
            std::fs::write(directory.join(V4_LEDGER_FILENAME), placeholder).unwrap();
            let (store, migration) = restart_and_migrate(root.path(), "crash").await;
            if kept {
                assert_eq!(
                    ledger_files(&directory),
                    [V4_LEDGER_FILENAME, LEGACY_LEDGER_FILENAME]
                );
                assert_eq!(
                    std::fs::read(directory.join(V4_LEDGER_FILENAME)).unwrap(),
                    placeholder
                );
                assert_eq!(std::fs::read(&path).unwrap(), legacy_bytes);
            } else {
                assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
                assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows);
            }
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

struct Tampering;

impl MigrationBuilder for Tampering {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        let db = Connection::open(&request.temporary).unwrap();
        let changed = db
            .execute(
                "UPDATE transcript_rows SET at = '2026-12-01T00:00:00.001Z'
                 WHERE id = (SELECT max(id) FROM transcript_rows)",
                [],
            )
            .unwrap();
        assert_eq!(changed, 1);
        db.close().unwrap();
        Ok(built)
    }
}

#[tokio::test]
async fn a_parity_mismatch_halts_all_migration_and_leaves_every_legacy_file_untouched() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let mut before = Vec::new();
        for (chat, tail) in [("first", 300), ("second", 2)] {
            let path = write_legacy(
                root.path(),
                chat,
                &format!("{chat}-view"),
                &transcript(&format!("{chat}-view"), tail),
            );
            before.push((chat, std::fs::read(&path).unwrap()));
        }
        let recovery = write_legacy(
            root.path(),
            "recovery",
            "recovery-view",
            &[assistant("retained")],
        );
        let recovery_files = publish_dual_file(&root.path().join("recovery"));
        let recovery_before = std::fs::read(&recovery).unwrap();
        let published_before = std::fs::read(recovery_files.v4()).unwrap();
        let store = new_store(root.path());
        registered(&store, &["first", "second", "recovery"]);
        let recovery_waited = Rc::new(std::cell::Cell::new(false));
        let migration = LedgerMigration::start(
            &store,
            LedgerMigrationPorts {
                chat_busy: Rc::new({
                    let recovery_waited = recovery_waited.clone();
                    move |chat| {
                        if chat == "recovery" {
                            recovery_waited.set(true);
                            return true;
                        }
                        false
                    }
                }),
                ..Default::default()
            },
            LedgerMigrationOptions {
                builder: Arc::new(Tampering),
                ..quick_options()
            },
        );
        until("the halt", || migration.is_halted() && migration.is_idle()).await;
        assert!(recovery_waited.get());
        for (chat, bytes) in before {
            let directory = root.path().join(chat);
            assert_eq!(ledger_files(&directory), [LEGACY_LEDGER_FILENAME], "{chat}");
            assert_eq!(
                std::fs::read(directory.join(LEGACY_LEDGER_FILENAME)).unwrap(),
                bytes
            );
        }
        assert_eq!(std::fs::read(&recovery).unwrap(), recovery_before);
        assert_eq!(
            std::fs::read(recovery_files.v4()).unwrap(),
            published_before
        );
        let progress = migration.progress();
        assert_eq!(
            (
                progress.total,
                progress.migrated,
                progress.skipped,
                progress.failed
            ),
            (2, 0, 1, 1)
        );
        assert!(!progress.announced);
        let key = store.capture_chat_key("second").unwrap();
        let Err(WritablePinError::LegacyUpgrade(refused)) = store.ensure_open_pinned(&key).await
        else {
            panic!("a ledger whose migration failed must refuse a writer as unupgraded");
        };
        let domain = garcon_base::domain_error::as_domain_error(refused.as_ref()).unwrap();
        assert_eq!((domain.status, domain.retryable), (422, false));
        assert_eq!(
            domain.code,
            garcon_contract::error_codes::ErrorCode::TRANSCRIPT_UNAVAILABLE
        );
        assert!(matches!(
            refused.source().and_then(|cause| cause.downcast_ref()),
            Some(LedgerError::LegacyLedgerReadOnly { .. })
        ));
        assert_eq!(migration.worker_starts(), 1);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_corrupt_legacy_ledger_is_skipped_once_and_the_rest_still_migrate() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let corrupt = write_legacy(
            root.path(),
            "corrupt",
            "corrupt-view",
            &transcript("corrupt-view", 3),
        );
        let db = Connection::open(&corrupt).unwrap();
        db.execute(
            "UPDATE transcript_rows SET payload_json = '{\"value\": [' WHERE ordinal = 4",
            [],
        )
        .unwrap();
        db.close().unwrap();
        let corrupt_bytes = std::fs::read(&corrupt).unwrap();
        write_legacy(
            root.path(),
            "healthy",
            "healthy-view",
            &transcript("healthy-view", 3),
        );
        let store = new_store(root.path());
        registered(&store, &["corrupt", "healthy"]);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        assert_eq!(
            recorder
                .built()
                .iter()
                .filter(|chat| *chat == "corrupt")
                .count(),
            1
        );
        let progress = migration.progress();
        assert_eq!((progress.migrated, progress.failed), (1, 1));
        assert_eq!(
            ledger_files(&root.path().join("corrupt")),
            [LEGACY_LEDGER_FILENAME]
        );
        assert_eq!(std::fs::read(&corrupt).unwrap(), corrupt_bytes);
        assert_eq!(
            ledger_files(&root.path().join("healthy")),
            [V4_LEDGER_FILENAME]
        );
        assert!(!migration.is_halted());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_empty_legacy_ledger_migrates_through_the_same_publication() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let db = Connection::open(empty.join(LEGACY_LEDGER_FILENAME)).unwrap();
        db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
        create_legacy_schema(&db).unwrap();
        db.close().unwrap();
        let orphaned = write_legacy(
            root.path(),
            "orphaned",
            "orphaned-view",
            &[assistant("staged")],
        );
        let db = Connection::open(&orphaned).unwrap();
        db.execute("UPDATE transcript_views SET status = 'staging'", [])
            .unwrap();
        db.close().unwrap();
        let store = new_store(root.path());
        registered(&store, &["empty", "orphaned"]);
        let migration = LedgerMigration::start(&store, Default::default(), quick_options());
        until("migration", || migration.is_idle()).await;
        assert_eq!(migration.progress().migrated, 2);
        for chat in ["empty", "orphaned"] {
            let directory = root.path().join(chat);
            assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME], "{chat}");
            let db = Connection::open(directory.join(V4_LEDGER_FILENAME)).unwrap();
            let views: i64 = db
                .query_row("SELECT count(*) FROM transcript_views", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(views, 0, "{chat}");
            drop(db);
            let key = store.capture_chat_key(chat).unwrap();
            let pin = store.ensure_open_pinned(&key).await.unwrap();
            assert_eq!(
                store.ledger_format_for_pin(&key, &pin).unwrap(),
                LedgerFormat::V4
            );
            drop(pin);
        }
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn low_disk_headroom_pauses_without_touching_the_legacy_ledger() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "tight",
            "tight-view",
            &transcript("tight-view", 3),
        );
        let bytes = std::fs::read(&path).unwrap();
        let space = Arc::new(AtomicU64::new(1024));
        let store = new_store(root.path());
        registered(&store, &["tight"]);
        let probe = space.clone();
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                free_space: Arc::new(move |_| Ok(probe.load(Ordering::Acquire))),
                low_disk_pause: Duration::from_millis(200),
                ..quick_options()
            },
        );
        until("the pause", || {
            migration.is_paused() && !migration.is_worker_running()
        })
        .await;
        assert_eq!(
            ledger_files(&root.path().join("tight")),
            [LEGACY_LEDGER_FILENAME]
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let key = store.capture_chat_key("tight").unwrap();
        assert!(store.ensure_open_pinned(&key).await.is_err());
        assert_eq!(
            ledger_files(&root.path().join("tight")),
            [LEGACY_LEDGER_FILENAME]
        );
        space.store(u64::MAX, Ordering::Release);
        until("migration", || migration.is_idle()).await;
        assert_eq!(
            ledger_files(&root.path().join("tight")),
            [V4_LEDGER_FILENAME]
        );
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_mutating_open_migrates_on_demand_before_the_startup_scan() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "ondemand",
            "ondemand-view",
            &transcript("ondemand-view", 10),
        );
        let rows = legacy_rows(&path);
        let store = new_store(root.path());
        registered(&store, &["ondemand", "later"]);
        write_legacy(
            root.path(),
            "later",
            "later-view",
            &transcript("later-view", 1),
        );
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                startup_delay: Duration::from_secs(3600),
                ..quick_options()
            },
        );
        let key = store.capture_chat_key("ondemand").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::V4
        );
        let view = store.current_view("ondemand").unwrap().unwrap();
        let added = store
            .append("ondemand", &view.view_id, &[assistant("after migration")])
            .unwrap();
        assert_eq!(added[0].ordinal, rows.len() as u64 + 1);
        drop(pin);
        let directory = root.path().join("ondemand");
        assert!(directory.join(V4_LEDGER_FILENAME).is_file());
        assert!(!directory.join(LEGACY_LEDGER_FILENAME).exists());
        assert_eq!(
            ledger_files(&root.path().join("later")),
            [LEGACY_LEDGER_FILENAME]
        );
        assert_eq!(migration.progress().migrated, 1);
        migration.close().await;
        store.close_for_test().await.unwrap();
        assert_eq!(
            &v4_rows(&directory.join(V4_LEDGER_FILENAME))[..rows.len()],
            &rows[..]
        );
    })
    .await;
}

struct Stalling {
    started: Arc<AtomicBool>,
}

impl MigrationBuilder for Stalling {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        assert!(request.temporary.is_file());
        self.started.store(true, Ordering::Release);
        while !control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(MigrationFailure::cancelled())
    }
}

#[tokio::test]
async fn deleting_a_chat_cancels_its_build_before_the_directory_moves_to_trash() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "doomed",
            "doomed-view",
            &transcript("doomed-view", 3),
        );
        let store = new_store(root.path());
        registered(&store, &["doomed"]);
        let started = Arc::new(AtomicBool::new(false));
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: Arc::new(Stalling {
                    started: started.clone(),
                }),
                ..quick_options()
            },
        );
        until("the build", || started.load(Ordering::Acquire)).await;
        let began = Instant::now();
        tokio::time::timeout(WAIT, store.delete_chat_for_test("doomed"))
            .await
            .unwrap()
            .unwrap();
        assert!(began.elapsed() < Duration::from_secs(2));
        assert!(!root.path().join("doomed").exists());
        until("migration", || migration.is_idle()).await;
        assert!(!root.path().join("doomed").exists());
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn close_cancels_a_large_paced_build_promptly_and_joins_the_worker() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "huge",
            "huge-view",
            &transcript("huge-view", 6_000),
        );
        let bytes = std::fs::read(&path).unwrap();
        let store = new_store(root.path());
        registered(&store, &["huge"]);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                duty_cycle_percent: 5,
                ..quick_options()
            },
        );
        let directory = root.path().join("huge");
        until("the build", || {
            ChatFiles::new(&directory)
                .generated_temporary_files()
                .is_ok_and(|found| !found.is_empty())
        })
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let began = Instant::now();
        migration.close().await;
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
        assert!(!migration.is_worker_running());
        assert_eq!(ledger_files(&directory), [LEGACY_LEDGER_FILENAME]);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        store.close_for_test().await.unwrap();
    })
    .await;
}

struct Touching {
    always: bool,
    touched: AtomicBool,
}

impl MigrationBuilder for Touching {
    fn build(
        &self,
        request: &BuildRequest,
        control: &BuildControl,
    ) -> Result<BuiltLedger, MigrationFailure> {
        let built = LegacyLedgerBuilder.build(request, control)?;
        if self.always || !self.touched.swap(true, Ordering::AcqRel) {
            let db = Connection::open(request.files.legacy()).unwrap();
            db.execute_batch(
                "PRAGMA user_version = 3; CREATE TABLE IF NOT EXISTS synthetic_touch(id INTEGER)",
            )
            .unwrap();
            db.close().unwrap();
        }
        Ok(built)
    }
}

#[tokio::test]
async fn a_changed_source_is_retried_once_and_never_loops() {
    run_local(async {
        for always in [false, true] {
            let root = tempfile::tempdir().unwrap();
            write_legacy(
                root.path(),
                "moving",
                "moving-view",
                &transcript("moving-view", 3),
            );
            let store = new_store(root.path());
            registered(&store, &["moving"]);
            let builder = Arc::new(Touching {
                always,
                touched: AtomicBool::new(false),
            });
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    builder: builder.clone(),
                    ..quick_options()
                },
            );
            until("migration", || migration.is_idle()).await;
            let progress = migration.progress();
            let directory = root.path().join("moving");
            if always {
                assert_eq!((progress.migrated, progress.failed), (0, 1));
                assert_eq!(ledger_files(&directory), [LEGACY_LEDGER_FILENAME]);
                assert!(migration.is_exhausted("moving"));
            } else {
                assert_eq!((progress.migrated, progress.failed), (1, 0));
                assert_eq!(ledger_files(&directory), [V4_LEDGER_FILENAME]);
            }
            assert_eq!(migration.worker_starts(), 1);
            migration.close().await;
            store.close_for_test().await.unwrap();
        }
    })
    .await;
}

struct BlockingSidecar;

impl MigrationVerifier for BlockingSidecar {
    fn verify(
        &self,
        request: &BuildRequest,
        built: &BuiltLedger,
        control: &BuildControl,
    ) -> Result<(), MigrationFailure> {
        IndependentVerifier.verify(request, built, control)?;
        let shm = files::sidecar(&request.files.legacy(), "-shm");
        let _ = std::fs::remove_file(&shm);
        std::fs::create_dir_all(shm.join("synthetic")).unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn a_failed_legacy_unlink_leaves_a_writable_dual_file_chat_that_recovery_finishes() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "stuck",
            "stuck-view",
            &transcript("stuck-view", 3),
        );
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE synthetic_padding(data BLOB);
             INSERT INTO synthetic_padding VALUES (zeroblob(4194304));
             DROP TABLE synthetic_padding;",
        )
        .unwrap();
        db.close().unwrap();
        let rows = legacy_rows(&path);
        let store = new_store(root.path());
        registered(&store, &["stuck"]);
        let recorder = Arc::new(Recorder::default());
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                builder: recorder.clone(),
                verifier: Arc::new(BlockingSidecar),
                ..quick_options()
            },
        );
        until("migration", || migration.is_idle()).await;
        let directory = root.path().join("stuck");
        assert_eq!(migration.progress().migrated, 1);
        assert_eq!(migration.progress().freed_bytes, 0);
        assert_eq!(recorder.built(), ["stuck"]);
        assert!(directory.join(LEGACY_LEDGER_FILENAME).is_file());
        assert!(directory.join(V4_LEDGER_FILENAME).is_file());
        let key = store.capture_chat_key("stuck").unwrap();
        let pin = store.ensure_open_pinned(&key).await.unwrap();
        assert_eq!(
            store.ledger_format_for_pin(&key, &pin).unwrap(),
            LedgerFormat::V4
        );
        drop(pin);
        migration.close().await;
        store.close_for_test().await.unwrap();

        std::fs::remove_dir_all(files::sidecar(&path, "-shm")).unwrap();
        let (store, migration) = restart_and_migrate(root.path(), "stuck").await;
        assert!(!directory.join(LEGACY_LEDGER_FILENAME).exists());
        assert!(migration.progress().freed_bytes > 0);
        assert_eq!(v4_rows(&directory.join(V4_LEDGER_FILENAME)), rows);
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn reads_wait_for_the_cutover_and_are_served_from_the_promoted_ledger() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        let path = write_legacy(
            root.path(),
            "racing",
            "racing-view",
            &transcript("racing-view", 3),
        );
        let rows = legacy_rows(&path);
        let store = new_store(root.path());
        registered(&store, &["racing"]);
        let key = store.capture_chat_key("racing").unwrap();
        let gate = CutoverGate::default();
        let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
        let view = store.current_view("racing").unwrap().unwrap();
        drop(pin);
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate.hook()),
                ..quick_options()
            },
        );
        gate.wait_reached().await;
        let reader = {
            let (store, key) = (store.clone(), key.clone());
            let view_id = view.view_id.clone();
            tokio::task::spawn_local(async move {
                let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
                let format = store.ledger_format_for_pin(&key, &pin).unwrap();
                let page = store.page("racing", &view_id, 1000, None).unwrap();
                (format, page.rows.len())
            })
        };
        let writer = {
            let (store, key) = (store.clone(), key.clone());
            let view_id = view.view_id.clone();
            tokio::task::spawn_local(async move {
                let _pin = store.ensure_open_pinned(&key).await.unwrap();
                store
                    .append("racing", &view_id, &[assistant("racing write")])
                    .unwrap()
            })
        };
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(!reader.is_finished());
        assert!(!writer.is_finished());
        assert!(path.exists());
        gate.release.notify_one();
        let (format, read) = tokio::time::timeout(WAIT, reader).await.unwrap().unwrap();
        assert_eq!(format, LedgerFormat::V4);
        assert!(read == rows.len() || read == rows.len() + 1);
        let written = tokio::time::timeout(WAIT, writer).await.unwrap().unwrap();
        assert_eq!(written[0].ordinal, rows.len() as u64 + 1);
        assert!(!path.exists());
        until("migration", || migration.is_idle()).await;
        migration.close().await;
        store.close_for_test().await.unwrap();
        let migrated = v4_rows(&root.path().join("racing").join(V4_LEDGER_FILENAME));
        assert_eq!(&migrated[..rows.len()], &rows[..]);
        assert_eq!(migrated.len(), rows.len() + 1);
    })
    .await;
}

#[tokio::test]
async fn a_delete_during_cutover_waits_and_never_recreates_the_directory() {
    run_local(async {
        let root = tempfile::tempdir().unwrap();
        write_legacy(
            root.path(),
            "gone",
            "gone-view",
            &transcript("gone-view", 3),
        );
        let store = new_store(root.path());
        registered(&store, &["gone"]);
        let gate = CutoverGate::default();
        let migration = LedgerMigration::start(
            &store,
            Default::default(),
            LedgerMigrationOptions {
                before_custody: Some(gate.hook()),
                ..quick_options()
            },
        );
        gate.wait_reached().await;
        let delete = {
            let store = store.clone();
            tokio::task::spawn_local(async move { store.delete_chat_for_test("gone").await })
        };
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(!delete.is_finished());
        assert!(root.path().join("gone").exists());
        gate.release.notify_one();
        tokio::time::timeout(WAIT, delete)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!root.path().join("gone").exists());
        until("migration", || migration.is_idle()).await;
        assert!(!root.path().join("gone").exists());
        let trash = root.path().join(".trash");
        let trashed: Vec<_> = std::fs::read_dir(&trash)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        for entry in trashed {
            assert!(
                ChatFiles::new(&entry)
                    .generated_temporary_files()
                    .unwrap()
                    .is_empty()
            );
        }
        migration.close().await;
        store.close_for_test().await.unwrap();
    })
    .await;
}

#[test]
fn failure_kinds_separate_parity_from_source_corruption() {
    assert_eq!(
        MigrationFailure::parity("x").kind,
        FailureKind::ParityMismatch
    );
    let corrupt: Box<dyn std::error::Error> = Box::new(crate::errors::UndecodableLedgerRowError {
        cause: crate::errors::LedgerCodecError::Type("synthetic".into()),
    });
    assert_eq!(
        MigrationFailure::from_source(corrupt.as_ref()).kind,
        FailureKind::SourceCorrupt
    );
    assert_eq!(
        MigrationFailure::from_verification(corrupt.as_ref()).kind,
        FailureKind::ParityMismatch
    );
    let damaged: Box<dyn std::error::Error> = Box::new(crate::sqlite_operations::SqliteError::new(
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            None,
        ),
    ));
    assert_eq!(
        MigrationFailure::from_verification(damaged.as_ref()).kind,
        FailureKind::Transient
    );
    let busy: Box<dyn std::error::Error> = Box::new(LedgerError::IncompleteCheckpoint {
        busy_frames: 1,
        log_frames: 2,
        checkpointed_frames: 1,
    });
    assert_eq!(
        MigrationFailure::from_source(busy.as_ref()).kind,
        FailureKind::Transient
    );
    let full: Box<dyn std::error::Error> = Box::new(crate::sqlite_operations::SqliteError::new(
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL), None),
    ));
    for failure in [
        MigrationFailure::from_source(full.as_ref()),
        MigrationFailure::from_target(full.as_ref()),
        MigrationFailure::from_verification(full.as_ref()),
    ] {
        assert_eq!(failure.kind, FailureKind::LowDisk);
    }
    let no_space = std::io::Error::from_raw_os_error(libc_enospc());
    assert_eq!(
        MigrationFailure::from_io(&no_space).kind,
        FailureKind::LowDisk
    );
}

#[cfg(unix)]
fn libc_enospc() -> i32 {
    libc::ENOSPC
}

#[cfg(windows)]
fn libc_enospc() -> i32 {
    112
}

#[test]
fn an_integrity_failure_on_the_built_ledger_raises_a_distinct_storage_alert() {
    let integrity = MigrationFailure::target_integrity(3);
    assert_eq!(integrity.kind, FailureKind::Transient);
    let alert = integrity.storage_alert("synthetic-chat").unwrap();
    assert!(alert.starts_with("Storage fault suspected"), "{alert}");
    assert!(alert.contains("synthetic-chat") && alert.contains("integrity_check"));
    let busy = MigrationFailure::from_target(&std::io::Error::other("synthetic busy target"));
    assert_eq!(busy.kind, FailureKind::Transient);
    assert_eq!(busy.storage_alert("synthetic-chat"), None);
}

#[test]
fn a_large_on_demand_migration_is_announced_with_its_chat_and_size_only() {
    use super::progress::large_on_demand;
    assert_eq!(large_on_demand("synthetic-chat", 127 * 1024 * 1024), None);
    let notice = large_on_demand("synthetic-chat", 300 * 1024 * 1024).unwrap();
    assert!(
        notice.contains("chat synthetic-chat") && notice.contains("300 MiB"),
        "{notice}"
    );
}

mod hardening;
mod safety;
mod scheduling;
