use std::future::ready;

use garcon_contract::chat_search::ChatSearchSnippetRole;

use crate::{
    rows::SearchMessageRowInput,
    schema::{SearchSyncMode, list_chat_states},
    worker_protocol::WorkerIdentity,
};

use super::*;

fn begin(view: &str) -> IndexerRequest {
    IndexerRequest::SyncBegin {
        mode: SearchSyncMode::Replace,
        chat_id: "0000000000000001".into(),
        transcript_view_id: view.into(),
        expected_after_ordinal: 0,
        target_through: 1,
    }
}

fn rows() -> IndexerRequest {
    IndexerRequest::SyncRows {
        frame_index: 0,
        advance_to: 1,
        rows: vec![HistoricalSearchMessageRow {
            ordinal: 1,
            row: SearchMessageRowInput {
                role: ChatSearchSnippetRole::Assistant,
                timestamp: None,
                body: "Synthetic row".into(),
            },
        }],
    }
}

#[tokio::test(start_paused = true)]
async fn reopening_during_a_yield_fences_both_ingest_and_stale_cleanup() {
    let directory = tempfile::Builder::new()
        .prefix("search-reopen-")
        .tempdir()
        .unwrap();
    let (send, _read) = mpsc::channel(1);
    let reply = Reply {
        identity: WorkerIdentity {
            epoch: 1,
            request_id: 4,
        },
        send,
    };

    for (test_name, cleanup) in [("rows", false), ("cleanup", true)] {
        let state = RefCell::new(Indexer::default());
        let old = directory.path().join(format!("{test_name}-old.sqlite"));
        let new = directory.path().join(format!("{test_name}-new.sqlite"));
        process(&state, 1, IndexerRequest::Open(old), &reply)
            .await
            .unwrap();
        if cleanup {
            process(&state, 2, begin("old"), &reply).await.unwrap();
            process(&state, 2, rows(), &reply).await.unwrap();
            process(&state, 2, IndexerRequest::SyncFinish, &reply)
                .await
                .unwrap();
        }
        assert!(
            matches!(process(&state, 4, begin("current"), &reply).await.unwrap(), IndexerEvent::SyncAccepted { current: false, stale_rows, .. } if stale_rows == cleanup)
        );

        state.borrow_mut().duty_debt = Duration::from_secs(10);
        let work = if cleanup {
            IndexerRequest::SyncCleanup
        } else {
            rows()
        };
        let mut suspended = std::pin::pin!(process(&state, 4, work, &reply));
        tokio::select! { biased;
            _ = &mut suspended => panic!("{test_name} did not reach its duty wait"),
            () = ready(()) => {},
        }
        assert_eq!(state.borrow().checkpoint_due.is_some(), cleanup);
        process(&state, 5, IndexerRequest::Open(new), &reply)
            .await
            .unwrap();
        assert_eq!(
            suspended.await.unwrap_err().code,
            "INDEXER_UNAVAILABLE",
            "{test_name}"
        );
        assert!(state.borrow().syncs.is_empty());
        assert!(state.borrow().checkpoint_due.is_none());
        assert!(
            list_chat_states(state.borrow().db().unwrap())
                .unwrap()
                .is_empty()
        );
    }
}

struct CorruptIndex {
    _directory: tempfile::TempDir,
    path: std::path::PathBuf,
    state: RefCell<Indexer>,
    closed: CancellationToken,
    send: mpsc::Sender<(WorkerIdentity, Result<IndexerEvent, WorkerError>)>,
    replies: mpsc::Receiver<(WorkerIdentity, Result<IndexerEvent, WorkerError>)>,
}

