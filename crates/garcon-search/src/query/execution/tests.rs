use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use garcon_contract::chat_search::compile_chat_search_query;

use super::*;
use crate::schema::{ChunkBodyEncoder, open_search_database, open_search_read_database};

fn add_chat_with_id(db: &Connection, chat_id: &str, bodies: &[&str], first_id: i64) {
    let target = bodies.len() as i64;
    db.execute_batch("BEGIN").unwrap();
    db.execute(
        "INSERT INTO search_chat_state VALUES (?,'view','indexed',?,?,NULL,'now')",
        rusqlite::params![chat_id, target, target],
    )
    .unwrap();
    let mut encoder = ChunkBodyEncoder::default();
    for (offset, body) in bodies.iter().enumerate() {
        let id = first_id + offset as i64;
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

const CUT_AT: usize = 1_000;

fn install_cut(
    reader: &mut Connection,
    budget: &SearchScanBudget,
    calls: Arc<AtomicUsize>,
    at: usize,
) {
    let progress = budget.clone();
    reader
        .progress_handler(
            1,
            Some(move || {
                if calls.fetch_add(1, Ordering::Relaxed) + 1 == at {
                    progress.set_relative(Duration::ZERO);
                }
                progress.should_interrupt()
            }),
        )
        .unwrap();
}

fn search_with_cut(
    reader: &mut Connection,
    query: &garcon_contract::chat_search::ChatSearchQueryV1,
    allowed: &[TranscriptSearchAllowedChat],
    at: usize,
) -> SearchIndexResult {
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
    install_cut(reader, &budget, Arc::new(AtomicUsize::new(0)), at);
    search_transcript_index_with(
        reader,
        options(query, allowed),
        &mut ChunkBodyDecoder::default(),
        &budget,
    )
    .unwrap()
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
            "INSERT INTO search_chat_state VALUES ('chat','view','indexed',1000,1000,NULL,'now')",
        )
        .unwrap();
    writer
        .execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000)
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
        cancelled.fetch_add(1, Ordering::Relaxed) > 100
    });
    let progress = budget.clone();
    reader
        .progress_handler(1000, Some(move || progress.should_interrupt()))
        .unwrap();
    let allowed = [TranscriptSearchAllowedChat {
        chat_id: "chat".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 1_000,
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
    assert!(calls.load(Ordering::Relaxed) > 100);
    reader.progress_handler(0, None::<fn() -> bool>).unwrap();
    let result = search_transcript_index_v1(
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
    stage_allowed(&reader, &allowed).unwrap();
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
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
    let staged = stage_chunks(&snapshot, None, &budget).unwrap();
    assert!(staged);
    assert!(!snapshot.is_autocommit());
    assert_eq!(budget.deadline.load(AtomicOrdering::Relaxed), u64::MAX);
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

fn term_scope() -> Vec<TranscriptSearchAllowedChat> {
    vec![
        TranscriptSearchAllowedChat {
            chat_id: "chat-001".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 2,
        },
        TranscriptSearchAllowedChat {
            chat_id: "outside".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 300,
        },
    ]
}

#[test]
fn cut_multi_term_queries_in_both_orders() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat_with_id(
        &db,
        "chat-001",
        &["rare alpha beta", "rare alpha beta gamma"],
        1_000_000,
    );
    add_chat_with_id(&db, "outside", &vec!["alpha beta"; 300], 1_000);
    let allowed = term_scope();
    for text in ["\"alpha\" \"rare\"", "\"rare\" \"alpha\""] {
        let query = compile_chat_search_query(text, None);
        let result = search_with_cut(
            &mut open_search_read_database(&path).unwrap(),
            &query,
            &allowed,
            CUT_AT,
        );
        assert!(!result.results.is_empty(), "{text}");
        assert!(result.index.results_truncated, "{text}");
        assert!(
            result
                .results
                .iter()
                .flat_map(|hit| &hit.snippets)
                .all(|snippet| snippet.text.contains("rare") && snippet.text.contains("alpha"))
        );
    }
}

#[test]
fn cut_author_filter_keeps_partial_results() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat_with_id(
        &db,
        "chat-001",
        &["rare alpha beta", "rare alpha beta gamma"],
        1_000_000,
    );
    add_chat_with_id(&db, "outside", &vec!["alpha beta"; 10_000], 1_000);
    db.execute_batch(
        "UPDATE search_chunks SET role=CASE WHEN id%2=0 THEN 0 ELSE 1 END WHERE chat_id='outside';
        DROP INDEX search_chunks_role",
    )
    .unwrap();
    let query = compile_chat_search_query("alpha", None);
    let mut scope = term_scope();
    scope[1].through_ordinal = 10_000;
    for index in 0..10 {
        scope.push(TranscriptSearchAllowedChat {
            chat_id: format!("empty-{index}"),
            transcript_view_id: "view".into(),
            through_ordinal: 0,
        });
    }
    let mut options = options(&query, &scope);
    options.role = Some(garcon_contract::chat_search::ChatSearchRole::Assistant);
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
    let mut reader = open_search_read_database(&path).unwrap();
    install_cut(&mut reader, &budget, Arc::new(AtomicUsize::new(0)), 2_000);
    let result =
        search_transcript_index_with(&reader, options, &mut ChunkBodyDecoder::default(), &budget)
            .unwrap();
    assert!(!result.results.is_empty());
    assert!(result.index.results_truncated);
}

#[test]
fn cut_literal_after_processed_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat_with_id(&db, "literal", &vec!["#rare"; 100], 1_000_000);
    add_chat_with_id(&db, "outside", &vec!["rare"; 300], 1_000);
    let allowed = vec![
        TranscriptSearchAllowedChat {
            chat_id: "literal".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 100,
        },
        TranscriptSearchAllowedChat {
            chat_id: "outside".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 300,
        },
    ];
    let query = compile_chat_search_query("#rare", None);
    let result = search_with_cut(
        &mut open_search_read_database(&path).unwrap(),
        &query,
        &allowed,
        CUT_AT,
    );
    assert!(result.index.results_truncated);
    assert!(
        result
            .results
            .iter()
            .flat_map(|hit| &hit.snippets)
            .all(|snippet| snippet.text.contains("#rare"))
    );
    assert!(!result.results.is_empty());
}

