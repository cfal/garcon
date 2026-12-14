use std::{path::Path, rc::Rc};

use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, TranscriptViewStatus, transcript_view_id,
    },
    errors::{LedgerError, safe_fence_diagnostic},
    store::{
        InitializeViewInput, LedgerAdmissionError, LedgerPin, PinInstalledError, StageViewInput,
        TranscriptLedgerStore, TranscriptLedgerStoreOptions,
    },
};
use futures::TryStreamExt;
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
    crate::ledger_v4::test_support::view_row_count(
        &Connection::open(root.join("ledger/ledger-v4.sqlite")).unwrap(),
        view_id,
    )
}

async fn read_current(root: &Path) -> Value {
    let store = store(root);
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    let view = store.existing_current_view("ledger").unwrap().unwrap();
    let page = store.page("ledger", &view.view_id, 4, None).unwrap();
    let db = Connection::open(root.join("ledger/ledger-v4.sqlite")).unwrap();
    let stored = crate::ledger_v4::test_support::stored_rows(&db, view.view_id.as_str());
    drop(pin);
    store.close_for_test().await.unwrap();
    json!({"view": view, "page": page, "stored": stored})
}

fn view_count(root: &Path) -> i64 {
    Connection::open(root.join("ledger/ledger-v4.sqlite"))
        .unwrap()
        .query_row("SELECT count(*) FROM transcript_views", [], |row| {
            row.get(0)
        })
        .unwrap()
}

async fn discarded_while_open(root: &Path, view_id: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while row_count(root, view_id) != 0 || view_count(root) != 1 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the background discard did not finish while the store was open");
}

#[tokio::test]
async fn staging_batches_respect_utf8_bytes_and_survive_connection_eviction() {
    LocalSet::new().run_until(check_utf8_batches()).await;
}

async fn check_utf8_batches() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let store = store(root);
    drop(initialize(&store, "ledger", "current", &[]).await);
    let key = store.capture_chat_key("ledger").unwrap();
    let current = transcript_view_id("current").unwrap();
    let staging = transcript_view_id("staged").unwrap();
    let mut rows = vec![notice(&"\u{754c}".repeat(400_000)); 4];
    rows.extend([
        notice(&"x".repeat(2_200_000)),
        notice(&"y".repeat(2_200_000)),
        notice(&"z".repeat(4_200_000)),
        notice("last"),
    ]);
    let mut stage = std::pin::pin!(store.stage_view_for_test(
        "ledger",
        StageViewInput {
            view_id: staging.clone(),
            content_start_ordinal: 1,
            rows: &rows,
        }
    ));
    assert!(futures::poll!(stage.as_mut()).is_pending());
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    assert_eq!(
        row_count(root, staging.as_str()),
        1,
        "a second row would exceed the 2 MiB payload budget"
    );
    assert!(
        store
            .page("ledger", &current, 10, None)
            .unwrap()
            .rows
            .is_empty()
    );
    drop(pin);
    drop(initialize(&store, "other", "other-view", &[]).await);
    store.evict_if_idle(&key).await.unwrap();
    drop(store.pin_installed(&key).unwrap());
    let other = store.capture_chat_key("other").unwrap();
    store.evict_if_idle(&other).await.unwrap();
    assert!(matches!(
        store.pin_installed(&other),
        Err(PinInstalledError::Admission(
            LedgerAdmissionError::NotInstalled
        ))
    ));
    let mut staged = stage.await.unwrap();
    assert_eq!(row_count(root, staging.as_str()), 8);
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    let promoted = store
        .replace_managed_current_view(&mut staged, &pin)
        .unwrap();
    assert_eq!(promoted.status, TranscriptViewStatus::Current);
    let watermark = store.high_watermark("ledger").unwrap();
    assert_eq!(watermark.view_id, staging);
    assert_eq!(watermark.ordinal, rows.len() as u64);
    let pages = store
        .row_pages_through("ledger", &watermark, 1, None)
        .map_ok(|page| page.into_iter().map(|row| row.ordinal).collect::<Vec<_>>())
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    assert_eq!(
        pages,
        [vec![1, 2, 3], vec![4, 5], vec![6], vec![7], vec![8]]
    );
    assert!(matches!(
        store
            .page("ledger", &current, 1, None)
            .unwrap_err()
            .downcast_ref::<LedgerError>(),
        Some(LedgerError::StaleView { .. })
    ));
    drop(pin);
    store.close_for_test().await.unwrap();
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
    discarded_while_open(root, old.as_str()).await;
    store.close_for_test().await.unwrap();
    assert_eq!(row_count(root, old.as_str()), 0);
    assert_eq!(view_count(root), 1);
    assert_eq!(read_current(root).await, original);
}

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

#[tokio::test]
async fn a_failed_promotion_rolls_back_demotion_and_fences_only_writes() {
    LocalSet::new().run_until(check_failed_promotion()).await;
}

async fn check_failed_promotion() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let store = store(root);
    let current = transcript_view_id("current").unwrap();
    let staged = transcript_view_id("staged").unwrap();
    drop(
        initialize(
            &store,
            "ledger",
            current.as_str(),
            &[notice("authoritative")],
        )
        .await,
    );
    let mut receipt = store
        .stage_view_for_test(
            "ledger",
            StageViewInput {
                view_id: staged.clone(),
                content_start_ordinal: 1,
                rows: &[notice("not current")],
            },
        )
        .await
        .unwrap();
    let db = Connection::open(root.join("ledger/ledger-v4.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_promotion BEFORE UPDATE OF status ON transcript_views
        WHEN new.view_id = 'staged' AND new.status = 'current'
        BEGIN SELECT RAISE(ABORT, 'synthetic promotion failure'); END;",
    )
    .unwrap();
    let pin = store.pin_chat_for_test("ledger").await.unwrap();
    let error = store
        .replace_managed_current_view(&mut receipt, &pin)
        .unwrap_err();
    assert_eq!(
        safe_fence_diagnostic(error.as_ref()).cause_code,
        "SQLITE_CONSTRAINT_TRIGGER"
    );
    let durable = db
        .prepare("SELECT view_id, status FROM transcript_views ORDER BY view_id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        durable,
        [
            ("current".to_owned(), "current".to_owned()),
            ("staged".to_owned(), "staging".to_owned()),
        ]
    );
    assert_eq!(
        store.current_view("ledger").unwrap().unwrap().view_id,
        current
    );
    let page = store.page("ledger", &current, 10, None).unwrap();
    assert!(matches!(
        &page.rows[..],
        [row] if matches!(&row.data, LedgerRowData::Notice { message, .. } if message == "authoritative")
    ));
    assert!(matches!(
        store
            .append("ledger", &current, &[notice("rejected")])
            .unwrap_err()
            .downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    ));
    drop(pin);
    drop(db);
    store.discard_managed_staging_view(receipt).await;
    store.close_for_test().await.unwrap();
}