impl CorruptIndex {
    async fn new(rows: u64) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("search-corrupt-")
            .tempdir()
            .unwrap();
        let path = directory.path().join("index.sqlite");
        let (send, replies) = mpsc::channel(8);
        let mut index = Self {
            _directory: directory,
            path: path.clone(),
            state: RefCell::new(Indexer::default()),
            closed: CancellationToken::new(),
            send,
            replies,
        };
        let synced = HistoricalSearchMessageRow {
            ordinal: 0,
            row: SearchMessageRowInput {
                role: ChatSearchSnippetRole::Assistant,
                timestamp: None,
                body: "Synthetic row".into(),
            },
        };
        let ordinals: Vec<u64> = (1..=rows).collect();
        let frames = ordinals
            .chunks(crate::worker_protocol::MAX_ROWS_PER_FRAME)
            .enumerate()
            .map(|(frame_index, ordinals)| {
                (
                    2,
                    IndexerRequest::SyncRows {
                        frame_index: frame_index as u64,
                        advance_to: ordinals[ordinals.len() - 1],
                        rows: ordinals
                            .iter()
                            .map(|&ordinal| HistoricalSearchMessageRow {
                                ordinal,
                                ..synced.clone()
                            })
                            .collect(),
                    },
                )
            });
        let requests = [
            (1, IndexerRequest::Open(path)),
            (
                2,
                IndexerRequest::SyncBegin {
                    mode: SearchSyncMode::Replace,
                    chat_id: "0000000000000001".into(),
                    transcript_view_id: "view".into(),
                    expected_after_ordinal: 0,
                    target_through: rows,
                },
            ),
        ]
        .into_iter()
        .chain(frames)
        .chain([(2, IndexerRequest::SyncFinish)]);
        for (request_id, request) in requests {
            index.handle(request_id, request).await;
            assert!(index.replies.recv().await.unwrap().1.is_ok());
        }
        index
            .state
            .borrow()
            .db
            .as_ref()
            .unwrap()
            .execute(
                "UPDATE search_chunks SET body_zstd = X'00' WHERE ordinal = ?",
                [rows as i64],
            )
            .unwrap();
        index
    }

    fn command(
        &self,
        request_id: u64,
        request: IndexerRequest,
    ) -> Command<IndexerRequest, IndexerEvent> {
        let identity = WorkerIdentity {
            epoch: 1,
            request_id,
        };
        Command {
            completion: None,
            identity,
            request,
            reply: Reply {
                identity,
                send: self.send.clone(),
            },
        }
    }

    async fn handle(&self, request_id: u64, request: IndexerRequest) {
        handle(&self.state, self.command(request_id, request), &self.closed).await;
    }

    fn chunk_count(&self) -> i64 {
        self.state
            .borrow()
            .db
            .as_ref()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM search_chunks", [], |row| row.get(0))
            .unwrap()
    }
}

fn delete_chat() -> IndexerRequest {
    IndexerRequest::DeleteChat {
        chat_id: "0000000000000001".into(),
    }
}

fn is_corrupt(result: &Result<IndexerEvent, WorkerError>) -> bool {
    matches!(
        result,
        Err(WorkerError::Failure(failure)) if failure.code == crate::schema::SEARCH_INDEX_CORRUPT
    )
}

