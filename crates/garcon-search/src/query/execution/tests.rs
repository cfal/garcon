use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use garcon_contract::chat_search::compile_chat_search_query;

use super::*;
use crate::schema::{ChunkBodyEncoder, open_search_database, open_search_read_database};

fn add_chat(db: &Connection, chat_id: &str, bodies: &[&str]) {
    let target = bodies.len() as i64;
    db.execute_batch("BEGIN").unwrap();
    db.execute(
        "INSERT INTO search_chat_state VALUES (?,'view','indexed',?,?,NULL,'now')",
        rusqlite::params![chat_id, target, target],
    )
    .unwrap();
    let base = db
        .query_row("SELECT COALESCE(MAX(id),0) FROM search_chunks", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap();
    let mut encoder = ChunkBodyEncoder::default();
    for (offset, body) in bodies.iter().enumerate() {
        let id = base + offset as i64 + 1;
        let ordinal = offset as i64 + 1;
        let compressed = encoder.encode(body).unwrap();
        db.execute(
            "INSERT INTO search_chunks VALUES (?1,?2,'view',?3,1,NULL,?4)",
            rusqlite::params![id, chat_id, ordinal, compressed],
        )
        .unwrap();
        db.execute(
            "INSERT INTO search_chunks_fts(rowid,body) VALUES (?1,?2)",
            rusqlite::params![id, body],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

fn options<'a>(
    query: &'a garcon_contract::chat_search::ChatSearchQueryV1,
    allowed_chats: &'a [TranscriptSearchAllowedChat],
) -> SearchIndexOptions<'a> {
    SearchIndexOptions {
        role: None,
        query,
        allowed_chats,
        order: TranscriptSearchOrder::Allowlist,
        mode: ChatSearchResultMode::Page,
        offset: None,
        limit: None,
        snippet_limit: None,
    }
}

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
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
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
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), move || {
        cancelled.fetch_add(1, Ordering::Relaxed) > 1_000
    });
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

#[test]
fn cancellation_wins_over_an_expired_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let writer = open_search_database(&path).unwrap().db;
    let body = ChunkBodyEncoder::default().encode("common").unwrap();
    writer
        .execute_batch(
            "INSERT INTO search_chat_state VALUES ('chat','view','indexed',1,1,NULL,'now')",
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO search_chunks VALUES (1,'chat','view',1,1,NULL,?)",
            [body],
        )
        .unwrap();
    writer
        .execute_batch("INSERT INTO search_chunks_fts(rowid,body) VALUES (1,'common')")
        .unwrap();
    let reader = open_search_read_database(&path).unwrap();
    let budget = SearchScanBudget::new(
        Instant::now() - Duration::from_secs(10),
        Duration::ZERO,
        || true,
    );
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: "chat".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 1,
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
}