#[test]
fn cut_hydration_keeps_the_page_and_omits_only_snippets() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat_with_id(&db, "chat-001", &["rare", "rare"], 1);
    add_chat_with_id(&db, "chat-002", &["rare"], 1_000);
    let keys = [
        ("chat-001".to_owned(), "view".to_owned()),
        ("chat-002".to_owned(), "view".to_owned()),
    ];
    let mut found = IndexMap::new();
    found.insert(
        keys[0].clone(),
        TermMatch {
            rank: 1.0,
            rows: vec![
                Candidate {
                    id: 1,
                    ordinal: 1,
                    rank: 1.0,
                },
                Candidate {
                    id: 2,
                    ordinal: 2,
                    rank: 1.0,
                },
            ],
        },
    );
    found.insert(
        keys[1].clone(),
        TermMatch {
            rank: 1.0,
            rows: vec![Candidate {
                id: 1_000,
                ordinal: 1,
                rank: 1.0,
            }],
        },
    );
    let matches = [TermMatches {
        matches: found,
        truncated: false,
    }];
    let page = [(&keys[0], 1.0), (&keys[1], 1.0)];
    let query = compile_chat_search_query("rare", None);
    let terms = compile_structured_terms(&query).unwrap();
    let budget = SearchScanBudget::new(Instant::now(), Duration::from_secs(30), || false);
    let mut reader = open_search_read_database(&path).unwrap();
    reader.prepare_cached(READ_CHUNK).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    install_cut(&mut reader, &budget, calls.clone(), 1);
    let (results, truncated) = hydrate(
        &reader,
        &page,
        &terms,
        &matches,
        1,
        &budget,
        &mut ChunkBodyDecoder::default(),
    )
    .unwrap();
    assert!(truncated);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].matched_message_count, 2);
    assert_eq!(results[1].matched_message_count, 1);
    assert!(results.iter().all(|hit| hit.snippets.is_empty()));
}

#[test]
fn past_start_preserves_a_fair_share_for_each_term() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    add_chat_with_id(
        &db,
        "chat-001",
        &["rare alpha beta", "rare alpha beta gamma"],
        1_000_000,
    );
    add_chat_with_id(&db, "outside", &vec!["alpha beta"; 300], 1_000);
    let query = compile_chat_search_query("\"rare\" \"gamma\"", None);
    let budget = SearchScanBudget::new(
        Instant::now() - Duration::from_millis(3_200),
        SEARCH_QUERY_SCAN_BUDGET,
        || false,
    );
    let result = search_transcript_index_with(
        &open_search_read_database(&path).unwrap(),
        options(&query, &term_scope()),
        &mut ChunkBodyDecoder::default(),
        &budget,
    )
    .unwrap();
    assert_eq!(result.results.len(), 1);
    assert!(!result.index.results_truncated);
}
