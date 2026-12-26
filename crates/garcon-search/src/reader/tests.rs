use std::{path::Path, time::Duration};

use garcon_contract::chat_search::{ChatSearchResultMode, compile_chat_search_query};
use rusqlite::params;

use super::*;
use crate::{
    query::{SearchIndexResult, TranscriptSearchOrder},
    schema::{ChunkBodyEncoder, open_search_database},
    worker_protocol::WorkerIdentity,
};

fn search(
    reader: &mut Reader,
    request_id: u64,
    text: &str,
    allowed_chats: Vec<TranscriptSearchAllowedChat>,
) -> Result<SearchIndexResult, WorkerFailure> {
    let retired = CancellationToken::new();
    let (send, _receive) = mpsc::channel(1);
    let reply = Reply {
        identity: WorkerIdentity {
            epoch: 1,
            request_id,
        },
        send,
    };
    let start = ReaderFrame::SearchStart(ReaderSearch {
        role: None,
        query: compile_chat_search_query(text, None),
        order: TranscriptSearchOrder::Relevance,
        mode: ChatSearchResultMode::Page,
        offset: 0,
        limit: 100,
        snippet_limit: 1,
    });
    reader.process(request_id, ReaderRequest::Search(start), &reply, &retired)?;
    let frame = ReaderFrame::SearchAllowlistChunk {
        chunk_index: 0,
        done: true,
        allowed_chats,
    };
    let Some(ReaderEvent::SearchResult(result)) =
        reader.process(request_id, ReaderRequest::Search(frame), &reply, &retired)?
    else {
        panic!("missing search result")
    };
    Ok(result)
}

fn allowed_chats() -> Vec<TranscriptSearchAllowedChat> {
    (1..=100)
        .map(|index| TranscriptSearchAllowedChat {
            chat_id: format!("chat-{index:03}"),
            transcript_view_id: "view".into(),
            through_ordinal: 2,
        })
        .collect()
}

fn seed_filtered_scan(path: &Path) {
    let db = open_search_database(path).unwrap().db;
    let mut encoder = ChunkBodyEncoder::default();
    let gamma = encoder.encode("rare alpha beta gamma").unwrap();
    let rare = encoder.encode("rare alpha beta").unwrap();
    let other = encoder.encode("other").unwrap();
    let outside = encoder.encode("alpha beta").unwrap();
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100)
        INSERT INTO search_chat_state
        SELECT printf('chat-%03d',i),'view','indexed',2,2,NULL,'now' FROM n;
        INSERT INTO search_chat_state
        VALUES ('outside','view','indexed',200000,200000,NULL,'now')",
    )
    .unwrap();
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<100)
        INSERT INTO search_chunks
        SELECT i,printf('chat-%03d',i),'view',1,1,NULL,
            CASE WHEN i<=2 THEN ?1 WHEN i<=12 THEN ?2 ELSE ?3 END FROM n",
        params![gamma, rare, other],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO search_chunks_fts(rowid,body)
        SELECT id,CASE WHEN id<=2 THEN 'rare alpha beta gamma'
            WHEN id<=12 THEN 'rare alpha beta' ELSE 'other' END FROM search_chunks",
    )
    .unwrap();
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<200000)
        INSERT INTO search_chunks SELECT 999+i,'outside','view',i,1,NULL,? FROM n",
        [outside],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO search_chunks_fts(rowid,body) SELECT id,'alpha beta' FROM search_chunks WHERE chat_id='outside'",
    )
    .unwrap();
    db.execute(
        "INSERT INTO search_chunks VALUES (1000000,'chat-001','view',2,1,NULL,?)",
        [rare],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO search_chunks_fts(rowid,body) VALUES (1000000,'rare alpha beta')",
    )
    .unwrap();
}

