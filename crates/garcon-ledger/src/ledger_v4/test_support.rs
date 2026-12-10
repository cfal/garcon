use rusqlite::{Connection, OptionalExtension};

pub(crate) fn view_row_count(db: &Connection, view_id: &str) -> i64 {
    db.query_row(
        "SELECT
           (SELECT count(*) FROM transcript_rows WHERE (id >> 32) = views.view_seq)
           + (SELECT coalesce(sum(blocks.end_ordinal - (blocks.id & 4294967295) + 1), 0)
              FROM transcript_blocks AS blocks WHERE (blocks.id >> 32) = views.view_seq)
         FROM transcript_views AS views WHERE views.view_id = ?",
        [view_id],
        |row| row.get(0),
    )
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
