use std::{future::poll_fn, rc::Rc, task::Poll};

use tokio::task::LocalSet;

use crate::transcript_search_service::tests::{directory, service};

use super::*;
use garcon_test_doubles::RecordingLogger;

#[tokio::test]
async fn unavailable_indexer_does_not_drain_the_entire_backlog_in_one_poll() {
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            service.enable(&CancellationToken::new()).await.unwrap();
            service.indexer.retire();

            let (first, replies) = {
                let ingest = &mut service.state.borrow_mut().ingest;
                let replies = ["first", "second"].map(|chat_id| {
                    let (answer, receive) = oneshot::channel();
                    ingest.chats.insert(chat_id.into());
                    ingest.urgent.push_back(Job {
                        work: Work::Delete(chat_id.into()),
                        answer,
                    });
                    receive
                });
                (ingest.next().unwrap(), replies)
            };

            let guard = DrainGuard::claim(&service, &first);
            let mut drain =
                std::pin::pin!(service.drain_ingest(first, service.lifecycle_token(), guard));
            assert!(
                poll_fn(|cx| Poll::Ready(drain.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            drain.await;
            for reply in replies {
                assert!(matches!(
                    reply.await.unwrap(),
                    Err(SearchServiceError::Unavailable)
                ));
            }
            assert_eq!(service.state.borrow().ingest.queued(), 0);
            service.close().await.unwrap();
        })
        .await;
}

#[test]
fn state_pages_reject_nonprogress_disorder_and_generation_changes() {
    let page = |ids: &[&str], generation, more| IndexerEvent::ChatStates {
        states: ids
            .iter()
            .map(|id| SearchChatState {
                chat_id: id.to_string(),
                transcript_view_id: "view".into(),
                status: crate::schema::SearchChatStatus::Indexed,
                indexed_through: 1,
                target_through: 1,
                last_error_code: None,
            })
            .collect(),
        generation,
        more,
    };
    let mut states = Vec::new();
    let cursor = accept_page(&mut states, None, page(&["a", "b"], 1, true))
        .unwrap()
        .unwrap();
    assert_eq!(cursor.after, "b");
    for invalid in [
        page(&[], 1, true),
        page(&["b"], 1, false),
        page(&["a"], 1, true),
        page(&["c", "c"], 1, true),
        page(&["d", "c"], 1, false),
        page(&["c"], 2, false),
        page(&[], 2, false),
    ] {
        assert!(matches!(
            accept_page(&mut states, Some(cursor.generation), invalid),
            Err(SearchServiceError::InvalidResponse)
        ));
        assert_eq!(states.len(), 2);
    }
    assert!(
        accept_page(&mut states, Some(1), page(&[], 1, false))
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn state_pages_discard_a_partial_scan_when_the_indexer_restarts() {
    restart_during_scan(crate::fault_points::STATE_CONTINUATION, MAX_ROWS_PER_FRAME).await;
}

#[tokio::test]
async fn replacement_after_page_acceptance_cannot_supply_the_next_page() {
    restart_during_scan(STATE_PAGE_ACCEPTED, MAX_ROWS_PER_FRAME + 1).await;
}

async fn restart_during_scan(site: &'static str, count: usize) {
    use crate::{
        fault_points::STATE_CONTINUATION, schema::open_or_create_search_database,
        transcript_search_service::tests::eventually,
    };
    const SEED: &str = "WITH RECURSIVE ids(i) AS (
        VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < ?
    ) INSERT INTO search_chat_state
        SELECT printf('%016d', i), 'view', 'indexed', 1, 1, NULL, 'synthetic' FROM ids";
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            let db = open_or_create_search_database(&service.db_path).unwrap().db;
            db.execute(SEED, [i64::try_from(count).unwrap()]).unwrap();
            let worker_path = std::path::PathBuf::from(db.path().unwrap());
            let scope = if site == STATE_PAGE_ACCEPTED {
                &service.db_path
            } else {
                &worker_path
            };
            let mut held = test_fault::hold(site, scope);
            drop(db);
            service.enable(&CancellationToken::new()).await.unwrap();
            let epoch = service.indexer.worker().unwrap().epoch();
            let lifetime = service.lifecycle_token();
            let mut scan = std::pin::pin!(service.chat_states());
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::select! {
                    result = &mut scan => panic!("scan finished early {result:?}"),
                    () = held.entered() => {},
                }
            })
            .await
            .unwrap();
            service.indexer.retire();
            eventually(|| {
                service
                    .indexer
                    .worker()
                    .is_some_and(|worker| worker.epoch() != epoch)
            })
            .await;
            assert!(!lifetime.is_cancelled());
            let continuations = test_fault::count(STATE_CONTINUATION, &worker_path);
            held.release();
            assert!(scan.await.is_err());
            assert_eq!(continuations.count(), 0);
            let fresh = service.chat_states().await.unwrap();
            assert_eq!(continuations.count(), 1);
            assert_eq!(fresh.len(), count);
            for (offset, state) in fresh.iter().enumerate() {
                assert_eq!(state.chat_id, format!("{:016}", offset + 1));
            }
            service.close().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn queued_pruning_rechecks_permission_at_ingest_dispatch() {
    use std::cell::Cell;
    LocalSet::new()
        .run_until(async {
            let dir = directory();
            let service = service(dir.path(), Rc::new(RecordingLogger::default()));
            service.enable(&CancellationToken::new()).await.unwrap();
            service
                .mark_chat_unavailable(
                    "chat".into(),
                    "successor".into(),
                    "SEARCH_INDEX_UNAVAILABLE".into(),
                )
                .await
                .unwrap();
            let permitted = Rc::new(Cell::new(true));
            let check = permitted.clone();
            let mut queued =
                std::pin::pin!(service.prune_chat("chat".into(), Rc::new(move |_| check.get())));
            assert!(
                poll_fn(|cx| Poll::Ready(queued.as_mut().poll(cx)))
                    .await
                    .is_pending()
            );
            permitted.set(false);
            queued.await.unwrap();
            assert_eq!(
                service.chat_states().await.unwrap()[0].transcript_view_id,
                "successor"
            );
            service.close().await.unwrap();
        })
        .await;
}