#[test]
fn scan_budget_preserves_partial_multi_term_results_and_reader_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    seed_filtered_scan(&path);
    let mut reader = Reader {
        db: Some(open_search_read_database(&path).unwrap()),
        scan_budget: Duration::from_millis(100),
        ..Reader::default()
    };
    reader.scan_budget = Duration::from_millis(100);
    let result = search(&mut reader, 1, "\"alpha\" \"rare\"", allowed_chats()).unwrap();
    assert!(result.index.results_truncated);
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.page.total, 1);
    assert_eq!(result.results[0].chat_id, "chat-001");
    assert!(
        result.results[0]
            .snippets
            .iter()
            .all(|snippet| snippet.text.contains("rare") && snippet.text.contains("alpha"))
    );

    reader.scan_budget = Duration::from_secs(30);
    for (request_id, text, expected) in [
        (4, "\"alpha\" \"rare\"", 12),
        (5, "\"rare\" \"gamma\"", 2),
        (6, "\"rare\" \"delta\"", 0),
    ] {
        let result = search(&mut reader, request_id, text, allowed_chats()).unwrap();
        assert!(!result.index.results_truncated, "{text}");
        assert_eq!(result.results.len(), expected, "{text}");
        assert_eq!(result.page.total, expected as u64, "{text}");
    }
    let filtered = search(&mut reader, 7, "\"rare\"", allowed_chats()).unwrap();
    let mut unfiltered = allowed_chats();
    unfiltered.push(TranscriptSearchAllowedChat {
        chat_id: "outside".into(),
        transcript_view_id: "view".into(),
        through_ordinal: 200_000,
    });
    let result = search(&mut reader, 8, "\"rare\"", unfiltered).unwrap();
    assert!(!filtered.index.results_truncated);
    assert!(!result.index.results_truncated);
    assert_eq!(result.results, filtered.results);
    assert_eq!(result.page, filtered.page);
}

#[test]
fn zero_scan_budget_returns_truncated_empty_results() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    seed_filtered_scan(&path);
    for (request_id, text) in [(1, "\"rare\" \"gamma\""), (2, "\"rare\" \"delta\"")] {
        let mut reader = Reader {
            db: Some(open_search_read_database(&path).unwrap()),
            scan_budget: Duration::ZERO,
            ..Reader::default()
        };
        let result = search(&mut reader, request_id, text, allowed_chats()).unwrap();
        assert!(result.index.results_truncated, "{text}: {result:?}");
        assert!(result.results.is_empty(), "{text}");
        assert_eq!(result.page.total, 0, "{text}");
    }
}

#[test]
fn dropped_reply_and_retirement_interrupt_cut_scans_and_leave_the_connection_usable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    let body = ChunkBodyEncoder::default().encode("marker").unwrap();
    db.execute_batch(
        "INSERT INTO search_chat_state VALUES ('chat','view','indexed',200,200,NULL,'now')",
    )
    .unwrap();
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<200)
        INSERT INTO search_chunks SELECT i,'chat','view',i,1,NULL,? FROM n",
        [body],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO search_chunks_fts(rowid,body) SELECT id,'marker' FROM search_chunks",
    )
    .unwrap();
    let mut reader = Reader {
        db: Some(open_search_read_database(&path).unwrap()),
        scan_budget: Duration::ZERO,
        ..Reader::default()
    };
    for request_id in [1, 2, 3] {
        let retired = CancellationToken::new();
        let (send, mut receive) = mpsc::channel(1);
        let reply = Reply {
            identity: WorkerIdentity {
                epoch: 1,
                request_id,
            },
            send,
        };
        let start = ReaderFrame::SearchStart(ReaderSearch {
            role: None,
            query: compile_chat_search_query("marker", None),
            order: TranscriptSearchOrder::Relevance,
            mode: ChatSearchResultMode::Page,
            offset: 0,
            limit: 20,
            snippet_limit: 1,
        });
        reader
            .process(request_id, ReaderRequest::Search(start), &reply, &retired)
            .unwrap();
        if request_id == 1 {
            receive.close();
        } else if request_id == 2 {
            retired.cancel();
        } else {
            reader.scan_budget = Duration::from_secs(30);
        }
        let frame = ReaderFrame::SearchAllowlistChunk {
            chunk_index: 0,
            done: true,
            allowed_chats: vec![TranscriptSearchAllowedChat {
                chat_id: "chat".into(),
                transcript_view_id: "view".into(),
                through_ordinal: 200,
            }],
        };
        let result = reader.process(request_id, ReaderRequest::Search(frame), &reply, &retired);
        if request_id != 3 {
            assert_eq!(result.unwrap_err().code, "READER_INTERNAL");
        } else {
            let Some(ReaderEvent::SearchResult(result)) = result.unwrap() else {
                panic!("missing search result")
            };
            assert!(!result.index.results_truncated);
            assert_eq!(result.results[0].matched_message_count, 200);
        }
    }
}