#[test]
fn staging_write_finishes_with_the_snapshot_open() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let writer = open_search_database(&path).unwrap().db;
    let body = ChunkBodyEncoder::default().encode("common").unwrap();
    writer
        .execute_batch("DROP INDEX search_chunks_role")
        .unwrap();
    writer
        .execute_batch(
            "INSERT INTO search_chat_state VALUES ('original','view','indexed',250000,250000,NULL,'now')",
        )
        .unwrap();
    writer
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<250000)
            INSERT INTO search_chunks SELECT i,'original','view',i,1,NULL,? FROM n",
            [body],
        )
        .unwrap();
    writer
        .execute_batch(
            "INSERT INTO search_chunks_fts(rowid,body) SELECT id,'common' FROM search_chunks",
        )
        .unwrap();
    let mut reader = open_search_read_database(&path).unwrap();
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: "original".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 250_000,
    }];
    reader.execute_batch("PRAGMA temp_store=FILE").unwrap();
    stage_allowed(&reader, &allowed).unwrap();
    let budget = SearchScanBudget::new(Instant::now(), Duration::MAX, || false);
    let progress = budget.clone();
    reader
        .progress_handler(1000, Some(move || progress.should_interrupt()))
        .unwrap();
    let snapshot = reader.unchecked_transaction().unwrap();
    assert_eq!(
        snapshot.query_row("SELECT chat_id FROM search_chunks WHERE id=1", [], |row| {
            row.get::<_, String>(0)
        }),
        Ok("original".into())
    );
    let mut duration = Duration::from_micros(100);
    loop {
        assert!(
            duration < Duration::from_secs(60),
            "the probe never finished"
        );
        let started = Instant::now();
        budget.set_relative(duration);
        match stage_chunks(&snapshot, None, &budget) {
            Ok(staged) => {
                assert!(staged);
                assert!(!snapshot.is_autocommit());
                assert!(started.elapsed() >= duration);
                budget.lift();
                break;
            }
            Err(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) =>
            {
                assert!(!snapshot.is_autocommit());
                duration = duration * 5 / 4;
            }
            Err(error) => panic!("staging failed: {error}"),
        }
    }
    assert_eq!(
        snapshot.query_row(
            "SELECT count(*) FROM temp.search_scoped_chunks",
            [],
            |row| { row.get::<_, i64>(0) }
        ),
        Ok(250_000)
    );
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
fn small_scope_keeps_frontiers_authoritative_with_limited_steps() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat(&db, "wanted", &["731", "#731"]);
    add_chat(&db, "excluded", &vec!["#731"; SEARCH_QUERY_MATCH_ROW_LIMIT]);
    add_chat(&db, "newer", &["#731"]);
    let mut reader = open_search_read_database(&path).unwrap();
    reader.progress_handler(20_000, Some(|| true)).unwrap();
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
    let query = compile_chat_search_query("#731", None);
    let mut allowed = vec![
        TranscriptSearchAllowedChat {
            chat_id: "wanted".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 2,
        },
        TranscriptSearchAllowedChat {
            chat_id: "newer".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 1,
        },
    ];
    let result = search_transcript_index_with(
        &reader,
        options(&query, &allowed),
        &mut ChunkBodyDecoder::default(),
        &budget,
    )
    .unwrap();
    assert_eq!(result.page.total, 2);
    assert!(
        result
            .results
            .iter()
            .all(|hit| hit.matched_message_count == 1)
    );
    allowed.truncate(1);
    allowed[0].through_ordinal = 1;
    assert!(
        search_transcript_index_with(
            &reader,
            options(&query, &allowed),
            &mut ChunkBodyDecoder::default(),
            &budget,
        )
        .unwrap()
        .results
        .is_empty()
    );
    allowed[0].through_ordinal = 2;
    assert_eq!(
        search_transcript_index_with(
            &reader,
            options(&query, &allowed),
            &mut ChunkBodyDecoder::default(),
            &budget,
        )
        .unwrap()
        .results
        .len(),
        1
    );
    allowed[0].transcript_view_id = "stale-view".into();
    assert!(
        search_transcript_index_with(
            &reader,
            options(&query, &allowed),
            &mut ChunkBodyDecoder::default(),
            &budget,
        )
        .unwrap()
        .results
        .is_empty()
    );
}

#[test]
fn small_scope_skips_unrelated_chunks_with_limited_steps() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat(&db, "a", &["#731", "#731 appended"]);
    add_chat(&db, "middle", &vec!["#731"; 9_999]);
    add_chat(&db, "z", &["#731 newest"]);
    let mut allowed = vec![
        TranscriptSearchAllowedChat {
            chat_id: "a".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 2,
        },
        TranscriptSearchAllowedChat {
            chat_id: "z".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 1,
        },
    ];
    let middle = TranscriptSearchAllowedChat {
        chat_id: "middle".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 9_999,
    };
    let mut reader = open_search_read_database(&path).unwrap();
    reader.progress_handler(65_000, Some(|| true)).unwrap();
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
    let query = compile_chat_search_query("#731", None);
    let result = search_transcript_index_with(
        &reader,
        options(&query, &allowed),
        &mut ChunkBodyDecoder::default(),
        &budget,
    )
    .unwrap();
    let ids: Vec<_> = result
        .results
        .iter()
        .map(|hit| hit.chat_id.as_str())
        .collect();
    assert_eq!(ids, ["a", "z"]);
    assert_eq!(result.results[0].matched_message_count, 2);
    assert_eq!(result.results[1].matched_message_count, 1);
    assert!(!result.index.results_truncated);
    assert!(
        !reader
            .prepare("SELECT 1 FROM temp.search_scoped_chunks")
            .unwrap()
            .exists([])
            .unwrap()
    );
    allowed.push(middle);
    let mut padding = vec!["other"; 240_001];
    padding[..128].fill("newest");
    add_chat(&db, "padding", &padding);
    allowed.push(TranscriptSearchAllowedChat {
        chat_id: "padding".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 240_001,
    });
    reader
        .execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS search_scoped_chunks (
            id INTEGER PRIMARY KEY,
            allowed_id INTEGER NOT NULL,
            ordinal INTEGER NOT NULL
         ) STRICT;
        CREATE TEMP TRIGGER reject_staging BEFORE INSERT ON search_scoped_chunks
         BEGIN SELECT RAISE(ABORT, 'oversized scope staged'); END;",
        )
        .unwrap();
    reader.progress_handler(0, None::<fn() -> bool>).unwrap();
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
    let query = compile_chat_search_query("newest", None);
    let result = search_transcript_index_with(
        &reader,
        options(&query, &allowed),
        &mut ChunkBodyDecoder::default(),
        &budget,
    )
    .unwrap();
    let ids: Vec<_> = result
        .results
        .iter()
        .map(|hit| hit.chat_id.as_str())
        .collect();
    assert_eq!(ids, ["z", "padding"]);
    assert!(!result.index.results_truncated);
}
