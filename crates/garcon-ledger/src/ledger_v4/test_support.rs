use rusqlite::{Connection, OptionalExtension};

pub(crate) fn view_row_count(db: &Connection, view_id: &str) -> i64 {
    crate::ledger_inspection::row_count(db, view_id)
        .optional()
        .unwrap()
        .unwrap_or(0)
}

pub(crate) fn stored_rows(db: &Connection, view_id: &str) -> Vec<crate::codec::StoredLedgerRow> {
    let mut rows = Vec::new();
    if let Some(view) = super::ViewRows::open(db, view_id).unwrap() {
        view.ascending(0, u64::MAX, &mut |row| {
            rows.push(row);
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .unwrap();
    }
    rows
}
