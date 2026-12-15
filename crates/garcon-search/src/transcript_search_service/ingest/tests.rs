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
