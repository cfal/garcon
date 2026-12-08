use std::{path::Path, rc::Rc};

use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, TranscriptViewStatus, transcript_view_id,
    },
    errors::LedgerError,
    sqlite_operations::read_stored_row,
    store::{
        InitializeViewInput, LedgerPin, StageViewInput, TranscriptLedgerStore,
        TranscriptLedgerStoreOptions,
    },
};
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio::task::LocalSet;

const AT: &str = "2026-11-28T09:00:00.000Z";

pub(super) fn store(root: &Path) -> Rc<TranscriptLedgerStore> {
    Rc::new(
        TranscriptLedgerStore::new_managed(
            root.to_str().unwrap(),
            TranscriptLedgerStoreOptions {
                connection_cache_size: Some(1),
                now: Some(Rc::new(|| Ok(AT.into()))),
                ..Default::default()
            },
        )
        .unwrap(),
    )
}

pub(super) fn notice(message: &str) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: message.into(),
            detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
        },
    }
}

/// Seeds the chat and returns the pin that keeps its writer installed.
pub(super) async fn initialize(
    store: &Rc<TranscriptLedgerStore>,
    chat_id: &str,
    id: &str,
    rows: &[LedgerRowDraft],
) -> LedgerPin {
    let pin = store.pin_chat_for_test(chat_id).await.unwrap();
    store
        .initialize_current_view(
            chat_id,
            InitializeViewInput {
                view_id: Some(transcript_view_id(id).unwrap()),
                content_start_ordinal: 1,
                rows,
            },
        )
        .unwrap();
    pin
}

fn notices(count: usize, label: &str) -> Vec<LedgerRowDraft> {
    (0..count)
        .map(|index| notice(&format!("{label} {index}")))
        .collect()
}

fn row_count(root: &Path, view_id: &str) -> i64 {
    Connection::open(root.join("ledger/ledger.sqlite"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM transcript_rows WHERE view_id = ?",
            [view_id],
            |row| row.get(0),
        )
        .unwrap()
}

async fn read_current(root: &Path) -> Value {
    let store = store(root);
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    let view = store.existing_current_view("ledger").unwrap().unwrap();
    let page = store.page("ledger", &view.view_id, 4, None).unwrap();
    let db = Connection::open(root.join("ledger/ledger.sqlite")).unwrap();
    let mut statement = db
        .prepare(
            "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
        FROM transcript_rows WHERE view_id = ? ORDER BY ordinal",
        )
        .unwrap();
    let stored = statement
        .query_map([view.view_id.as_str()], read_stored_row)
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    drop(pin);
    store.close_for_test().await.unwrap();
    json!({"view": view, "page": page, "stored": stored})
}

fn view_count(root: &Path) -> i64 {
    Connection::open(root.join("ledger/ledger.sqlite"))
        .unwrap()
        .query_row("SELECT count(*) FROM transcript_views", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[tokio::test]
async fn staged_cutover_and_storage_match_bun_in_both_directions() {
    LocalSet::new().run_until(check_staged_cutover()).await;
}

async fn check_staged_cutover() {
    let original: Value = garcon_js::json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/staging-store-oracle-write.json"
    )))
    .unwrap();
    let native_root = tempfile::tempdir().unwrap();
    let root = native_root.path();
    let store = store(root);
    let old = transcript_view_id("old").unwrap();
    let replacement = transcript_view_id("replacement").unwrap();
    let seeded = store
        .seed_view_for_test(
            "ledger",
            InitializeViewInput {
                view_id: Some(old.clone()),
                content_start_ordinal: 1,
                rows: &notices(4501, "old"),
            },
        )
        .await
        .unwrap();
    assert_eq!(seeded.view_id, old);
    let new_rows = notices(505, "new");
    let mut staged = store
        .stage_view_for_test(
            "ledger",
            StageViewInput {
                view_id: replacement.clone(),
                content_start_ordinal: 3,
                rows: &new_rows,
            },
        )
        .await
        .unwrap();
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    assert_eq!(store.current_view("ledger").unwrap().unwrap().view_id, old);
    assert_eq!(row_count(root, replacement.as_str()), 505);
    let promoted = store
        .replace_managed_current_view(&mut staged, &pin)
        .unwrap();
    assert_eq!(promoted.view_id, replacement);
    assert!(matches!(
        store
            .page("ledger", &old, 1, None)
            .unwrap_err()
            .downcast_ref::<LedgerError>(),
        Some(LedgerError::StaleView { .. })
    ));
    drop(pin);
    store.close_for_test().await.unwrap();
    assert_eq!(row_count(root, old.as_str()), 0);
    assert_eq!(view_count(root), 1);
    assert_eq!(read_current(root).await, original);
}

// The Bun test names this case TLV5-L02.05-STORE-UNIT-01; the CTS catalogs it under L08.02.
#[tokio::test]
async fn tlv5_l08_02_store_unit_01_atomically_deletes_the_replaced_view_when_promoting_staging() {
    LocalSet::new().run_until(check_atomic_promotion()).await;
}

async fn check_atomic_promotion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let store = store(root);
    let old = transcript_view_id("old").unwrap();
    let new = transcript_view_id("new").unwrap();
    drop(initialize(&store, "ledger", old.as_str(), &[notice("old")]).await);
    let mut staged = store
        .stage_view_for_test(
            "ledger",
            StageViewInput {
                view_id: new.clone(),
                content_start_ordinal: 1,
                rows: &[notice("new")],
            },
        )
        .await
        .unwrap();
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    let promoted = store
        .replace_managed_current_view(&mut staged, &pin)
        .unwrap();
    assert_eq!(promoted.status, TranscriptViewStatus::Current);
    assert_eq!(promoted.view_id, new);
    let page = store.page("ledger", &new, 10, None).unwrap();
    assert!(
        matches!(&page.rows[0].data, LedgerRowData::Notice { message, .. } if message == "new")
    );
    assert!(matches!(
        store
            .page("ledger", &old, 10, None)
            .unwrap_err()
            .downcast_ref::<LedgerError>(),
        Some(LedgerError::StaleView { .. })
    ));
    drop(pin);
    store.close_for_test().await.unwrap();
    assert_eq!(row_count(root, "old"), 0);
    assert_eq!(view_count(root), 1);
}