#[tokio::test(start_paused = true)]
async fn a_corrupt_delete_reports_its_own_failure_while_a_bystander_request_succeeds() {
    let mut index = CorruptIndex::new(513).await;
    let pinned = rusqlite::Connection::open(&index.path).unwrap();
    pinned.execute_batch("BEGIN").unwrap();
    let snapshot: i64 = pinned
        .query_row("SELECT COUNT(*) FROM search_chunks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(snapshot, 513);

    index.state.borrow_mut().duty_debt = Duration::from_secs(10);
    let delete = index.command(3, delete_chat());
    let mut delete = std::pin::pin!(handle(&index.state, delete, &index.closed));
    tokio::select! { biased;
        () = &mut delete => panic!("the first delete batch did not reach its duty wait"),
        () = ready(()) => {},
    }
    assert!(index.state.borrow().checkpoint_due.is_some());
    index.handle(4, IndexerRequest::StatusSnapshot).await;
    let (identity, status) = index.replies.recv().await.unwrap();
    assert_eq!(identity.request_id, 4);
    assert!(matches!(
        status,
        Ok(IndexerEvent::Status { counts }) if counts.indexed == 1
    ));
    assert!(!index.closed.is_cancelled());

    delete.await;
    let (identity, progress) = index.replies.recv().await.unwrap();
    assert_eq!(identity.request_id, 3);
    assert!(matches!(
        progress,
        Ok(IndexerEvent::DeleteProgress { deleted_rows: 512 })
    ));
    let (identity, deleted) = index.replies.recv().await.unwrap();
    assert_eq!(identity.request_id, 3);
    assert!(is_corrupt(&deleted));
    assert!(!index.closed.is_cancelled());
    assert_eq!(index.chunk_count(), 1);
    assert_eq!(
        list_chat_states(index.state.borrow().db().unwrap())
            .unwrap()
            .len(),
        1
    );
    pinned.execute_batch("COMMIT").unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_corrupt_delete_reports_before_paying_its_duty() {
    let mut index = CorruptIndex::new(1).await;
    let debt = Duration::from_secs(60);
    index.state.borrow_mut().duty_debt = debt;
    let started = tokio::time::Instant::now();
    index.handle(3, delete_chat()).await;
    let (identity, deleted) = index.replies.recv().await.unwrap();
    assert_eq!(identity.request_id, 3);
    assert!(is_corrupt(&deleted));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(index.state.borrow().duty_debt >= debt);
    assert_eq!(index.chunk_count(), 1);
}

#[test]
fn state_pages_use_compact_json_bytes_and_resume_after_the_last_emitted_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_or_create_search_database(&dir.path().join("state.sqlite"))
        .unwrap()
        .db;
    assert_eq!(
        chat_state_page(&db, None, MAX_FRAME_BYTES).unwrap(),
        (vec![], false)
    );
    for id in ["a\n", "b\"", "c\\"] {
        db.execute(
            "INSERT INTO search_chat_state VALUES (?, ?, 'indexed', 1, 1, NULL, 'synthetic')",
            [id, &"\u{1}".repeat(256)],
        )
        .unwrap();
    }
    let all = list_chat_states(&db).unwrap();
    let bytes = serde_json::to_vec(&all[..2]).unwrap().len();
    let (exact, more) = chat_state_page(&db, None, bytes).unwrap();
    assert!(more);
    assert_eq!(exact, all[..2]);
    let (short, more) = chat_state_page(&db, None, bytes - 1).unwrap();
    assert!(more);
    assert_eq!(short, all[..1]);
    let (rest, more) = chat_state_page(&db, Some(&short[0].chat_id), bytes).unwrap();
    assert!(!more);
    assert_eq!(rest, all[1..]);
    assert!(matches!(
        chat_state_page(&db, None, 2),
        Err(SearchSchemaError::RowTooLarge)
    ));
}

#[tokio::test(start_paused = true)]
async fn state_pages_reject_reopen_between_requests_and_during_duty() {
    let dir = tempfile::tempdir().unwrap();
    let state = RefCell::new(Indexer::default());
    let (send, _read) = mpsc::channel(1);
    let reply = Reply {
        identity: WorkerIdentity {
            epoch: 1,
            request_id: 1,
        },
        send,
    };
    let open = || IndexerRequest::Open(dir.path().join("index.sqlite"));
    process(&state, 1, open(), &reply).await.unwrap();
    state.borrow_mut().duty_debt = Duration::from_secs(5);
    let mut suspended =
        std::pin::pin!(process(&state, 2, IndexerRequest::ChatStates(None), &reply));
    tokio::select! { biased;
        _ = &mut suspended => panic!("expected a duty wait"),
        () = ready(()) => {},
    }
    process(&state, 3, open(), &reply).await.unwrap();
    assert_eq!(suspended.await.unwrap_err().code, "INDEXER_UNAVAILABLE");
    let cursor = crate::worker_protocol::ChatStateCursor {
        generation: 1,
        after: "first".into(),
    };
    assert_eq!(
        process(&state, 4, IndexerRequest::ChatStates(Some(cursor)), &reply)
            .await
            .unwrap_err()
            .code,
        "INDEXER_UNAVAILABLE"
    );
}

#[tokio::test]
async fn interrupted_role_index_is_rebuilt_while_requests_wait() {
    use crate::worker_supervisor::Response;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("role.sqlite");
    let mut db = open_or_create_search_database(&path).unwrap().db;
    db.execute_batch("INSERT INTO search_chat_state VALUES ('chat','view','indexed',10000,10000,NULL,'synthetic');
        WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i<10000)
        INSERT INTO search_chunks SELECT i,'chat','view',i,0,NULL,zeroblob(10) FROM rows").unwrap();
    build_role_index(&mut db, || true).unwrap();
    assert!(!crate::schema::has_role_index(&db).unwrap());
    let mut checks = 0;
    let error = build_role_index(&mut db, move || {
        checks += 1;
        checks > 1
    })
    .unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::OperationInterrupted)
    );
    drop(db);
    let mut build = test_fault::hold(crate::fault_points::ROLE_INDEX_BUILD, &path);
    let slot = indexer_slot();
    let deadline = Duration::from_secs(3);
    assert!(matches!(
        slot.start(path.clone(), None, deadline).await.unwrap(),
        IndexerEvent::Opened { recreated: false }
    ));
    let worker = slot.worker().unwrap();
    worker.start_maintenance();
    tokio::time::timeout(deadline, build.entered())
        .await
        .unwrap();
    let admitted = std::cell::Cell::new(0);
    let status = || {
        let input = std::iter::once(IndexerRequest::StatusSnapshot)
            .inspect(|_| admitted.set(admitted.get() + 1));
        worker.request(input, None, deadline, |_| Response::Complete)
    };
    let (a, b, c) = (status(), status(), status());
    tokio::pin!(a, b, c);
    for request in [&mut a, &mut b, &mut c] {
        tokio::select! { biased;
            _ = request => panic!("request finished during index maintenance"),
            () = ready(()) => {},
        }
        assert_eq!(admitted.get(), 0);
    }
    build.release();
    let (a, b, c) = tokio::join!(a, b, c);
    assert_eq!(admitted.get(), 3);
    for reply in [a, b, c] {
        assert!(matches!(reply, Ok(IndexerEvent::Status { .. })));
    }
    slot.stop(deadline).await.unwrap();
    let db = open_or_create_search_database(&path).unwrap().db;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM search_chunks INDEXED BY search_chunks_role",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        10000
    );
}
