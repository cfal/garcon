use std::{path::Path, rc::Rc, time::Duration};

use garcon_contract::transcript_anchor_page::{TranscriptAnchorDirection, TranscriptAnchorRequest};
use garcon_interface::producer::AgentProducerSink;
use garcon_js::Number;
use rusqlite::{Connection, params};
use serde_json::json;
use tokio::{task::LocalSet, time::timeout};

use crate::{
    codec::StoredLedgerRow,
    connection_setup::create_legacy_schema,
    contracts::{TranscriptView, transcript_view_id},
    directories::{LEGACY_LEDGER_FILENAME, LedgerFormat, V4_LEDGER_FILENAME},
    ledger_v4::ViewRows,
    migration::{LedgerMigration, LedgerMigrationOptions, tests::CutoverGate},
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    sqlite_operations::bind_ordinal,
    store::{InitializeViewInput, TranscriptLedgerStore},
    view_reader::TranscriptViewReader,
};

use super::clear::{AdoptExisting, store};

const WAIT: Duration = Duration::from_secs(20);

pub(super) fn gated_migration(
    store: &Rc<TranscriptLedgerStore>,
) -> (Rc<LedgerMigration>, CutoverGate) {
    let gate = CutoverGate::default();
    let migration = LedgerMigration::start(
        store,
        Default::default(),
        LedgerMigrationOptions {
            startup_delay: Duration::from_secs(3600),
            duty_cycle_percent: 100,
            before_custody: Some(gate.hook()),
            ..Default::default()
        },
    );
    (migration, gate)
}

