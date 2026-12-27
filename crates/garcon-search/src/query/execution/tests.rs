use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use garcon_contract::chat_search::compile_chat_search_query;

use super::*;
use crate::schema::{ChunkBodyEncoder, open_search_database, open_search_read_database};

#[test]
fn interrupted_staging_probe_keeps_the_transaction_and_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let writer = open_search_database(&path).unwrap().db;
    let body = ChunkBodyEncoder::default().encode("original").unwrap();
    writer
        .execute_batch(
            "INSERT INTO search_chat_state VALUES ('original','view','indexed',1,1,NULL,'now')",
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO search_chunks VALUES (1,'original','view',1,1,NULL,?)",
            [body],
        )
        .unwrap();
    let mut reader = open_search_read_database(&path).unwrap();
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: "original".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 1,
    }];
    stage_allowed(&reader, &allowed).unwrap();
    let budget = SearchScanBudget::new(
        Instant::now(),
        Duration::from_secs(30),
        FIRST_PASS_LIMIT,
        || false,
    );
    let progress = budget.clone();
    reader
        .progress_handler(1, Some(move || progress.should_interrupt()))
        .unwrap();
    let snapshot = reader.unchecked_transaction().unwrap();
    assert_eq!(
        snapshot.query_row("SELECT chat_id FROM search_chunks WHERE id=1", [], |row| {
            row.get::<_, String>(0)
        }),
        Ok("original".into())
    );
    budget.set_relative(Duration::ZERO);
    let error = stage_chunks(&snapshot, None, &budget).unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::OperationInterrupted)
    );
    assert!(!snapshot.is_autocommit());
    budget.lift();
    writer
        .execute_batch(
            "INSERT INTO search_chat_state VALUES ('other','view','indexed',1,1,NULL,'now');
            UPDATE search_chunks SET chat_id='other' WHERE id=1",
        )
        .unwrap();
    assert_eq!(
        snapshot.query_row("SELECT chat_id FROM search_chunks WHERE id=1", [], |row| {
            row.get::<_, String>(0)
        }),
        Ok("original".into())
    );
    drop(snapshot);
    reader.progress_handler(0, None::<fn() -> bool>).unwrap();
}

#[test]
fn cancellation_interrupts_after_rows_are_processed() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let writer = open_search_database(&path).unwrap().db;
    let body = ChunkBodyEncoder::default().encode("common").unwrap();
    writer
        .execute_batch(
            "INSERT INTO search_chat_state VALUES ('chat','view','indexed',10000,10000,NULL,'now')",
        )
        .unwrap();
    writer
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<10000)
            INSERT INTO search_chunks SELECT i,'chat','view',i,1,NULL,? FROM n",
            [body],
        )
        .unwrap();
    writer
        .execute_batch(
            "INSERT INTO search_chunks_fts(rowid,body) SELECT id,'common' FROM search_chunks",
        )
        .unwrap();
    let mut reader = open_search_read_database(&path).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let cancelled = calls.clone();
    let budget = SearchScanBudget::new(
        Instant::now(),
        Duration::from_secs(30),
        FIRST_PASS_LIMIT,
        move || cancelled.fetch_add(1, Ordering::Relaxed) > 1_000,
    );
    let progress = budget.clone();
    reader
        .progress_handler(1000, Some(move || progress.should_interrupt()))
        .unwrap();
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: "chat".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 10_000,
    }];
    let query = compile_chat_search_query("common", None);
    let error = search_transcript_index_with(
        &reader,
        SearchIndexOptions {
            role: None,
            query: &query,
            allowed_chats: &allowed,
            order: TranscriptSearchOrder::Relevance,
            mode: ChatSearchResultMode::Page,
            offset: None,
            limit: None,
            snippet_limit: None,
        },
        &mut ChunkBodyDecoder::default(),
        &budget,
    )
    .unwrap_err();
    assert!(matches!(
        error,
        SearchError::Sql(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted)
    ));
    assert!(calls.load(Ordering::Relaxed) > 1_000);
    reader.progress_handler(0, None::<fn() -> bool>).unwrap();
    let result = search_transcript_index_v1(
        &mut reader,
        SearchIndexOptions {
            role: None,
            query: &query,
            allowed_chats: &allowed,
            order: TranscriptSearchOrder::Relevance,
            mode: ChatSearchResultMode::Page,
            offset: None,
            limit: None,
            snippet_limit: None,
        },
    )
    .unwrap();
    assert_eq!(result.results.len(), 1);
}
