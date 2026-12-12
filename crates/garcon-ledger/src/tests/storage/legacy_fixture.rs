use std::{path::Path, rc::Rc};

use rusqlite::{Connection, params};

use crate::{
    connection_setup::create_legacy_schema,
    contracts::LedgerRowDraft,
    directories::{
        LEGACY_LEDGER_FILENAME, ensure_ledger_chat_directory, ensure_ledger_root_directory,
    },
    ledger_v4::test_support::insert_legacy_rows,
    store::{LedgerPin, TranscriptLedgerStore},
};

pub(super) const LEGACY_AT: &str = "2026-11-28T09:00:00.000Z";

pub(super) fn write_legacy_ledger(
    root: &Path,
    chat_id: &str,
    view_id: &str,
    rows: &[LedgerRowDraft],
) -> Connection {
    let root = ensure_ledger_root_directory(root.to_str().unwrap()).unwrap();
    let directory = ensure_ledger_chat_directory(&root, chat_id).unwrap();
    let db = Connection::open(Path::new(&directory).join(LEGACY_LEDGER_FILENAME)).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    create_legacy_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES (?, 'current', ?, 1)",
        params![view_id, LEGACY_AT],
    )
    .unwrap();
    insert_legacy_rows(&db, view_id, 1, rows);
    db
}

pub(super) async fn probe_pin(store: &Rc<TranscriptLedgerStore>, chat_id: &str) -> LedgerPin {
    let key = store.register_chat_key(chat_id).unwrap();
    store.probe_existing_pinned(&key).await.unwrap().unwrap()
}

pub(super) fn assert_legacy_ledger_unavailable(error: &(dyn std::error::Error + 'static)) {
    let domain = garcon_base::domain_error::as_domain_error(error)
        .unwrap_or_else(|| panic!("not a domain error: {error}"));
    assert_eq!(
        domain.code,
        garcon_contract::error_codes::ErrorCode::TRANSCRIPT_UNAVAILABLE
    );
    assert_eq!((domain.status, domain.retryable), (422, false));
    assert!(matches!(
        error.source().and_then(|cause| cause.downcast_ref()),
        Some(crate::errors::LedgerError::LegacyLedgerReadOnly { .. })
    ));
}