pub(super) async fn convert_to_legacy(
    store: &Rc<TranscriptLedgerStore>,
    chat: &str,
) -> Vec<StoredLedgerRow> {
    store.close_chat_for_test(chat).await.unwrap();
    let directory = store.ledger_directory_for_test(chat);
    let v4 = directory.join(V4_LEDGER_FILENAME);
    let db = Connection::open(&v4).unwrap();
    let (view_id, created_at, content_start): (String, String, i64) = db
        .query_row(
            "SELECT view_id, created_at, content_start_ordinal
             FROM transcript_views WHERE status = 'current'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    let mut rows = Vec::new();
    ViewRows::open(&db, &view_id, &crate::blocks::BlockDecoder::default())
        .unwrap()
        .unwrap()
        .ascending::<crate::sqlite_operations::StorageError>(0, u64::MAX, &mut |row| {
            rows.push(row);
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .unwrap();
    db.close().unwrap();
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(directory.join(format!("{V4_LEDGER_FILENAME}{suffix}")));
    }
    let legacy = Connection::open(directory.join(LEGACY_LEDGER_FILENAME)).unwrap();
    legacy.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    create_legacy_schema(&legacy).unwrap();
    legacy
        .execute(
            "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
             VALUES (?, 'current', ?, ?)",
            params![view_id, created_at, content_start],
        )
        .unwrap();
    for row in &rows {
        legacy
            .execute(
                "INSERT INTO transcript_rows(
                   view_id, ordinal, kind, at, client_message_id, payload_json
                 ) VALUES (?, ?, ?, ?, ?, ?)",
                params![
                    row.view_id,
                    bind_ordinal(row.ordinal.0 as u64),
                    row.kind,
                    row.at,
                    row.client_message_id,
                    row.payload_json
                ],
            )
            .unwrap();
    }
    legacy.close().unwrap();
    let key = store.capture_chat_key(chat).unwrap();
    let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
    assert_eq!(
        store.ledger_format_for_pin(&key, &pin).unwrap(),
        LedgerFormat::Legacy
    );
    rows
}

pub(super) fn legacy_path(store: &TranscriptLedgerStore, chat: &str) -> std::path::PathBuf {
    store
        .ledger_directory_for_test(chat)
        .join(LEGACY_LEDGER_FILENAME)
}

pub(super) async fn settle_pending(finished: &[&dyn Fn() -> bool]) {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    for done in finished {
        assert!(!done(), "a workflow ran during the cutover");
    }
}

const CHAT: &str = "race-chat";
const VIEW: &str = "race-view";

async fn seeded_legacy(
    root: &Path,
) -> (
    Rc<TranscriptLedgerStore>,
    TranscriptView,
    Vec<StoredLedgerRow>,
) {
    let store = store(root, "race-replacement");
    let pin = store.pin_chat_for_test(CHAT).await.unwrap();
    let drafts: Vec<_> = (0..40)
        .map(|index| crate::contracts::LedgerRowDraft {
            at: "2026-12-01T00:00:00.000Z".into(),
            provider_meta: None,
            data: crate::contracts::LedgerRowData::Notice {
                message: format!("synthetic notice {index}"),
                detail: crate::contracts::LedgerNoticeDetail::Other(json!({}).into()),
            },
        })
        .collect();
    let view = store
        .initialize_current_view(
            CHAT,
            InitializeViewInput {
                view_id: Some(transcript_view_id(VIEW).unwrap()),
                content_start_ordinal: 1,
                rows: &drafts,
            },
        )
        .unwrap();
    drop(pin);
    let rows = convert_to_legacy(&store, CHAT).await;
    (store, view, rows)
}

#[tokio::test]
async fn page_anchor_and_snapshot_reads_wait_for_cutover() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (store, view, rows) = seeded_legacy(root.path()).await;
            let reader = Rc::new(TranscriptViewReader::new(
                store.clone(),
                Rc::new(AdoptExisting(store.clone())),
            ));
            let before = reader
                .page(
                    CHAT,
                    Number(1000.0),
                    None,
                    Some(view.view_id.as_str()),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(before.messages.len(), rows.len());
            let key = store.capture_chat_key(CHAT).unwrap();
            let held = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            let (migration, gate) = gated_migration(&store);
            migration.prioritize_chat(CHAT);
            for _ in 0..50 {
                tokio::task::yield_now().await;
            }
            assert!(legacy_path(&store, CHAT).is_file());
            let raw = store.page(CHAT, &view.view_id, 1000, None).unwrap();
            assert_eq!(raw.rows.len(), rows.len());
            drop(held);
            gate.wait_reached().await;
            let page = {
                let reader = reader.clone();
                let view = view.view_id.to_string();
                tokio::task::spawn_local(async move {
                    reader
                        .page(CHAT, Number(1000.0), None, Some(&view), None)
                        .await
                        .unwrap()
                })
            };
            let anchor = {
                let reader = reader.clone();
                tokio::task::spawn_local(async move {
                    reader
                        .anchor_page(
                            &TranscriptAnchorRequest {
                                chat_id: CHAT.into(),
                                direction: TranscriptAnchorDirection::Backward,
                                anchors_remaining: 1,
                                transcript_view_id: None,
                                cursor_ordinal: None,
                                watermark_ordinal: None,
                                purpose: None,
                            },
                            None,
                        )
                        .await
                        .unwrap()
                })
            };
            let snapshot = {
                let reader = reader.clone();
                tokio::task::spawn_local(async move {
                    reader
                        .with_stored_snapshot(
                            CHAT,
                            |snapshot| std::future::ready(Ok(snapshot)),
                            None,
                        )
                        .await
                        .unwrap()
                })
            };
            settle_pending(&[&|| page.is_finished(), &|| anchor.is_finished(), &|| {
                snapshot.is_finished()
            }])
            .await;
            assert!(legacy_path(&store, CHAT).is_file());
            gate.release.notify_one();
            let page = timeout(WAIT, page).await.unwrap().unwrap();
            timeout(WAIT, anchor).await.unwrap().unwrap();
            let snapshot = timeout(WAIT, snapshot).await.unwrap().unwrap();
            assert_eq!(snapshot.transcript_view_id, view.view_id);
            assert_eq!(snapshot.rows, rows);
            assert_eq!(
                serde_json::to_value(&page).unwrap(),
                serde_json::to_value(&before).unwrap()
            );
            assert!(!legacy_path(&store, CHAT).exists());
            let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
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

#[tokio::test]
async fn admitted_input_and_producer_writers_wait_for_cutover_and_land_in_the_promoted_ledger() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (store, view, rows) = seeded_legacy(root.path()).await;
            let ledger = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                TranscriptLedgerServiceOptions::default(),
            ));
            let legacy_bytes = std::fs::read(legacy_path(&store, CHAT)).unwrap();
            let lease = ledger.open_producer(CHAT, "shell").unwrap();
            let (migration, gate) = gated_migration(&store);
            let key = store.capture_chat_key(CHAT).unwrap();
            let admit = {
                let (store, key) = (store.clone(), key.clone());
                tokio::task::spawn_local(async move {
                    let _pin = store.ensure_open_pinned(&key).await.unwrap();
                    let input =
                        super::store_behavior::input("during-cutover", "admitted during migration");
                    store
                        .append_input_and_compose(
                            CHAT,
                            super::store_behavior::request(&view, &input),
                        )
                        .unwrap()
                })
            };
            gate.wait_reached().await;
            let mut producer = lease.warm_writer();
            assert!(futures::poll!(producer.as_mut()).is_pending());
            assert!(!admit.is_finished());
            assert_eq!(
                std::fs::read(legacy_path(&store, CHAT)).unwrap(),
                legacy_bytes
            );
            gate.release.notify_one();
            let admitted = timeout(WAIT, admit).await.unwrap().unwrap();
            assert!(admitted.inserted);
            assert_eq!(admitted.input.ordinal, rows.len() as u64 + 1);
            let warmed = timeout(WAIT, producer).await.unwrap().unwrap().unwrap();
            lease
                .publish(super::idle_residency::assistant("produced after migration"))
                .unwrap();
            drop(warmed);
            assert!(!legacy_path(&store, CHAT).exists());
            store.close_chat_for_test(CHAT).await.unwrap();
            let pin = store.probe_existing_pinned(&key).await.unwrap().unwrap();
            assert_eq!(store.current_rows(CHAT).unwrap().len(), rows.len() + 2);
            let stored = crate::migration::tests::v4_rows(
                &store
                    .ledger_directory_for_test(CHAT)
                    .join(V4_LEDGER_FILENAME),
            );
            assert_eq!(stored[..rows.len()], rows);
            let appended = &stored[rows.len()..];
            assert_eq!(appended.len(), 2);
            assert_eq!(
                appended[0].client_message_id.as_deref(),
                Some("during-cutover")
            );
            assert!(
                appended[0]
                    .payload_json
                    .contains("admitted during migration")
            );
            assert!(
                appended[1]
                    .payload_json
                    .contains("produced after migration")
            );
            assert_eq!(appended[1].ordinal.0, (rows.len() + 2) as f64);
            drop(pin);
            drop(lease);
            migration.close().await;
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn migration_publishes_no_transcript_commit_events() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (store, view, rows) = seeded_legacy(root.path()).await;
            let ledger = Rc::new(TranscriptLedgerService::new(
                store.clone(),
                TranscriptLedgerServiceOptions::default(),
            ));
            let events = Rc::new(std::cell::Cell::new(0));
            let _subscription = ledger.subscribe(Rc::new({
                let events = events.clone();
                move |_| {
                    events.set(events.get() + 1);
                    crate::service::TranscriptCommitWork::Complete(Ok(()))
                }
            }));
            let migration = LedgerMigration::start(
                &store,
                Default::default(),
                LedgerMigrationOptions {
                    startup_delay: Duration::ZERO,
                    duty_cycle_percent: 100,
                    ..Default::default()
                },
            );
            let key = store.capture_chat_key(CHAT).unwrap();
            let pin = timeout(WAIT, store.ensure_open_pinned(&key))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                store.ledger_format_for_pin(&key, &pin).unwrap(),
                LedgerFormat::V4
            );
            assert_eq!(store.current_view(CHAT).unwrap(), Some(view));
            assert_eq!(store.current_rows(CHAT).unwrap().len(), rows.len());
            drop(pin);
            ledger.drain_commit_notifications().await;
            assert_eq!(events.get(), 0);
            migration.close().await;
            ledger.drain_managed_for_shutdown().await.unwrap();
        })
        .await;
}
