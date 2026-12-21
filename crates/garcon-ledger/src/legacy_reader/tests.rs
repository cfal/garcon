use std::{ops::ControlFlow, path::Path};

use rusqlite::{Connection, params};
use serde_json::json;

use super::*;
use crate::{
    codec::{decode_stored_ledger_row, encode_ledger_draft},
    connection_setup::{LedgerSynchronous, create_legacy_schema},
    contracts::{LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, transcript_view_id},
    directories::{LEGACY_LEDGER_FILENAME, V4_LEDGER_FILENAME},
    ledger_v4::{LedgerV4BulkWriter, ViewRows, schema},
    sqlite_operations::bind_ordinal,
};

const AT: &str = "2026-12-01T00:00:00.000Z";
const VIEW: &str = "legacy-view";

fn notice(index: usize) -> LedgerRowDraft {
    LedgerRowDraft {
        at: AT.into(),
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: format!("synthetic {index} \u{1d11e}"),
            detail: LedgerNoticeDetail::Other(
                json!({"type": if index.is_multiple_of(7) { "chat-id-request" } else { "other" }, "n": 1e21})
                    .into(),
            ),
        },
    }
}

fn legacy_ledger(path: &Path, rows: usize, current: bool) {
    let db = Connection::open(path).unwrap();
    db.execute_batch("PRAGMA journal_mode = WAL").unwrap();
    create_legacy_schema(&db).unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES (?, ?, ?, 3)",
        params![VIEW, if current { "current" } else { "staging" }, AT],
    )
    .unwrap();
    db.execute(
        "INSERT INTO transcript_views(view_id, status, created_at, content_start_ordinal)
         VALUES ('abandoned', 'staging', ?, 1)",
        [AT],
    )
    .unwrap();
    for index in 0..rows {
        let draft = notice(index);
        let encoded = encode_ledger_draft(&draft).unwrap();
        for view in [VIEW, "abandoned"] {
            db.execute(
                "INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
                 VALUES (?, ?, ?, ?, ?, ?)",
                params![
                    view,
                    bind_ordinal(index as u64 + 1),
                    draft.data.kind(),
                    draft.at,
                    encoded.client_message_id,
                    encoded.payload_json,
                ],
            )
            .unwrap();
        }
    }
    db.close().unwrap();
}

#[test]
fn streams_the_current_view_in_bounded_pages_into_a_bulk_v4_ledger() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join(LEGACY_LEDGER_FILENAME);
    legacy_ledger(&legacy, 2_345, true);
    let before = std::fs::read(&legacy).unwrap();

    let mut reader = LegacyLedgerReader::open(&legacy).unwrap().unwrap();
    assert_eq!(reader.view().view_id.as_str(), VIEW);
    assert_eq!(reader.view().content_start_ordinal, 3);
    assert_eq!(reader.last_ordinal(), 2_345);
    let target = root.path().join("ledger-v4.sqlite.tmp");
    let mut writer = LedgerV4BulkWriter::create(&target, LedgerSynchronous::Normal).unwrap();
    writer.begin_view(reader.view()).unwrap();
    let mut source = Vec::new();
    let mut pages = 0;
    while let Some(rows) = reader.next_page().unwrap() {
        assert!(rows.len() <= 1000);
        pages += 1;
        writer.append(&rows).unwrap();
        source.extend(rows);
    }
    assert_eq!(pages, 3);
    assert_eq!(writer.last_ordinal(), 2_345);
    reader.close().unwrap();
    writer.finish().unwrap();
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
    assert!(!root.path().join("ledger-v4.sqlite.tmp-wal").exists());

    let final_path = root.path().join(V4_LEDGER_FILENAME);
    std::fs::rename(&target, &final_path).unwrap();
    let db = Connection::open(&final_path).unwrap();
    schema::check_schema(&db).unwrap();
    let auto_vacuum: i64 = db
        .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
        .unwrap();
    assert_eq!(auto_vacuum, 2);
    let tail: i64 = db
        .query_row("SELECT count(*) FROM transcript_rows", [], |row| row.get(0))
        .unwrap();
    assert!(tail < 64, "{tail}");
    let decoder = crate::blocks::BlockDecoder::default();
    let view = ViewRows::open(&db, VIEW, &decoder).unwrap().unwrap();
    let mut copied = Vec::new();
    view.ascending::<crate::sqlite_operations::StorageError>(0, u64::MAX, &mut |row| {
        copied.push(row);
        Ok(ControlFlow::Continue(()))
    })
    .unwrap();
    assert_eq!(copied, source);
    for row in &copied {
        decode_stored_ledger_row(row).unwrap();
    }
    let (content_start, activity): (i64, Option<i64>) = db
        .query_row(
            "SELECT content_start_ordinal, last_provider_activity_ordinal
             FROM transcript_views WHERE status = 'current'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(content_start, 3);
    assert_eq!(activity, Some(2_339));
    let views: i64 = db
        .query_row("SELECT count(*) FROM transcript_views", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(views, 1);
}

#[test]
fn a_legacy_ledger_without_a_current_view_has_nothing_to_stream() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join(LEGACY_LEDGER_FILENAME);
    legacy_ledger(&legacy, 3, false);
    assert!(LegacyLedgerReader::open(&legacy).unwrap().is_none());
    assert!(LegacyLedgerReader::open(&root.path().join("missing.sqlite")).is_err());
}

