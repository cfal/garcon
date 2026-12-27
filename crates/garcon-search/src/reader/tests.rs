use std::{path::Path, time::Duration};

use garcon_contract::chat_search::{
    ChatSearchResultMode, ChatSearchRole, compile_chat_search_query,
};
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
    search_role(reader, request_id, text, allowed_chats, None)
}

fn search_role(
    reader: &mut Reader,
    request_id: u64,
    text: &str,
    allowed_chats: Vec<TranscriptSearchAllowedChat>,
    role: Option<ChatSearchRole>,
) -> Result<SearchIndexResult, WorkerFailure> {
    search_role_at(
        reader,
        request_id,
        text,
        allowed_chats,
        role,
        tokio::time::Instant::now(),
        100,
    )
}

fn search_role_at(
    reader: &mut Reader,
    request_id: u64,
    text: &str,
    allowed_chats: Vec<TranscriptSearchAllowedChat>,
    role: Option<ChatSearchRole>,
    started: tokio::time::Instant,
    limit: u64,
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
        role,
        started,
        query: compile_chat_search_query(text, None),
        order: TranscriptSearchOrder::Relevance,
        mode: ChatSearchResultMode::Page,
        offset: 0,
        limit,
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
        VALUES ('outside','view','indexed',2000,2000,NULL,'now')",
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
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2000)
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
fn past_start_uses_real_status_when_scan_time_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    seed_filtered_scan(&path);
    let mut reader = Reader {
        db: Some(open_search_read_database(&path).unwrap()),
        ..Reader::default()
    };
    let result = search_role_at(
        &mut reader,
        1,
        "rare",
        allowed_chats(),
        None,
        tokio::time::Instant::now() - Duration::from_secs(4),
        100,
    )
    .unwrap();
    assert_eq!(result.index.indexed_chat_count, 100);
    assert_eq!(result.index.pending_chat_count, 0);
    assert!(result.results.is_empty());
    assert_eq!(result.page.total, 0);
    assert!(result.index.results_truncated);
}

#[test]
fn past_start_cuts_only_snippets_and_preserves_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    seed_filtered_scan(&path);
    let mut reader = Reader {
        db: Some(open_search_read_database(&path).unwrap()),
        scan_budget: Duration::from_secs(30),
        ..Reader::default()
    };
    let result = search_role_at(
        &mut reader,
        1,
        "rare",
        allowed_chats(),
        None,
        tokio::time::Instant::now() - Duration::from_secs(5),
        10,
    )
    .unwrap();
    assert_eq!(result.results.len(), 10);
    assert_eq!(result.page.total, 12);
    assert!(result.page.has_more);
    assert_eq!(result.page.next_offset, Some(10));
    assert!(result.index.results_truncated);
    assert!(
        result
            .results
            .iter()
            .all(|hit| hit.matched_message_count > 0 && hit.snippets.is_empty())
    );
}

#[test]
fn dropped_reply_and_retirement_interrupt_cut_scans_and_leave_the_connection_usable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("index.sqlite");
    let db = open_search_database(&path).unwrap().db;
    let body = ChunkBodyEncoder::default().encode("common").unwrap();
    db.execute_batch(
        "INSERT INTO search_chat_state VALUES ('chat','view','indexed',2000,2000,NULL,'now')",
    )
    .unwrap();
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2000)
        INSERT INTO search_chunks SELECT i,'chat','view',i,1,NULL,? FROM n",
        [body],
    )
    .unwrap();
    db.execute_batch(
        "INSERT INTO search_chunks_fts(rowid,body)
        SELECT id,CASE WHEN id<=200 THEN 'rare' ELSE 'common' END FROM search_chunks",
    )
    .unwrap();
    let mut reader = Reader {
        db: Some(open_search_read_database(&path).unwrap()),
        scan_budget: Duration::from_secs(30),
        ..Reader::default()
    };
    let mut interrupted = [0, 0];
    for request_id in 1..=40 {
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
            started: tokio::time::Instant::now(),
            query: compile_chat_search_query("common", None),
            order: TranscriptSearchOrder::Relevance,
            mode: ChatSearchResultMode::Page,
            offset: 0,
            limit: 20,
            snippet_limit: 1,
        });
        reader
            .process(request_id, ReaderRequest::Search(start), &reply, &retired)
            .unwrap();
        let frame = ReaderFrame::SearchAllowlistChunk {
            chunk_index: 0,
            done: true,
            allowed_chats: vec![TranscriptSearchAllowedChat {
                chat_id: "chat".into(),
                transcript_view_id: "view".into(),
                through_ordinal: 2000,
            }],
        };
        let worker_retired = retired.clone();
        let reader = &mut reader;
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                reader.process(
                    request_id,
                    ReaderRequest::Search(frame),
                    &reply,
                    &worker_retired,
                )
            });
            std::thread::yield_now();
            if request_id % 2 == 0 {
                receive.close();
            } else {
                retired.cancel();
            }
            worker.join().unwrap()
        });
        if let Err(failure) = result {
            assert_eq!(failure.code, "READER_INTERNAL");
            interrupted[request_id as usize % 2] += 1;
        }
        if interrupted.iter().all(|count| *count > 0) {
            break;
        }
    }
    assert!(interrupted.iter().all(|count| *count > 0));
    let result = search(
        &mut reader,
        100,
        "rare",
        vec![TranscriptSearchAllowedChat {
            chat_id: "chat".into(),
            transcript_view_id: "view".into(),
            through_ordinal: 2000,
        }],
    )
    .unwrap();
    assert!(!result.index.results_truncated);
    assert_eq!(result.results[0].matched_message_count, 200);
}
