use std::future::ready;

use garcon_contract::chat_search::ChatSearchSnippetRole;

use crate::{rows::SearchMessageRowInput, schema::SearchSyncMode, worker_protocol::WorkerIdentity};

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
        process(&state, 5, IndexerRequest::Open(new), &reply)
            .await
            .unwrap();
        assert_eq!(
            suspended.await.unwrap_err().code,
            "INDEXER_UNAVAILABLE",
            "{test_name}"
        );
        assert!(state.borrow().syncs.is_empty());
        assert!(
            list_chat_states(state.borrow().db().unwrap())
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_corrupt_delete_reports_its_own_failure_while_a_bystander_request_succeeds() {
    let directory = tempfile::Builder::new()
        .prefix("search-corrupt-")
        .tempdir()
        .unwrap();
    let path = directory.path().join("index.sqlite");
    let state = RefCell::new(Indexer::default());
    let closed = CancellationToken::new();
    let (send, mut replies) = mpsc::channel(8);
    let command = |request_id, request| {
        let identity = WorkerIdentity {
            epoch: 1,
            request_id,
        };
        Command {
            identity,
            request,
            reply: Reply {
                identity,
                send: send.clone(),
            },
        }
    };
    for (request_id, request) in [
        (1, IndexerRequest::Open(path.clone())),
        (2, begin("view")),
        (2, rows()),
        (2, IndexerRequest::SyncFinish),
    ] {
        handle(&state, command(request_id, request), &closed).await;
        assert!(replies.recv().await.unwrap().1.is_ok());
    }
    state
        .borrow()
        .db
        .as_ref()
        .unwrap()
        .execute("UPDATE search_chunks SET body_zstd = X'00'", [])
        .unwrap();
    let pinned = rusqlite::Connection::open(&path).unwrap();
    pinned.execute_batch("BEGIN").unwrap();
    let snapshot: i64 = pinned
        .query_row("SELECT COUNT(*) FROM search_chunks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(snapshot, 1);

    state.borrow_mut().duty_debt = Duration::from_secs(10);
    let delete = IndexerRequest::DeleteChat {
        chat_id: "0000000000000001".into(),
    };
    let mut delete = std::pin::pin!(handle(&state, command(3, delete), &closed));
    tokio::select! { biased;
        () = &mut delete => panic!("the delete did not reach its duty wait"),
        () = ready(()) => {},
    }
    handle(&state, command(4, IndexerRequest::StatusSnapshot), &closed).await;
    let (identity, status) = replies.recv().await.unwrap();
    assert_eq!(identity.request_id, 4);
    assert!(matches!(
        status,
        Ok(IndexerEvent::Status { counts }) if counts.indexed == 1
    ));
    assert!(!closed.is_cancelled());

    delete.await;
    let (identity, deleted) = replies.recv().await.unwrap();
    assert_eq!(identity.request_id, 3);
    assert!(matches!(
        deleted,
        Err(WorkerError::Failure(failure)) if failure.code == crate::schema::SEARCH_INDEX_CORRUPT
    ));
    assert!(!closed.is_cancelled());
    assert!(!state.borrow().closing);
    assert_eq!(
        list_chat_states(state.borrow().db().unwrap())
            .unwrap()
            .len(),
        1
    );
    pinned.execute_batch("COMMIT").unwrap();
}