#[test]
fn the_reader_never_writes_the_legacy_file() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join(LEGACY_LEDGER_FILENAME);
    legacy_ledger(&legacy, 10, true);
    let reader = LegacyLedgerReader::open(&legacy).unwrap().unwrap();
    let refused = reader
        .db
        .execute("DELETE FROM transcript_rows", [])
        .unwrap_err();
    assert!(refused.to_string().contains("readonly"), "{refused}");
    reader.close().unwrap();
}

#[test]
fn the_bulk_writer_refuses_a_used_target_and_noncontiguous_rows() {
    let root = tempfile::tempdir().unwrap();
    let used = root.path().join("used.sqlite");
    std::fs::write(&used, b"synthetic").unwrap();
    assert!(LedgerV4BulkWriter::create(&used, LedgerSynchronous::Normal).is_err());

    let legacy = root.path().join(LEGACY_LEDGER_FILENAME);
    legacy_ledger(&legacy, 5, true);
    let mut reader = LegacyLedgerReader::open(&legacy).unwrap().unwrap();
    let rows = reader.next_page().unwrap().unwrap();
    reader.close().unwrap();
    let mut writer =
        LedgerV4BulkWriter::create(&root.path().join("target.sqlite"), LedgerSynchronous::Full)
            .unwrap();
    assert!(writer.append(&rows).is_err());
    writer
        .begin_view(&crate::contracts::TranscriptView {
            view_id: transcript_view_id(VIEW).unwrap(),
            status: crate::contracts::TranscriptViewStatus::Current,
            created_at: AT.into(),
            content_start_ordinal: 1,
        })
        .unwrap();
    assert!(writer.append(&rows[1..]).is_err());
    let mut foreign = rows[0].clone();
    foreign.view_id = "other".into();
    assert!(writer.append(&[foreign]).is_err());
    writer.append(&rows[..2]).unwrap();
    writer.append(&rows[2..]).unwrap();
    assert_eq!(writer.last_ordinal(), 5);
    writer.finish().unwrap();
}

#[test]
fn reading_a_wal_ledger_with_uncheckpointed_frames_leaves_both_files_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(LEGACY_LEDGER_FILENAME);
    legacy_ledger(&path, 3, true);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA wal_autocheckpoint = 0").unwrap();
    let draft = notice(3);
    let encoded = encode_ledger_draft(&draft).unwrap();
    db.execute(
        "INSERT INTO transcript_rows(view_id, ordinal, kind, at, client_message_id, payload_json)
         VALUES (?, 4, ?, ?, NULL, ?)",
        params![VIEW, draft.data.kind(), draft.at, encoded.payload_json],
    )
    .unwrap();
    db.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    db.close().unwrap();
    let wal = directory.path().join("ledger.sqlite-wal");
    let before = (std::fs::read(&path).unwrap(), std::fs::read(&wal).unwrap());
    assert!(!before.1.is_empty());

    let mut reader = LegacyLedgerReader::open(&path).unwrap().unwrap();
    let mut rows = 0;
    while let Some(page) = reader.next_page().unwrap() {
        rows += page.len();
    }
    assert_eq!(rows, 4);
    reader.close().unwrap();
    assert_eq!(
        (std::fs::read(&path).unwrap(), std::fs::read(&wal).unwrap()),
        before
    );
}
